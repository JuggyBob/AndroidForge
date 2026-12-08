# 14 - CLI command handlers: app, UI, diagnostics, mock, device, scenario, agent, OCR and MCP

## Scope and warning

This document covers the **CLI composition-layer handlers** for
`app`, `ui`, `diagnostics`, `capture`, `device(s) shell/input`, `network mock`,
`scenario`, `agent`, the optional OCR fallback, the `report import junit` parser,
and the local MCP stdio server / function-calling catalog. It is deliberately
about **wiring, flags, output shapes, gates and MCP safety**; feature-crate
internals live in documents 06-11 and CLI entry/output mechanics in 12-13.

> **Code is truth; docs can be stale.** Every anchor below was verified against
> the source tree at the time of writing. If a later change contradicts this
> page, trust the cited `file:line` ranges and update this document. No tests,
> builds or device operations were run while producing this read-only document.

Supporting files consulted but not owned by this document:
`commands/mod.rs` (640 lines), `cli.rs` (3041), `main.rs` (382),
`commands/catalog.rs` (826), `context.rs` (725), `run_scope.rs` (371),
`commands/matrix.rs` (1222), `commands/report.rs` (2464).

## File inventory (files in scope)

| Relative path | Lines | Role |
| --- | ---: | --- |
| `crates/androidforge-cli/src/commands/app.rs` | 3428 | App/APK command dispatch, install identity + OEM confirmation, app data export policy, launch/intent/broadcast/service/status, `install_request`/`launch_request` shared with build/scenario. |
| `crates/androidforge-cli/src/commands/ui.rs` | 3646 | UI dispatch, input-risk gate, tap/long-press/text/clear/drag/scroll/swipe/back, selector/ref OCR paths, postconditions and action receipts. |
| `crates/androidforge-cli/src/commands/diagnostics.rs` | 3068 | Capture (screenshot/frame/launch/colour/baseline/record) and diagnostics (collect/performance/frames/logcat/crashes/inspect) wiring, redaction and run lifecycle. |
| `crates/androidforge-cli/src/commands/mock.rs` | 1859 | Bounded local HTTP(S) mock server, raw routes and four named loopback-only scenarios, NDJSON request logs, TLS and redaction. |
| `crates/androidforge-cli/src/commands/device.rs` | 507 | Narrow `devices shell --read-only` allowlist/deny gate and `devices input tap` via `UiManager::tap_xy`; includes the retained `device` alias behaviour. |
| `crates/androidforge-cli/src/commands/scenario.rs` | 763 | CLI/MCP boundary for the declarative scenario runner; `CliExecutor` maps each allowlisted step to existing audited app/UI/fixture operations. |
| `crates/androidforge-cli/src/commands/agent.rs` | 1686 | `agent brief`, the explicit `agent test` stage machine, dry-run planner and consolidated report; `agent matrix` delegates. |
| `crates/androidforge-cli/src/commands/ocr.rs` | 278 | Explicit `--ocr-fallback` only: local Tesseract-style TSV parser, region/index filtering, no network, no image upload. |
| `crates/androidforge-cli/src/commands/mcp.rs` | 4804 | MCP stdio JSON-RPC server, curated tool definitions, generated catalog tools, argv mapping, confirm/policy gates, tool install/status/uninstall, resources. |
| `crates/androidforge-cli/src/junit.rs` | 232 | JUnit XML parser to `JunitSummary`/`JunitCase` plus run steps and redacted XML artifact; wired from `report import junit`. |

## 1. Command dispatch surface

- The single async router is `commands::execute` (`commands/mod.rs:43-210`).
  Relevant arms: `Agent` at `56`, `Mcp` at `58`, `Tools` at `59`, `App` at
  `96-99`, `Ui` at `125-128`, `Capture` at `129-132`, `Diagnostics` at
  `133-136`, `Scenario` at `189-192`, and the App/APK variants at `101-124`.
  Most device-facing arms build a `CliContext` (`context.rs:239-285`); `Agent`,
  `Mcp`, `Tools` and `Scenario` take the `Cli` directly because they orchestrate
  or plan other commands.
- Canonical command names used in envelopes come from `canonical_name`
  (`commands/mod.rs:212-295`), with per-family helpers at `297-640`:
  `app_name` (`360-385`), `ui_name` (`387-416`), `capture_name` (`418-443`),
  `diagnostics_name` (`445-455`), `scenario_name` (`282-285`), and
  `devices_name` (`316-332`). `devices input tap` is canonically
  `devices.input.tap` even when invoked via the `device` alias.
- `main.rs:103-131` intercepts three long-running/streaming paths before the
  normal envelope writer: `mcp serve` (`103-116`), `diagnostics logcat watch`
  (`117-131`) and `run events` (`132-143`). `commands::mcp::mcp()` itself
  refuses `McpCommand::Serve` with `E_UNSUPPORTED_OPERATION`
  (`commands/mcp.rs:21-29`) so no second server can start inside the envelope.
- `main.rs:266-329` preprocesses only two ambiguities: `run <not-subcommand>`
  becomes `run exec ...`, and `diagnostics logcat <not-subcommand>` becomes
  `diagnostics logcat tail ...`. A trailing `--json` on raw `adb` is moved
  before the passthrough (`main.rs:274-285`). Everything else is clap.
- Global flags are declared at `cli.rs:15-134`: `--json`, `--jsonl`,
  `--fields`, `--stats`, `--output-profile`, `--dry-run`, `--yes`, the OEM
  confirmation flags (`67-80`), six physical-consent flags (`82-105`),
  `--session`, `--serial`, `--project`, `--run`, `--quiet`.
  `--jsonl` implies `--json` in `main.rs:144-154`.

## 2. App handlers (`commands/app.rs`)

- Dispatch: `app()` at `24-184`. File push/pull and data backup/restore are
  inline (`37-175`); the named `app data <verb>` forms are at `177-182`.
  `app install` goes through `install_with_confirmation`
  (`852-909`) rather than directly to `install_request` (`911-1110`) so the
  optional OEM dialog path is opt-in only.
- Shared request structs `InstallRequest` (`817-844`) and `LaunchRequest` keep
  `build --install` and scenario steps on the same audited identity checks;
  `install_request` sets `options.confirmed = ctx.yes` (`925`) and calls
  `ctx.ensure_risk_allowed(..., Risk::Install, ...)` (`1019`) only after the
  dry-run return at `951-1018`. Dry-run reports `install.mode`, `fresh`,
  `allowed_packages`, `expected_cert_sha256`, `requires_confirmation` and
  `requires_physical_mutation` (`960-984`) without contacting ADB.
- Post-install evidence: run step, `build/install-identity.json` artifact
  (`1041-1048`), human summary of package/version/hash/cert (`1064-1080`), and
  `session::record_build` only when the install was not skipped (`1092-1108`).
- OEM confirmation: built-in localized labels (`1127-1130+`), denial markers
  (`1156+`), dialog detection (`1442-1453`), hierarchy snapshot
  (`1456-1482`), trigger classification (`1495-1504`), structured
  `OemConfirmationResult` (`1506-1516`). The handler taps exactly one
  unambiguous button through `UiManager` and allows exactly one retry
  (`870-908`); ambiguous, denied or missing dialogs return the original error
  with `oem_confirmation` context.
- Export destination safety is device-independent and directly reusable by
  CLI/MCP/tests: `ExportDestinationPolicy` (`214-239`),
  `ResolvedExportDestination` (`248-257`), `resolve_export_destination`
  (`266-337`). Explicit destinations reject `..` (`360-406`), in-project
  paths require `--allow-in-project` (`289-309`), existing files require
  `--overwrite` (`320-329`), and parents are canonicalized so symlinks cannot
  hide containment (`409-424`). The default lives under `<artifacts>/export`
  (`274-286`). Dry-run at `464-480` reports source/in_project/in_export_area.
- Mutual app operations keep distinct gates: uninstall `Risk::Install` plus
  `--yes` (`1674-1748`), clear-data `Risk::Data` plus `--yes` (`1749-1813`),
  launch/intent `Risk::AppControl` (`1891-1997`), broadcast (`2061-2099`),
  service (`2100-2171`), force-stop (`2172-2206`), kill (`2207-2241`).
- `status` (`2242-2402`) separates live app state from installed-identity
  assertions: process exists/alive, task exists, activity exists, foreground
  and resumed are distinct fields (`2415-2428`). `--expect-*` comparisons use
  `inspect_installed` and emit `InstallVerificationFailed` with
  `expectations`/`live_install` context (`2310-2385`).

## 3. UI action flow (`commands/ui.rs`, `commands/ocr.rs`)

- `ui_input_operation` (`ui.rs:27-42`) is the explicit list of input-injecting
  commands; read-only commands (`dump`, `inspect`, `observe`, `diff`, `find`,
  `wait`, `assert`, `bounds`, `assert-bounds`, `assert-no-text`, `settle`,
  `focused`) are absent. `ui()` (`44-73`) requires a session for observe/diff
  (`45-54`), resolves one session/device (`55-57`), and on dry-run returns an
  `ui.input` intent envelope before any `Risk::Input` gate or dispatch
  (`59-70`). Real input goes through `ensure_risk_allowed(..., Risk::Input,
  operation)` at `72`.
- Dispatch table is `74-1160`: tap (`176-705`), long-press (`707-1018`),
  drag/text/clear/dismiss (`1019-1024`), wait/assert (`1025-1034`), bounds
  assertions (`1035-1037`), settle/scroll/swipe (`1038-1041`), back/home/
  keyevent/hide-keyboard/focused (`1042-1154`), a11y audit (`1155-1159`).
- Tap has three mutually exclusive paths: stable `--ref`/`--expect-token`
  (`176-366`, resolved through `observation::resolve_element_reference` at
  `206-214`, then `tap_expected` at `266`/`320`), exact coordinates
  (`367-518`, `UiManager::tap_xy` at `439`/`489`), and semantic selector
  (`519-705`, `tap_or_ocr` at `576-658`). `--ref` cannot combine with
  `--x/--y` (`179-184`) or with selector filters (`validate_reference_args`,
  `2934-2959`).
- `tap_or_ocr` (`1440-1471`) retries with OCR **only** on
  `E_SELECTOR_NOT_FOUND` (`1450-1452`) and then taps the OCR bounds centre with
  `tap_xy` (`1457-1458`); it never bypasses a selector-match ambiguity.
  `ocr::find` (`ocr.rs:25-89`) captures a fresh frame under a short id
  (`28-35`), rejects identity/relationship selectors (`91-109`), parses
  Tesseract TSV words into lines (`186-254`), applies text/regex/region/index
  filters (`45-87`), and deletes the temporary PNG on all paths (`39-43`).
  The engine is `ANDROIDFORGE_OCR_COMMAND` or `tesseract` (`135-149`); no
  image leaves the machine.
- Text entry (`1649-1877`) sets `ui.text_verify = !args.no_verify` (`1700`),
  supports ref-based `text_expected` or selector-based `text` (`1745-1766`,
  `1817-1838`), and reports `verified=false` when Android cannot expose the
  field contents (`1798-1812`, `1856-1870`).
- `dismiss_overlays` (`1301-1438`) only considers visible clickable nodes in
  `com.android.systemui` with labels `got it|ok|dismiss|close` (`1301-1317`),
  enforces `Risk::Input` and the legacy master gate (`1326-1332`), caps taps
  with `--max` (`1365-1370`) and reports `selected`, `dismissed`,
  `remaining_overlays` (`1407-1414`).
- Postconditions (`3080-3113`, `3118-3285`) refresh observations only; the
  action is never repeated (`3116-3117`). Timeouts become
  `E_POSTCONDITION_TIMEOUT` with `action_executed=true` and explicit "do not
  retry a destructive action blindly" guidance (`3316-3349`). Receipts
  (`3387-3527`) classify effect via the shared receipt store, record dispatch
  vs postcondition failure separately, and are attached to errors as context
  (`3392-3397`).

## 4. Diagnostics wiring (`commands/diagnostics.rs`)

- Two dispatchers: `capture()` (`39-49`) covers screenshot, frame, launch,
  assert-colour, baselines, contrast and record; `diagnostics()` (`363-383`)
  covers collect, app shorthand, logcat, crashes, inspect, performance and
  frames. `diagnostics app <pkg>` is a shorthand for
  `collect(full=true, log_lines=800)` (`366-376`). `logcat watch` is rejected
  here (`1892-1895`) because `main.rs:117-131` streams it as NDJSON.
- `capture screenshot` (`51-173`) uses `capture_screenshot` with a bounded
  timeout (`55-70`), optional binary `--output` (`71-82`), baseline comparison
  (`85-110`) and converts a failed visual diff into `E_UI_ASSERTION_FAILED`
  with artifacts (`131-149`).
- Recording lifecycle: `record()` (`198-226`), `record_start` (`228-300`)
  creates/attaches a `RunScope` and sets the active run only when implicit
  (`244-282`); `record_stop` (`302-361`) finalizes **only** when
  `state.finalize_on_stop` is true, otherwise it saves and leaves a caller-owned
  run open (`332-337`).
- `collect` (`385-441`) resolves package/line/byte/dumps defaults from config,
  calls `collect_diagnostics` (`409-420`) and sets exit code 10 for warnings
  (`434-436`). `performance` (`443-577`) dry-runs before the app-control gate
  (`471-506`), then requires `Risk::AppControl` because startup measurement
  launches the app and `--cold` force-stops it (`507-516`). Its human report
  deliberately prints "insufficient sample" instead of a misleading percentage
  (`603-609`); warnings produce exit code 10 (`570-572`).
- `frames` (`710-747`, `818-1011`) validates finite non-negative thresholds
  (`718-731`), dry-runs without a device (`835-868`), optionally resets
  gfxinfo counters (`886-899`), caps output at 16 MiB (`903-915`), compares a
  baseline (`926-955`), writes `frames/report.json` (`956-961`), and turns a
  measured regression into `E_PERFORMANCE_REGRESSION` / exit 11 (`991-1001`;
  error mapping at `androidforge-core/src/error.rs:121`).
- Logcat: literal-prefix redaction is built at `1849-1858`, applied to raw /
  filtered / crash / preview fields at `1860-1868`, and the session-scoped
  sidecar path is sanitized at `1870-1885`. `tail` (`1902-1997`) uses
  `common::retry_read_only(ReadOnlyOperation::LogcatTail, ...)` (`1924-1939`)
  and writes bounded artifacts. `peek` (`1999-2073`) and `query` (`2075-2175`)
  clamp lines to 1-20000, apply regex/since/until filters and report
  `matched`/`returned`/`redaction_applied`/`retry`. `watch`
  (`2177-2312`) streams NDJSON with level/filter/`max_events` bounds and
  redacts each record before printing (`2272-2301`).
- Continuous capture: `logcat_start` (`2350-2462`) writes the redaction
  sidecar before spawning the detached stream (`2371-2392`), owns a `RunScope`
  (`2394-2402`) and sets the active run only if implicit (`2429-2436`).
  `logcat_stop` (`2464-2593`) kills the capture, applies custom prefixes to the
  raw file before core redaction (`2486-2548`), then finalizes the run
  (`2572-2573`). `crashes` (`2613-2649`) is best-effort; `inspect`
  (`2650-2703`) captures process/task/activity/foreground/resumed separately.

## 5. Local mock lifecycle (`commands/mock.rs`)

- Hard bounds: 64 KiB headers, 1 MiB bodies (`28-29`); scenario defaults are
  loopback `127.0.0.1`, 256 KiB responses, 64 requests, 30 s, redact=true
  (`31-38`, `109-135`). The four named scenarios are `newer-release`,
  `offline`, `bad-digest`, `no-APK` (`40-42`, `264-326`).
- Scenario resolution (`343-443`) loads embedded or external fixture JSON,
  requires the fixture's declared scenario to match (`421-427`) and validates
  loopback-only binding, mandatory redaction, positive bounds and per-route
  sizes (`448-512`). `offline` creates no listener at all (`514-527`,
  `928-932`).
- `network_mock` dispatch (`560-589`) and `serve_scenario` (`597-827`) enforce:
  port 1-65535 (`602-606`), `--reverse` forbidden for scenarios (`616-621`),
  loopback-only raw binds unless `--allow-external-bind` (`622-636`), paired
  TLS cert/key (`660-668`), config-derived scenario duration/limit (`669-685`),
  and a pure dry-run that resolves no device (`686-725`). The run captures an
  NDJSON request log (`735-746`), installs and always removes `adb reverse`
  (`749-773`), and registers the log as an artifact (`775-789`).
- `serve_inner` (`915-1063`) accepts one request per connection, stops on
  `max_requests`, deadline, Ctrl-C or notify (`977-997`), bounds concurrent
  tasks to 64 (`999-1001`), applies a 15 s per-connection timeout
  (`1020-1035`), and always uses the default redactor for scenarios even if
  host redaction is disabled (`968-974`). Request logs record hashed bodies,
  truncation flags, redacted headers and scenario name (`530-546`,
  `1229-1372`). Scenario fixtures and output validate against the bundled
  schemas (`1814-1858`).

## 6. Device shell and input (`commands/device.rs`)

- Header comment (`1-7`) states the contract: `devices shell --read-only` is
  allowlisted and needs no physical grant; unrestricted shell needs the master
  grant; input uses the narrow `Risk::Input` path through `UiManager::tap_xy`.
- `DEFAULT_ALLOW` (`17-37`) covers conservative read-only diagnostics
  (`dumpsys`, `getprop`, `settings get`, `pm list/path`, `cmd package`,
  `ls`, `stat`, `df`, `du`, `date`, `wm size/density`, `logcat -d`, `id`,
  `whoami`, `uname`). `ALWAYS_DENY_TOKENS` (`39-73`) blocks mutating tokens
  even when an operator supplies a broad `--allow`.
- `validate_read_only` (`129-215`) rejects empty argv (`130-137`), deny tokens
  (`138-145`), mutating `date`/`wm` shapes (`146-163`), logcat clear/write/
  rotate flags (`79-88`, `164-174`), caller `--deny` prefixes (`175-189`),
  and requires a matching allow prefix (`190-213`). Output cap is 16 MiB
  (`75`).
- `shell` (`217-317`): dry-run returns exact argv/allow/deny/timeout and
  `requires_physical_mutation` without resolving a device (`237-258`);
  otherwise session/device resolution (`259-260`) and the master-only gate for
  non-read-only commands (`261-265`). Result fields include `read_only`,
  `argv`, `allow`, `deny`, `exit_code`, `timed_out`, `output_truncated`,
  `redaction_enabled`, `stdout`, `stderr`, `classification`
  (`286-300`).
- `input_tap` (`319-394`) rejects negative coordinates (`326-331`), dry-runs
  without a device (`332-349`), requires `Risk::Input` (`350-352`), and calls
  `ui.tap_xy` (`364-365`). The result carries `display_size` and a receipt
  with `via: UiManager::tap_xy`, `risk: Risk::Input` and `dispatched: true`
  (`368-382`).

## 7. Scenario and agent pipelines

### Scenario (`commands/scenario.rs`)
- Header (`1-8`) promises that every step maps to an already audited app/UI/
  fixture operation and that no step can run a shell or raw ADB.
- `load_manifest` (`43-66`) detects JSON by extension **or** body and restores
  the real source path; `validate` (`68-86`) returns plan/steps/repeat without
  a device. `run` (`118-238`) applies `--repeat`, keeps dry-run pure with
  `NoopExecutor` (`125-144`), then resolves session/device (`146-149`).
- Consent is explicit (`151-169`): `cli.yes` confirms the run, and emulator or
  one of six physical-scope flags grants device mutation; per-step risk checks
  still run. One run is created up front (`171-185`) and nested launch/install
  calls pin `run_arg` via `nested_ctx` (`300-307`).
- `CliExecutor::dispatch` (`317-473`) maps launch/install to app module
  requests, tap/text to `UiManager` after `Risk::Input`, wait/assert/bounds/
  colour to read-only operations, screenshot to `capture_screenshot`, and
  fixture state to `apply_fixture_state`/`reset_fixture_state` after
  `Risk::Data`. Colour checks cap screenshots at 64 MiB (`529-559`); fixture
  state uses `plan_fixture_state` and the session device (`561-632`).
- Recording avoids double steps: launch/install/fixture add their own audited
  steps, others are recorded by `record_step` (`634-692`); skipped steps are
  back-filled (`242-263`). A failed scenario finalizes the run as failed and
  sets envelope `status=failed`, `exit_code=1` (`196-236`). Tests assert no
  unsafe step kind is allowlisted (`718-762`).

### Agent (`commands/agent.rs`, `commands/matrix.rs`)
- `agent()` (`agent.rs:27-33`) routes brief/test/matrix. `RunState`
  (`35-112`) records stage name, status, duration, equivalent argv and details;
  `failure_json` (`222-233`) records code/message/suggestions/context and
  `destructive:false`.
- `test()` (`503-1220`) is the explicit stage machine: request validation
  (`504-517`), config validation (`525-565`), dry-run split (`576-578`),
  session resolve/ensure (`588-762`), device check + `Risk::Data`
  (`764-801`), APK resolution (`803-869`), inspection (`870-921`), installed
  comparison (`923-1044`), optional install (`1046-1124`), optional fixture
  (`1126-1171`) and optional conformance (`1173-1216`). It never passes
  `--fresh`, never clears data and never uninstalls; install requires
  `--install` when identity cannot be proven current (`1051-1069`).
- `finalize` (`235-427`) adds `explain_failure`, an atomic consolidated report
  under `<state>/agent-tests`, `next_actions` from deterministic diagnosis,
  and sets envelope `status`/`exit_code`/session/device/run/artifacts.
  `pipeline_failure` (`429-466`) still produces a structured envelope when the
  project cannot even be loaded. `brief` (`468-502`) is a thin wrapper over
  `context`.
- `dry_run` (`1236-1638`) loads no session state mutatively (`1243-1254`),
  plans every stage, reports `required_confirmations`, `state_changing_operations`
  and an empty `destructive_operations` (`1539-1582`), and returns
  `final_status: blocked` / exit 8 when no session target exists (`1584-1636`).
  `dry_run_execute_argv` (`1640-1686`) emits the copyable real command.
- `matrix` is delegated (`agent.rs:31`); matrix validates `--parallel 1-32`
  (`matrix.rs:144-147`), dry-runs without targets (`255-299`), launches one
  independent child `agent test --parallel 1` per target in parallel mode
  (`683-714`, `823-846`), bounds workers with a semaphore (`703-714`), and
  writes child output to **files, not pipes** because detached grandchildren
  can inherit pipe handles (`920-936`, timeout/kill at `938-995`).

## 8. MCP server, catalog and argv mapping (`commands/mcp.rs`)

- Entry points: `mcp()` (`21-29`) refuses to nest `serve`; `tools()` (`31-47`)
  exposes `schema`, `catalog`, `install`, `status`, `uninstall`. `tools_schema`
  (`440-471`) emits `schema_version:1` with `tools` in `mcp`/`json` format or
  OpenAI `function` wrappers. Tool install is Windows-only Maestro, verifies
  a pinned SHA-256, stages under `tools/maestro/<version>`, requires `--yes`,
  and rejects zip-slip/oversize archives (`49-317`). Uninstall removes only
  managed paths (`376-434`).
- Schema helpers: `schema()` (`473-480`) always sets
  `additionalProperties:false`; `selector_properties()` (`482-504`) defines
  text/contains/content_desc/resource_id/test_tag/class/role/regex/relative/
  region/index/state flags and `ocr_fallback`; `common_selector` (`512-522`)
  adds project/session/ref/expect_token; `merge_common_selector` (`1472-1491`)
  preserves required fields.
- Curated catalog (`tool_definitions`, `532-1366`) contains 56 hand-authored
  tools: version/doctor/capabilities/context/devices/session (`534-610`), UI
  observe/find/bounds/assert/tap/text/dismiss/drag/wait/assert-no-text
  (`611-817`), app verify/status/data (`691-745`), maintenance clean
  (`746-762`), network reverse/mock (`818-860`), capture/frames/colour/launch
  (`874-957`), app install/uninstall/fixture/scenario (`958-1062`), app
  launch/broadcast/service (`1063-1125`), **read-only** devices shell + input
  tap (`1126-1157`), logcat query/watch (`1158-1196`), network proxy/profile/
  restore (`1197-1258`), run/report helpers (`1259-1324`), and diagnostics
  performance (`1325-1349`). Every remaining non-blocking catalog leaf is
  generated (`1350-1365`); `unsafe` and `long-running` entries are skipped.
- Generated tools (`1392-1463`) add common globals, `dry_run`, and `confirm`
  for non-read-only commands; `is_stripped_global` (`1371-1390`) deliberately
  removes all six physical flags plus session/project/serial/profile/confirm
  from advertised catalog-derived properties. `serial_is_array` (`1465-1470`)
  preserves repeatable `--serial` for matrix.
- Stdio server (`1556-1662`): `read_request_line` bounds each request to 16 MiB
  and resynchronizes after oversized lines (`1550-1591`); UTF-8 and parse
  failures return JSON-RPC -32700 (`1615-1644`). `handle_request` (`1674-1722`)
  supports `initialize`, `ping`, `tools/list`, `tools/call`, `resources/list`,
  `resources/read`, `shutdown` and rejects notification ids/methods cleanly;
  initialization instructions tell agents to prefer context/observe/report
  resources and that destructive tools require `confirm=true` (`1703`).
- `call_tool` (`1732-1785`) validates the name against the **advertised**
  definitions before any argv construction (`1736-1750`), maps arguments via
  `tool_argv`, spawns the CLI, merges stdout/stderr as text content, and adds
  `structuredContent` when stdout is JSON (`1772-1774`). `run_cli`
  (`1787-1857`) uses the current executable, null stdin, piped stdout/stderr,
  a 600 s timeout and `kill_tree` on timeout.
- Argv helpers: `arg_*` (`1868-1891`), `push_global` (`1893-1906`),
  `push_selector` (`1908-1951`). Curated arms at `1953-3226` include explicit
  confirm gates for dismiss-overlays (`2129-2153`), app data mutators
  (`2438-2444`), maintenance clean (`2445-2486`), fixture state
  (`2650-2673`), scenario run (`2674-2696`), uninstall (`2725-2742`),
  diagnostics performance (`2904-2951`). `devices shell` forces `--read-only`
  and places `--json --` before the exact remote argv (`2952-2981`);
  `devices input tap` validates integer coordinates (`2982-3003`).
- Generated argv (`3228-3341`) mirrors catalog positionals/arrays, adds
  `--yes` for `destructive`/`device-mutation` only with `confirm=true`
  (`3312-3320`), appends `--dry-run` and `--json`, and inserts `--` before
  positionals so a leading `-` cannot be read as a global flag (`3325-3330`).
  Resources (`1493-1541`, `3343-3411`) expose tools/catalog/schemas/
  capabilities/context/version and embedded schema files.

## 9. JUnit import (`junit.rs`)

- `JunitCase`/`JunitSummary` (`8-28`) carry suite/classname/name/status/time/
  failure plus aggregate passed/suites/tests/failures/errors/skipped/artifact.
- `import_junit` (`30-191`) validates the path and XML (`31-48`), accepts only
  `<testsuites>` or `<testsuite>` roots (`49-70`), writes the original XML as
  a redacted `junit/<name>` artifact (`71-80`), folds `<failure>/<error>/
  <skipped>` into case status and counts (`103-154`), and creates one run step
  per suite with either success details or `E_UI_ASSERTION_FAILED` plus
  `failed_tests` context (`155-188`).
- Wiring is `report.rs:783-787` and `791-880`: dry-run lists files without a
  run (`797-803`), otherwise an active or implicit `junit-import` run is used
  (`804-823`), summaries are merged (`824-852`), and failures finalize an
  implicit run before returning (`853-868`). The only unit test is
  `junit.rs:199-231`.

## 10. Public contracts

### Command syntax and result fields

| Command family | Syntax | Notable result fields |
| --- | --- | --- |
| app | `app install <APK> [--split ...] [--fresh] [--only-if-changed] [--wait-for-confirmation] [--confirm-text ...] [--confirmation-timeout ...]`, `app status <PKG> [--expect-...]`, `app data <export|import|reset|seed> ...`, `app launch <PKG> [--intent flags]` | `build`, `installed_apk_sha256`, `cert_sha256`, `skipped`, `reason`, `oem_confirmation`, `states`, `install_expectations`, `live_install`, `path`/`source`/`in_project`/`in_export_area` |
| ui | `ui <dump|inspect|observe|diff|find|tap|long-press|text|clear|drag|wait|assert|bounds|assert-bounds|assert-no-text|settle|scroll|scroll-to|swipe|back|home|keyevent|hide-keyboard|focused|audit a11y|dismiss-overlays> [selectors]` | `matches`, `ocr_used`, `tap_x`/`tap_y`, `display_size`, `verified`, `receipt`, `postcondition`, `action_executed`, `candidates`, `remaining_overlays` |
| capture / diagnostics | `capture screenshot|frame|launch|assert-color|baseline ...|contrast|record <start|stop|status>`, `diagnostics collect|app|logcat <tail|peek|query|watch|start|stop|status>|crashes|inspect|performance|frames` | `artifact`, `path`, `comparison`, `report`, `frames`, `records`, `matched`, `returned`, `redaction_applied`, `retry`, `warnings`, `exit_code` |
| devices | `devices shell [--read-only] [--allow PREFIX]... [--deny PREFIX]... [--timeout T] -- ARGV...`, `devices input tap X Y` | `read_only`, `argv`, `allow`, `deny`, `exit_code`, `classification`, `stdout`/`stderr`, `display_size`, `receipt` |
| network mock | `network mock serve [--scenario NAME] [--port P] [--route SPEC]... [--routes FILE] [--max-requests N] [--duration T] [--reverse] [--tls-cert F --tls-key F]`, `network mock scenarios` | `bind`, `port`, `tls`, `requests`, `routes`, `stopped_by`, `scenario`, `scenario_mode`, `log_path` |
| scenario | `scenario run FILE [--repeat N] [--yes]`, `scenario validate FILE` | `name`, `iterations`, `summary.pass_rate`, `summary.flake.flaky_steps`, `plan.steps`, `run_id`; NDJSON `iteration` events when `--jsonl` |
| agent | `agent brief`, `agent test [--apk|--variant|--flow|--fixture] [--install] [--avd|--serial] [--dry-run]`, `agent matrix [--avd|--serial|--device ...] [--parallel N]` | `stages[]` (name/status/duration_ms/command_argv/details), `final_status`, `failure`, `next_actions`, `required_confirmations`, `run_id`, `report_path` |
| report import | `report import junit FILE...` | `passed`, `files`, `suites`, `tests`, `failures`, `errors`, `skipped`, `cases` |

### MCP tools and arguments

- Curated tools are named `androidforge_*`; generated tools derive names from
  clap paths via `tool_name` (`catalog.rs:182-198`). High-traffic names include
  `androidforge_context`, `androidforge_ui_observe`, `androidforge_ui_find`,
  `androidforge_ui_tap`, `androidforge_ui_text`, `androidforge_ui_bounds`,
  `androidforge_ui_assert_bounds`, `androidforge_ui_wait`,
  `androidforge_app_install`, `androidforge_app_uninstall`,
  `androidforge_app_status`, `androidforge_app_data`,
  `androidforge_fixture_run/apply/reset`, `androidforge_scenario_run/validate`,
  `androidforge_devices_shell`, `androidforge_devices_input_tap`,
  `androidforge_diagnostics_logcat_query/watch/frames/performance`,
  `androidforge_capture_screenshot/assert-color/launch`,
  `androidforge_network_mock_serve/scenarios`, and
  `androidforge_maintenance_clean`.
- Common arguments: `project`, `session`, `serial` (unless array),
  `output_profile`, `dry_run`, and `confirm` for non-read-only generated tools
  (`1392-1409`). Selector tools share the `selector_properties` vocabulary.
- Hidden from MCP: `androidforge_adb`, `androidforge_run_exec`,
  `androidforge_mcp_serve` are `unsafe`/`long-running` and excluded at
  `1357-1359`, rejected in `tool_argv` fallback (`3214-3221`) and in
  `call_tool` (`1736-1750`); tests at `4164-4210`.
- Exit codes come from `ForgeError::exit_code()` (`error.rs:47-124`): 2 invalid
  input, 3 tool/host missing or unsupported, 4 session/device/ref/physical
  gates, 5 timeout, 6 command/install/parse failure, 7 selector/assertion/
  verification, 8 config/JUnit/matrix target, 9 internal/artifact, 10
  partial/warnings, 11 performance regression, 130 interrupted. Success
  envelopes may override with an explicit `exit_code` (e.g. scenario 1,
  diagnostics warnings 10).

### Safety classes

- Catalog classes (`catalog.rs:200-328`): `unsafe` = `adb`, `run exec`;
  `long-running` = `mcp serve`, `network mock serve`; `destructive` list at
  `208-250` (uninstall, clear data, app data import/state verbs, snapshot
  load/delete, permission/AppOps writes, session stop/release/gc, maintenance
  clean, fixture run/apply/reset, tools install/uninstall, ...); `device-mutation`
  list at `254-315` (agent test/matrix, scenario run, app install/launch/
  force-stop/broadcast/service/file-push, network state, ui input verbs,
  capture record/launch, diagnostics performance, ...); everything else
  `read-only`.

## 11. Invariants and safety rules

1. **No raw ADB or unsafe tool in MCP.** Raw `adb` is `unsafe` in the catalog
   (`catalog.rs:202-204`), generated tools skip it (`mcp.rs:1357-1359`), the
   fallback refuses it (`3214-3221`), and `call_tool` refuses names absent from
   `tool_definitions` (`1736-1750`). `run exec` is likewise hidden.
2. **Physical flags are never forwarded by MCP.** `is_stripped_global`
   (`mcp.rs:1371-1390`) removes all six `--allow-physical-*` keys from generated
   schemas and argv; curated arms construct argv from explicit allow-lists
   (`1953-3226`) and never emit a physical flag. Tests assert both schema and
   argv cleanliness (`mcp.rs:3884-3945`, `safety.rs:333-361`).
3. **Confirm gates are explicit.** Generated destructive/device-mutation tools
   require `confirm=true` before `--yes` (`mcp.rs:3312-3320`). Curated
   high-risk paths add their own checks (dismiss overlays, app data mutators,
   fixture state, scenario run, uninstall, diagnostics performance). Emulator
   operations are allowed by `ensure_risk_allowed`; physical devices keep the
   narrow scoped consent (`context.rs:410-437`).
4. **Read-only shell is a strict allowlist, not a string prefix guess.**
   `validate_read_only` (`device.rs:129-215`) combines always-deny tokens,
   shape checks for `date`/`wm`/`logcat`, caller deny prefixes and a positive
   allow match, before any ADB call (`237-265`).
5. **Dry runs are pure.** Every family returns before session mutation or
   device calls: app (`app.rs:951-1018`), UI (`ui.rs:59-70`), device shell/input
   (`device.rs:237-258`, `332-349`), diagnostics (`diagnostics.rs:471-506`,
   `835-868`), mock (`mock.rs:686-725`), scenario (`scenario.rs:125-144`),
   agent (`agent.rs:1236-1638`). Dry-run result objects carry `dry_run:true`
   and often `would_execute`/`requires_confirmation`.
6. **Evidence is bound to runs.** Recording and logcat keep a run open only
   for the duration of the capture and only finalize an implicit run
   (`diagnostics.rs:332-337` for recording; see RISK-14-6 for logcat).
7. **Redaction is default-on.** Logcat query/watch and scenario mock logs use
   `Redactor::with_literal_prefixes` (`diagnostics.rs:1849-1868`,
   `mock.rs:968-974`); all report artifacts pass through
   `RunContext::write_text_artifact` (`run.rs:716-724`).

## 12. Tests covering this area

- In-module unit tests: `app.rs:2655-2928` (export destination policy and
  traversal/overwrite), `app.rs:2930-3428` (intent extras and OEM confirmation,
  including tokio fake-ADB cases at `3337-3416`); `ui.rs:3529-3646` (ref
  validation, bounds relation, drag selectors); `diagnostics.rs:2760-3068`
  (logcat watch filters, performance human output, frame thresholds/exit code,
  colour sampling); `mock.rs:1469-1858` (route parsing, four scenarios,
  non-loopback/unbounded rejection, redaction, schema validation);
  `scenario.rs:718-762` (selector mapping and no unsafe step kind);
  `device.rs:396-506` (allowlist, mutating date/wm, deny/custom allow);
  `ocr.rs:256-278` (TSV line grouping); `junit.rs:199-231` (suite import).
- MCP unit tests (`mcp.rs:3413-4804`) cover stdin resync (`3417-3500`), schema
  shape (`3502-3519`), doctor/observe/bounds/wait argv (`3521-3667`),
  destructive confirm (`3669-3683`), v0.10 tool mapping (`3685-3735`),
  fixture/frames/capture/selector mapping (`3737-3882`), physical-flag
  non-exposure (`3884-3945`), report/retention flags (`3947-4162`), hidden
  tools (`4164-4210`), catalog coverage (`4212-4228`), generated argv and
  confirm (`4230-4324`), performance contract (`4326-4451`), build host-only
  (`4453-4535`), install confirmation flags (`4537-4585`), scenario and device
  shell/tap argv (`4587-4738`), and logcat redaction prefixes (`4740-4770`).
- Integration tests: `tests/safety.rs:333-361` (MCP physical flags),
  `394-430` (build host-only), `587-780` (app data export policy),
  `930-982` (UI input gate), `1024-1134` (fixture data consent/dry run),
  `1135-1314` (scenario physical gates), `1335-1445` (shell allowlist),
  `1448-1540` (master grant and input risk), `1541-1700` (device dry-run),
  `1740-1864` (mutating date/wm), `1865-1980` (performance app control).
  `tests/cli.rs:929-1030` (agent dry run/failure), `2931-3230` (UI semantics,
  bounds, wait), `3651-3700` (build dry run/gates), `3809-3905` and
  `4835-4984` (catalog/MCP help entries), `4443-4606` (mock scenarios),
  `5465-5677` (scenario dry run, repeat, unsafe step, `yes` requirement),
  `5895-6041` (tools catalog/MCP schema), `6146-6240` (JSONL scenario stream).
  `tests/schema_validation.rs:615-759`, `760-939`, `940-1057`, `1058-1137`
  validate catalog/MCP safety, fixture/mock payloads, export/retention and
  scenario schemas. `tests/frames_schema.rs` covers frame report shape.

## 13. Bugs and risks

No code edits or test campaigns were run; the following are **static findings**
with evidence. Severity is an engineering judgement, not a measured incident.

1. **HIGH - MCP `run_cli` can hang after its child exits** (`mcp.rs:1801-1815`,
   `1841-1842`). stdout/stderr are piped and reader threads are joined with no
   deadline. Detached grandchildren (emulator, logcat, recording) can inherit
   pipe handles on Windows, so `join()` may wait for EOF long after the direct
   child and the 600 s timeout have ended. The same repository already documents
   and avoids this exact failure for parallel matrix children by writing to
   files instead of pipes (`commands/matrix.rs:920-936`). MCP callers of
   `androidforge_session_ensure`, `androidforge_capture_record_start` or
   `androidforge_diagnostics_logcat_start` are the exposed paths. Suggested fix:
   redirect child output to temporary files, wait on the process, read the
   files with size limits.
2. **MEDIUM - `androidforge_ui_text` forwards its text twice**
   (`mcp.rs:2117-2128` plus `1908-1938`). The schema defines `text` as the
   value to type (`mcp.rs:666-674`), `tool_argv` emits it as the positional
   argument, then `push_selector` also emits `--text <value>`. `UiTextArgs`
   has both a positional `value` and a flattened selector (`cli.rs:1591-1595`),
   and `ui::text` uses `Selector` from that flag (`ui.rs:1681-1687`,
   `1828-1837`). Effect: MCP text entry tries to find a field displaying the
   new text (likely `E_SELECTOR_NOT_FOUND` or the wrong field) instead of
   typing into the resolved/focused field. No unit test asserts `ui_text` argv.
3. **MEDIUM - catalog/MCP mismatch: `androidforge_fixture_run` has no local
   confirm gate.** The curated description says "Destructive fixtures require
   confirm=true" (`mcp.rs:991-1005`), the catalog marks `fixture run`
   `destructive` (`catalog.rs:241`) and generated tools require `confirm`
   before `--yes` (`mcp.rs:3312-3320`), but the curated `tool_argv` arm
   (`mcp.rs:2743-2776`) only appends `--yes` when confirm is true and never
   rejects a missing confirm. The CLI core still checks `options.confirmed =
   ctx.yes` for destructive steps (`automation.rs:179`), so this is a contract
   and observability mismatch rather than an unconfirmed data wipe. Align the
   curated arm with the generated policy or narrow the description.
4. **MEDIUM/LOW - catalog/MCP mismatch: `androidforge_session_ensure` omits
   confirm.** The curated tool (`mcp.rs:594-610`, argv at `2008-2033`) has no
   `confirm` property or gate, while `catalog.rs:280` classifies
   `session ensure` as `device-mutation`, which the generated path would gate
   (`mcp.rs:3312-3320`). Likely intentional because ensure is host/session
   orchestration, but the divergence should be explicit in the description or
   the catalog class should be revisited.
5. **LOW - catalog/MCP mismatch: `app data export` has two contracts.** The
   catalog marks `app data export` destructive (`catalog.rs:211`), so the
   generated `androidforge_app_data_export` requires `confirm=true`. The
   curated `androidforge_app_data` export path deliberately requires no
   confirmation (`mcp.rs:2398-2443`) and a test asserts no `--yes`
   (`mcp.rs:4089-4108`). Same operation, different advertised policy.
6. **MEDIUM (risk) - `logcat stop` finalizes caller-owned runs.**
   `logcat_start` may join an explicit/parent run (`diagnostics.rs:2394-2402`;
   `run_scope.rs:49-68`) while `logcat_stop` unconditionally calls
   `run.finalize_pass()` and clears the active run (`diagnostics.rs:2572-2573`
   and `2587-2590`). `LogcatCapture` has no `finalize_on_stop` flag
   (`androidforge-diagnostics/src/logcat.rs:52-69`), unlike recording
   (`diagnostics.rs:332-337`). A logcat capture started inside a conformance or
   explicit run can close that report early.
7. **LOW (risk) - OCR engine is an unconstrained local command.**
   `ocr::engine()` honours `ANDROIDFORGE_OCR_COMMAND` and `run_engine` executes
   it with `std::process::Command` (`ocr.rs:135-181`). It is opt-in and
   host-local, but a hostile environment value can execute arbitrary local
   software. Consider an allowlisted executable name or an explicit config key.
8. **LOW (risk) - JUnit parsing is shallow.** Only direct `<testsuite>`
   children of `<testsuites>` and direct `<testcase>` children of a suite are
   counted (`junit.rs:50-64`, `103-106`). Nested suites or wrapper elements can
   be silently undercounted; no `E_JUNIT_INVALID` is raised for an otherwise
   well-formed but deeper document.
9. **LOW (risk) - `tool_definitions()` is rebuilt on every `tools/call`
   validation** (`mcp.rs:1739-1741`), walking the clap catalog and constructing
   the full catalog each time. This is correctness-safe but unnecessarily
   expensive for a busy stdio session; cache by process lifetime.

## 14. Cross-references

- `06-app-apk.md` - APK identity, install verification, app/intent internals
  behind `commands/app.rs` and `agent.rs`.
- `07-ui-core.md` - hierarchy, selector and `UiManager` internals behind
  `commands/ui.rs` and `scenario.rs`.
- `08-observation-bounds-a11y-visual.md` - observation tokens, refs, bounds and
  visual comparison used by UI receipts and capture screenshot.
- `09-diagnostics-core.md` - capture, logcat, performance and failure-bundle
  internals behind `commands/diagnostics.rs`.
- `10-device-services-network.md` - device services and local mock/network
  internals behind `commands/mock.rs` and `commands/device.rs`.
- `11-automation.md` - fixture, conformance, scenario-core and JUnit internals
  behind `commands/scenario.rs`, `commands/agent.rs` and `junit.rs`.
- `12-cli-entry-output.md` - `main.rs`, output envelope, JSON/JSONL and
  compaction used by every handler here.
- `13-cli-session-device-build-report.md` - session, `devices.rs`, build,
  doctor, report and bundle handlers adjacent to this scope.
- `15-desktop-tests-support.md` - desktop consumer of the same JSON catalog,
  test-support helpers and overall test strategy.

## 15. How to extend safely

1. **New CLI leaf:** add the clap variant/args in `cli.rs`, dispatch in
   `commands/mod.rs`, add a `canonical_name` arm, then let `catalog.rs` classify
   it as read-only/device-mutation/destructive/unsafe/long-running. The catalog
   is derived from clap (`catalog.rs:54-93`), so a missing classification
   silently becomes `read-only`; add an explicit test.
2. **New MCP tool:** prefer a curated arm only for safety-sensitive or
   high-traffic paths; otherwise let the generated tool cover it. If curated,
   add the schema in `tool_definitions`, an arm in `tool_argv`, and unit tests
   for both schema and argv. Never add a physical capability key to a schema,
   never emit `--allow-physical-*`, and add `confirm=true` for any destructive
   or device-mutating operation. Keep `call_tool`'s advertised-name check
   intact.
3. **New UI action:** add it to `ui_input_operation` if it injects input, use
   `execute_in_run!`, honour `--dry-run` before resolving a device, support
   refs/postconditions through the existing observation and receipt helpers,
   and never fall back from a failed selector to arbitrary coordinates unless
   the caller explicitly opts in.
4. **New diagnostics/capture:** respect config timeouts and byte caps, write
   artifacts through `RunContext`, and keep start/stop run ownership symmetric
   (see RISK-14-6).
5. **New mock scenario:** put routes and bounds in fixture JSON, keep the
   default bind loopback and redaction on, add a schema-validated test, and
   never change host proxy/profile settings for named scenarios.
6. **New scenario step:** use an existing audited app/UI/fixture operation, add
   an `audited_operation()` name, ensure `UNSAFE_STEP_KINDS` still excludes it,
   and record exactly one run step per attempt.
7. **New JUnit shape:** extend parsing conservatively and add a unit test with
   a synthetic XML document; keep the raw XML artifact and redaction path.
8. **Any new test campaign** must follow `AGENTS.md`: delegate verification to
   a `opencode-go/hy4-flash-free#high` subagent, isolate `ANDROIDFORGE_HOME`,
   and never pass `--allow-physical-mutation` on a physical device without
   explicit approval.
