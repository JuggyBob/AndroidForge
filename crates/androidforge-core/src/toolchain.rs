use std::env;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::ForgeConfig;
use crate::error::{ErrorCode, ForgeError, Result};

/// Default TCP port of a remote `adb` server (`ADB_SERVER_SOCKET=tcp:<host>:5037`).
pub const DEFAULT_ADB_SERVER_PORT: u16 = 5037;
/// Environment variable naming a remote ADB server host (loopback/LAN only).
pub const ADB_HOST_ENV: &str = "ANDROIDFORGE_ADB_HOST";
/// Environment variable naming a remote ADB server port (1-65535).
pub const ADB_PORT_ENV: &str = "ANDROIDFORGE_ADB_PORT";

fn remote_endpoint_error(message: impl Into<String>) -> ForgeError {
    ForgeError::new(ErrorCode::WirelessEndpointInvalid, message)
        .with_suggestion(
            "Use a loopback or LAN address for the remote ADB server, for example 127.0.0.1 or 192.168.1.20.",
        )
        .with_suggestion(
            "AndroidForge never defaults a remote ADB server to a wildcard or public address.",
        )
}

/// Validate a remote ADB server host. IP literals must be loopback, RFC1918
/// private or link-local; hostnames are limited to `localhost`, single-label
/// LAN names and `.local` mDNS names (no public FQDN is ever accepted)
/// (never `*`, `0.0.0.0`, `::`, empty, or containing whitespace/separators).
/// Returns the canonical bare host (IPv6 without brackets).
pub fn validate_remote_adb_host(value: &str) -> Result<String> {
    let host = value.trim();
    let bare = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    if bare.is_empty()
        || bare.len() > 253
        || bare.bytes().any(|byte| byte <= b' ' || byte == 0x7f)
        || bare.chars().any(|ch| {
            matches!(
                ch,
                '*' | '/' | '\\' | '@' | ';' | '&' | '$' | '`' | '"' | '\'' | '%' | '|' | '<' | '>'
            )
        })
    {
        return Err(remote_endpoint_error(format!(
            "remote ADB server host '{value}' is not a specific loopback or LAN address"
        )));
    }
    if matches!(bare, "*" | "0.0.0.0" | "::") {
        return Err(remote_endpoint_error(format!(
            "remote ADB server host '{value}' must not be a wildcard or unspecified address"
        )));
    }
    if let Ok(ip) = bare.parse::<IpAddr>() {
        validate_remote_ip(ip, value)?;
        return Ok(match ip {
            IpAddr::V6(v6) => v6.to_string(),
            IpAddr::V4(v4) => v4.to_string(),
        });
    }
    if bare.contains(':') {
        return Err(remote_endpoint_error(format!(
            "remote ADB server host '{value}' is not a valid IP address (bracket IPv6 literals, for example [::1])"
        )));
    }
    validate_remote_hostname(bare, value)
}

fn validate_remote_ip(ip: IpAddr, original: &str) -> Result<()> {
    let allowed = match ip {
        IpAddr::V4(v4) => {
            !v4.is_unspecified() && (v4.is_loopback() || v4.is_private() || v4.is_link_local())
        }
        IpAddr::V6(v6) => {
            if v6.is_unspecified() || v6.is_multicast() {
                false
            } else if let Some(mapped) = v6.to_ipv4_mapped() {
                validate_remote_ip(IpAddr::V4(mapped), original).is_ok()
            } else {
                let first = v6.segments()[0];
                v6.is_loopback()
                    || (first & 0xfe00 == 0xfc00) // fc00::/7 unique-local
                    || (first & 0xffc0 == 0xfe80) // fe80::/10 link-local
            }
        }
    };
    if allowed {
        Ok(())
    } else {
        Err(remote_endpoint_error(format!(
            "remote ADB server host '{original}' is not a loopback or LAN address; public and wildcard addresses are refused"
        )))
    }
}

fn validate_remote_hostname(host: &str, original: &str) -> Result<String> {
    let host = host.trim_end_matches('.');
    if host.is_empty() || host.len() > 253 {
        return Err(remote_endpoint_error(format!(
            "remote ADB server host '{original}' is not a valid hostname"
        )));
    }
    if host.eq_ignore_ascii_case("localhost") {
        return Ok("localhost".to_string());
    }
    let labels: Vec<&str> = host.split('.').collect();
    let all_numeric = labels
        .iter()
        .all(|label| !label.is_empty() && label.bytes().all(|byte| byte.is_ascii_digit()));
    let valid = !all_numeric
        && labels.iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        });
    let lan_name = labels.len() == 1 || host.to_ascii_lowercase().ends_with(".local");
    if !valid || !lan_name {
        return Err(remote_endpoint_error(format!(
            "remote ADB server host '{original}' is not a specific loopback or LAN hostname"
        )));
    }
    // DNS-rebinding guard: when the LAN name resolves here, every answer must
    // be loopback/private/link-local; a public answer refuses the endpoint.
    // Unresolvable names are left to adb (offline LAN names may resolve later).
    use std::net::ToSocketAddrs as _;
    if let Ok(addrs) = (host, 5037u16).to_socket_addrs() {
        for addr in addrs {
            validate_remote_ip(addr.ip(), original)?;
        }
    }
    Ok(host.to_string())
}

/// Parse a remote ADB server port: ASCII digits only, 1-65535.
pub fn parse_remote_adb_port(value: &str) -> Result<u16> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 5 || !trimmed.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(remote_endpoint_error(format!(
            "remote ADB server port '{value}' is not a valid TCP port"
        )));
    }
    let port = trimmed.parse::<u16>().map_err(|_| {
        remote_endpoint_error(format!(
            "remote ADB server port '{value}' is not a valid TCP port"
        ))
    })?;
    if port == 0 {
        return Err(remote_endpoint_error("remote ADB server port cannot be 0"));
    }
    Ok(port)
}

/// A validated remote ADB server target (`tcp:<host>:<port>`). Construct via
/// [`RemoteAdbServer::new`], [`RemoteAdbServer::parse`] or
/// [`parse_remote_adb_server`] so the loopback/LAN checks always run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemoteAdbServer {
    /// Bare host: IPv4, bracket-free IPv6, `localhost` or a LAN hostname.
    host: String,
    port: u16,
}

impl RemoteAdbServer {
    pub fn new(host: &str, port: u16) -> Result<Self> {
        let host = validate_remote_adb_host(host)?;
        if port == 0 {
            return Err(remote_endpoint_error("remote ADB server port cannot be 0"));
        }
        Ok(Self { host, port })
    }

    /// Parse `HOST:PORT`, `[HOST]:PORT`, or a bare `HOST` (default port 5037).
    /// Unbracketed IPv6 with a port is ambiguous and refused.
    pub fn parse(endpoint: &str) -> Result<Self> {
        let endpoint = endpoint.trim();
        if endpoint.is_empty() {
            return Err(remote_endpoint_error("remote ADB server endpoint is empty"));
        }
        if let Some(rest) = endpoint.strip_prefix('[') {
            let (host, port) = rest.split_once(']').ok_or_else(|| {
                remote_endpoint_error(format!(
                    "remote ADB server endpoint '{endpoint}' must be HOST:PORT"
                ))
            })?;
            let port = port.strip_prefix(':').ok_or_else(|| {
                remote_endpoint_error(format!(
                    "remote ADB server endpoint '{endpoint}' must be HOST:PORT"
                ))
            })?;
            return Self::new(host, parse_remote_adb_port(port)?);
        }
        match endpoint.matches(':').count() {
            0 => Self::new(endpoint, DEFAULT_ADB_SERVER_PORT),
            1 => {
                let (host, port) = endpoint.split_once(':').expect("one colon counted");
                Self::new(host, parse_remote_adb_port(port)?)
            }
            _ => Err(remote_endpoint_error(format!(
                "remote ADB server endpoint '{endpoint}' must be HOST:PORT (bracket IPv6 literals, for example [::1]:5037)"
            ))),
        }
    }

    pub fn host(&self) -> &str {
        &self.host
    }
    pub fn port(&self) -> u16 {
        self.port
    }

    /// `host:port` display form; IPv6 hosts are bracketed.
    pub fn endpoint(&self) -> String {
        if self.host.contains(':') {
            format!("[{host}]:{port}", host = self.host, port = self.port)
        } else {
            format!("{host}:{port}", host = self.host, port = self.port)
        }
    }

    /// Value for `ADB_SERVER_SOCKET`, the variable the `adb` client honours.
    pub fn adb_server_socket(&self) -> String {
        format!("tcp:{}", self.endpoint())
    }

    pub fn is_loopback(&self) -> bool {
        self.host.eq_ignore_ascii_case("localhost")
            || self
                .host
                .parse::<IpAddr>()
                .map(|ip| ip.is_loopback())
                .unwrap_or(false)
    }
}

impl<'de> Deserialize<'de> for RemoteAdbServer {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Raw {
            host: String,
            port: u16,
        }
        let raw = Raw::deserialize(deserializer)?;
        Self::new(&raw.host, raw.port).map_err(serde::de::Error::custom)
    }
}

impl std::fmt::Display for RemoteAdbServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.endpoint())
    }
}

/// Resolve an optional remote ADB server from separate host/port values.
/// `(None, None)` is local operation. A host alone uses the default ADB
/// server port 5037; a port alone is refused (no host is ever defaulted).
/// A full `HOST:PORT` host value is accepted only when no port is given.
pub fn parse_remote_adb_server(
    host: Option<&str>,
    port: Option<&str>,
) -> Result<Option<RemoteAdbServer>> {
    match (host, port) {
        (None, None) => Ok(None),
        (None, Some(_)) => Err(remote_endpoint_error(
            "a remote ADB server port requires a host; AndroidForge does not default the host",
        )),
        (Some(host), None) => {
            if host.trim().is_empty() {
                return Err(remote_endpoint_error("remote ADB server host is empty"));
            }
            Ok(Some(RemoteAdbServer::parse(host)?))
        }
        (Some(host), Some(port)) => {
            let host = host.trim();
            if host.is_empty() {
                return Err(remote_endpoint_error("remote ADB server host is empty"));
            }
            if host.contains(':') && !host.starts_with('[') && host.matches(':').count() == 1 {
                return Err(remote_endpoint_error(format!(
                    "remote ADB server host '{host}' already carries a port; pass either a full HOST:PORT endpoint or separate host and port values"
                )));
            }
            Ok(Some(RemoteAdbServer::new(
                host,
                parse_remote_adb_port(port)?,
            )?))
        }
    }
}

fn env_remote_value(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.trim().is_empty())
}

/// Remote ADB server configured through `ANDROIDFORGE_ADB_HOST` /
/// `ANDROIDFORGE_ADB_PORT` (empty values count as unset).
pub fn remote_adb_server_from_env() -> Result<Option<RemoteAdbServer>> {
    parse_remote_adb_server(
        env_remote_value(ADB_HOST_ENV).as_deref(),
        env_remote_value(ADB_PORT_ENV).as_deref(),
    )
}

#[derive(Debug, Clone, Default)]
pub struct Toolchain {
    pub sdk_root: Option<PathBuf>,
    pub adb: Option<PathBuf>,
    pub emulator: Option<PathBuf>,
    pub build_tools: Option<PathBuf>,
    pub aapt2: Option<PathBuf>,
    pub apksigner: Option<PathBuf>,
    pub zipalign: Option<PathBuf>,
    pub apkanalyzer: Option<PathBuf>,
    pub java: Option<PathBuf>,
    pub maestro: Option<PathBuf>,
    pub avd_home: Option<PathBuf>,
    /// Raw `ANDROIDFORGE_ADB_HOST` (validated on demand by
    /// [`Toolchain::remote_adb_server`]); `None` means local ADB.
    pub remote_adb_host: Option<String>,
    /// Raw `ANDROIDFORGE_ADB_PORT`, validated on demand.
    pub remote_adb_port: Option<String>,
}

impl Toolchain {
    pub fn discover(config: &ForgeConfig) -> Self {
        let sdk_root = discover_sdk_root(config);
        let adb = first_existing([
            config.file.sdk.adb.clone(),
            env_path("ANDROIDFORGE_ADB"),
            sdk_root
                .as_ref()
                .map(|root| root.join("platform-tools").join(platform_exe("adb"))),
            which("adb"),
        ]);
        let adb = adb.or_else(|| {
            sdk_root
                .as_ref()
                .and_then(|root| {
                    derive_sdk_root_from_adb(&root.join("platform-tools").join(platform_exe("adb")))
                })
                .and_then(|root| {
                    let path = root.join("platform-tools").join(platform_exe("adb"));
                    path.is_file().then_some(path)
                })
        });

        let emulator = first_existing([
            config.file.sdk.emulator.clone(),
            env_path("ANDROIDFORGE_EMULATOR"),
            sdk_root
                .as_ref()
                .map(|root| root.join("emulator").join(platform_exe("emulator"))),
            which("emulator"),
        ]);

        let build_tools = discover_build_tools(config, sdk_root.as_deref());
        let aapt2 = first_existing([
            config.file.sdk.aapt2.clone(),
            env_path("ANDROIDFORGE_AAPT2"),
            build_tools
                .as_ref()
                .map(|dir| dir.join(platform_exe("aapt2"))),
            which("aapt2"),
        ]);
        // On Windows Build-Tools ship apksigner.bat plus lib/apksigner.jar.
        // Prefer the jar so AndroidForge can invoke Java directly instead of
        // routing an internal operation through cmd.exe.
        let apksigner = first_existing([
            config.file.sdk.apksigner.clone(),
            env_path("ANDROIDFORGE_APKSIGNER"),
            build_tools
                .as_ref()
                .map(|dir| dir.join(platform_exe("apksigner"))),
            build_tools
                .as_ref()
                .map(|dir| dir.join("lib").join("apksigner.jar")),
            which("apksigner"),
        ]);
        let zipalign = first_existing([
            config.file.sdk.zipalign.clone(),
            build_tools
                .as_ref()
                .map(|dir| dir.join(platform_exe("zipalign"))),
            which("zipalign"),
        ]);
        let apkanalyzer = first_existing([
            config.file.sdk.apkanalyzer.clone(),
            sdk_root.as_ref().map(|root| {
                root.join("cmdline-tools")
                    .join("latest")
                    .join("bin")
                    .join(platform_exe("apkanalyzer"))
            }),
            which("apkanalyzer"),
        ]);
        let java = first_existing([
            config.file.sdk.java.clone(),
            sdk_root
                .as_ref()
                .map(|root| root.join("jbr").join("bin").join(platform_exe("java"))),
            sdk_root.as_ref().and_then(|root| find_sdk_java(root)),
            env_path("JAVA_HOME").map(|home| home.join("bin").join(platform_exe("java"))),
            which("java"),
        ]);
        let maestro = first_existing([
            config.file.sdk.maestro.clone(),
            env_path("ANDROIDFORGE_MAESTRO"),
            crate::maestro::latest_installed().map(|install| install.launcher),
            which(&config.file.maestro.binary),
            env_path("USERPROFILE").map(|home| {
                home.join(".maestro")
                    .join("bin")
                    .join(platform_exe("maestro"))
            }),
            env_path("USERPROFILE")
                .map(|home| home.join(".maestro").join("bin").join("maestro.bat")),
            env_path("HOME").map(|home| {
                home.join(".maestro")
                    .join("bin")
                    .join(platform_exe("maestro"))
            }),
            env_path("HOME").map(|home| home.join(".maestro").join("bin").join("maestro")),
            which("maestro"),
        ]);

        let remote_adb_host = env_remote_value(ADB_HOST_ENV);
        let remote_adb_port = env_remote_value(ADB_PORT_ENV);

        let avd_home = env_path("ANDROID_AVD_HOME")
            .or_else(|| env_path("USERPROFILE").map(|home| home.join(".android").join("avd")))
            .or_else(|| env_path("HOME").map(|home| home.join(".android").join("avd")));

        Self {
            sdk_root,
            adb,
            emulator,
            build_tools,
            aapt2,
            apksigner,
            zipalign,
            apkanalyzer,
            java,
            maestro,
            avd_home,
            remote_adb_host,
            remote_adb_port,
        }
    }

    /// Validated remote ADB server from the discovered env values.
    /// Invalid values fail closed with `E_WIRELESS_ENDPOINT_INVALID`.
    pub fn remote_adb_server(&self) -> Result<Option<RemoteAdbServer>> {
        parse_remote_adb_server(
            self.remote_adb_host.as_deref(),
            self.remote_adb_port.as_deref(),
        )
    }

    /// Remote server from explicit CLI-flag overrides, falling back to the
    /// discovered env values only when neither flag is present. Parent
    /// wiring in `CliContext::new` can pass `cli.adb_host` / `cli.adb_port`.
    pub fn remote_adb_server_with_overrides(
        &self,
        host: Option<&str>,
        port: Option<&str>,
    ) -> Result<Option<RemoteAdbServer>> {
        if host.is_some() || port.is_some() {
            parse_remote_adb_server(host, port)
        } else {
            self.remote_adb_server()
        }
    }

    pub fn remote_adb_endpoint(&self) -> Result<Option<String>> {
        Ok(self.remote_adb_server()?.map(|server| server.endpoint()))
    }

    pub fn has_remote_adb_config(&self) -> bool {
        self.remote_adb_host.is_some() || self.remote_adb_port.is_some()
    }

    /// Apply `--adb-host` / `--adb-port` flag values over the discovered env.
    pub fn with_remote_adb_overrides(mut self, host: Option<String>, port: Option<String>) -> Self {
        if host.is_some() {
            self.remote_adb_host = host;
        }
        if port.is_some() {
            self.remote_adb_port = port;
        }
        self
    }

    pub fn require_adb(&self) -> Result<PathBuf> {
        self.adb.clone().ok_or_else(|| {
            ForgeError::new(ErrorCode::AdbNotFound, "ADB was not found")
                .with_suggestion("Install Android SDK Platform-Tools.")
                .with_suggestion("Set ANDROID_HOME or ANDROIDFORGE_ADB to the adb executable.")
                .with_suggestion("Run `androidforge doctor` to inspect tool discovery.")
        })
    }

    pub fn require_emulator(&self) -> Result<PathBuf> {
        self.emulator.clone().ok_or_else(|| {
            ForgeError::new(
                ErrorCode::EmulatorNotFound,
                "the Android Emulator executable was not found",
            )
            .with_suggestion("Install the Android SDK Emulator package.")
            .with_suggestion("Set ANDROID_HOME or ANDROIDFORGE_EMULATOR.")
            .with_suggestion("Run `androidforge doctor` to inspect tool discovery.")
        })
    }

    pub fn require_aapt2(&self) -> Result<PathBuf> {
        self.aapt2.clone().ok_or_else(|| {
            ForgeError::new(ErrorCode::ToolNotFound, "AAPT2 was not found")
                .with_suggestion("Install Android SDK Build-Tools (34.0.0 or newer).")
                .with_suggestion(
                    "Set [sdk].aapt2 in AndroidForge configuration if it is in a custom location.",
                )
                .with_suggestion("Run `androidforge doctor` to inspect tool discovery.")
        })
    }

    pub fn require_apksigner(&self) -> Result<PathBuf> {
        self.apksigner.clone().ok_or_else(|| {
            ForgeError::new(ErrorCode::ToolNotFound, "APK Signer was not found")
                .with_suggestion("Install Android SDK Build-Tools (34.0.0 or newer).")
                .with_suggestion("Set [sdk].apksigner in AndroidForge configuration if it is in a custom location.")
                .with_suggestion("Run `androidforge doctor` to inspect tool discovery.")
        })
    }

    pub fn require_java(&self) -> Result<PathBuf> {
        self.java.clone().ok_or_else(|| {
            ForgeError::new(ErrorCode::ToolNotFound, "Java was not found")
                .with_suggestion("Install a JDK (Android Studio bundles one).")
                .with_suggestion("Set [sdk].java or JAVA_HOME.")
        })
    }

    pub fn require_maestro(&self) -> Result<PathBuf> {
        self.maestro.clone().ok_or_else(|| {
            ForgeError::new(ErrorCode::MaestroNotFound, "Maestro was not found")
                .with_suggestion("Maestro is optional. Install it from https://maestro.mobile.dev if you want to run Maestro flows.")
                .with_suggestion("Set [sdk].maestro or [maestro].binary in configuration if it is in a custom location.")
                .with_suggestion("Native `androidforge ui` commands do not require Maestro.")
        })
    }

    pub fn sdk_or_error(&self) -> Result<&Path> {
        self.sdk_root.as_deref().ok_or_else(|| {
            ForgeError::new(ErrorCode::SdkNotFound, "Android SDK was not found")
                .with_suggestion("Set ANDROID_HOME or ANDROID_SDK_ROOT.")
                .with_suggestion("Run `androidforge doctor` to inspect SDK discovery.")
        })
    }

    pub fn licenses_dir(&self) -> Option<PathBuf> {
        self.sdk_root.as_ref().map(|root| root.join("licenses"))
    }

    pub fn build_tools_versions(&self) -> Vec<String> {
        let Some(root) = &self.sdk_root else {
            return Vec::new();
        };
        let dir = root.join("build-tools");
        let mut versions = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    versions.push(entry.file_name().to_string_lossy().into_owned());
                }
            }
        }
        versions.sort_by_key(|left| version_key(left));
        versions.reverse();
        versions
    }
}

fn discover_sdk_root(config: &ForgeConfig) -> Option<PathBuf> {
    let configured = config.file.sdk.root.clone();
    first_existing_dir([
        configured,
        env_path("ANDROIDFORGE_SDK_ROOT"),
        env_path("ANDROID_HOME"),
        env_path("ANDROID_SDK_ROOT"),
        env_path("LOCALAPPDATA").map(|local| local.join("Android").join("Sdk")),
        env_path("USERPROFILE").map(|home| {
            home.join("AppData")
                .join("Local")
                .join("Android")
                .join("Sdk")
        }),
        env_path("HOME").map(|home| home.join("Android").join("Sdk")),
    ])
}

fn discover_build_tools(config: &ForgeConfig, sdk_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(configured) = &config.file.sdk.build_tools {
        let path = Path::new(configured);
        if path.is_absolute() && path.is_dir() {
            return Some(path.to_path_buf());
        }
        if let Some(sdk) = sdk_root {
            let candidate = sdk.join("build-tools").join(configured);
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
    }
    let root = sdk_root?.join("build-tools");
    let mut versions = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            if entry.path().join(platform_exe("aapt2")).is_file()
                || entry.path().join(platform_exe("apksigner")).is_file()
            {
                versions.push(entry.path());
            }
        }
    }
    versions.sort_by(|left, right| {
        version_key(&left.file_name().unwrap_or_default().to_string_lossy()).cmp(&version_key(
            &right.file_name().unwrap_or_default().to_string_lossy(),
        ))
    });
    versions.pop()
}

fn first_existing<const N: usize>(candidates: [Option<PathBuf>; N]) -> Option<PathBuf> {
    candidates.into_iter().flatten().find(|path| path.is_file())
}

fn first_existing_dir<const N: usize>(candidates: [Option<PathBuf>; N]) -> Option<PathBuf> {
    candidates.into_iter().flatten().find(|path| path.is_dir())
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

fn platform_exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn derive_sdk_root_from_adb(adb: &Path) -> Option<PathBuf> {
    // <sdk>/platform-tools/adb.exe
    adb.parent()?.parent().map(Path::to_path_buf)
}

fn find_sdk_java(sdk_root: &Path) -> Option<PathBuf> {
    let jdk = sdk_root.join("jdk");
    let direct = jdk.join("bin").join(platform_exe("java"));
    if direct.is_file() {
        return Some(direct);
    }
    let entries = std::fs::read_dir(&jdk).ok()?;
    let mut candidates = entries
        .flatten()
        .map(|entry| entry.path().join("bin").join(platform_exe("java")))
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    candidates.sort();
    candidates.pop()
}

fn version_key(value: &str) -> Vec<u64> {
    value
        .split(['.', '-'])
        .map(|part| part.parse::<u64>().unwrap_or(0))
        .collect()
}

pub fn which(program: &str) -> Option<PathBuf> {
    let path = Path::new(program);
    if path.is_absolute() || program.contains('\\') || program.contains('/') {
        return path.is_file().then(|| path.to_path_buf());
    }
    let path_var = env::var_os("PATH")?;
    let extensions: Vec<String> = if cfg!(windows) {
        let pathext = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
        let mut extensions = Vec::new();
        if Path::new(program).extension().is_some() {
            extensions.push(String::new());
        }
        for extension in pathext.split(';') {
            if !extension.is_empty() {
                extensions.push(extension.to_ascii_lowercase());
                extensions.push(extension.to_ascii_uppercase());
            }
        }
        extensions
    } else {
        vec![String::new()]
    };
    for directory in env::split_paths(&path_var) {
        for extension in &extensions {
            let candidate = directory.join(format!("{program}{extension}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_sort_is_numeric() {
        assert!(version_key("36.0.0") > version_key("9.0.0"));
        assert!(version_key("34.0.0") < version_key("35.0.0"));
    }

    #[test]
    fn derives_sdk_root_from_platform_tools() {
        let root = derive_sdk_root_from_adb(Path::new("C:/Sdk/platform-tools/adb.exe")).unwrap();
        assert_eq!(root, PathBuf::from("C:/Sdk"));
    }

    #[test]
    fn remote_adb_hosts_accept_loopback_and_lan_only() {
        for host in [
            "127.0.0.1",
            "127.0.0.53",
            "localhost",
            "LOCALHOST",
            "::1",
            "[::1]",
            "192.168.1.20",
            "10.0.0.5",
            "172.16.0.9",
            "172.31.255.254",
            "169.254.1.1",
            "runner.local",
            "build-box",
        ] {
            assert!(validate_remote_adb_host(host).is_ok(), "{host} accepted");
        }
        for host in [
            "",
            "*",
            "0.0.0.0",
            "::",
            "[::]",
            "8.8.8.8",
            "1.2.3.4",
            "203.0.113.10",
            "999.1.1.1",
            "bad host",
            "a/b",
            "host;rm",
            "-leading-hyphen",
            "user@host",
            "example.com",
            "runner.corp.example.com",
            "2001:4860:4860::8888",
            "ff02::1",
        ] {
            let error =
                validate_remote_adb_host(host).expect_err(&format!("{host:?} must be rejected"));
            assert_eq!(error.code(), ErrorCode::WirelessEndpointInvalid, "{host}");
        }
    }

    #[test]
    fn remote_adb_server_and_port_parsing() {
        assert_eq!(parse_remote_adb_port("5037").unwrap(), 5037);
        assert_eq!(parse_remote_adb_port("1").unwrap(), 1);
        assert_eq!(parse_remote_adb_port("65535").unwrap(), 65535);
        for port in ["", "0", "65536", "70000", "abc", "-1", "+5037", "50 37"] {
            assert_eq!(
                parse_remote_adb_port(port).expect_err("bad port").code(),
                ErrorCode::WirelessEndpointInvalid,
                "{port}"
            );
        }
        let server = RemoteAdbServer::parse("192.168.1.20:5037").unwrap();
        assert_eq!(server.endpoint(), "192.168.1.20:5037");
        assert_eq!(server.adb_server_socket(), "tcp:192.168.1.20:5037");
        assert!(!server.is_loopback());
        let v6 = RemoteAdbServer::parse("[::1]:5038").unwrap();
        assert_eq!(v6.host(), "::1");
        assert_eq!(v6.endpoint(), "[::1]:5038");
        assert_eq!(v6.adb_server_socket(), "tcp:[::1]:5038");
        assert!(v6.is_loopback());
        assert_eq!(
            RemoteAdbServer::parse("localhost").unwrap().endpoint(),
            "localhost:5037"
        );
        for endpoint in [
            "0.0.0.0:5037",
            "*:5037",
            "8.8.8.8:5037",
            "127.0.0.1:0",
            "::1:5037",
        ] {
            assert_eq!(
                RemoteAdbServer::parse(endpoint)
                    .expect_err("bad endpoint")
                    .code(),
                ErrorCode::WirelessEndpointInvalid,
                "{endpoint}"
            );
        }
    }

    #[test]
    fn remote_adb_env_pair_parsing_fails_closed() {
        assert_eq!(parse_remote_adb_server(None, None).unwrap(), None);
        assert_eq!(
            parse_remote_adb_server(Some("127.0.0.1"), None)
                .unwrap()
                .unwrap()
                .endpoint(),
            "127.0.0.1:5037"
        );
        assert_eq!(
            parse_remote_adb_server(Some("192.168.1.20:5038"), None)
                .unwrap()
                .unwrap()
                .port,
            5038
        );
        assert_eq!(
            parse_remote_adb_server(Some("192.168.1.20"), Some("5039"))
                .unwrap()
                .unwrap()
                .port,
            5039
        );
        for (host, port) in [
            (None, Some("5037")),
            (Some(""), None),
            (Some("0.0.0.0"), None),
            (Some("127.0.0.1"), Some("0")),
            (Some("127.0.0.1:5037"), Some("5037")),
        ] {
            assert_eq!(
                parse_remote_adb_server(host, port)
                    .expect_err("must fail")
                    .code(),
                ErrorCode::WirelessEndpointInvalid
            );
        }
        let mut toolchain = Toolchain::default();
        assert!(!toolchain.has_remote_adb_config());
        assert_eq!(toolchain.remote_adb_server().unwrap(), None);
        toolchain.remote_adb_host = Some("192.168.1.20".to_string());
        toolchain.remote_adb_port = Some("5037".to_string());
        assert!(toolchain.has_remote_adb_config());
        assert_eq!(
            toolchain.remote_adb_endpoint().unwrap().as_deref(),
            Some("192.168.1.20:5037")
        );
        assert_eq!(
            toolchain
                .remote_adb_server_with_overrides(Some("127.0.0.1"), None)
                .unwrap()
                .unwrap()
                .endpoint(),
            "127.0.0.1:5037"
        );
    }
}
