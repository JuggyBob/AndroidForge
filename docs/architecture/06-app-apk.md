# 06 — Applications, APKs and APK Identity

## Scope and authority

This document covers `crates/androidforge-app` in full and the APK identity, verification, data-transfer and OEM-confirmation paths that the CLI composes from it. Related CLI surfaces are `androidforge-cli/src/commands/app.rs`, `commands/apk.rs`, `commands/agent.rs` and `context.rs`.

**Code is truth; docs can be stale.** The root `ARCHITECTURE.md` was read as an intent document and every claim below was re-verified against source. Where the prose and code disagree, the code anchors here win; several such divergences and risks are recorded in **Bugs/Risks**. No secrets, credentials, real package identities beyond examples, or PII appear in this document.

The crate is a *library of device-side primitives*. It never opens a session, never decides physical consent, never invokes Gradle or bundletool, and never writes a run report. Those are CLI concerns. Dependency direction is `cli -> app -> {core, process, adb}` (`crates/androidforge-app/Cargo.toml:12-22`); the crate has no dependency on `cli` and no feature crate depends on it upward.

## File inventory

Core crate (`crates/androidforge-app/`):

| Relative path | Lines | Role |
| --- | --- | --- |
| `src/lib.rs` | 27 | Module declarations and public re-exports; defines the crate's stable API surface. |
| `src/apk.rs` | 738 | `ApkInspector`, `ApkInfo`, `ApkSignatureStatus`, `ApkVerificationReport`, aapt2 badging parser, apksigner output parser, Java/JAR wrapper invocation. |
| `src/artifact.rs` | 768 | `ApkArtifact` loading for a single APK, a split directory and a `.apks` ZIP; archive entry selection, size caps, path sanitisation, base-APK choice. |
| `src/install.rs` | 885 | `InstallOptions`, `InstallResult`, `InstalledPackage`, `SignatureDiagnosis`; the install state machine, split argv builder, failure classification, installed-package probing, installed-APK pull/hash. |
| `src/diff.rs` | 552 | `ApkDiff`, `InstalledApkIdentity`, `FieldComparison`, `Equivalence`; installed-APK inspection and three-valued (`Same`/`Different`/`Unknown`) identity comparison. |
| `src/package.rs` | 1236 | `AppManager`, `AppStates`, `ProcessState`, `AppLaunch`, `IntentSpec`; install/uninstall/clear-data wrappers, launch and intent variants, force-stop and new-PID verification, process/task/activity probes. |
| `src/files.rs` | 704 | `AppFiles`, `AppFileTransfer`; debuggability probe, app-private/external push and pull, tar data export/import, path validation, backup tar validation, transfer caps. |
| `src/permissions.rs` | 427 | `Permissions`, `PermissionState`; runtime permission check/grant/revoke with dumpsys and AppOps fallbacks. |
| `src/appops.rs` | 231 | `AppOps`, `AppOpState`; AppOps get/set/reset with mode validation and read-back verification. |
| `Cargo.toml` | 25 | Workspace inheritance; deps `core`, `process`, `adb`, `serde`, `regex`, `tokio`, `tempfile`, `zip`, `tar`. |

CLI integration and verification surface (read-only references; not owned by this document):

| Relative path | Lines | Role |
| --- | --- | --- |
| `crates/androidforge-cli/src/commands/app.rs` | 3428 | Command dispatch, install/launch/data/file handlers, export destination policy, OEM confirmation driver and its tests. |
| `crates/androidforge-cli/src/commands/apk.rs` | 725 | `apk resolve` / `apk diff`, deterministic variant resolution, explicit split attachment, `load_artifact_with_splits`. |
| `crates/androidforge-cli/src/context.rs` | 725 | `CliContext::inspector/app_manager/adb`, `Risk` classification and physical-consent gating. |
| `crates/androidforge-cli/src/cli.rs` | 3041 | clap definitions for `--fresh`, `--yes`, `--wait-for-confirmation`, `--confirm-text`, data/verify args. |
| `crates/androidforge-cli/tests/safety.rs` | 1980 | Physical-gate and export-policy integration tests. |
| `crates/androidforge-cli/tests/schema_validation.rs` | 1137 | Catalog/MCP schema assertions for `app data export`, `app install`, OEM flags. |
| `crates/androidforge-cli/tests/cli.rs` | 6240 | Broad CLI contract tests incl. install confirmation flags. |

## Architecture

### 1. APK inspection and signature verification

`ApkInspector::inspect` (`apk.rs:158-278`) is the single inspection entry point. It validates that the path is a file, reads its size and local SHA-256 (`apk.rs:159-174`), requires aapt2 (`apk.rs:176-182`), runs `aapt2 dump badging` with a 60 s timeout and 8/4 MiB stdout/stderr caps (`apk.rs:183-193`, `apk.rs:360-379`), and rejects an APK with no package declaration (`apk.rs:194-210`). The parsed `ApkInfo` carries package, versions, SDKs, label, launchable activity and native architectures (`apk.rs:212-226`, parser at `apk.rs:474-511`). Signature inspection is optional: with apksigner present it runs `verify --verbose --print-certs` under a 120 s timeout (`apk.rs:228-249`); absence or tool error is tolerated as a note unless `require_signature` is set (`apk.rs:250-275`). `tool_invocation` (`apk.rs:381-443`) prefers the JAR with `java -jar`, including for `.bat`/`.cmd` wrappers, so ordinary verification never routes through `cmd.exe`.

`parse_apksigner` (`apk.rs:599-644`) reads `Verifies` / `DOES NOT VERIFY`, v1/v2/v3 scheme lines, signer count, *signer #1* DN and SHA-256 digest, and `ERROR:`/`WARNING:` lines. Fingerprints are normalised through `normalize_fingerprint` (`apk.rs:627-631`). `debug_signed()` is a substring test on the DN (`apk.rs:37-44`). `ApkInfo::build_identity` (`apk.rs:73-88`) converts inspection into `BuildIdentity`, defaulting `verified` to false when absent.

`ApkInspector::verify` (`apk.rs:280-358`) requires a signature (line 285) and builds `VerifyCheck` records for `signature_verified`, `signed`, and optionally `certificate_sha256` (normalised comparison, `apk.rs:303-327`), `package` (`apk.rs:329-337`) and `min_version_code` (`apk.rs:339-347`). Overall `passed` is a conjunction (`apk.rs:349`). The CLI maps a failed report to `E_SIGNATURE_VERIFICATION_FAILED` with all checks in context (`commands/app.rs:2564-2602`).

### 2. Artifact shapes: single, split set and `.apks`

`ApkArtifact::load` (`artifact.rs:82-111`) dispatches on directory / `.apks` extension / plain file. A directory load (`artifact.rs:113-265`) prefers `splits/`, then a single `standalones/` APK, then a flat recursive walk bounded at depth 2 (`artifact.rs:476-499`). It sorts and dedups paths, inspects every APK, chooses a base by launchable activity then `base`/`standalone` name rank then size (`artifact.rs:445-474`), rejects multiple launchable APKs (`artifact.rs:171-185`), and enforces one package and one versionCode across the set (`artifact.rs:186-226`). Splits are emitted in stable name order with per-split SHA-256 (`artifact.rs:227-249`). No bundletool device targeting is performed; this is stated as a warning (`artifact.rs:250-255`).

An `.apks` load (`artifact.rs:267-410`) hashes the archive, opens it as a ZIP, caps entries at 800 (`artifact.rs:20,290-295`), collects `.apk` names, and applies `select_archive_entries` (`artifact.rs:507-586`): prefer `splits/`, else a single `universal.apk`, else exactly one `standalones/` APK, else a single APK; ambiguous sets are rejected with "will not guess" (`artifact.rs:542-585`). Extraction is guarded twice — declared-size check before reading (`artifact.rs:24-26,347-354`) and a `take(remaining+1)` budget check after reading (`artifact.rs:355-369`) — under a 2 GiB total cap. Entry names are sanitised with `sanitize_entry_name` (`artifact.rs:602-625`) so no `..` or absolute path reaches the temp dir; extracted files are then re-loaded as a directory and relabelled `SplitArchive` (`artifact.rs:386-409`). Temp files stay alive through `Arc<TempDir>` (`artifact.rs:71-80`). The CLI's `apk resolve` (`commands/apk.rs:120-359`) walks only the project, skips symlinks and generated directories (`commands/apk.rs:413-466`), bounds the walk at depth 10 / 100 000 files (`commands/apk.rs:19-20`), inspects only up to `max_candidates`, sorts by mtime then relative path and rejects equal-timestamp/different-hash ties (`commands/apk.rs:288-318`). Explicit `--split` paths are appended and revalidated by `load_artifact_with_splits` (`commands/apk.rs:530-597`).

### 3. Install state machine

`install()` (`install.rs:123-524`) is the authoritative sequence:

1. **Guards.** `--fresh` + `--only-if-changed` is refused (`install.rs:129-136`); `--fresh` without `confirmed`/`--yes` is refused, with data-loss and backup suggestions (`install.rs:137-146`).
2. **Preflight identity.** Inspect base APK, require a package, inspect and validate every split for package/versionCode equality, sort splits by name (`install.rs:147-195`). Reject a package that differs from `--expected-package` (`install.rs:196-208`) or is not in the adapter's `allowed_packages` (`install.rs:209-227`). Reject APKs not signed by a configured certificate using normalised fingerprint comparison (`install.rs:228-258`); expected certificates are declarations, never copied into the result as observed data.
3. **Current state.** `installed_package` runs `pm path` then `dumpsys package` with bounded output (`install.rs:667-723`); any `pm path` failure is treated as "not installed" for vendor compatibility (`install.rs:672-683`).
4. **Skip decision.** With `only_if_changed`, inspect the installed APK and compare (`install.rs:263-338`); `safe_to_skip_install` yields an early `InstallResult` with `skipped=true`, `decision="skipped"`, a reason string and the diff (`install.rs:302-320`). Otherwise the reason is one of `not_installed`, `content_different`, `identity_unknown`, `split_identity_unknown`, `installed_apk_unavailable` or `installed_apk_uninspectable: ...` (`install.rs:266-335`).
5. **Explicit destructive reset.** With `fresh` and an existing package, `adb uninstall <package>` runs; a missing `Success` is `E_INSTALL_FAILED` (`install.rs:339-365`). This is the only automatic uninstall in the crate and requires the earlier confirmation.
6. **Install.** `split_install_args` (`install.rs:528-549`) emits `install` or `install-multiple`, `-r`, optional `-d`, base first, then sorted splits. `adb run_raw` executes it with the configured timeout (`install.rs:367-375`); success requires both process success and `Success` in combined output (`install.rs:376-377`). Failures go to `install_failure` (`install.rs:551-665`).
7. **Failure classification.** `failure_reason` extracts `Failure [...]` / `INSTALL_*` markers (`install.rs:744-763`). Signature-type failures (`install_failed_update_incompatible`, `install_failed_shared_user_incompatible`, `signatures do not match`) produce `E_INSTALL_SIGNATURE_MISMATCH` with a `SignatureDiagnosis` carrying both certificate identities, versions, install output, suggestions and notes, plus a message explicitly stating AndroidForge did not uninstall anything (`install.rs:563-624`). Downgrade, storage, parse, `testOnly` and user-restricted failures map to stable codes/suggestions (`install.rs:626-659`).
8. **Post-install verification.** Require the package to be present (`install.rs:399-407`), check expected package and versionCode (`install.rs:409-433`), optionally pull the installed base APK into a temp dir, hash and inspect it (`install.rs:435-461`, helper `install.rs:725-742`), and reject a differing signing certificate with `E_INSTALL_VERIFICATION_FAILED` (`install.rs:463-477`). A hash difference is only a warning because split/optimised installs legitimately differ (`install.rs:446-451`). The final `BuildIdentity` records local and installed hashes, installed certificate, debug-signed flag and `verified` (`install.rs:493-508`).

`AppManager::install` (`package.rs:250-254`) clones options and overrides the timeout from configuration. CLI wiring (`commands/app.rs:911-1110`) resolves the artifact, assembles `InstallOptions` from CLI/config values (lines 920-950), emits a dry-run plan (951-1018), enforces `Risk::Install` on physical devices *before* install (1019), persists `build/install-identity.json` (1042-1048), records the build in the session (1100-1108), and reports `skipped` versus installed human text (1049-1080).

### 4. Identity comparison and verification

`inspect_installed` (`diff.rs:96-184`) uses `pm path`, pulls the base APK to a temp dir, hashes it, replaces the local path with the device path (`diff.rs:126-138`), pulls any split APKs and hashes them (`diff.rs:140-156`), then combines `dumpsys package` values (`diff.rs:158-183`). `compare` (`diff.rs:186-356`) produces `FieldComparison` entries for package, version_name, version_code, APK SHA-256, certificate SHA-256, min/target SDK, launchable activity and the sorted split-hash set (`diff.rs:191-275`, `diff.rs:358-380`). `compare_field` is three-valued and treats a missing side as `Unknown` (`diff.rs:389-411`). Overall equivalence is `Different` if any field differs, else `Unknown` if `apk_sha256`, `version_code` or `split_apks` is unknown, else `Same` (`diff.rs:277-292`). `safe_to_skip_install` additionally requires package, versionCode, base APK SHA-256 and split set to be exactly `Same` (`diff.rs:293-297`); certificate is deliberately not a required field because byte-identical base APKs cannot carry different certificates. Warnings explain split-set uncertainty (`diff.rs:298-310`). Schema version is 1 (`diff.rs:92`).

Consumers: `apk diff` (`commands/apk.rs:599-664`, must contain `installed:<package>`); `app verify-installed` (`commands/app.rs:757-813`, `verified = diff.safe_to_skip_install`); `app status --expect-apk-sha256/--expect-version-*` (`commands/app.rs:2308-2385`); `agent test` installed-build comparison (`commands/agent.rs:9,961`).

### 5. Force-stop, launch and new-PID verification

`AppManager::force_stop` (`package.rs:745-776`) calls `am force-stop`, then polls `pids()` for up to 5 s (`FORCE_STOP_PID_TIMEOUT` / `PID_POLL_INTERVAL`, `package.rs:10-12`) and fails with the full `AppStates` if any PID survives. `launch_with_force_stop` (`package.rs:491-532`) records old PIDs first, force-stops, launches, then polls until `new_pid_after` (`package.rs:1149-1156`) finds a PID not in the old set; a cold launch (empty old set) accepts the first observed PID, while an unchanged PID becomes `E_COMMAND_FAILED` with `reason` = `no_process_after_launch` or `pid_unchanged_after_launch` and both PID arrays in context (`package.rs:505-531`). The verified PID is placed in `AppLaunch.pid`, omitted for ordinary launches (`package.rs:206-209,471-482`). CLI routing (`commands/app.rs:1874-1889,1895-1997`) guarantees a cold request stays on the bare-package verified path even when an activity is named; intent launches instead use `start_intent` (`package.rs:534-652`) with in-spec force-stop (`package.rs:554-558`). PIDs come from `pidof` (`package.rs:1010-1028`) and state from `ps -A -o PID,STAT,NAME` with zombie detection (`package.rs:1030-1091`).

### 6. Package status and probes

`AppManager::status` (`package.rs:802-875`) assembles separate fields for installation, process existence, process liveness, task existence, activity existence, foreground and resumed state — deliberately distinct because they fail differently. Task/activity/resumed state is parsed from `dumpsys activity activities` with a 60-line task window and a documented `task_detection: "dumpsys_best_effort"` (`package.rs:806-836,1094-1127`); empty dumpsys or unknown focus produce notes (`package.rs:837-846`). `wait_for_expectation` (`package.rs:877-910`) polls `AppStateExpectation` matches (`package.rs:67-112`) until timeout; `assert_process_stable` (`package.rs:912-960`) requires a constant PID and liveness over an interval. `info`, `list_packages`, `launch`, `broadcast_intent` and `service_intent` are at `package.rs:962-1008,310-483,654-710`. `uninstall` verifies both `Success` output and absence via `pm path` (`package.rs:256-286`); `clear_data` requires `pm clear` to report success (`package.rs:288-308`). Permissions (`permissions.rs:35-144`) and AppOps (`appops.rs:29-152`) implement check/grant/revoke/set with read-back verification and version fallbacks; modes are allow-listed (`appops.rs:79-83`).

### 7. App data and file transfer

`AppFiles::push` (`files.rs:76-243`) requires a valid package name, a local file and a validated relative path (`files.rs:479-489,579-610`), rejects payloads over `MAX_STREAM_BYTES` = 256 MiB (`files.rs:10,98-111`), hashes locally, and either pushes to `/sdcard/Android/data/<pkg>/files/<rel>` (`files.rs:115-149,626-628`) or, for app-private data, requires debuggability (`files.rs:41-74,432-445`), `mkdir -p`, a shell-quoted `cat >` via stdin and an `exec-out` read-back SHA-256 comparison (`files.rs:151-242`, quoting from `androidforge-process/src/shell.rs:7-28`). Mismatches are reported in `AppFileTransfer.notes`, not concealed. `pull` (`files.rs:245-313`) uses `adb pull` for external paths and `run-as cat` for private paths, refusing a truncated stream, then writes atomically. `backup_data` (`files.rs:315-371`) streams `run-as tar -cf - .` into an atomic local file under a 300 s timeout; `restore_data` (`files.rs:373-430`) re-validates the archive with `validate_backup_tar` (`files.rs:491-577`: entry cap 100 000, only regular files/dirs/safe links, no absolute or parent path components) before overlaying it and notes that it does **not** clear existing data first. CLI handlers add consent and recovery: export resolves a safe destination (`commands/app.rs:197-438,440-528`), import requires `--yes`, takes a pre-import backup and enforces `Risk::Data` (`commands/app.rs:530-616`), reset requires `--yes` with optional `--backup-current`/`--baseline` (`commands/app.rs:618-694`), and seed requires `--yes` (`commands/app.rs:696-755`).

### 8. OEM confirmation driver

`install_with_confirmation` (`commands/app.rs:852-909`) opts in only with `--wait-for-confirmation`; it performs the normal gated install first, and engages the driver only when the error is `InstallFailed` and contains an OEM trigger marker (`commands/app.rs:1495-1504`, markers at `1206-1216`). `handle_oem_install_confirmation` (`commands/app.rs:1564-1672`) polls `UiManager::dump`, builds an `OemDialogSnapshot` from visible actionable nodes (`commands/app.rs:1456-1482`), advances the pure `OemConfirmationTracker` (`commands/app.rs:1324-1410`), and taps exactly one matched button through `NodeExpectation`/`tap_expected` with a fresh hierarchy re-validation (`commands/app.rs:1615-1641`) — no raw coordinate or shell bypass. Only one retry is granted after an unambiguous confirmation (`commands/app.rs:889-908`). Failure reasons are stable (`confirmation_auto_denied`, `multiple_confirm_buttons`, `confirmation_dialog_timeout`, `confirm_button_not_found`, `confirmation_button_stale`, `confirmation_tap_failed`, `ui_hierarchy_unavailable`) with dialog text, candidates, elapsed ms and attempts in error context (`commands/app.rs:1270-1319`). The external consent gate is evaluated in `install_request` *before* the first attempt (`commands/app.rs:1019`) and is not weakened by this path (`tests/safety.rs:825-876`).

### 9. End-to-end flows and ownership boundaries

The following sequences show where state crosses the library/CLI boundary; each arrow is a call with a bounded timeout and a typed result, never a fire-and-forget shell command.

1. **`app install <apk>`** — clap args (`cli.rs:1007-1030`) → `install_request` (`commands/app.rs:911-950`) → `load_artifact_with_splits` (`commands/apk.rs:530-597`) → `ApkArtifact::load` (`artifact.rs:82-111`) → `ApkInspector::inspect` (`apk.rs:158-278`) → `Risk::Install` gate (`context.rs:419-427`) → `AppManager::install` (`package.rs:250-254`) → `install()` (`install.rs:123-524`) → `install-identity.json` artifact and optional session `record_build` (`commands/app.rs:1042-1108`).
2. **`app verify-installed`** — artifact load and `inspect_installed` (`diff.rs:96-184`) → `compare` (`diff.rs:186-356`) → success only when `safe_to_skip_install` is true (`commands/app.rs:757-813`). No mutation occurs; the command is safe on a physical device without consent.
3. **`app data export`** — `resolve_export_destination` (`commands/app.rs:266-337`) → `AppFiles::backup_data` (`files.rs:315-371`) → `write_atomic` → `app_data_export.json` artifact (`commands/app.rs:496-527`). The device side is read-only (`run-as tar`); the local side never overwrites by default.
4. **`app data import`** — `--yes` + `Risk::Data` (`commands/app.rs:567-574`) → automatic `backup_data` into the run (`commands/app.rs:586-597`) → `validate_backup_tar` (`files.rs:491-577`) → `restore_data` overlay (`files.rs:373-430`). If restore fails, the pre-import archive is already registered as evidence.
5. **`app launch --force-stop` / `build --cold`** — `LaunchRequest::simple` sets both `force_stop` and `cold` (`commands/app.rs:1855-1871`), `launch_uses_intent` returns false for cold (`commands/app.rs:1877-1889`), and `launch_with_force_stop` verifies a new PID (`package.rs:491-532`). The PID is optional in JSON so existing consumers are unchanged (`package.rs:206-209`).
6. **`--wait-for-confirmation`** — first gated install attempt → trigger classification (`commands/app.rs:1496-1504`) → audited dialog poll/tap (`commands/app.rs:1564-1672`) → at most one retry with confirmation metadata attached (`commands/app.rs:889-908`).

Ownership is explicit: the crate owns ADB argv construction, parsing, hashing and verification; the CLI owns session resolution, risk consent, `--yes`, dry-run plans, artifact registration and JSON envelope construction. No library function reads `Cli`, `CliContext` or run state (`crates/androidforge-app/Cargo.toml:12-22`), so the crate remains reusable by `agent test` (`commands/agent.rs:9,961`) and MCP wrappers without duplicating identity logic.

## Public contracts

**CLI result shapes.** All handlers return `CommandSuccess` with command names `app.install`, `app.uninstall`, `app.launch`, `app.intent`, `app.force-stop`, `app.kill`, `app.status`, `app.info`, `app.list`, `app.file-push`, `app.file-pull`, `app.data-export`/`app.data-backup`, `app.data-import`/`app.data-restore`, `app.data-reset`, `app.data-seed`, `app.verify-installed`, `apk.inspect`, `apk.verify`, `apk.resolve`, `apk.diff`. `InstallResult` exposes `apk`, `build`, `installed`, `skipped`, `decision`, `reason`, `split_count`, `splits`, `artifact_kind`, `archive_sha256`, `diff`, `signature_diagnosis`, `warnings` (`install.rs:96-121`). `ApkInfo` exposes path, size, SHA-256, package, versions, SDKs, label, launchable activity, architectures, `signature` and `notes` (`apk.rs:46-71`). `ApkVerificationReport` exposes `passed`, `apk`, `checks`, and the expected values (`apk.rs:113-124`). `ApkDiff` exposes `schema_version`, candidate/installed identities, `fields`, `overall`, `summary`, `safe_to_skip_install` and `warnings` (`diff.rs:75-90`). `AppFileTransfer` exposes direction, package, paths, `external`, size, SHA-256 and remote verification flags (`files.rs:12-29`). `AppStates` splits process/task/activity/foreground/resumed into distinct fields (`package.rs:26-49`). Dry-run results carry `dry_run: true` plus `requires_confirmation` and, on physical devices, `requires_physical_mutation` (`commands/app.rs:42-73,960-1018`).

**Install decisions and rejections.** `decision` is `skipped` (`install.rs:311`) or `installed` when `only_if_changed` was requested (`install.rs:518`); otherwise it is absent. Stable codes: `E_INVALID_ARGUMENT` (fresh without `--yes`, conflicting flags, missing package/split), `E_SIGNATURE_VERIFICATION_FAILED` (preflight certificate, `install.rs:240`), `E_INSTALL_SIGNATURE_MISMATCH` (install-time rejection, `install.rs:606`; string mapping in `core/src/error.rs:68`), `E_INSTALL_VERIFICATION_FAILED` (expected package/version/certificate or missing package after success, `install.rs:199,216,400,412,423,470`), `E_APK_INVALID`, `E_FILE_NOT_FOUND`, `E_TOOL_NOT_FOUND`, `E_COMMAND_TIMEOUT`, `E_COMMAND_FAILED`, `E_PACKAGE_NOT_FOUND`.

`AppStateExpectation` mapping used by `app status --expect` (`package.rs:67-112`, CLI parser at `commands/app.rs:2431-2448`):

| Expectation | Backing field | Note |
| --- | --- | --- |
| `installed` / `not_installed` | `AppStates.installed` | Derived from `pm path` + `dumpsys` (`install.rs:667-723`) |
| `process_running` / `process_stopped` | `process_exists` | From `pidof`, not liveness |
| `process_alive` | `process_alive` | `ps STAT` not starting with `Z`; best-effort fallback (`package.rs:1030-1091`) |
| `task_exists` / `task_absent` | `task_exists` | Best-effort `dumpsys activity activities` window (`package.rs:1102-1127`) |
| `foreground` / `background` | `foreground` | Focus OR resumed component (`package.rs:823-831`) |
| `resumed` | `resumed` | Top-resumed component only (`package.rs:832-836`) |

`ApkSignatureStatus` fields are optional and `skip_serializing_if` for absent values (`apk.rs:10-35`): `checked`, `signed`, `verified`, `signer_count`, `signer_dn`, `cert_sha256`, `v1`/`v2`/`v3`, `exit_code`, `errors`, `warnings`. `verified` falls back to `exit_code == 0` only when the transcript has no explicit verdict line (`apk.rs:638-640`); `signed` is inferred from signer count, DN or digest (`apk.rs:641-642`).

Install outcome matrix (all paths preserve device state unless a confirmed `fresh` install was requested):

| Condition | Decision / result | Anchor |
| --- | --- | --- |
| `fresh` without `--yes` | `E_INVALID_ARGUMENT`; no device call | `install.rs:137-146` |
| `fresh` with `only_if_changed` | `E_INVALID_ARGUMENT`; conflicting flags | `install.rs:129-136` |
| Configured certificate does not match | `E_SIGNATURE_VERIFICATION_FAILED`, preflight | `install.rs:228-258` |
| Existing installed build provably equal | `skipped=true`, `decision="skipped"`, diff attached | `install.rs:269-320` |
| Identity unknown/uninspectable | Install proceeds; reason records why skipping was refused | `install.rs:321-335,478-485` |
| Device rejects with signature-type error | `E_INSTALL_SIGNATURE_MISMATCH`, `SignatureDiagnosis` attached, no uninstall | `install.rs:563-624` |
| Device rejects with downgrade/storage/parse/test-only/user-restricted | `E_INSTALL_FAILED` or `E_APK_INVALID` with targeted suggestion | `install.rs:626-659` |
| ADB success but package absent | `E_INSTALL_VERIFICATION_FAILED` | `install.rs:399-407` |
| Installed certificate differs from incoming | `E_INSTALL_VERIFICATION_FAILED`; explicit uninstall suggestion | `install.rs:463-477` |
| Installed base hash differs | Warning only (split/optimised installs) | `install.rs:446-451` |

**APK fields and data export policy.** Certificate fingerprints are normalised digests; `debug_signed` is DN-derived and `verified` is `false` unless apksigner proved verification (`apk.rs:37-44,85`). Export destinations default to `<artifacts_dir>/export/<package>/<package>-<stamp>.tar`; explicit in-project paths require `--allow-in-project`, existing files require `--overwrite`, `..` traversal, directories and path separators in name parts are refused (`commands/app.rs:197-437`). Export read access still requires a debuggable app on device (`files.rs:315-322`). The `ResolvedExportDestination` record reports `source`, `in_project` and `in_export_area` so a dry run is auditable before any file is written (`commands/app.rs:248-257,464-494`).

## Invariants and safety

- **Never auto-uninstall on signature mismatch.** Signature failures are diagnosed and returned; recovery is explicit (`app uninstall`, `app install --fresh --yes`, or backup first) — `install.rs:563-624`. The only uninstall path is `fresh` with prior confirmation (`install.rs:129-146,339-365`).
- **Physical-device gates.** Every mutating CLI handler calls `ensure_risk_allowed` with `Risk::Install`, `Risk::Data` or `Risk::AppControl` (`context.rs:410-437`; flags at `cli.rs:82-93`); emulators are always allowed. OEM confirmation never substitutes for consent (`commands/app.rs:1019,852-862`).
- **Data consent and bounded transfers.** `--yes` is required for import/reset/seed/clear/uninstall; import takes a pre-import backup (`commands/app.rs:567-574,645-652,713-720,1709-1717,1781-1789`). Transfers are capped at 256 MiB and rejected when truncated (`files.rs:10,98-111,285-294,343-349`); archives at 2 GiB / 800 entries / 100 000 tar entries (`artifact.rs:20-21,290-295`; `files.rs:501-510`).
- **Path and archive hygiene.** Split/archive paths cannot escape temp or data directories (`artifact.rs:602-625`, `files.rs:579-610,491-577`). Private access uses `run-as` only; AndroidForge never roots a device or modifies system partitions (`files.rs:432-445`).
- **No secrets.** No key material is used for verification (`apk.rs:266-268`); pairing codes and diagnostics redaction belong to other surfaces; this crate emits only identities, hashes, bounded tool output and error context with truncation helpers (`apk.rs:661-667`, `install.rs:806-811`, `package.rs:1168-1174`).
- **Evidence-first identity.** A run records `build/install-identity.json` and session build metadata; expected certificates in a config are declarations, not observed results (`commands/app.rs:1042-1108`, `install.rs:70-72`).

## Tests

- APK parsing: `apk.rs:683-737` (`parses_aapt2_badging`, `parses_apksigner_output`, `parses_unsigned_apk`, quoted-value escapes).
- Install: `install.rs:817-884` (failure-reason extraction, dumpsys assignments, cert normalisation, `install` vs `install-multiple` argv with base first and `-d`).
- Diff/identity: `diff.rs:483-551` (byte-hash beats version string, unknown never safe-to-skip, split-set equality/hash changes, missing cert still safe on equal bytes).
- Artifact hardening: `artifact.rs:657-767` (declared-size guard, no-write rejection of oversized entry, entry-name sanitisation, split/universal/standalone selection, ambiguous layouts, base choice).
- Force-stop/PID: `package.rs:1180-1235` (activity states, unrelated package, component normalisation, cold launch, unchanged PID rejection, restarted PID detection, no-PID wait).
- Status/intents: `package.rs:1180-1211`; `permissions.rs:387-426`; `appops.rs:213-230`.
- Paths and transfers: `files.rs:690-703` (relative path validation incl. `..`, absolute and control chars).
- CLI export policy: `commands/app.rs:2655-2929` (default/explicit/external artifact dir, in-project override, traversal, overwrite, directory refusal); integration `tests/safety.rs:586-686,688-734`.
- CLI OEM driver: `commands/app.rs:3000-3427` (single match, auto-denial, timeouts, missing button, multiple candidates, localised labels, explicit `--confirm-text`, trigger classification, fake-ADB end-to-end tap/denial/timeout).
- Schemas/catalog: `tests/schema_validation.rs:1010-1020,1042` and `tests/cli.rs:4691-4967` (confirmation flags and catalog examples).
- Install safety integration: `tests/safety.rs:582-686,688-734,825-876` (export destination policy, external artifact dir, install gate unchanged by OEM flags); `tests/cli.rs:3945-3952` (unconfirmed destructive command).
- Agent-stage comparison wiring: `commands/agent.rs:1471-1472,1539-1578` (`requires_confirmation` = APK present and `--install` absent; dry-run reports required flags).

These tests are overwhelmingly pure parsers, policy resolvers and state-machine units; they do not require a device or SDK. Device-coupled behaviour is validated with fake ADB scripts (`tests/safety.rs:736-803`, `commands/app.rs:3259-3327`), which keeps the suite deterministic while still exercising argv construction. Gap: there is no unit test that feeds a multi-signer apksigner transcript (`apk.rs:624-631`) and no end-to-end device test that proves a real force-stop produces a new PID; both are covered only by the pure `new_pid_after` tests (`package.rs:1214-1235`).

## Bugs / Risks

Confirmed defects (low severity unless noted):

1. **Stale in-code comment contradicts split hashing.** `diff.rs:94-95` says "Split APKs are listed but not pulled", but `diff.rs:140-156` pulls and hashes every split. Severity: low (documentation only; behaviour is correct and tested at `diff.rs:519-538`).
2. **OEM confirm matching can select a negative button by substring.** `commands/app.rs:1412-1440` matches when `label.contains(needle)` for labels including `"install"` and `"allow"` (`commands/app.rs:1127-1153`). A lone button such as "Don't install" contains `"install"` and yields exactly one match (`commands/app.rs:1354-1357`); the explicit denial-button guard runs only when the affirmative match list is empty (`commands/app.rs:1361-1372`), so it cannot fire. Dialog-level denial markers would usually catch "denied/cancelled" text (`commands/app.rs:1348-1353`), but a neutral prompt with a negative-labelled button is not covered. Severity: medium — this taps the wrong dialog button and aborts the install, though it does not bypass consent or delete data. Evidence: matcher at `1434-1436`, single-match dispatch at `1354-1357`, guard ordering at `1354-1372`. Suggested fix: reject candidate labels containing any `OEM_DENIAL_BUTTONS` marker *before* counting matches.
3. **State-changing launch has a bounded retry.** `package.rs:343-391` retries `am start` once after 700 ms, which conflicts with the "state-changing operations have no retry path" contract in `ARCHITECTURE.md:142-147`. It only retries on unsuccessful status/error and records a warning, but a slow first attempt that actually started the activity could be repeated. Severity: low/medium.

Risks (not proven defects):

4. `installed_package` maps any `pm path` failure to `Ok(None)` (`install.rs:672-683`), so a transient vendor failure after a successful install can be reported as `E_INSTALL_VERIFICATION_FAILED` (`install.rs:399-407`) or make `apk diff` say "not installed". Bounded timeouts (15/30 s) limit exposure.
5. Signature parsing records only `Signer #1` DN/digest (`apk.rs:624-631`); multi-signer APKs expose only one certificate identity, and `debug_signed()` inspects only that DN (`apk.rs:37-44`).
6. Transfers buffer up to 256 MiB in host memory (`files.rs:10,92-97,198-228,324-350`); bounded but can pressure low-memory hosts.
7. `process_state` reports `alive: true` with `detection: "pidof_only_best_effort"` when `ps` is unavailable (`package.rs:1084-1090`); task/activity state is explicitly best-effort (`package.rs:872`).
8. `MAX_ARCHIVE_APKS * 4` entry cap and 2 GiB budget are constants (`artifact.rs:20-21`), not configuration; unusual legitimate archives may be rejected.
9. The `.apks` selector prefers every `splits/` entry without device targeting (`artifact.rs:514-529`), so an archive containing splits for many device configs is installed wholesale; the warning at `artifact.rs:405-408` is the only mitigation. A caller needing one device's splits must extract and pass explicit paths.
10. `verify_installed` defines success as `safe_to_skip_install` (`commands/app.rs:778`), which requires split-set hash equality (`diff.rs:293-297`). A byte-identical base APK installed without the same split set fails verification even though the base certificate and hash match; this is conservative, not a correctness violation, but it can surprise consumers.
11. `install_failure` classifies any `install_failed_update_incompatible` as a signature mismatch (`install.rs:563-566`). The message and diagnosis say the certificate differs, but Android can also return this code for other incompatibilities; the raw output is retained in context (`install.rs:609`) and in `SignatureDiagnosis.install_output` (`install.rs:601`).
12. Library truncation helpers cap error context at 3000-4000 characters (`install.rs:806-811`, `package.rs:1168-1174`, `apk.rs:661-667`), but raw `install_output` inside `SignatureDiagnosis` is the full combined text (`install.rs:601`); redaction of diagnostics remains the responsibility of the output layer described in `03-core-state-runs.md`.

## Cross-references

Sibling architecture documents (some authored in parallel; use the stated topic if a filename differs): `01-workspace-build-release.md` for workspace layout, toolchain discovery and release machinery that supplies aapt2/apksigner/java; `02-core-foundation.md` for errors, redaction and shared models such as `BuildIdentity`; `03-core-state-runs.md` for `CommandSuccess`, `Risk`/physical consent, sessions and `execute_in_run!` artifact registration; `05-emulator-avd.md` for device preparation that can precede an app install; `07-ui-core.md` for `UiHierarchy`/`NodeExpectation`/`tap_expected` used by the OEM confirmation driver; `11-automation.md` for fixtures/conformance that consume installed-app state and data seeding. A sibling ADB/device document covers `AdbClient` shell/pull/push semantics; a sibling diagnostics document covers evidence artifacts; a sibling agent/report document covers `agent test` installed-build comparison (`commands/agent.rs:9,961`); a sibling desktop document covers the install UI that closes and reopens with measured identity. The root `ARCHITECTURE.md:252-265` is the intent-level summary of this area, including the `E_INSTALL_SIGNATURE_MISMATCH` never-auto-uninstall rule.

## How to extend safely

- Add new APK metadata by extending `ApkInfo` and `parse_badging` with `#[serde(default, skip_serializing_if = ...)]` fields and a parser unit test; keep `ApkInfo::build_identity` in sync (`apk.rs:46-99,474-511`).
- Add a verification rule as a new `VerifyCheck` in `verify` with normalised comparison and a test, not a new error code (`apk.rs:280-358`).
- Add an install gate in the preflight block (`install.rs:147-258`) and return an existing `ErrorCode`; add a CLI plan field in `commands/app.rs:951-1018` so `--dry-run` stays truthful.
- Never add an implicit uninstall or data clear. Destructive paths must require `confirmed` in the library (`install.rs:129-146`) and `ctx.yes` plus `Risk` consent in the CLI.
- New file-transfer operations must reuse `validate_relative`, `require_debuggable`, `MAX_STREAM_BYTES`, `shell_quote` and `write_atomic`, and report checksum verification in `AppFileTransfer` (`files.rs:76-430`).
- Change split selection only together with `select_archive_entries`, `load_directory`, `split_install_args` and their tests (`artifact.rs:113-265,507-586`; `install.rs:528-549`), and keep base-first argv ordering.
- For OEM dialog changes, keep the driver on `UiManager::tap_expected` with a fresh `NodeExpectation`, fix the substring guard noted above first, and add both pure-tracker and fake-ADB tests (`commands/app.rs:1331-1672,3000-3427`).
- Run the `genericity` integration test, `cargo fmt --check`, clippy with `-D warnings` and the workspace tests after any change (root `ARCHITECTURE.md:311-313`).
