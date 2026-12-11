use std::time::Duration;

use androidforge_adb::AdbClient;
use androidforge_app::{ApkInspector, AppManager};
use androidforge_core::config::ForgeConfig;
use androidforge_core::error::{ErrorCode, ForgeError, Result};
use androidforge_core::model::{Device, DeviceKind, DeviceState};
use androidforge_core::paths::ForgePaths;
use androidforge_core::redact::Redactor;
use androidforge_core::session::{
    Session, SessionKind, SessionState, check_serial_ownership, owner_of_serial, resolve_session_id,
};
use androidforge_core::toolchain::Toolchain;
use androidforge_core::util::parse_duration;
use androidforge_emulator::EmulatorManager;
use androidforge_ui::UiManager;

use crate::cli::Cli;

/// Independent opt-ins for each physical-device capability. Granting one risk
/// never grants another; `--allow-physical-mutation` is tracked separately as
/// the superset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScopedPhysicalFlags {
    pub app_control: bool,
    pub data: bool,
    pub network: bool,
    pub install: bool,
    pub input: bool,
}

impl ScopedPhysicalFlags {
    fn from_cli(cli: &Cli) -> Self {
        Self {
            app_control: cli.allow_physical_app_control,
            data: cli.allow_physical_data,
            network: cli.allow_physical_network,
            install: cli.allow_physical_install,
            input: cli.allow_physical_input,
        }
    }

    pub fn allows(self, risk: Risk) -> bool {
        match risk {
            Risk::AppControl => self.app_control,
            Risk::Data => self.data,
            Risk::Network => self.network,
            Risk::Install => self.install,
            Risk::Input => self.input,
        }
    }
}

/// Capability category used to gate operations on physical devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    AppControl,
    Data,
    Network,
    Install,
    Input,
}

impl Risk {
    /// The narrowest CLI flag that grants this risk.
    pub fn flag(self) -> &'static str {
        match self {
            Self::AppControl => "--allow-physical-app-control",
            Self::Data => "--allow-physical-data",
            Self::Network => "--allow-physical-network",
            Self::Install => "--allow-physical-install",
            Self::Input => "--allow-physical-input",
        }
    }

    /// Classify the existing human-readable operation descriptions so callers
    /// that still use `ensure_physical_mutation_allowed` get scoped gating.
    /// Unmapped operations stay on the master flag only: no default loosening.
    pub fn for_operation(operation: &str) -> Option<Self> {
        match operation {
            "launching an app or intent"
            | "force-stopping an app"
            | "broadcasting an intent"
            | "starting or stopping a service"
            | "killing an app process"
            | "triggering a JobScheduler job"
            | "cancelling a JobScheduler job" => Some(Self::AppControl),
            "pushing files into an app"
            | "importing app data"
            | "resetting app data"
            | "seeding app data"
            | "clearing app data"
            | "clearing notifications"
            | "running an agent pipeline"
            | "running a conformance flow"
            | "running a Maestro flow"
            | "running an instrumentation test" => Some(Self::Data),
            "changing airplane mode"
            | "changing Wi-Fi state"
            | "changing mobile data"
            | "changing the device proxy"
            | "applying a network profile"
            | "restoring network state" => Some(Self::Network),
            "installing an app" | "uninstalling an app" => Some(Self::Install),
            "dismissing system overlays" | "tapping a notification" => Some(Self::Input),
            _ => None,
        }
    }
}

fn physical_consent_allows(master: bool, scoped: ScopedPhysicalFlags, risk: Risk) -> bool {
    master || scoped.allows(risk)
}

#[derive(Debug, Clone)]
pub struct CliContext {
    pub paths: ForgePaths,
    pub config: ForgeConfig,
    pub toolchain: Toolchain,
    pub trace: bool,
    pub json: bool,
    pub quiet: bool,
    pub dry_run: bool,
    pub yes: bool,
    pub allow_physical_mutation: bool,
    pub scoped_physical: ScopedPhysicalFlags,
    pub no_failure_capture: bool,
    pub failure_profile: Option<String>,
    pub session_arg: Option<String>,
    pub serial_arg: Option<String>,
    pub run_arg: Option<String>,
}

/// Compare project roots the way Windows paths are used in commands. Sessions
/// are project-bound; cross-project reuse is refused by `load_session`.
pub(crate) fn same_project_root(left: &str, right: &str) -> bool {
    let normalize = |value: &str| {
        let normalized = value.replace('\\', "/");
        let trimmed = normalized.trim_end_matches('/');
        if cfg!(windows) {
            trimmed.to_ascii_lowercase()
        } else {
            trimmed.to_string()
        }
    };
    normalize(left) == normalize(right)
}

impl CliContext {
    pub fn new(cli: &Cli) -> Result<Self> {
        let mut paths = ForgePaths::discover(None, cli.project.clone())?;
        let mut config = ForgeConfig::load(&paths)?;
        paths = paths.with_artifact_dir(&config.artifact_dir);
        config.paths = paths.clone();
        let toolchain = Toolchain::discover(&config)
            .with_remote_adb_overrides(cli.adb_host.clone(), cli.adb_port.clone());
        Ok(Self {
            paths,
            config,
            toolchain,
            trace: cli.trace,
            json: cli.json,
            quiet: cli.quiet,
            dry_run: cli.dry_run,
            yes: cli.yes,
            allow_physical_mutation: cli.allow_physical_mutation,
            scoped_physical: ScopedPhysicalFlags::from_cli(cli),
            no_failure_capture: cli.no_failure_capture,
            failure_profile: cli.failure_profile.clone(),
            session_arg: cli.session.clone(),
            serial_arg: cli.serial.clone(),
            run_arg: cli.run.clone(),
        })
    }

    pub fn adb(&self) -> Result<AdbClient> {
        let path = self.toolchain.require_adb()?;
        let client = AdbClient::new(
            path,
            self.trace,
            Duration::from_secs(self.config.file.timeouts.adb_secs.max(1)),
        );
        Ok(match self.toolchain.remote_adb_server()? {
            Some(server) => client.with_remote_server(Some(server)),
            None => client,
        })
    }

    pub fn inspector(&self) -> ApkInspector {
        ApkInspector::new(
            self.toolchain.aapt2.clone(),
            self.toolchain.apksigner.clone(),
            self.toolchain.java.clone(),
            self.trace,
        )
    }

    pub fn app_manager(&self) -> Result<AppManager> {
        let adb = self.adb()?;
        Ok(AppManager::new(
            adb,
            self.inspector(),
            Duration::from_secs(self.config.file.timeouts.install_secs.max(1)),
            Duration::from_secs(self.config.file.timeouts.app_launch_secs.max(1)),
        ))
    }

    pub fn ui_manager(&self) -> Result<UiManager> {
        let adb = self.adb()?;
        Ok(UiManager::new(
            adb,
            Duration::from_secs(self.config.file.ui.default_timeout_secs.max(1)),
            Duration::from_millis(self.config.file.ui.poll_interval_ms.max(50)),
            Duration::from_millis(self.config.file.ui.settle_interval_ms.max(50)),
            self.config.file.ui.tap_clickable_ancestor,
            self.config.file.ui.text_verify,
        )
        .with_hierarchy_freshness_check(true))
    }

    pub fn emulator_manager(&self) -> Result<EmulatorManager> {
        Ok(EmulatorManager::new(
            self.toolchain.clone(),
            self.adb()?,
            self.trace,
            Duration::from_secs(self.config.file.timeouts.boot_secs.max(1)),
            Duration::from_secs(self.config.file.timeouts.emulator_stop_secs.max(1)),
        ))
    }

    pub fn redactor(&self) -> Redactor {
        Redactor::new(
            self.config.file.redaction.enabled && self.config.file.diagnostics.redact,
            &[],
            &self.config.file.redaction.patterns,
        )
    }

    pub fn session_id(&self) -> Result<Option<String>> {
        resolve_session_id(
            &self.paths,
            self.session_arg.as_deref(),
            std::env::var("ANDROIDFORGE_SESSION").ok().as_deref(),
        )
    }

    pub fn load_session(&self, touch: bool) -> Result<Option<Session>> {
        let Some(id) = self.session_id()? else {
            return Ok(None);
        };
        let mut session = Session::load(&self.paths, &id)?;
        if matches!(
            session.state,
            SessionState::Released | SessionState::Failed | SessionState::Abandoned
        ) {
            return Err(ForgeError::new(
                ErrorCode::SessionExpired,
                format!("session {id} is {:?} and cannot be used", session.state),
            )
            .with_suggestion("Start a new session with `androidforge session start --avd <AVD>`.")
            .with_suggestion("Run `androidforge session list` to inspect session state.")
            .session(id));
        }
        let requested_project = self.paths.project_root.to_string_lossy().into_owned();
        if let Some(session_project) = &session.project_root
            && !same_project_root(session_project, &requested_project)
        {
            return Err(ForgeError::new(
                ErrorCode::SessionProjectMismatch,
                format!(
                    "session {id} is bound to project {session_project}, not {requested_project}"
                ),
            )
            .with_context_string("session_project", session_project.clone())
            .with_context_string("requested_project", requested_project)
            .with_suggestion(
                "Use a session acquired for this project, or pass --project with the project that owns the session.",
            )
            .session(id));
        }
        if touch {
            session.touch(&self.paths)?;
        }
        Ok(Some(session))
    }

    pub fn require_session(&self) -> Result<Session> {
        self.load_session(true)?.ok_or_else(|| {
            ForgeError::new(ErrorCode::SessionNotFound, "no session was specified")
                .with_suggestion("Pass --session <ID>, set ANDROIDFORGE_SESSION, or run `androidforge session start`.")
                .with_suggestion("Run `androidforge session list` to see available sessions.")
        })
    }

    pub async fn serial(&self) -> Result<String> {
        if let Some(session) = self.load_session(true)? {
            return Ok(session.serial()?.to_string());
        }
        self.resolve_serial(None).await
    }

    pub async fn resolve_serial(&self, session: Option<&Session>) -> Result<String> {
        if let Some(session) = session {
            if let Some(cli_serial) = &self.serial_arg {
                let session_serial = session.serial()?;
                if cli_serial != session_serial {
                    return Err(ForgeError::new(
                        ErrorCode::InvalidArgument,
                        format!(
                            "session {} belongs to {session_serial}, but --serial {cli_serial} was requested",
                            session.id
                        ),
                    )
                    .with_suggestion("Use the session serial or omit --serial.")
                    .session(session.id.clone())
                    .device(cli_serial.clone()));
                }
            }
            return Ok(session.serial()?.to_string());
        }
        if let Some(serial) = &self.serial_arg {
            return Ok(serial.clone());
        }
        if let Ok(serial) = std::env::var("ANDROIDFORGE_SERIAL")
            && !serial.trim().is_empty()
        {
            return Ok(serial.trim().to_string());
        }
        if let Some(serial) = &self.config.file.project.default_device {
            return Ok(serial.clone());
        }
        let adb = self.adb()?;
        let devices = adb.devices_raw().await?;
        let operational = devices
            .iter()
            .filter(|device| device.state == DeviceState::Device)
            .collect::<Vec<_>>();
        match operational.len() {
            1 => Ok(operational[0].serial.clone()),
            0 => {
                if devices.is_empty() {
                    Err(ForgeError::new(
                        ErrorCode::DeviceNotFound,
                        "no Android devices or emulators are connected",
                    )
                    .with_suggestion(
                        "Start an emulator with `androidforge session start --avd <AVD>`.",
                    )
                    .with_suggestion("Connect a physical device and approve USB debugging.")
                    .with_suggestion(
                        "Run `androidforge session list` and `androidforge devices list`.",
                    ))
                } else {
                    let state = devices[0].state.as_str();
                    Err(ForgeError::new(
                        if devices[0].state == DeviceState::Unauthorized {
                            ErrorCode::DeviceUnauthorized
                        } else {
                            ErrorCode::DeviceOffline
                        },
                        format!("the only connected device {} is {state}", devices[0].serial),
                    )
                    .with_suggestion("Approve USB debugging or reconnect the device.")
                    .device(devices[0].serial.clone()))
                }
            }
            _ => Err(ForgeError::new(
                ErrorCode::DeviceAmbiguous,
                "multiple devices are connected; choose one explicitly",
            )
            .with_context(
                "devices",
                serde_json::to_value(
                    operational
                        .iter()
                        .map(|device| {
                            serde_json::json!({
                                "serial": device.serial,
                                "model": device.model,
                                "state": device.state.as_str(),
                            })
                        })
                        .collect::<Vec<_>>(),
                )
                .unwrap_or_default(),
            )
            .with_suggestion("Pass --serial <SERIAL> or --session <ID>.")
            .with_suggestion("Run `androidforge devices list` to inspect connected devices.")),
        }
    }

    pub async fn resolve_device(&self, session: Option<&Session>) -> Result<Device> {
        let adb = self.adb()?;
        let serial = self.resolve_serial(session).await?;
        if let Some(session) = session {
            check_serial_ownership(&self.paths, &serial, Some(&session.id))?;
        } else {
            check_serial_ownership(&self.paths, &serial, None)?;
        }
        let device = match adb.inspect(&serial).await {
            Ok(device) => device,
            Err(error) => {
                if let Some(session) = session
                    && emulator_process_dead(session)
                {
                    return Err(emulator_process_exited_error(&self.paths, session, &serial));
                }
                return Err(error);
            }
        };
        if !device.state.is_operational() {
            if let Some(session) = session
                && emulator_process_dead(session)
            {
                return Err(emulator_process_exited_error(&self.paths, session, &serial));
            }
            let code = match device.state {
                DeviceState::Unauthorized => ErrorCode::DeviceUnauthorized,
                DeviceState::Offline => ErrorCode::DeviceOffline,
                _ => ErrorCode::DeviceNotFound,
            };
            return Err(ForgeError::new(
                code,
                format!("device {serial} is {}", device.state.as_str()),
            )
            .with_suggestion("Approve USB debugging or reconnect the device.")
            .with_suggestion("Run `androidforge devices list`.")
            .device(serial));
        }
        Ok(device)
    }

    /// True when this risk is permitted, either by its narrow scoped flag or
    /// by the `--allow-physical-mutation` superset.
    pub fn risk_allowed(&self, risk: Risk) -> bool {
        physical_consent_allows(self.allow_physical_mutation, self.scoped_physical, risk)
    }

    /// Refuse a physical-device operation unless its own capability flag or
    /// the `--allow-physical-mutation` superset was passed. Emulators are
    /// always allowed. All decisions funnel through `check_physical_mutation`.
    pub fn ensure_risk_allowed(&self, device: &Device, risk: Risk, operation: &str) -> Result<()> {
        check_physical_risk(
            device,
            self.allow_physical_mutation,
            self.scoped_physical.allows(risk),
            risk,
            operation,
        )
    }

    /// Legacy entry point for callers that describe the operation but do not
    /// pass a risk explicitly. Known operations inherit their scoped risk;
    /// anything unmapped keeps the old master-flag-only behavior.
    pub fn ensure_physical_mutation_allowed(&self, device: &Device, operation: &str) -> Result<()> {
        match Risk::for_operation(operation) {
            Some(risk) => self.ensure_risk_allowed(device, risk, operation),
            None => check_physical_mutation(device, self.allow_physical_mutation, operation),
        }
    }

    pub fn owner_for_serial(&self, serial: &str) -> Result<Option<Session>> {
        owner_of_serial(&self.paths, serial)
    }

    pub fn parse_timeout(&self, value: Option<&str>, fallback_secs: u64) -> Result<Duration> {
        match value {
            Some(value) => parse_duration(value).map_err(ForgeError::invalid_argument),
            None => Ok(Duration::from_secs(fallback_secs.max(1))),
        }
    }

    pub fn package_or_config(&self, package: Option<&str>) -> Result<String> {
        let package = package
            .map(str::to_string)
            .or_else(|| self.config.debug_package().map(str::to_string))
            .ok_or_else(|| {
                ForgeError::new(ErrorCode::InvalidArgument, "a package name is required")
                    .with_suggestion(
                        "Pass --package or set [project].package in .androidforge/project.toml.",
                    )
            })?;
        if !androidforge_core::util::is_valid_package_name(&package) {
            return Err(ForgeError::new(
                ErrorCode::InvalidArgument,
                format!("'{package}' is not a valid Android package name"),
            )
            .with_suggestion(
                "Use a name like com.example.app; separators and '..' are not allowed.",
            ));
        }
        Ok(package)
    }
}

fn emulator_process_dead(session: &Session) -> bool {
    session.kind == SessionKind::Emulator
        && session
            .emulator_pid
            .map(|pid| !androidforge_process::process_exists(pid))
            .unwrap_or(false)
}

fn emulator_process_exited_error(
    paths: &ForgePaths,
    session: &Session,
    serial: &str,
) -> ForgeError {
    let log_dir = paths.sessions_dir().join(&session.id).join("logs");
    let fallback_log = session
        .port
        .map(|port| log_dir.join(format!("emulator-{port}.log")));
    let fallback_stderr = session
        .port
        .map(|port| log_dir.join(format!("emulator-{port}.stderr.log")));
    let log_path = session
        .emulator_log_path
        .clone()
        .map(std::path::PathBuf::from)
        .or(fallback_log);
    let stderr_path = session
        .emulator_stderr_log_path
        .clone()
        .map(std::path::PathBuf::from)
        .or(fallback_stderr);
    let mut error = ForgeError::new(
        ErrorCode::DeviceNotFound,
        format!("emulator process for {serial} is no longer running (session {}, pid {:?}); the device is gone, not an app or selector failure", session.id, session.emulator_pid),
    )
    .with_context_string("reason", "emulator_process_exited")
    .with_context_string("session_id", session.id.clone())
    .device(serial.to_string());
    if let Some(pid) = session.emulator_pid {
        error = error.with_context("pid", serde_json::json!(pid));
    }
    if let Some(path) = &log_path {
        error = error.with_context_string("emulator_log_path", path.to_string_lossy().into_owned());
        let tail = read_log_tail_lines(path, 40);
        if !tail.is_empty() {
            error = error.with_context_string("emulator_log_tail", tail);
        }
    }
    if let Some(path) = &stderr_path {
        error = error.with_context_string(
            "emulator_stderr_log_path",
            path.to_string_lossy().into_owned(),
        );
        let tail = read_log_tail_lines(path, 40);
        if !tail.is_empty() {
            error = error.with_context_string("emulator_stderr_tail", tail);
        }
    }
    error
        .with_suggestion("Inspect the emulator and stderr log tails above for the crash reason (for example a qemu access violation).")
        .with_suggestion("Relaunch with androidforge session ensure for the same AVD and owner; it records recovered_dead_emulator. App data survives emulator restarts.")
        .with_suggestion("Workaround: launch the AVD detached through WMI, then androidforge session ensure --serial <serial> to attach from AndroidForge.")
}

fn read_log_tail_lines(path: &std::path::Path, lines: usize) -> String {
    let Ok(text) = std::fs::read_to_string(path) else {
        return String::new();
    };
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(lines);
    let tail = all[start..].join("\n");
    tail.chars().take(3000).collect()
}

fn check_physical_risk(
    device: &Device,
    master_allowed: bool,
    scoped_allowed: bool,
    risk: Risk,
    operation: &str,
) -> Result<()> {
    check_physical_mutation_scoped(
        device,
        master_allowed || scoped_allowed,
        operation,
        Some(risk),
    )
}

fn check_physical_mutation(device: &Device, allowed: bool, operation: &str) -> Result<()> {
    check_physical_mutation_scoped(device, allowed, operation, Risk::for_operation(operation))
}

/// Blocked-physical errors lead with the narrow scoped flag for the operation.
/// The --allow-physical-mutation superset is mentioned last, deliberately:
/// agents tend to copy the first suggestion they see.
fn check_physical_mutation_scoped(
    device: &Device,
    allowed: bool,
    operation: &str,
    risk: Option<Risk>,
) -> Result<()> {
    if device.kind == DeviceKind::Emulator || allowed {
        return Ok(());
    }
    let confirm = risk
        .map(|risk| {
            format!(
                "{} (or --allow-physical-mutation when every physical-device risk is intended)",
                risk.flag()
            )
        })
        .unwrap_or_else(|| "--allow-physical-mutation".to_string());
    let mut error = ForgeError::new(
        ErrorCode::PhysicalDeviceMutationBlocked,
        format!(
            "{operation} would change physical device {} ({}); pass {confirm} to confirm",
            device.serial,
            device.model.as_deref().unwrap_or("unknown model")
        ),
    )
    .device(device.serial.clone());
    if let Some(risk) = risk {
        error = error.with_suggestion(format!(
            "This operation is gated by {}; pass {} to confirm only this risk.",
            risk.flag(),
            risk.flag()
        ));
    }
    error = error
        .with_suggestion(
            "Physical devices are protected by default because their data is not disposable.",
        )
        .with_suggestion(if risk.is_some() {
            "Use a disposable emulator for destructive tests, or rerun with the scoped flag above."
        } else {
            "Use a disposable emulator for destructive tests, or rerun with --allow-physical-mutation."
        });
    if risk.is_some() {
        error = error.with_suggestion(
            "Use --allow-physical-mutation only when every physical-device risk is intended.",
        );
    }
    Err(error)
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::{
        Risk, ScopedPhysicalFlags, check_physical_mutation, check_physical_risk,
        physical_consent_allows, same_project_root,
    };
    use crate::cli::Cli;
    use androidforge_core::error::{ErrorCode, ForgeError};
    use androidforge_core::model::{Device, DeviceKind, DeviceState};

    fn physical_device() -> Device {
        let mut device = Device::basic("R58M123456A", DeviceState::Device);
        device.kind = DeviceKind::Physical;
        device.model = Some("POCO X4 GT".to_string());
        device
    }

    fn error_mentions(error: &ForgeError, text: &str) -> bool {
        error.message().contains(text)
            || error
                .body()
                .suggestions
                .iter()
                .any(|suggestion| suggestion.contains(text))
    }

    #[test]
    fn physical_mutations_require_an_explicit_flag() {
        let device = physical_device();

        let error = check_physical_mutation(&device, false, "uninstalling an app").unwrap_err();
        assert_eq!(error.code(), ErrorCode::PhysicalDeviceMutationBlocked);
        // The scoped flag leads; the superset is mentioned only afterwards.
        assert!(error.message().contains("--allow-physical-install"));
        assert!(error_mentions(&error, "--allow-physical-mutation"));
        let combined = format!("{} {}", error.message(), error.body().suggestions.join(" "));
        let scoped_at = combined.find("--allow-physical-install").unwrap();
        let master_at = combined.find("--allow-physical-mutation").unwrap();
        assert!(scoped_at < master_at, "scoped flag must lead: {combined}");
        assert!(check_physical_mutation(&device, true, "uninstalling an app").is_ok());

        let mut emulator = device;
        emulator.kind = DeviceKind::Emulator;
        assert!(check_physical_mutation(&emulator, false, "uninstalling an app").is_ok());
    }

    #[test]
    fn scoped_flag_allows_only_its_own_risk() {
        let device = physical_device();
        let flags = ScopedPhysicalFlags {
            input: true,
            ..ScopedPhysicalFlags::default()
        };

        assert!(physical_consent_allows(false, flags, Risk::Input));
        assert!(!physical_consent_allows(false, flags, Risk::AppControl));
        assert!(!physical_consent_allows(false, flags, Risk::Data));
        assert!(!physical_consent_allows(false, flags, Risk::Network));
        assert!(!physical_consent_allows(false, flags, Risk::Install));

        assert!(
            check_physical_risk(
                &device,
                false,
                flags.allows(Risk::Input),
                Risk::Input,
                "injecting input"
            )
            .is_ok()
        );
        let error = check_physical_risk(
            &device,
            false,
            flags.allows(Risk::Data),
            Risk::Data,
            "clearing app data",
        )
        .unwrap_err();
        assert_eq!(error.code(), ErrorCode::PhysicalDeviceMutationBlocked);
        assert!(error_mentions(&error, "--allow-physical-data"));
    }

    #[test]
    fn master_flag_allows_every_risk_and_unrelated_scoped_flags_still_block() {
        let device = physical_device();
        for risk in [
            Risk::AppControl,
            Risk::Data,
            Risk::Network,
            Risk::Install,
            Risk::Input,
        ] {
            assert!(physical_consent_allows(
                true,
                ScopedPhysicalFlags::default(),
                risk
            ));
            assert!(
                check_physical_risk(&device, true, false, risk, "physical operation").is_ok(),
                "master flag must allow {risk:?}"
            );
        }

        let data_only = ScopedPhysicalFlags {
            data: true,
            ..ScopedPhysicalFlags::default()
        };
        let error = check_physical_risk(
            &device,
            false,
            data_only.allows(Risk::AppControl),
            Risk::AppControl,
            "force-stopping an app",
        )
        .unwrap_err();
        assert_eq!(error.code(), ErrorCode::PhysicalDeviceMutationBlocked);
        assert!(error_mentions(&error, "--allow-physical-app-control"));
    }

    #[test]
    fn cli_scoped_flags_map_to_independent_risks() {
        let cli = Cli::try_parse_from([
            "androidforge",
            "config",
            "show",
            "--allow-physical-app-control",
            "--allow-physical-data",
            "--allow-physical-network",
            "--allow-physical-install",
            "--allow-physical-input",
        ])
        .expect("parse scoped flags");
        let flags = ScopedPhysicalFlags::from_cli(&cli);
        assert!(flags.allows(Risk::AppControl));
        assert!(flags.allows(Risk::Data));
        assert!(flags.allows(Risk::Network));
        assert!(flags.allows(Risk::Install));
        assert!(flags.allows(Risk::Input));

        let partial =
            Cli::try_parse_from(["androidforge", "config", "show", "--allow-physical-input"])
                .expect("parse one scoped flag");
        let flags = ScopedPhysicalFlags::from_cli(&partial);
        assert_eq!(
            flags,
            ScopedPhysicalFlags {
                input: true,
                ..ScopedPhysicalFlags::default()
            }
        );
    }

    #[test]
    fn operation_risk_mapping_covers_all_scoped_groups() {
        assert_eq!(
            Risk::for_operation("launching an app or intent"),
            Some(Risk::AppControl)
        );
        assert_eq!(
            Risk::for_operation("force-stopping an app"),
            Some(Risk::AppControl)
        );
        assert_eq!(
            Risk::for_operation("broadcasting an intent"),
            Some(Risk::AppControl)
        );
        assert_eq!(
            Risk::for_operation("starting or stopping a service"),
            Some(Risk::AppControl)
        );
        assert_eq!(
            Risk::for_operation("killing an app process"),
            Some(Risk::AppControl)
        );
        assert_eq!(
            Risk::for_operation("pushing files into an app"),
            Some(Risk::Data)
        );
        assert_eq!(Risk::for_operation("seeding app data"), Some(Risk::Data));
        assert_eq!(
            Risk::for_operation("installing an app"),
            Some(Risk::Install)
        );
        assert_eq!(
            Risk::for_operation("uninstalling an app"),
            Some(Risk::Install)
        );
        assert_eq!(
            Risk::for_operation("changing airplane mode"),
            Some(Risk::Network)
        );
        assert_eq!(
            Risk::for_operation("changing the device proxy"),
            Some(Risk::Network)
        );
        assert_eq!(
            Risk::for_operation("dismissing system overlays"),
            Some(Risk::Input)
        );
        // Unmapped operations deliberately stay on the master flag only.
        assert_eq!(Risk::for_operation("changing device time"), None);
    }

    #[test]
    fn project_roots_compare_slashes_and_windows_case() {
        assert!(same_project_root(
            "A:\\Projects\\Active\\Example\\Internal",
            "A:/Projects/Active/Example/Internal/"
        ));
        if cfg!(windows) {
            assert!(same_project_root(
                "A:\\Projects\\Active\\Example\\Internal",
                "a:\\projects\\active\\example\\internal"
            ));
        }
        assert!(!same_project_root(
            "A:/Projects/Active/Example/Internal",
            "A:/Projects/Active/Other/Internal"
        ));
    }
}
