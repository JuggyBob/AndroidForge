# 15 — Desktop cockpit, test support and test infrastructure

**Scope.** `desktop/` in full (egui app, state, backend CLI runner/locator/process manager/update/evidence/project, views, components, dialogs, models, theme, fonts, assets and smoke harness); `crates/androidforge-test-support`; integration/schema test infrastructure (`crates/androidforge-cli/tests/{cli,safety,schema_validation,frames_schema}.rs`, all `crates/*/tests/*`); top-level `tests/` PowerShell gates; `examples/` and `case-studies/`.

> **Code is truth; docs can be stale.** Every claim below was verified against source at the cited `file:line`. The root overview is `ARCHITECTURE.md` (313 lines); there is **no** `docs/ARCHITECTURE.md` (the task prompt's path does not exist). Prose in `ARCHITECTURE.md:163–202`, `desktop/README.md:7–9,43–59` and `tests/README.md:1–37` describes intent; where intent and code disagree, the code anchors in §7 win. No secrets, tokens or personal identifiers are reproduced here.

Verification method: source files were read and line-numbered directly; no builds, tests, emulators, devices or commits were run while producing this document. Line counts are snapshots and will drift as the branch changes; re-check cited ranges before acting on a finding.

## 1. File inventory (relative path, total lines, role)

Line counts use full file line counts (including blank lines); generated binary artifacts are counted as files, not meaningful "lines".

### 1.1 Desktop application

| File | Lines | Role |
| --- | ---: | --- |
| `desktop/Cargo.toml` | 53 | Binary manifest; eframe 0.37/glow, ureq, zip, sha2, windows-sys ToolHelp/Threading; dev-dep `tempfile` (`52–53`). |
| `desktop/build.rs` | 6 | Embeds Windows icon resource via `embed-resource`. |
| `desktop/README.md` | 65 | User-facing feature/cancellation/test summary; read as claims, not controls. |
| `desktop/src/lib.rs` | 14 | Public module surface: `app`, `backend`, `components`, `dialogs`, `fonts`, `models`, `platform`, `state`, `theme`, `views`; global `allow(dead_code)` at `1`. |
| `desktop/src/main.rs` | 92 | `--help`/`--version`, `--page <name>` parsing (`20–38,55–79`), eframe window; help explicitly states all operations go through the CLI sidecar (`11`). |
| `desktop/src/app.rs` | 801 | `App` struct (`29–92`), construction/persistence (`99–203,694–699`), CLI connect/probe (`205–251`), invocation factories and event thread (`375–399`), all list refreshes (`447–592`), polling (`594–639`), frame loop (`701–798`). |
| `desktop/src/app/actions.rs` | 1025 | User-intent implementations: run/triage/evidence (`19–137`), APK preview (`139–198`), `start_operation` (`200–238`), `poll_operation` (`240–368`), confirmations incl. CLI replacement (`370–581`), reconciliation (`600–629`), maintenance/matrix/bundle/comparison/cleanup (`631–1025`). |
| `desktop/src/app/events.rs` | 722 | `mpsc` drain (`13–17`) and exhaustive `AppEvent` handling (`19–609`), update events (`355–396`), helper predicates and log merge (`610–722`). |
| `desktop/src/app/live.rs` | 467 | Live logcat and inspector driver: session choice, bounded polling (`75–87,199–228`), CLI calls for peek/frame/hierarchy/performance/UI actions (`89–127,166–198,230–422`), semantic selector args (`433–450`). |
| `desktop/src/app/setup.rs` | 224 | Onboarding completion/restart (`165–175`), update check/stage (`177–201`), releases link (`203–205`), workspace/CLI path changes (`207–223`). |
| `desktop/src/state.rs` | 952 | `Page` (15 pages, `23–79`), settings (`114–151`), `CliState`/`DataState`/`RefreshState` (`153–209`), run/evidence/operation state (`211–334`), confirmations (`336–411`), all feature-state structs (`456–739`), toasts (`741–815`), `UiError` (`817–885`), `AppEvent` enum (`887–952`). |
| `desktop/src/models.rs` | 1299 | Serde DTOs for CLI results: `Envelope`/`ErrorBody` (`6–59`), catalog/doctor/devices/sessions (`61–489`), reports/evidence/manifests (`497–667`), fixtures/hooks/project config (`669–765`), APK/install identity (`779–837`), comparison/flaky/frames/logcat/UI/performance/reconcile/maintenance (`839–1260`), model tests (`1262–1299`). |
| `desktop/src/components.rs` | 1265 | Reusable egui widgets: sidebar/topbar (`11`,`341`), tables/cards/banners (`442–720`), refresh/buttons (`720–928`), path blocks,KV grids, copy, sparklines (`937–1265`). |
| `desktop/src/dialogs.rs` | 1070 | Settings (`20–222`), confirmation incl. `InstallCli` (`223–403`), install (`404–609`), session/attach/run forms (`610–919`), error dialog (`920–987`), toasts (`988–1070`). |
| `desktop/src/theme.rs` | 657 | Palette and theme application (`15–69,98–225`), fonts setup (`71–97`), status colors/labels (`301–330`), icon textures and painted nav glyphs (`336–657`). |
| `desktop/src/fonts.rs` | 190 | Bundled font choices (`25–81`), labels (`82–94`), `apply` and preview (`95–190`); OFL licenses under `assets/fonts/`. |
| `desktop/src/platform.rs` | 53 | Native title-bar theming (`apply_titlebar`), platform chrome integration. |
| `desktop/src/backend/mod.rs` | 76 | `DesktopError` variants (`16–76`): not-found/spawn/timeout/exit/invalid-JSON/unsupported-schema/version-mismatch/CliError, path/network/verification/update/evidence/IO/serde errors. |
| `desktop/src/backend/cli_locator.rs` | 209 | `CliResolution`/`CliSource` (`5–30`), ordered `resolve` (`32–97`), install/dev candidates (`105–161`), platform binary names (`163–177`), unit tests (`179–209`). |
| `desktop/src/backend/cli_runner.rs` | 225 | `Invocation` builder (`11–51`), `CliOutput::require_success` (`61–69`), `Command` construction with `--json`/`--project`/hidden console (`83–102`), bounded run with pipe threads/timeout/kill (`104–164`), `version` (`174–198`), 16 MiB capture cap (`201–209`). |
| `desktop/src/backend/compatibility.rs` | 63 | Exact version equality + `schema list` probe (`15–45`), `CliInfo`, schema-shape test (`47–63`). |
| `desktop/src/backend/json_parser.rs` | 87 | Envelope constants, strict schema check (`7–33`), typed result extraction (`35–38`), structured error promotion (`40–52`), three unit tests (`54–87`). |
| `desktop/src/backend/process_manager.rs` | 321 | Streaming operation lifecycle (`13–185`), Windows process-tree termination with ToolHelp snapshot and `taskkill /T /F` fallback (`187–283`), non-Windows `kill -TERM -pid` (`285–292`), two Windows unit tests (`294–321`). |
| `desktop/src/backend/evidence.rs` | 295 | `safe_join` path containment (`37–71`), 2 MiB head/tail preview (`73–110`), manifest SHA-256 verification (`112–205`), XML formatting (`207–254`), truncation (`256–266`), three tests (`268–295`). |
| `desktop/src/backend/project.rs` | 173 | Project discovery/loading (`34–145`), bounded walk depth 3/500 visited with directory denylist (`93–133`), two tests (`147–173`). |
| `desktop/src/backend/update.rs` | 380 | Release asset constants (`9–13`), GitHub latest check (`62–121`), semver-ish comparison (`123–137`), checksum parsing/URL allow-list/download (`139–197`), staging/verification (`206–272`), install/rollback (`274–323`), five tests (`325–380`). |
| `desktop/src/views/mod.rs` | 69 | Page dispatcher for all 15 pages and shared formatting. |
| `desktop/src/views/{setup,tools,overview,context,matrix,devices,sessions,ownership,runs,triage,compare,logcat,inspector,maintenance,operations,run_details,settings}.rs` | 936,314,326,395,252,390,338,280,178,862,344,322,782,326,146,620,475 | One `show(app, ui)` per page plus local panels; `setup.rs:430–493` read-only repair plan, `626–703` updates; `settings.rs:396–456` updates card; `run_details.rs:256–575` evidence preview; `operations.rs:9` streaming output/cancel. |
| `desktop/tests/backend.rs` | 213 | Rust integration harness: compiles a mock CLI with `rustc` (`16–47`, source `169–213`), probing/JSON/error/timeout/streaming/cancel tests (`49–167`). |
| `desktop/tests/README.md` | 40 | GUI smoke-harness contract and explicit non-goals. |
| `desktop/tests/smoke.ps1` | 430 | Windows release gate: version parity (`53–65`), 15-page list (`67–83`), window capture/UIA helpers (`85–261`), isolated home and process lifecycle (`263–405`), JSON summary (`407–430`). |
| `desktop/assets/icon.svg`, `icon.png`, `icon.ico`, `icon.rc`, `generate_icon.py` | 46, binary, binary, 1, 84 | Window/executable identity and generator. |
| `desktop/assets/fonts/OFL-Inter.txt`, `OFL-JetBrainsMono.txt`, `Inter-Variable.ttf`, `JetBrainsMono-Variable.ttf` | 93,93,binary,binary | Bundled fonts and licenses. |

### 1.2 Test support and integration tests

| File | Lines | Role |
| --- | ---: | --- |
| `crates/androidforge-test-support/Cargo.toml` | 16 | `publish = false`, single bin `fake-android-tool`, no dependencies (`12–16`). |
| `crates/androidforge-test-support/src/main.rs` | 4 | **Placeholder only**: prints `fake tool placeholder` and exits 1. |
| `crates/androidforge-cli/tests/cli.rs` | 6240 | Largest CLI integration suite: `assert_cmd` binary helper (`8–10`), fake-empty-ADB (`12–42`), NDJSON/stats helpers (`44–78`), envelope/help/profile/agent/report/build/frames/UI/scenario/redaction/JSONL tests (`80–6193`). |
| `crates/androidforge-cli/tests/safety.rs` | 1980 | Physical-device gate suite; fake ADB emitting one physical serial (`741–782`), `run_device_json` (`784–803`), `assert_blocked` (`805–823`), gate tests (`70–740,827–1980`). |
| `crates/androidforge-cli/tests/schema_validation.rs` | 1137 | Schema registry loader/validator (`7–28`), temp adapter + `run_json` (`30–54`), payload builders and schema tests (`56–1137`). |
| `crates/androidforge-cli/tests/frames_schema.rs` | 126 | `frames.schema.json` validator (`10–24`), synthetic gfxinfo (`26–44`), classification tests (`46–126`). |
| `crates/androidforge-core/tests/genericity.rs` | 64 | Scans all `crates/*/src/**/*.rs` for app-specific tokens (`4–14,16–64`). |
| `crates/androidforge-process/tests/runner.rs` | 70 | Bounded process capture, Unicode/space path, timeout and output-cap tests (`5–70`). |
| `crates/androidforge-ui/tests/a11y.rs` | 107 | Synthetic hierarchy + in-memory pixels; no device/ADB (`1–4,12–107`). |

### 1.3 PowerShell gates, examples and case studies

| File / group | Lines | Role |
| --- | ---: | --- |
| `tests/README.md` | 37 | Gate matrix (`7–13`), safety contract (`27–37`). |
| `tests/long-horizon.ps1` | 247 | Disposable AVD soak; isolated `ANDROIDFORGE_HOME` (`49–51`), health/perf/record/bundle (`95–200`), stops only its own session (`216`). |
| `tests/real-device.ps1` | 384 | Physical-device read-only pass; refuses emulator serials (`32`), opt-in test APK with `--allow-physical-mutation` (`291–317`), non-destruction statement (`378`). |
| `tests/upgrade-rollback.ps1` | 163 | Installer upgrade/rollback and state preservation; version normalization (`29`), isolated home/project (`38–52`). |
| `tests/fault-injection.ps1` | 158 | Stale locks/corrupt JSON/concurrent writers, no device (`8–12`), isolated home (`35–46`). |
| `tests/supply-chain.ps1` | 104 | License inventory, duplicate versions, wildcard scan, optional audit/deny. |
| `tests/mcp-smoke.ps1` | 173 | MCP stdio requests, resources/tools/schemas checks (`131–143`). |
| `examples/README.md` (+ `project.toml`, `.androidforge/**`, `conformance/release_smoke.py` for `CalcSuite` 51/13/31/53, `DiscountHunter` 83/14/33/1/154, `IronPulse` 81/14/23/1/20/198) | 76 + listed | Project adapters/fixtures/hooks/conformance scripts; not linked into Rust binaries (`examples/README.md:3`). |
| `examples/IronPulse/.artifacts/runs/**`, `examples/DiscountHunter/.artifacts/runs/**` | 395 files, 307 files (≈1.19M / 0.73M text lines, binaries included) | Generated run evidence retained in-tree; provenance-only inventory (not individually enumerated). |
| `case-studies/README.md`, `CalcSuite-smoke/README.md`, `DiscountHunter-smoke/README.md`, `IronPulse-smoke/README.md` | 15,52,58,52 | Curated run summaries; README claims raw runs are not published (`3–6`). |
| `case-studies/{CalcSuite,DiscountHunter,IronPulse}-smoke/**` | 20/68/49 files (≈6.9k/149k/74k lines) | Committed `manifest.json`, `metadata.json`, `report.json`, logs, dumpsys, UI XML, screenshots, recordings; provenance-only inventory. |

## 2. Architecture: how the desktop drives the CLI

### 2.1 Process topology and startup

The desktop is a second binary, not a CLI library (`ARCHITECTURE.md:163–169`; `desktop/src/main.rs:1–53`). It is a GUI shell: `--version` prints `androidforge-desktop <version>` (`main.rs:16–19`), all Android work is delegated to `androidforge.exe` via argv arrays (`backend/cli_runner.rs:83–102`). `App::new_with_page` loads `DesktopSettings` from eframe storage under `androidforge.desktop.settings` (`app.rs:27,100–104`), applies theme/fonts/icon (`106–113`), creates the mpsc event channel (`114`), defaults the page to Overview or Setup based on onboarding (`188–195`), optionally kicks off an update check (`196–198`), and calls `connect` synchronously (`187`).

`connect` (`app.rs:205–251`) resets `CliState`, calls `cli_locator::resolve` (`212`), builds `CliRunner`, and calls `compatibility::probe` (`223`). On success it sets `runner`, records resolution, and fans out read-only refreshes: projects, doctor, devices, sessions, runs, maintenance, selected project, plus run reconciliation (`229–238`). On any failure it stores a user-readable error, keeps the resolution for repair, and forces the Setup page when onboarding is incomplete (`243–249`). `operation_blocks_actions()` is simply `active_operation()` (`292–301`); refreshes are pinned while an operation runs (`app.rs:594–597`).

### 2.2 App state, actions, events

`Page` covers exactly 15 pages (`state.rs:23–79`) matching the smoke harness list (`smoke.ps1:67–83`). Cached CLI data lives in `DataState<T>` with `value/updated/error/loading` (`state.rs:161–187`); deduped async refreshes are tracked by `RefreshKind` in a `HashSet` (`189–209`). `OperationState` holds an `OperationHandle`, `OperationKind`, line buffer, outcome and cancel flag (`322–334`); `OperationKind::cancellable()` is restricted to Fixture/Conformance/Hook/Install (`291–296`) while lifecycle operations are marked `is_setup_lifecycle` (`298–307`). `ConfirmAction` enumerates every destructive intent including `InstallCli` (`336–363`) and reports `destructive()` (`396–410`).

Background work uses one pattern: clone the `CliRunner`, build an `Invocation`, spawn a thread via `spawn_event`, and send a typed `AppEvent` plus `ctx.request_repaint()` (`app.rs:388–399`; refreshes at `447–592`). `drain_events` drains `event_rx` on the UI frame (`events.rs:13–17`); `handle_event` removes the in-flight marker, stores value/error and timestamps (`19–120`), with staleness checks on project/run selection (`90–107`). `UiError` converts CLI `ErrorBody` and operation outcomes into code/message/suggestions/context/artifacts (`state.rs:817–885`). Poll loops run before rendering (`app.rs:707–711`): `poll_operation` (`actions.rs:240–368`), `poll_refresh` (`app.rs:594–639`, doctor 60 s, devices/sessions 4 s, runs 6 s, maintenance 15 s), `poll_logcat` and `poll_inspector` (`live.rs:75–87,199–228`).

`execute_confirmation` is the single mutation choke point (`actions.rs:370–581`): cancellation sets the flag and calls `handle.cancel()` (`375–390`); session lifecycle, install, fixture, conformance, hook and cleanup actions build explicit CLI argv arrays (`391–556`); CLI replacement runs on a background thread (`560–579`). After an operation finishes, `poll_operation` emits toasts, builds error dialogs, refreshes dependent lists, reconciles cancelled runs (`actions.rs:270–358`) and opens run details from the CLI-supplied `run_id` (`359–366`) — never from process exit alone.

### 2.3 CLI locator, runner, protocol validation

`cli_locator::resolve` order (`cli_locator.rs:32–97`) is: explicit configured path (must be a file, `33–43`), executable adjacent to the desktop (`46–55`), development candidates under `target/{release,debug}` and `ANDROIDFORGE_WORKSPACE` (`57–67,132–161`), Windows install directories (`69–79,105–130`), then `PATH` (`81–94`). Failure returns `CliNotFound { searched }` with the full attempted list.

`CliRunner::command` prepends `--json`, optionally `--project`, sets cwd, pipes stdout/stderr, nulls stdin unless supplied, and hides the console on Windows (`cli_runner.rs:83–102,211–219`). `run` spawns the child, writes optional secret-bearing stdin, reads both pipes on dedicated threads, polls `try_wait` every 20 ms against the invocation deadline, kills the process tree on timeout, and parses the envelope (`104–164`). A nonzero exit with unparseable stdout becomes `CliExit` (stderr preferred, `143–156`); parseable non-success envelopes become `CliError` via `error_from_envelope` (`json_parser.rs:40–52`). `run_success` enforces `status == "success"` (`cli_runner.rs:166–172`).

`parse_envelope` requires valid JSON and `schema_version == ENVELOPE_SCHEMA_VERSION` (1), else `UnsupportedSchema` (`json_parser.rs:7–33`); `parse_result` deserializes `envelope.result` into the typed DTOs in `models.rs` (`35–38`). `compatibility::probe` demands **exact** CLI/CARGO_PKG_VERSION equality and a `schema list` result containing `androidforge.schema.json` before enabling any action (`compatibility.rs:15–45`; `CliInfo.report_schema` is fixed at 1, `43`).

### 2.4 Process manager and cancellation

`spawn_operation` builds the same `Command` as `run`, captures PID, spawns stdout/stderr reader threads that emit line events and enforce an 8 MiB cap, and waits in a dedicated thread (`process_manager.rs:56–185`). `OperationOutcome` records success only when the exit status is successful **and** the envelope says success **and** `cancelled == false` (`102–106`). `OperationHandle::cancel` sets the atomic flag and calls `kill_process_tree(pid)` (`45–49`). Windows uses a ToolHelp snapshot, builds a parent→children map, and terminates descendants deepest-first via `TerminateProcess`, falling back to `taskkill /PID … /T /F` (`187–283`). Non-Windows shells out to `kill -TERM -<pid>` (`285–292`). Cancellation never calls `session stop`/`session release`; the UI reconciles the open run as `cancelled` (`actions.rs:356–358,613–629`).

### 2.5 Update and repair flow

Release contract constants are `CLI_ASSET = androidforge-cli-windows-x86_64.zip`, `DESKTOP_ASSET = androidforge-desktop-windows-x86_64.zip`, `CHECKSUMS_ASSET = SHA256SUMS.txt`, repository `JuggyBob/AndroidForge` (`update.rs:9–13`). `check_latest` calls the GitHub releases API with a 15 s timeout and 8 MiB body cap, maps 403 to a rate-limit message, trims a leading `v`, notes prereleases/empty assets, and locates CLI/desktop assets by exact name (`62–121`). `version_is_newer` parses up to three numeric components (`123–137`).

The repair path is deliberate: UI triggers `check_updates`/`stage_cli_update` (`app/setup.rs:177–201`; also `views/settings.rs:396–456`, `views/setup.rs:626–703`); `stage_cli_update` downloads `SHA256SUMS.txt`, verifies the CLI archive hash, extracts `androidforge.exe` (≤100 MiB), validates its `--version` equals the advertised release, and keeps the staging temp dir (`update.rs:206–272`). `AppEvent::CliUpdateStaged` records the staged path and raises `ConfirmAction::InstallCli` (`events.rs:355–382`); `execute_confirmation` calls `install_staged_cli` on a worker, which renames the old executable to `.exe.bak-<timestamp>`, copies the staged file, re-validates `--version`, and restores the backup on copy/validation failure (`actions.rs:560–579`; `update.rs:274–323`). Success re-runs `connect` (`events.rs:383–396`).

### 2.6 Evidence, views and live surfaces

`safe_join` rejects absolute paths and non-normal components and canonicalizes under the run directory (`evidence.rs:37–71`); `read_text_preview` returns a 2 MiB head/tail preview with an omission marker (`73–110`); `verify_manifest` hashes each manifest entry with SHA-256 and counts ok/missing/mismatch/unreadable (`117–205`). `open_run` uses `report show` + `report path`, checks `report.json` exists, then builds previews and manifest status (`actions.rs:19–84`); evidence text requests go through `safe_join` (`117–137`).

Views are thin renderers over `App` state: `views/mod.rs:24` dispatches pages; `views/run_details.rs:256–575` renders artifact/raw tabs, `views/inspector.rs:138–782` renders frame/hierarchy/performance, `views/triage.rs:9–862` renders failure/diagnosis/recurrence/bundle panels, `views/setup.rs:430–493` renders **read-only** repair plans. Shared widgets live in `components.rs:11–1265`, modal/toast rendering in `dialogs.rs:11–1070`, palette/theme in `theme.rs:98–330`, fonts in `fonts.rs:95–190`. Live logcat peeks are bounded by `--lines`, `--level`, `--since` and a 20 s timeout (`live.rs:89–127`); inspector actions use semantic selectors only and coalesce hierarchy captures to avoid concurrent UIAutomator dumps (`155–164,433–450`).

### 2.7 Test fixtures and harness conventions

- **Mock CLI (desktop):** `desktop/tests/backend.rs:16–47` compiles an inline Rust source (`169–213`) with `rustc`, caching it in `OnceLock`; the fake emits static envelopes for `--version`, `schema`, `devices`, `fail`, `badjson`, `hang` (60 s sleep) and `stream`, with stderr kept separate.
- **Fake ADB (CLI tests):** platform-specific scripts — `.cmd` on Windows, `chmod 755` shell on Unix — written into `tempfile` dirs (`cli.rs:16–42`; `safety.rs:741–782`). The safety fake reports one synthetic physical serial so gates are exercised without hardware (`safety.rs:7,784–803`); `assert_blocked` checks `E_PHYSICAL_DEVICE_MUTATION_BLOCKED` and the suggested flag (`805–823`).
- **Isolation:** tests set `ANDROIDFORGE_HOME` to a temp dir and remove `ANDROIDFORGE_SESSION` (`schema_validation.rs:42–54`; `cli.rs:5726–5742`; `safety.rs:21–68`); device tests set `ANDROIDFORGE_ADB` and pass `--serial` (`safety.rs:784–795`). PowerShell gates do the same with a timestamped `target/<gate>/` evidence dir (`tests/README.md:36–37`).
- **Schema harness:** `schema_dir()` resolves `<repo>/schema`, `jsonschema::validator_for` compiles each document, and `validate()` panics with the payload on rejection (`schema_validation.rs:7–28`; `frames_schema.rs:10–24`). Payloads are a mix of CLI output via `run_json` (`schema_validation.rs:122–1085`) and synthetic builders (`201–478`).
- **PowerShell gates:** `tests/*.ps1` are local release gates, not `cargo test` (`tests/README.md:3–5`); evidence is JSON summaries plus per-command stdout/stderr files; examples/case-studies supply real adapter data and curated historical reports.

### 2.8 End-to-end traces (verification aid)

- **Read refresh:** `ui()` (`app.rs:701–709`) → `poll_refresh` checks `in_flight` and intervals (`594–639`) → `refresh_devices` inserts `RefreshKind::Devices`, clones runner, builds `Invocation` (`463–477`) → `spawn_event` runs `run_result::<DeviceList>` on a worker (`388–399`,`681–692`) → `AppEvent::Devices` clears the in-flight marker and stores value/error (`events.rs:33–44`) → view reads `DataState.value` (`views/devices.rs:9–120`). No CLI result bypasses the envelope parser.
- **Destructive operation:** view calls `App::confirm(ConfirmAction::Fixture {..})` (`actions.rs:596–598`) → `dialogs.rs:223–403` renders a destructive confirmation → `execute_confirmation` builds `["fixture","run",name,"--session",id,"--yes"]` via `project_invocation` (`actions.rs:465–489`) → `start_operation` rejects overlapping work and calls `spawn_operation` (`200–238`) → `poll_operation` streams lines, tolerates up to 10 k (`240–264`), surfaces `UiError`, refreshes runs/sessions and reconciles cancelled runs (`270–358`) → `operations.rs:9` shows the bottom output panel (`app.rs:743–756`).
- **Repair:** `check_updates` (`app/setup.rs:177–183`) → `check_latest` validates API JSON and asset names (`update.rs:62–121`) → `stage_cli_update` (`app/setup.rs:185–201`) → download/checksum/extract/version-verify (`update.rs:206–272`) → `CliUpdateStaged` raises confirmation (`events.rs:355–382`) → `install_staged_cli` backs up and rolls back (`update.rs:274–323`) → `CliUpdateInstalled` reconnects (`events.rs:383–396`).
- **Failure path:** nonzero exit + invalid stdout → `CliExit` (`cli_runner.rs:143–156`); parseable error envelope → `CliError` (`json_parser.rs:40–52`); schema drift → `UnsupportedSchema` (`json_parser.rs:27–31`); version drift → `VersionMismatch` (`compatibility.rs:18–23`); each is rendered as `UiError` or a Setup-page message (`state.rs:830–885`; `app.rs:243–249`), never as a silent success.

## 3. Public contracts

1. **Desktop/CLI version match:** `CliRunner::version()` strips a leading `androidforge ` (`cli_runner.rs:174–198`); desktop compares the remainder byte-for-byte with its own `CARGO_PKG_VERSION` (`compatibility.rs:15–23`). Mismatch yields `DesktopError::VersionMismatch` and no runner; smoke harness repeats the same comparison externally (`smoke.ps1:53–65`).
2. **Envelope/schema contract:** every CLI call must emit one JSON envelope with `schema_version == 1`, `status`, `command`, `exit_code`, optional typed `result`/`error`, artifacts and duration (`models.rs:6–30`; `json_parser.rs:7–33`). `schema list` must include `androidforge.schema.json` (`compatibility.rs:30–38`); the CLI registry embeds 38 schemas via `doctor.rs:1634–1789` (tested at `schema_validation.rs:95–111,847–938`). Unknown schemas fail closed.
3. **Update assets:** exact GitHub asset names and URL host prefix (`update.rs:9–13,167–175`); SHA-256 from `SHA256SUMS.txt` must match the archive, and the staged binary must report the release version (`update.rs:139–165,226–271`). Asset-name contract is pinned by a unit test (`update.rs:373–379`).
4. **Test harness conventions:** `Command::cargo_bin("androidforge")` + `--json` (`cli.rs:8–10`; `g1_json` at `5726–5742`); isolated `ANDROIDFORGE_HOME`, removed `ANDROIDFORGE_SESSION`, injected `ANDROIDFORGE_ADB` for device paths; temp adapters with `adapter_version = 1` (`schema_validation.rs:30–40`); `--dry-run`/`--yes` gates and explicit physical-mutation flags (`safety.rs:1024–1134`; `tests/real-device.ps1:291–317`); no real device for default runs (`tests/README.md:7–13`).

## 4. Invariants and safety properties

- **No CLI reimplementation:** the desktop owns only preferences and UI state; device, install, UI, fixture, report and maintenance semantics stay in the CLI (`desktop/README.md:7–9`; all `Invocation` construction sites in §2). It does not fabricate success: operations require both exit success and envelope success (`process_manager.rs:102–106`), and run details require CLI-provided paths/IDs (`actions.rs:19–84,359–366`).
- **Bounded subprocesses:** argv arrays (no shell string), `--json`, 15–180 s timeouts per call, hidden consoles, 8/16 MiB capture caps, 10 k-line UI buffer (`cli_runner.rs:83–102,201–209`; `process_manager.rs:11,143–185`; `actions.rs:262–264`).
- **Cancellation discipline:** only install/fixture/conformance/hook are cancellable; process trees are terminated deepest-first on Windows with `taskkill` fallback; no session/emulator teardown is issued by cancel; unfinished runs are reconciled as `cancelled` (`state.rs:291–307`; `process_manager.rs:187–283`; `actions.rs:356–358`; `README.md:50–59`).
- **Validated JSON/schema:** every envelope is parsed and schema-checked before typed use; structured error codes/suggestions are preserved rather than flattened (`json_parser.rs:10–52`; `state.rs:830–885`).
- **Path and secret hygiene:** evidence reads are confined to the run dir (`evidence.rs:37–71`); wireless pairing codes go through stdin with `--code-stdin`, never argv or operation command text (`actions.rs:697–711`; `cli_runner.rs:17,93–97`); secret discovery reports kinds/previews marked `REDACTED`, never values (`cli.rs:5744–5809`).
- **Tests do not touch physical devices by default:** all Rust integration tests use temp homes and fake ADB; the physical harness requires an explicit serial, refuses emulator serials, and only passes `--allow-physical-mutation` for an opt-in test APK absent beforehand (`tests/README.md:27–37`; `tests/real-device.ps1:32,291–317`).

## 5. Tests that cover this area (anchors)

- Desktop backend: version/schema probe `desktop/tests/backend.rs:49–54`; typed results/stderr `:56–66`; structured errors `:68–81`; invalid JSON `:83–89`; timeout `:91–99`; streaming `:101–129`; cancellation `:131–158`; locator `:160–167`.
- Desktop unit tests: locator `cli_locator.rs:179–209`; schema shape `compatibility.rs:53–63`; envelope parse/reject `json_parser.rs:54–87`; evidence path/XML/truncation `evidence.rs:268–295`; project discovery `project.rs:147–173`; process-tree kill `process_manager.rs:294–321`; version/checksum/rollback/asset names `update.rs:325–380`; model DTOs `models.rs:1262–1299`; CLI `--page` parse `main.rs:81–92`.
- CLI protocol/profiles: `cli.rs:80–95` version/help without SDK, `:95–118` structured invalid command, `:118–154` `schema list/show`, `:154–194` config validation, `:194–221` capabilities/doctor, `:332–548` profiles/aliases/brief errors, `:594–722` synthetic sessions and advisories, `:1396–1544` recurrence/bundle, `:1943–2310` frames/capture/assert dry runs and fake ADB, `:2798–3335` UI observe/bounds/wait, `:3739–4695` E1/E2 matrix/fixture/scenario, `:5007–5363` maintenance and contrast, `:5363–5713` scenario runs, `:5744–6193` secrets/redaction/JSONL/stats/fields.
- Safety gates: `safety.rs:70–132` scenario risk, `:132–310` session GC, `:311–472` physical flags/catalog/build/bounds, `:473–740` bundle/adapter/export, `:827–1242` audit/input/network/fixture gates, `:1242–1740` shell allowlist/mutation grant/dry run/logcat redaction/aliases/date-wm rejection, `:1775–1980` performance guard.
- Schema/frames: `schema_validation.rs:56–200,370–510,591–1137`; `frames_schema.rs:46–126`.
- Cross-crate: process runner `crates/androidforge-process/tests/runner.rs:5–70`; genericity `genericity.rs:16–64`; a11y `a11y.rs:27–107`.
- GUI/gates: `desktop/tests/smoke.ps1:273–430`; `tests/*.ps1` per matrix in `tests/README.md:7–13`.

## 6. BUGS / RISKS

| ID | Sev | File:line | Evidence and impact |
| --- | --- | --- | --- |
| B1 | **High (non-Windows)** | `desktop/src/backend/process_manager.rs:285–292`, `cli_runner.rs:123–135,187–199` | `kill -TERM -<pid>` targets a process **group**, but `Command` in `cli_runner.rs:83–102`/`process_manager.rs:69–70` never creates a new group/session. On Linux/macOS the signal commonly fails, so timeouts and cancellation do not terminate a hung CLI; `desktop/tests/backend.rs:91–99,131–158` would expose this if run on those platforms. |
| B2 | Medium | `desktop/src/backend/process_manager.rs:56–131` | `Invocation.timeout` is never used by `spawn_operation` (compare `cli_runner.rs:27,127`). Cancellable operations created in `actions.rs:442–555` can run indefinitely; only explicit user cancel stops them. No operation-timeout test exists. |
| B3 | Medium | `desktop/src/backend/update.rs:309–322` | Installed `--version` is read into `version` then discarded (`let _ = version;`); only successful exit is validated. Staging checks equality at `:263–269`, but a file changed between stage and install passes. The rollback test at `:358–371` covers only an invalid executable, not a wrong version. |
| B4 | Medium | `desktop/tests/smoke.ps1:264–265` vs `cli_locator.rs:32–97` | The harness sets `ANDROIDFORGE_EXE`, but the locator never reads it. With an explicit non-adjacent `-CliPath`, the smoke version check validates one binary while the desktop resolves another; a mismatch forces Setup (`app.rs:243–249`) and can fail page checks for the wrong reason. |
| B5 | Medium | `crates/androidforge-test-support/src/main.rs:1–4`; `cli.rs:16–42,1797–1834,2211–2261,2805–2858,3739–3778,4712–4778`; `safety.rs:741–782,1242–1295,1775–1840` | `fake-android-tool` is a stub that always exits 1 and has no consumers; each suite hand-rolls a different fake ADB. Gaps: no device-state model, no multi-process trees for cancellation, no stdin/pairing simulation, no report/manifest corruption injection, no daemon/stdio-inheritance behavior. |
| B6 | Medium (flake risk) | `desktop/tests/backend.rs:92–99,131–158,101–129`; `process/tests/runner.rs:37–53`; `smoke.ps1:20–21,284–344` | Fixed timing assumptions: 250 ms timeout, 500 ms pre-cancel sleep, 100×20 ms polling, 8 s UIA deadline + up to 5×700 ms screenshot retries, 20 s page deadline. Loaded CI or slow GUI sessions can fail nondeterministically; no deadline extension/backoff policy. |
| B7 | Medium (privacy/doc mismatch) | `case-studies/README.md:3–6`; `case-studies/IronPulse-smoke/conformance-run/report.json:61,86,90,95`; `examples/*/.artifacts/runs/**` | README says raw runs are intentionally not published, yet committed reports contain absolute host build/project paths, emulator identifiers and raw logcat/dumpsys artifacts (plus hundreds of thousands of lines under `examples/`). No secret values were found in the cited report fields, but machine-path/identifier disclosure contradicts policy. |
| B8 | Medium (UI freeze) | `app.rs:187,205–251`; `compatibility.rs:15–45`; `cli_runner.rs:174–198` | `connect`/`probe` run two CLI processes synchronously on the UI thread; `--version` uses `Command::output()` with no timeout, `schema list` has a 15 s timeout. A stalled CLI blocks the GUI at startup and on reconnect. |
| B9 | Low | `compatibility.rs:30–44`; `doctor.rs:1634–1789` | Probe checks only *presence* of `androidforge.schema.json` and hardcodes `report_schema = 1`; it does not compare the CLI's full 38-schema registry or any reported report-schema version. A same-version CLI with a reduced/altered registry passes. Envelope version is still checked strictly (`json_parser.rs:27–31`). |
| B10 | Low | `desktop/src/backend/evidence.rs:73–110`; `case-studies/**/logs/**` | Desktop raw-text previews show file content verbatim; redaction is a CLI concern (`cli.rs:5744–5810`). If an adapter disables redaction, the Run Details Raw tab can display unredacted log content. |
| B11 | Low | `desktop/src/backend/update.rs:242–247,270–271` | `staging.keep()` intentionally leaks the temp directory containing the staged executable after a successful install; no cleanup path. |
| B12 | Low | `desktop/README.md:17–19` vs `cli_locator.rs:32–69` | README lists "beside desktop" before "configured path"; code checks the configured path first. Root `ARCHITECTURE.md:180–183` has the correct order. |
| B13 | Low | `desktop/tests/backend.rs:31–37`; `desktop/src/lib.rs:1`; `app/events.rs:722` | Test harness requires `rustc` at test time (non-hermetic); workspace-wide `allow(dead_code)` and shims such as `_keep_update_import` can hide unused/dead code from reviews. |
| B14 | Low (hang vector) | `cli.rs:12–14` | Comment documents that a real ADB daemon inheriting captured stdio keeps `Command::output()` open. Any new test that omits `fake_empty_adb` can hang indefinitely; there is no global per-test timeout guard. |

If a future audit finds none of the above, replace this table with "None found" plus a residual-risk list; do not silently drop it.

## 7. Cross-references

- Root `ARCHITECTURE.md:163–202` — desktop layer summary; `:204–217` run/report model consumed by evidence views; `:298–305` process control; `:307–309` redaction; `:311` CI recommendation (not proof of enforcement).
- `docs/architecture/01-workspace-build-release.md` — workspace graph, CI/build gates and the release-asset contract consumed by `update.rs:9–13`.
- `docs/architecture/02-core-foundation.md` — error codes/`ErrorBody`, config and redaction primitives that `models.rs` and `UiError` mirror.
- `docs/architecture/03-core-state-runs.md` — `RunContext`, `manifest.json`/SHA-256 model verified by `evidence.rs:117–205`.
- `docs/architecture/05-emulator-avd.md` and `06-app-apk.md` — lifecycle/install semantics behind the CLI commands the desktop invokes.
- `docs/architecture/07-ui-core.md` — hierarchy/selector primitives used by `app/live.rs:433–450` and `views/inspector.rs`.
- `docs/architecture/11-automation.md` — fixtures/hooks/conformance and fake-scenario payloads validated by `schema_validation.rs:760–845` and exercised in `examples/`.
- Sibling volumes for CLI composition, sessions/ownership, diagnostics and schemas were authored in parallel; verify their filenames before linking. Code anchors above remain authoritative.

## 8. How to extend safely

1. **Add CLI features to the desktop:** add a typed DTO in `models.rs`, a `run_result::<T>`/`run_success` call in `app.rs` or `app/actions.rs`, an `AppEvent` variant in `state.rs:887–952`, a handler arm in `events.rs`, then a thin view. Never implement device/install/report logic in the desktop; keep `--json`, `--project`, cwd and timeout via `App::invocation`/`project_invocation` (`app.rs:375–386`).
2. **Change protocol/version:** bump the workspace version only with the CLI in the same commit; update smoke parity (`smoke.ps1:53–65`), the mock CLI version substitution (`backend.rs:26–29`) and any asset-name assertions (`update.rs:373–379`). A schema-version change requires coordinated changes to `json_parser.rs:7–8`, the CLI envelope producer and the schema tests; prefer additive `result` fields.
3. **Change cancellation/process handling:** preserve argv-array spawning, deepest-first tree termination, `cancelled` outcome semantics and run reconciliation; add a test that spawns a real child-of-child process on every supported platform, and address B1/B2 before relying on timeouts outside Windows.
4. **Change update/repair:** keep exact asset names, URL host allow-list, SHA-256 verification, staging version check and backup/rollback; add a wrong-version-install test to close B3. Never auto-install without `ConfirmAction::InstallCli`.
5. **Add test fixtures:** extend the shared `androidforge-test-support` crate rather than copying another shell script; cover stdin secrets, hung children, malformed envelopes, schema drift and physical gates. Isolate with `ANDROIDFORGE_HOME`/`ANDROIDFORGE_ADB`, remove ambient `ANDROIDFORGE_SESSION`, and never point a default test at a physical device. Add bounded deadlines instead of more fixed sleeps.
6. **Add examples/case studies:** keep project-specific data out of runtime crates (`genericity.rs:16–64`); publish curated summaries, not raw runs with host paths or device identifiers; if raw evidence must be committed, scrub/absolutize paths and confirm no secrets/PII.
