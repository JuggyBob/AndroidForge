use androidforge_app::{AppOps, Permissions};
use androidforge_core::error::{ErrorCode, ForgeError, Result};
use androidforge_core::output::CommandSuccess;
use androidforge_core::session::Session;
use androidforge_diagnostics::{
    Alarms, DeviceStateManager, Jobs, NotificationSelector, Notifications,
};
use chrono::DateTime;

use crate::cli::{
    AlarmsCommand, AppOpsCommand, BatteryCommand, DeviceJobWaitArgs, DozeCommand, JobsCommand,
    NetworkCommand, NetworkMockCommand, NetworkProfileCommand, NetworkProxyCommand,
    NetworkReverseCommand, NotificationWaitArgs, NotificationsCommand, PermissionsCommand,
    StandbyCommand, TimeCommand, TimeSetArgs,
};
use crate::commands::common::success;
use crate::commands::devices::{
    DeviceScenario, NetworkScenario, ScenarioConsent, ScenarioOutcome, ScenarioRequest,
    ensure_scenario_consent, plan_scenario, scenario_dry_run,
};
use crate::commands::mock;
use crate::context::{CliContext, Risk};

async fn target(ctx: &CliContext) -> Result<(Option<Session>, androidforge_core::model::Device)> {
    let session = ctx.load_session(true)?;
    let device = ctx.resolve_device(session.as_ref()).await?;
    Ok((session, device))
}

/// Dry-run previews never require a physical-device capability flag and never
/// dispatch a shell command. Call this before the risk gate in mutating paths.
fn dry_run(
    ctx: &CliContext,
    command: &str,
    operation: &str,
    session: Option<&Session>,
    device: &androidforge_core::model::Device,
) -> Result<CommandSuccess> {
    debug_assert!(ctx.dry_run, "dry-run helper called outside a dry run");
    Ok(success(
        command,
        serde_json::json!({
            "dry_run": true,
            "operation": operation,
            "serial": device.serial,
        }),
        format!(
            "Dry run: {operation} on {} was not dispatched.\n",
            device.serial
        ),
    )
    .with_optional_session(session.map(|session| session.id.clone()))
    .with_device(device.serial.clone()))
}

pub async fn notifications(
    ctx: &CliContext,
    command: &NotificationsCommand,
) -> Result<CommandSuccess> {
    let (session, device) = target(ctx).await?;
    let notifications = Notifications::new(ctx.adb()?);
    match command {
        NotificationsCommand::List { package } => {
            let list = notifications
                .list(&device.serial, package.as_deref())
                .await?;
            let redactor = ctx.redactor();
            let human = if list.notifications.is_empty() {
                "No notifications parsed.\n".to_string()
            } else {
                list.notifications
                    .iter()
                    .map(|notification| {
                        let title = notification.title.as_ref().map(|v| redactor.redact(v));
                        let text = notification.text.as_ref().map(|v| redactor.redact(v));
                        format!(
                            "{} id={:?} tag={:?} channel={:?} title={:?} text={:?}\n",
                            notification.package.as_deref().unwrap_or("-"),
                            notification.id,
                            notification.tag,
                            notification.channel,
                            title,
                            text
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("")
            };
            let mut value = serde_json::to_value(&list)?;
            crate::commands::diagnostics::redact_json_strings(&mut value, &redactor);
            Ok(success("notifications.list", value, human)
                .with_optional_session(session.map(|session| session.id.clone()))
                .with_device(device.serial.clone()))
        }
        NotificationsCommand::Wait(args) | NotificationsCommand::Assert(args) => {
            wait_notifications(
                ctx,
                &notifications,
                &device,
                args,
                matches!(command, NotificationsCommand::Assert(_)),
            )
            .await
        }
        NotificationsCommand::Channels { package } => {
            let channels = notifications
                .channels(&device.serial, package.as_deref())
                .await?;
            let mut value = serde_json::to_value(&channels)?;
            crate::commands::diagnostics::redact_json_strings(&mut value, &ctx.redactor());
            Ok(success(
                "notifications.channels",
                value,
                ctx.redactor()
                    .redact(&serde_json::to_string_pretty(&channels).unwrap_or_default())
                    + "\n",
            )
            .with_optional_session(session.map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
        NotificationsCommand::Tap(args) => {
            if ctx.dry_run {
                return dry_run(
                    ctx,
                    "notifications.tap",
                    "tapping a notification",
                    session.as_ref(),
                    &device,
                );
            }
            ctx.ensure_risk_allowed(&device, Risk::Input, "tapping a notification")?;
            let selector = args.clone().into_selector();
            let ui = ctx.ui_manager()?;
            let result = notifications.tap(&device.serial, &selector, &ui).await?;
            Ok(success(
                "notifications.tap",
                serde_json::to_value(&result)?,
                format!(
                    "Tapped notification from {}\n",
                    result.package.as_deref().unwrap_or("-")
                ),
            )
            .with_optional_session(session.map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
        NotificationsCommand::Clear(args) => {
            if ctx.dry_run {
                return dry_run(
                    ctx,
                    "notifications.clear",
                    "clearing notifications",
                    session.as_ref(),
                    &device,
                );
            }
            ctx.ensure_risk_allowed(&device, Risk::Data, "clearing notifications")?;
            let selector = args.clone().into_selector();
            let cleared = notifications.clear(&device.serial, &selector).await?;
            Ok(success(
                "notifications.clear",
                serde_json::json!({"cleared": cleared}),
                format!("Cleared {} notification(s)\n", cleared.len()),
            )
            .with_optional_session(session.map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
    }
}

async fn wait_notifications(
    ctx: &CliContext,
    notifications: &Notifications,
    device: &androidforge_core::model::Device,
    args: &NotificationWaitArgs,
    assertion: bool,
) -> Result<CommandSuccess> {
    let selector: NotificationSelector = args.selector.clone().into_selector();
    let timeout = ctx.parse_timeout(
        args.timeout.as_deref(),
        ctx.config.file.ui.default_timeout_secs,
    )?;
    let result = notifications
        .wait(&device.serial, &selector, timeout, args.not_exists)
        .await?;
    let redactor = ctx.redactor();
    let human = if args.not_exists {
        format!("Confirmed absence after {} attempt(s).\n", result.attempts)
    } else {
        format!(
            "Observed notification after {} attempt(s): {:?}\n",
            result.attempts,
            result.notification.as_ref().map(|notification| {
                notification
                    .title
                    .clone()
                    .or(notification.text.clone())
                    .map(|text| redactor.redact(&text))
            })
        )
    };
    let mut value = serde_json::to_value(&result)?;
    crate::commands::diagnostics::redact_json_strings(&mut value, &redactor);
    Ok(success(
        if assertion {
            "notifications.assert"
        } else {
            "notifications.wait"
        },
        value,
        human,
    )
    .with_device(device.serial.clone()))
}

pub async fn jobs(ctx: &CliContext, command: &JobsCommand) -> Result<CommandSuccess> {
    let (session, device) = target(ctx).await?;
    let jobs = Jobs::new(ctx.adb()?);
    match command {
        JobsCommand::List { package } => {
            let list = jobs.list(&device.serial, package.as_deref()).await?;
            let human = list
                .jobs
                .iter()
                .map(|job| {
                    format!(
                        "{} job={} service={} ready={:?} running={:?}\n",
                        job.package,
                        job.job_id.as_deref().unwrap_or("-"),
                        job.service.as_deref().unwrap_or("-"),
                        job.ready,
                        job.running
                    )
                })
                .collect::<Vec<_>>()
                .join("");
            Ok(success(
                "jobs.list",
                serde_json::to_value(&list)?,
                if human.is_empty() {
                    "No jobs parsed.\n".to_string()
                } else {
                    human
                },
            )
            .with_optional_session(session.map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
        JobsCommand::Run { package, job_id } => {
            if ctx.dry_run {
                return dry_run(
                    ctx,
                    "jobs.run",
                    "triggering a JobScheduler job",
                    session.as_ref(),
                    &device,
                );
            }
            ctx.ensure_risk_allowed(&device, Risk::AppControl, "triggering a JobScheduler job")?;
            let result = jobs.run(&device.serial, package, job_id).await?;
            Ok(success(
                "jobs.run",
                serde_json::to_value(&result)?,
                format!(
                    "JobScheduler command accepted for {} job {}; confirmed={}\n",
                    result.package, result.job_id, result.confirmed
                ),
            )
            .with_optional_session(session.map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
        JobsCommand::Cancel { package, job_id } => {
            if ctx.dry_run {
                return dry_run(
                    ctx,
                    "jobs.cancel",
                    "cancelling a JobScheduler job",
                    session.as_ref(),
                    &device,
                );
            }
            ctx.ensure_risk_allowed(&device, Risk::AppControl, "cancelling a JobScheduler job")?;
            let result = jobs.cancel(&device.serial, package, job_id).await?;
            Ok(success(
                "jobs.cancel",
                serde_json::to_value(&result)?,
                format!(
                    "Cancel requested for {} job {}\n",
                    result.package, result.job_id
                ),
            )
            .with_optional_session(session.map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
        JobsCommand::Wait(args) => wait_jobs(ctx, &jobs, &device, args, false).await,
        JobsCommand::Assert(args) => wait_jobs(ctx, &jobs, &device, args, true).await,
    }
}

async fn wait_jobs(
    ctx: &CliContext,
    jobs: &Jobs,
    device: &androidforge_core::model::Device,
    args: &DeviceJobWaitArgs,
    assertion: bool,
) -> Result<CommandSuccess> {
    let selector = androidforge_diagnostics::JobSelector {
        package: args.package.clone(),
        job_id: args.job_id.clone(),
        state: args.state.clone(),
    };
    let timeout = ctx.parse_timeout(
        args.timeout.as_deref(),
        ctx.config.file.ui.default_timeout_secs,
    )?;
    let result = jobs.wait(&device.serial, &selector, timeout).await?;
    Ok(success(
        if assertion {
            "jobs.assert"
        } else {
            "jobs.wait"
        },
        serde_json::to_value(&result)?,
        format!(
            "Observed JobScheduler job after {} attempt(s): {:?}\n",
            result.attempts,
            result.job.as_ref().map(|job| job.job_id.clone())
        ),
    )
    .with_device(device.serial.clone()))
}

pub async fn alarms(ctx: &CliContext, command: &AlarmsCommand) -> Result<CommandSuccess> {
    let (session, device) = target(ctx).await?;
    let alarms = Alarms::new(ctx.adb()?);
    match command {
        AlarmsCommand::Next { package } | AlarmsCommand::List { package } => {
            let result = alarms.list(&device.serial, package.as_deref()).await?;
            let human = if result.alarms.is_empty() {
                "No alarms parsed.\n".to_string()
            } else {
                result
                    .alarms
                    .iter()
                    .map(|alarm| {
                        format!(
                            "{} {:?} when={:?} tag={:?}\n",
                            alarm.package.as_deref().unwrap_or("-"),
                            alarm.alarm_type,
                            alarm.when_iso,
                            alarm.tag
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("")
            };
            let command_name = if matches!(command, AlarmsCommand::Next { .. }) {
                "alarms.next"
            } else {
                "alarms.list"
            };
            Ok(success(command_name, serde_json::to_value(&result)?, human)
                .with_optional_session(session.map(|session| session.id.clone()))
                .with_device(device.serial.clone()))
        }
        AlarmsCommand::Wait { package, timeout } => {
            let timeout =
                ctx.parse_timeout(timeout.as_deref(), ctx.config.file.ui.default_timeout_secs)?;
            let result = alarms
                .wait(&device.serial, package.as_deref(), timeout)
                .await?;
            Ok(success(
                "alarms.wait",
                serde_json::to_value(&result)?,
                format!("Observed {} alarm(s).\n", result.alarms.len()),
            )
            .with_optional_session(session.map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
    }
}

pub async fn permissions(ctx: &CliContext, command: &PermissionsCommand) -> Result<CommandSuccess> {
    let (session, device) = target(ctx).await?;
    let permissions = Permissions::new(ctx.adb()?);
    let (package, permission, action) = match command {
        PermissionsCommand::Check {
            package,
            permission,
        } => (
            ctx.package_or_config(package.as_deref())?,
            permission.clone(),
            "check",
        ),
        PermissionsCommand::Grant {
            package,
            permission,
        } => (
            ctx.package_or_config(package.as_deref())?,
            permission.clone(),
            "grant",
        ),
        PermissionsCommand::Revoke {
            package,
            permission,
        } => (
            ctx.package_or_config(package.as_deref())?,
            permission.clone(),
            "revoke",
        ),
    };
    let state = match action {
        "check" => {
            permissions
                .check(&device.serial, &package, &permission)
                .await?
        }
        "grant" => {
            if ctx.dry_run {
                return dry_run(
                    ctx,
                    "permissions.grant",
                    "granting a permission",
                    session.as_ref(),
                    &device,
                );
            }
            ctx.ensure_risk_allowed(&device, Risk::Data, "granting a permission")?;
            permissions
                .grant(&device.serial, &package, &permission)
                .await?
        }
        _ => {
            if ctx.dry_run {
                return dry_run(
                    ctx,
                    "permissions.revoke",
                    "revoking a permission",
                    session.as_ref(),
                    &device,
                );
            }
            ctx.ensure_risk_allowed(&device, Risk::Data, "revoking a permission")?;
            permissions
                .revoke(&device.serial, &package, &permission)
                .await?
        }
    };
    let command_name = match action {
        "check" => "permissions.check",
        "grant" => "permissions.grant",
        _ => "permissions.revoke",
    };
    Ok(success(
        command_name,
        serde_json::json!({"action": action, "state": state}),
        format!(
            "{} {}: granted={:?} source={}\n",
            action, permission, state.granted, state.source
        ),
    )
    .with_optional_session(session.map(|session| session.id.clone()))
    .with_device(device.serial.clone()))
}

pub async fn appops(ctx: &CliContext, command: &AppOpsCommand) -> Result<CommandSuccess> {
    let (session, device) = target(ctx).await?;
    let appops = AppOps::new(ctx.adb()?);
    match command {
        AppOpsCommand::Get { package, operation } => {
            let package = ctx.package_or_config(package.as_deref())?;
            let state = appops.get(&device.serial, &package, operation).await?;
            Ok(success(
                "appops.get",
                serde_json::to_value(&state)?,
                format!("{} {}={:?}\n", package, operation, state.mode),
            )
            .with_optional_session(session.map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
        AppOpsCommand::Set {
            package,
            operation,
            mode,
        } => {
            let package = ctx.package_or_config(package.as_deref())?;
            if ctx.dry_run {
                return Ok(success(
                    "appops.set",
                    serde_json::json!({"dry_run": true, "package": package, "operation": operation, "mode": mode}),
                    format!("Would set {operation}={mode} for {package}\n"),
                )
                .with_device(device.serial.clone()));
            }
            ctx.ensure_risk_allowed(&device, Risk::Data, "changing an AppOps mode")?;
            let state = appops
                .set(&device.serial, &package, operation, mode)
                .await?;
            Ok(success(
                "appops.set",
                serde_json::to_value(&state)?,
                format!("{} {}={:?}\n", package, operation, state.mode),
            )
            .with_optional_session(session.map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
        AppOpsCommand::Reset { package, operation } => {
            let package = ctx.package_or_config(package.as_deref())?;
            if ctx.dry_run {
                return dry_run(
                    ctx,
                    "appops.reset",
                    "resetting AppOps",
                    session.as_ref(),
                    &device,
                );
            }
            ctx.ensure_risk_allowed(&device, Risk::Data, "resetting AppOps")?;
            let state = appops
                .reset(&device.serial, &package, operation.as_deref())
                .await?;
            Ok(success(
                "appops.reset",
                serde_json::to_value(&state)?,
                format!("Reset AppOps for {package}\n"),
            )
            .with_optional_session(session.map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
    }
}

pub async fn doze(ctx: &CliContext, command: &DozeCommand) -> Result<CommandSuccess> {
    let (session, device) = target(ctx).await?;
    let manager = DeviceStateManager::new(ctx.adb()?);
    let state = match command {
        DozeCommand::Status => manager.doze(&device.serial).await?,
        DozeCommand::Force => {
            if ctx.dry_run {
                return Ok(success(
                    "doze.force",
                    serde_json::json!({"dry_run": true, "serial": device.serial}),
                    "Would force the device into Doze.\n".to_string(),
                )
                .with_optional_session(session.map(|session| session.id.clone()))
                .with_device(device.serial.clone()));
            }
            ctx.ensure_risk_allowed(&device, Risk::Data, "forcing Doze")?;
            manager.force_doze(&device.serial, ctx.yes).await?
        }
        DozeCommand::Unforce => {
            if ctx.dry_run {
                return dry_run(
                    ctx,
                    "doze.unforce",
                    "leaving Doze",
                    session.as_ref(),
                    &device,
                );
            }
            ctx.ensure_risk_allowed(&device, Risk::Data, "leaving Doze")?;
            manager.unforce_doze(&device.serial).await?
        }
    };
    let command_name = match command {
        DozeCommand::Status => "doze.status",
        DozeCommand::Force => "doze.force",
        DozeCommand::Unforce => "doze.unforce",
    };
    Ok(success(
        command_name,
        serde_json::to_value(&state)?,
        format!(
            "Doze state={:?} light={:?} charging={:?}\n",
            state.state, state.light_state, state.charging
        ),
    )
    .with_optional_session(session.map(|session| session.id.clone()))
    .with_device(device.serial.clone()))
}

pub async fn standby(ctx: &CliContext, command: &StandbyCommand) -> Result<CommandSuccess> {
    let (session, device) = target(ctx).await?;
    let manager = DeviceStateManager::new(ctx.adb()?);
    match command {
        StandbyCommand::Get { package } => {
            let package = ctx.package_or_config(package.as_deref())?;
            let state = manager.standby(&device.serial, &package).await?;
            Ok(success(
                "standby.get",
                serde_json::to_value(&state)?,
                format!("{} bucket={:?}\n", package, state.bucket),
            )
            .with_optional_session(session.map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
        StandbyCommand::Set { package, bucket } => {
            let package = ctx.package_or_config(package.as_deref())?;
            if ctx.dry_run {
                return dry_run(
                    ctx,
                    "standby.set",
                    "changing a standby bucket",
                    session.as_ref(),
                    &device,
                );
            }
            ctx.ensure_risk_allowed(&device, Risk::Data, "changing a standby bucket")?;
            let state = manager
                .set_standby(&device.serial, &package, bucket)
                .await?;
            Ok(success(
                "standby.set",
                serde_json::to_value(&state)?,
                format!("{} bucket={:?}\n", package, state.bucket),
            )
            .with_optional_session(session.map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
    }
}

pub async fn battery(ctx: &CliContext, command: &BatteryCommand) -> Result<CommandSuccess> {
    let (session, device) = target(ctx).await?;
    let manager = DeviceStateManager::new(ctx.adb()?);
    let state = match command {
        BatteryCommand::Status => manager.battery(&device.serial).await?,
        BatteryCommand::Unplug => {
            if ctx.dry_run {
                return dry_run(
                    ctx,
                    "battery.unplug",
                    "changing battery state",
                    session.as_ref(),
                    &device,
                );
            }
            ctx.ensure_risk_allowed(&device, Risk::Data, "changing battery state")?;
            manager.battery_unplug(&device.serial).await?
        }
        BatteryCommand::Reset => {
            if ctx.dry_run {
                return dry_run(
                    ctx,
                    "battery.reset",
                    "resetting battery state",
                    session.as_ref(),
                    &device,
                );
            }
            ctx.ensure_risk_allowed(&device, Risk::Data, "resetting battery state")?;
            manager.battery_reset(&device.serial).await?
        }
    };
    let command_name = match command {
        BatteryCommand::Status => "battery.status",
        BatteryCommand::Unplug => "battery.unplug",
        BatteryCommand::Reset => "battery.reset",
    };
    Ok(success(
        command_name,
        serde_json::to_value(&state)?,
        format!(
            "level={:?} status={:?} ac={:?} usb={:?}\n",
            state.level, state.status, state.ac_powered, state.usb_powered
        ),
    )
    .with_optional_session(session.map(|session| session.id.clone()))
    .with_device(device.serial.clone()))
}

pub async fn network(ctx: &CliContext, command: &NetworkCommand) -> Result<CommandSuccess> {
    // The profile catalog is static. Listing it must not require a connected
    // device, otherwise MCP clients and offline hosts get E_DEVICE_AMBIGUOUS.
    if let NetworkCommand::Profile {
        command: NetworkProfileCommand::List,
    } = command
    {
        return network_profile_list();
    }
    if let NetworkCommand::Mock { command } = command {
        // `network mock scenarios` is a read-only catalog: no session, device
        // or host network change, so it bypasses the device gate below.
        // A named scenario is host-only; reject `--reverse` before resolving a
        // device so an invalid combination never touches ADB.
        if let NetworkMockCommand::Serve(args) = command
            && args.scenario.is_some()
            && args.reverse
        {
            return Err(androidforge_core::error::ForgeError::invalid_argument(
                "network mock scenarios are host-only; --reverse is not supported",
            )
            .with_suggestion("Use raw `network mock serve` if you need an adb reverse mapping."));
        }
        // `--reverse` mutates the device through `adb reverse`; the mock
        // server itself stays local. Gate the device half at this choke point.
        if let NetworkMockCommand::Serve(args) = command
            && args.reverse
            && !ctx.dry_run
        {
            let session = ctx.load_session(true)?;
            let device = ctx.resolve_device(session.as_ref()).await?;
            ctx.ensure_risk_allowed(
                &device,
                Risk::Network,
                "mapping a mock server port onto a device",
            )?;
        }
        return mock::network_mock(ctx, command).await;
    }
    let (mut session, device) = target(ctx).await?;
    let manager = DeviceStateManager::new(ctx.adb()?);
    match command {
        NetworkCommand::Proxy { command } => {
            return network_proxy(ctx, &device, &manager, command).await;
        }
        NetworkCommand::Profile { command } => {
            return network_profile(ctx, &mut session, &device, &manager, command).await;
        }
        NetworkCommand::Restore => {
            return network_restore(ctx, &mut session, &device, &manager).await;
        }
        NetworkCommand::Reverse { command } => {
            return network_reverse(ctx, &mut session, &device, command).await;
        }
        _ => {}
    }
    let state = match command {
        NetworkCommand::Status => manager.network(&device.serial).await?,
        NetworkCommand::Airplane { enable, disable } => {
            let enabled = bool_switch(*enable, *disable, "airplane")?;
            if ctx.dry_run {
                return dry_run(
                    ctx,
                    "network.airplane",
                    "changing airplane mode",
                    session.as_ref(),
                    &device,
                );
            }
            ctx.ensure_risk_allowed(&device, Risk::Network, "changing airplane mode")?;
            manager
                .set_airplane(&device.serial, enabled, ctx.yes)
                .await?
        }
        NetworkCommand::Wifi { enable, disable } => {
            let enabled = bool_switch(*enable, *disable, "wifi")?;
            if ctx.dry_run {
                return dry_run(
                    ctx,
                    "network.wifi",
                    "changing Wi-Fi state",
                    session.as_ref(),
                    &device,
                );
            }
            ctx.ensure_risk_allowed(&device, Risk::Network, "changing Wi-Fi state")?;
            manager.set_wifi(&device.serial, enabled).await?
        }
        NetworkCommand::Data { enable, disable } => {
            let enabled = bool_switch(*enable, *disable, "data")?;
            if ctx.dry_run {
                return dry_run(
                    ctx,
                    "network.data",
                    "changing mobile data",
                    session.as_ref(),
                    &device,
                );
            }
            ctx.ensure_risk_allowed(&device, Risk::Network, "changing mobile data")?;
            manager.set_mobile_data(&device.serial, enabled).await?
        }
        _ => unreachable!("new network commands return early"),
    };
    let command_name = match command {
        NetworkCommand::Status => "network.status",
        NetworkCommand::Airplane { .. } => "network.airplane",
        NetworkCommand::Wifi { .. } => "network.wifi",
        NetworkCommand::Data { .. } => "network.data",
        _ => "network",
    };
    Ok(success(
        command_name,
        serde_json::to_value(&state)?,
        format!(
            "airplane={:?} wifi={:?} mobile_data={:?} active={:?}\n",
            state.airplane_mode,
            state.wifi_enabled,
            state.mobile_data_enabled,
            state.active_network
        ),
    )
    .with_optional_session(session.map(|session| session.id.clone()))
    .with_device(device.serial.clone()))
}

async fn network_reverse(
    ctx: &CliContext,
    session: &mut Option<Session>,
    device: &androidforge_core::model::Device,
    command: &NetworkReverseCommand,
) -> Result<CommandSuccess> {
    let adb = ctx.adb()?;
    match command {
        NetworkReverseCommand::List => {
            let output = adb.reverse_list(&device.serial).await?;
            let mut mappings = Vec::new();
            for line in output.stdout_text().lines() {
                let parts = line.split_whitespace().collect::<Vec<_>>();
                if parts.len() >= 3 {
                    mappings.push(serde_json::json!({
                        "transport": parts[0],
                        "remote": parts[1],
                        "local": parts[2],
                    }));
                }
            }
            let human = if mappings.is_empty() {
                "No reverse mappings.\n".to_string()
            } else {
                mappings
                    .iter()
                    .map(|mapping| {
                        format!(
                            "transport={} {} -> {}\n",
                            mapping["transport"].as_str().unwrap_or("-"),
                            mapping["remote"].as_str().unwrap_or("-"),
                            mapping["local"].as_str().unwrap_or("-")
                        )
                    })
                    .collect()
            };
            Ok(success(
                "network.reverse.list",
                serde_json::json!({"mappings": mappings}),
                human,
            )
            .with_optional_session(session.as_ref().map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
        NetworkReverseCommand::Add(args) => {
            let remote = normalize_reverse_spec(&args.remote)?;
            let local = match &args.local {
                Some(local) => normalize_reverse_spec(local)?,
                None => remote.clone(),
            };
            if ctx.dry_run {
                return Ok(success(
                    "network.reverse.add",
                    serde_json::json!({
                        "dry_run": true,
                        "serial": device.serial,
                        "remote": remote,
                        "local": local,
                    }),
                    format!(
                        "Would map device {remote} to host {local} on {}.\n",
                        device.serial
                    ),
                )
                .with_optional_session(session.as_ref().map(|session| session.id.clone()))
                .with_device(device.serial.clone()));
            }
            ctx.ensure_risk_allowed(device, Risk::Network, "adding an ADB reverse mapping")?;
            adb.reverse_add(&device.serial, &remote, &local).await?;
            if let Some(session) = session.as_mut() {
                session
                    .device_settings
                    .insert(format!("network:reverse:{remote}"), Some(local.clone()));
                session.touch(&ctx.paths)?;
            }
            Ok(success(
                "network.reverse.add",
                serde_json::json!({"remote": remote, "local": local}),
                format!(
                    "Mapped device {remote} to host {local} on {}.\n",
                    device.serial
                ),
            )
            .with_optional_session(session.as_ref().map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
        NetworkReverseCommand::Remove { remote } => {
            let remote = normalize_reverse_spec(remote)?;
            if ctx.dry_run {
                return Ok(success(
                    "network.reverse.remove",
                    serde_json::json!({"dry_run": true, "remote": remote}),
                    format!("Would remove reverse mapping {remote}.\n"),
                )
                .with_optional_session(session.as_ref().map(|session| session.id.clone()))
                .with_device(device.serial.clone()));
            }
            ctx.ensure_risk_allowed(device, Risk::Network, "removing an ADB reverse mapping")?;
            adb.reverse_remove(&device.serial, &remote).await?;
            if let Some(session) = session.as_mut() {
                session
                    .device_settings
                    .remove(&format!("network:reverse:{remote}"));
                session.touch(&ctx.paths)?;
            }
            Ok(success(
                "network.reverse.remove",
                serde_json::json!({"remote": remote}),
                format!("Removed reverse mapping {remote}.\n"),
            )
            .with_optional_session(session.as_ref().map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
        NetworkReverseCommand::Clear => {
            if ctx.dry_run {
                return Ok(success(
                    "network.reverse.clear",
                    serde_json::json!({"dry_run": true}),
                    "Would remove all reverse mappings.\n".to_string(),
                )
                .with_optional_session(session.as_ref().map(|session| session.id.clone()))
                .with_device(device.serial.clone()));
            }
            ctx.ensure_risk_allowed(device, Risk::Network, "clearing ADB reverse mappings")?;
            adb.reverse_remove_all(&device.serial).await?;
            if let Some(session) = session.as_mut() {
                let keys = session
                    .device_settings
                    .keys()
                    .filter(|key| key.starts_with("network:reverse:"))
                    .cloned()
                    .collect::<Vec<_>>();
                for key in keys {
                    session.device_settings.remove(&key);
                }
                session.touch(&ctx.paths)?;
            }
            Ok(success(
                "network.reverse.clear",
                serde_json::json!({"cleared": true}),
                "Removed all reverse mappings.\n".to_string(),
            )
            .with_optional_session(session.as_ref().map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
    }
}

fn normalize_reverse_spec(value: &str) -> Result<String> {
    let port = value.strip_prefix("tcp:").ok_or_else(|| {
        ForgeError::invalid_argument(format!("reverse mapping '{value}' must use tcp:PORT"))
    })?;
    let port = port.parse::<u16>().map_err(|_| {
        ForgeError::invalid_argument(format!("reverse mapping '{value}' has an invalid port"))
    })?;
    if port == 0 {
        return Err(ForgeError::invalid_argument(
            "reverse mapping port 0 is not valid",
        ));
    }
    Ok(format!("tcp:{port}"))
}

async fn network_proxy(
    ctx: &CliContext,
    device: &androidforge_core::model::Device,
    manager: &DeviceStateManager,
    command: &NetworkProxyCommand,
) -> Result<CommandSuccess> {
    match command {
        NetworkProxyCommand::Get => {
            let state = manager.proxy(&device.serial).await?;
            Ok(success(
                "network.proxy.get",
                serde_json::to_value(&state)?,
                format!("proxy={:?}\n", state.proxy),
            )
            .with_device(device.serial.clone()))
        }
        NetworkProxyCommand::Set { .. } | NetworkProxyCommand::Clear => {
            let command_name = match command {
                NetworkProxyCommand::Clear => "network.proxy.clear",
                _ => "network.proxy.set",
            };
            let proxy = match command {
                NetworkProxyCommand::Set { proxy } => Some(proxy.as_str()),
                _ => None,
            };
            if ctx.dry_run {
                return Ok(success(
                    command_name,
                    serde_json::json!({"dry_run": true, "proxy": proxy, "requires_physical_mutation": device.kind == androidforge_core::model::DeviceKind::Physical}),
                    format!("Would set device proxy to {:?}.\n", proxy),
                )
                .with_device(device.serial.clone()));
            }
            ctx.ensure_risk_allowed(device, Risk::Network, "changing the device proxy")?;
            let previous = manager.proxy(&device.serial).await?;
            if let Some(session) = ctx.load_session(true)? {
                let mut session = session;
                session.record_device_setting(&ctx.paths, "network:proxy", previous.raw.clone())?;
            }
            let state = manager.set_proxy(&device.serial, proxy).await?;
            Ok(success(
                command_name,
                serde_json::to_value(&state)?,
                format!("proxy={:?}\n", state.proxy),
            )
            .with_device(device.serial.clone()))
        }
    }
}

const NETWORK_PROFILES: &[(&str, &str)] = &[
    (
        "default",
        "airplane off, Wi-Fi on, mobile data on, proxy clear",
    ),
    ("offline", "airplane on"),
    ("wifi-only", "airplane off, Wi-Fi on, mobile data off"),
    ("data-only", "airplane off, Wi-Fi off, mobile data on"),
    ("no-proxy", "clear the global HTTP proxy"),
];

async fn network_profile(
    ctx: &CliContext,
    session: &mut Option<Session>,
    device: &androidforge_core::model::Device,
    manager: &DeviceStateManager,
    command: &NetworkProfileCommand,
) -> Result<CommandSuccess> {
    match command {
        NetworkProfileCommand::List => network_profile_list(),
        NetworkProfileCommand::Apply { name } => {
            let Some(profile) = NETWORK_PROFILES
                .iter()
                .find(|(candidate, _)| candidate == name)
            else {
                return Err(ForgeError::invalid_argument(format!(
                    "unknown network profile '{name}'"
                ))
                .with_suggestion(format!(
                    "Available profiles: {}",
                    NETWORK_PROFILES
                        .iter()
                        .map(|(name, _)| *name)
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            };
            if ctx.dry_run {
                return Ok(success(
                    "network.profile.apply",
                    serde_json::json!({"dry_run": true, "profile": profile.0, "requires_physical_mutation": device.kind == androidforge_core::model::DeviceKind::Physical}),
                    format!("Would apply network profile {}: {}\n", profile.0, profile.1),
                )
                .with_device(device.serial.clone()));
            }
            ctx.ensure_risk_allowed(device, Risk::Network, "applying a network profile")?;
            let Some(session) = session.as_mut() else {
                return Err(ForgeError::new(
                    ErrorCode::SessionNotFound,
                    "network profile apply needs a session to record the previous state",
                )
                .with_suggestion("Pass --session <ID>."));
            };
            record_network_state(ctx, session, device, manager).await?;
            let after = apply_network_profile(manager, &device.serial, name).await?;
            Ok(success(
                "network.profile.apply",
                serde_json::to_value(&after)?,
                format!("Applied network profile {name}: {}\n", profile.1),
            )
            .with_session(session.id.clone())
            .with_device(device.serial.clone()))
        }
    }
}

fn network_profile_list() -> Result<CommandSuccess> {
    Ok(success(
        "network.profile.list",
        serde_json::json!({
            "profiles": NETWORK_PROFILES.iter().map(|(name, description)| serde_json::json!({"name": name, "description": description})).collect::<Vec<_>>()
        }),
        NETWORK_PROFILES
            .iter()
            .map(|(name, description)| format!("{name}: {description}\n"))
            .collect::<String>(),
    ))
}

#[allow(dead_code)] // Public core surface for future CLI/MCP wiring.
/// Core network scenario control. Maps a canonical scenario mode onto the
/// existing profile catalog and snapshot recorder, so it shares the single
/// network settings engine with `network profile apply`. Consent and dry-run
/// are supplied explicitly by the caller.
pub async fn apply_network_scenario(
    ctx: &CliContext,
    session: &mut Session,
    device: &androidforge_core::model::Device,
    mode: NetworkScenario,
    consent: ScenarioConsent,
    dry_run: bool,
) -> Result<ScenarioOutcome> {
    let request = ScenarioRequest {
        serial: device.serial.clone(),
        scenario: DeviceScenario::Network(mode),
        consent,
        dry_run,
    };
    if dry_run {
        return Ok(scenario_dry_run(&request));
    }
    ensure_scenario_consent(device, &request.scenario, consent)?;
    let manager = DeviceStateManager::new(ctx.adb()?);
    // Same recorder used by `network profile apply`: the previous state is
    // captured before the profile changes it.
    record_network_state(ctx, session, device, &manager).await?;
    apply_network_profile(&manager, &device.serial, mode.profile()).await?;
    session.add_note(
        &ctx.paths,
        format!(
            "network scenario {} applied on {}",
            mode.as_str(),
            device.serial
        ),
    )?;
    Ok(ScenarioOutcome {
        plan: plan_scenario(&request),
        applied: true,
        warnings: Vec::new(),
    })
}

async fn apply_network_profile(
    manager: &DeviceStateManager,
    serial: &str,
    name: &str,
) -> Result<androidforge_diagnostics::NetworkState> {
    match name {
        "default" => {
            manager.set_airplane(serial, false, true).await?;
            manager.set_wifi(serial, true).await?;
            manager.set_mobile_data(serial, true).await?;
            manager.set_proxy(serial, None).await?;
        }
        "offline" => {
            manager.set_airplane(serial, true, true).await?;
            manager.set_proxy(serial, None).await?;
        }
        "wifi-only" => {
            manager.set_airplane(serial, false, true).await?;
            manager.set_wifi(serial, true).await?;
            manager.set_mobile_data(serial, false).await?;
        }
        "data-only" => {
            manager.set_airplane(serial, false, true).await?;
            manager.set_wifi(serial, false).await?;
            manager.set_mobile_data(serial, true).await?;
        }
        "no-proxy" => {
            manager.set_proxy(serial, None).await?;
        }
        other => {
            return Err(ForgeError::invalid_argument(format!(
                "unknown network profile '{other}'"
            )));
        }
    }
    manager.network(serial).await
}

async fn record_network_state(
    ctx: &CliContext,
    session: &mut Session,
    device: &androidforge_core::model::Device,
    manager: &DeviceStateManager,
) -> Result<()> {
    let network = manager.network(&device.serial).await?;
    let proxy = manager.proxy(&device.serial).await?;
    for (key, value) in [
        ("network:airplane", network.airplane_mode),
        ("network:wifi", network.wifi_enabled),
        ("network:data", network.mobile_data_enabled),
    ] {
        if let Some(value) = value {
            session.record_device_setting(
                &ctx.paths,
                key,
                Some(if value { "1" } else { "0" }.to_string()),
            )?;
        }
    }
    session.record_device_setting(&ctx.paths, "network:proxy", proxy.raw)?;
    Ok(())
}

async fn network_restore(
    ctx: &CliContext,
    session: &mut Option<Session>,
    device: &androidforge_core::model::Device,
    manager: &DeviceStateManager,
) -> Result<CommandSuccess> {
    let Some(session) = session.as_mut() else {
        return Err(ForgeError::new(
            ErrorCode::SessionNotFound,
            "network restore needs a session",
        )
        .with_suggestion("Pass --session <ID>."));
    };
    let saved = session.device_settings.clone();
    if !saved.keys().any(|key| key.starts_with("network:")) {
        return Err(ForgeError::invalid_argument(
            "no recorded network state is available for restore",
        )
        .with_suggestion(
            "Apply a network profile or proxy first; AndroidForge records the previous state.",
        ));
    }
    if ctx.dry_run {
        return Ok(success(
            "network.restore",
            serde_json::json!({"dry_run": true, "saved": saved}),
            "Would restore recorded network state.\n".to_string(),
        )
        .with_session(session.id.clone())
        .with_device(device.serial.clone()));
    }
    ctx.ensure_risk_allowed(device, Risk::Network, "restoring network state")?;
    let mut warnings = Vec::new();
    for (key, setter) in [
        ("network:airplane", "airplane"),
        ("network:wifi", "wifi"),
        ("network:data", "data"),
    ] {
        let Some(Some(value)) = saved.get(key) else {
            continue;
        };
        let enabled = value == "1";
        let result = match setter {
            "airplane" => manager
                .set_airplane(&device.serial, enabled, true)
                .await
                .map(|_| ()),
            "wifi" => manager.set_wifi(&device.serial, enabled).await.map(|_| ()),
            _ => manager
                .set_mobile_data(&device.serial, enabled)
                .await
                .map(|_| ()),
        };
        if let Err(error) = result {
            warnings.push(format!("could not restore {key}: {}", error.message()));
        }
    }
    if let Some(Some(proxy)) = saved.get("network:proxy")
        && let Err(error) = manager
            .set_proxy(
                &device.serial,
                (proxy.as_str() != ":0" && !proxy.is_empty()).then_some(proxy.as_str()),
            )
            .await
    {
        warnings.push(format!(
            "could not restore network:proxy: {}",
            error.message()
        ));
    }
    for key in [
        "network:airplane",
        "network:wifi",
        "network:data",
        "network:proxy",
    ] {
        session.device_settings.remove(key);
    }
    session.save(&ctx.paths)?;
    let state = manager.network(&device.serial).await?;
    let mut success = success(
        "network.restore",
        serde_json::json!({"state": state, "warnings": warnings}),
        format!(
            "Network restore attempted: airplane={:?} wifi={:?} data={:?}\n",
            state.airplane_mode, state.wifi_enabled, state.mobile_data_enabled
        ),
    )
    .with_session(session.id.clone())
    .with_device(device.serial.clone());
    if !warnings.is_empty() {
        success.exit_code = 10;
    }
    Ok(success)
}

fn bool_switch(enable: bool, disable: bool, label: &str) -> Result<bool> {
    match (enable, disable) {
        (true, false) => Ok(true),
        (false, true) => Ok(false),
        _ => Err(ForgeError::invalid_argument(format!(
            "choose --enable or --disable for {label}"
        ))),
    }
}

pub async fn time(ctx: &CliContext, command: &TimeCommand) -> Result<CommandSuccess> {
    match command {
        TimeCommand::Get => {
            let (session, device) = target(ctx).await?;
            let manager = DeviceStateManager::new(ctx.adb()?);
            let state = manager.time(&device.serial).await?;
            Ok(success(
                "time.get",
                serde_json::to_value(&state)?,
                serde_json::to_string_pretty(&state).unwrap_or_default() + "\n",
            )
            .with_optional_session(session.map(|session| session.id.clone()))
            .with_device(device.serial.clone()))
        }
        TimeCommand::Set(args) => time_set(ctx, args).await,
        TimeCommand::Restore => time_restore(ctx).await,
    }
}

async fn time_set(ctx: &CliContext, args: &TimeSetArgs) -> Result<CommandSuccess> {
    if !ctx.yes {
        return Err(ForgeError::new(
            ErrorCode::InvalidArgument,
            "changing device time requires --yes",
        )
        .with_suggestion("Record the previous state with `androidforge time get` first.")
        .with_suggestion("Use `androidforge time restore` afterwards."));
    }
    let epoch = match (&args.epoch, &args.iso) {
        (Some(epoch), None) => *epoch,
        (None, Some(iso)) => DateTime::parse_from_rfc3339(iso)
            .map(|value| value.timestamp())
            .or_else(|_| {
                chrono::NaiveDateTime::parse_from_str(iso, "%Y-%m-%d %H:%M:%S")
                    .map(|value| value.and_utc().timestamp())
            })
            .map_err(|error| {
                ForgeError::invalid_argument(format!("could not parse --iso {iso:?}: {error}"))
            })?,
        _ => {
            return Err(ForgeError::invalid_argument(
                "time set requires exactly one of --epoch or --iso",
            ));
        }
    };
    let mut session = ctx.require_session()?;
    let device = ctx.resolve_device(Some(&session)).await?;
    let manager = DeviceStateManager::new(ctx.adb()?);
    if ctx.dry_run {
        return Ok(success(
            "time.set",
            serde_json::json!({"dry_run": true, "epoch": epoch, "serial": device.serial}),
            format!("Would set device time to {epoch}.\n"),
        )
        .with_session(session.id)
        .with_device(device.serial.clone()));
    }
    ctx.ensure_risk_allowed(&device, Risk::Data, "changing device time")?;
    let before = manager.time(&device.serial).await?;
    session.record_device_setting(
        &ctx.paths,
        "time:epoch",
        before.epoch_seconds.map(|epoch| epoch.to_string()),
    )?;
    session.record_device_setting(
        &ctx.paths,
        "time:auto_time",
        before.auto_time.map(|value| value.to_string()),
    )?;
    session.record_device_setting(
        &ctx.paths,
        "time:auto_time_zone",
        before.auto_time_zone.map(|value| value.to_string()),
    )?;
    let state = manager.set_time(&device.serial, epoch, ctx.yes).await?;
    Ok(success(
        "time.set",
        serde_json::to_value(&state)?,
        format!(
            "Device time set to {} (epoch {:?}).\n",
            state.device_time, state.epoch_seconds
        ),
    )
    .with_session(session.id)
    .with_device(device.serial.clone()))
}

async fn time_restore(ctx: &CliContext) -> Result<CommandSuccess> {
    let mut session = ctx.require_session()?;
    let device = ctx.resolve_device(Some(&session)).await?;
    if ctx.dry_run {
        return dry_run(
            ctx,
            "time.restore",
            "restoring device time",
            Some(&session),
            &device,
        );
    }
    ctx.ensure_risk_allowed(&device, Risk::Data, "restoring device time")?;
    let manager = DeviceStateManager::new(ctx.adb()?);
    let saved = session.device_settings.clone();
    let epoch = saved
        .get("time:epoch")
        .and_then(|value| value.as_ref())
        .and_then(|value| value.parse::<i64>().ok());
    let auto_time = saved
        .get("time:auto_time")
        .and_then(|value| value.as_ref())
        .and_then(|value| value.parse::<bool>().ok());
    let auto_time_zone = saved
        .get("time:auto_time_zone")
        .and_then(|value| value.as_ref())
        .and_then(|value| value.parse::<bool>().ok());
    // Only recorded time:* keys count: a session that merely recorded other
    // settings (for example a network profile) has no time state to restore
    // and must not default auto_time/auto_time_zone to true.
    let has_time_state = ["time:epoch", "time:auto_time", "time:auto_time_zone"]
        .iter()
        .any(|key| saved.contains_key(*key));
    if !has_time_state {
        return Err(ForgeError::new(
            ErrorCode::InvalidArgument,
            "no recorded time state is available for restore",
        )
        .with_suggestion("`androidforge time set` records the previous state before changing it.")
        .session(session.id));
    }
    let mut warnings = Vec::new();
    if (auto_time.is_some() || auto_time_zone.is_some())
        && let Err(error) = manager
            .set_auto_time(
                &device.serial,
                auto_time.unwrap_or(true),
                auto_time_zone.unwrap_or(true),
            )
            .await
    {
        warnings.push(format!(
            "could not restore automatic time settings: {}",
            error.message()
        ));
    }
    if auto_time == Some(false)
        && let Some(epoch) = epoch
        && let Err(error) = manager.set_time(&device.serial, epoch, true).await
    {
        warnings.push(format!(
            "could not restore previous time: {}",
            error.message()
        ));
    }
    for key in ["time:epoch", "time:auto_time", "time:auto_time_zone"] {
        session.device_settings.remove(key);
    }
    session.save(&ctx.paths)?;
    let state = manager.time(&device.serial).await?;
    let mut success = success(
        "time.restore",
        serde_json::json!({"state": state, "warnings": warnings}),
        format!("Device time restore attempted: {}\n", state.device_time),
    )
    .with_session(session.id)
    .with_device(device.serial.clone());
    if !warnings.is_empty() {
        success.exit_code = 10;
    }
    Ok(success)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_profiles_are_unique_and_documented() {
        let mut names = std::collections::BTreeSet::new();
        for (name, description) in NETWORK_PROFILES {
            assert!(names.insert(*name), "duplicate profile {name}");
            assert!(!description.is_empty());
        }
        for expected in ["default", "offline", "wifi-only", "data-only", "no-proxy"] {
            assert!(names.contains(expected), "missing profile {expected}");
        }
    }

    #[test]
    fn reverse_specs_require_tcp_and_valid_ports() {
        assert_eq!(normalize_reverse_spec("tcp:8080").unwrap(), "tcp:8080");
        assert!(normalize_reverse_spec("8080").is_err());
        assert!(normalize_reverse_spec("tcp:0").is_err());
        assert!(normalize_reverse_spec("tcp:99999").is_err());
        assert!(normalize_reverse_spec("udp:8080").is_err());
    }
}
