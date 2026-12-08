# 11 — Automation: fixtures, hooks, conformance, scenarios, external runs and JUnit import

> **Scope.** `crates/androidforge-automation` in full, plus the CLI wiring in
> `crates/androidforge-cli/src/commands/{automation,scenario,agent}.rs` and
> `crates/androidforge-cli/src/junit.rs`. Adjacent files (`commands/report.rs`,
> `commands/matrix.rs`, `cli.rs`, `main.rs`, `context.rs`,
> `androidforge-core/src/config.rs`) were read to verify call sites and flags but
> are **not** inventoried here.
>
> **Warning: code is truth; docs can be stale.** Every anchor below was verified
> against the working tree on 2026-11-29. If prose and code disagree, the code at
> the cited `file:line` wins. No code was changed, built or tested to produce
> this document.

## 1. Inventory of files in scope

| Relative path | Lines | Role |
| --- | ---: | --- |
| `crates/androidforge-automation/Cargo.toml` | 27 | Crate manifest; deps on core/process/adb/app/ui/diagnostics, `serde`, `serde_json`, `toml`, `regex`, `tokio`; dev-dep `jsonschema` (`:12-27`). |
| `crates/androidforge-automation/src/lib.rs` | 37 | Module tree and public re-exports (`:3-37`); the crate's entire API surface. |
| `crates/androidforge-automation/src/fixture.rs` | 2795 | Fixture manifests, declarative debug-only app state, template resolution, consent gates, step executor, retry/failure policy. |
| `crates/androidforge-automation/src/hook.rs` | 740 | Named debug hooks (broadcast/deep link/shell/instrumentation/local command) and postcondition verification. |
| `crates/androidforge-automation/src/conformance.rs` | 645 | Conformance manifests, setup fixture, script/Maestro/fixture flows, expectation checks, artifact glob and JSON-path assertions. |
| `crates/androidforge-automation/src/scenario.rs` | 1462 | Host-agnostic declarative scenario core: allowlist, validation, planning, executor trait, repeats, per-step error policy, flake summary. |
| `crates/androidforge-automation/src/external.rs` | 370 | `run --` / `run exec` external process wrapper, run/artifact/logcat/screenshot capture, environment contract. |
| `crates/androidforge-automation/src/maestro.rs` | 442 | Optional Maestro CLI discovery, version/help probes, Java env, bounded run, output artifact registration. |
| `crates/androidforge-automation/src/instrumentation.rs` | 132 | `am instrument -w -r` wrapper with output heuristics and failure step recording. |
| `crates/androidforge-cli/src/commands/automation.rs` | 669 | CLI handlers for `hook`, `fixture`, `conformance` and `test` (Maestro/instrumentation). |
| `crates/androidforge-cli/src/commands/scenario.rs` | 763 | Device-facing `ScenarioExecutor` implementation, run scope ownership, NDJSON iteration stream, step recording. |
| `crates/androidforge-cli/src/commands/agent.rs` | 1686 | `agent test` stage machine, dry-run plan, consolidated report, failure explanation; delegates `agent matrix`. |
| `crates/androidforge-cli/src/junit.rs` | 232 | JUnit XML parser → `JunitSummary`/`JunitCase`, per-suite run steps, XML artifact. |

There is **no** `commands/junit.rs`. JUnit import is wired from
`crates/androidforge-cli/src/commands/report.rs:783-787,791-949` (out of scope).
`agent matrix` is dispatched to `crates/androidforge-cli/src/commands/matrix.rs`
at `commands/agent.rs:31` (out of scope); its semantics are summarized in root
`ARCHITECTURE.md:122-132`.

## 2. Architecture at a glance

`androidforge-automation` is a *library of orchestration primitives*, not a
second execution model. It never owns a session, a lock or a daemon: every
public `run_*` function receives `&Session`, `&mut RunContext`, managers and
options from the CLI composition root. Dependency direction is strictly
feature → core/process/adb/app/ui/diagnostics (`Cargo.toml:12-23`); no feature
crate depends on `cli`, and this crate performs no device I/O in its pure
planning/validation paths (`fixture.rs:927-1057`, `scenario.rs:781-802,924-990`).

Two distinct safety models coexist and must not be confused:

1. **Fixtures are project-authored programs.** They may declare raw `adb`,
   device `shell` and local `script` actions (`fixture.rs:216-323`), gated by
   `requires_confirmation`/`--yes`, physical-risk flags and run evidence.
2. **Scenarios are allowlisted wrappers.** A scenario can only dispatch the 11
   audited operations listed in `scenario.rs:61-94,192-261`; it has no shell,
   raw adb or arbitrary-program step, and its CLI executor forwards each step
   to an already audited operation (`commands/scenario.rs:317-473`). Scenario
   `fixture_apply`/`fixture_reset` call *only* `apply_fixture_state` /
   `reset_fixture_state` (`commands/scenario.rs:561-632`), never a whole fixture
   script list — so the fixture escape hatch is not reachable from a scenario.

Everything writes into one run: `RunContext::start_step` / `finish_step_*`
envelope the external work (`fixture.rs:1492,1549,1596`; `hook.rs:87,396`;
`conformance.rs:123,320,323`; `external.rs:80,247,270`; `junit.rs:155-187`).
Nested CLI calls are pinned to the same run id through a cloned context with
`run_arg` set (`commands/scenario.rs:300-315`).

## 3. Fixtures (`fixture.rs`)

### 3.1 Manifest discovery, parsing and validation

`FixtureManifest` (`fixture.rs:57-77`) has `version` (default 1, `:43,79-81`),
`name`, optional `description`, `default_timeout_secs`, `requires_confirmation`,
`vars`, optional `state`, `steps`, and a skipped `source_path`. Every struct uses
`deny_unknown_fields` (`:58,94,106,115,145,157,197,217`). Parsing is chosen by
extension: `.json` → `serde_json`, anything else → `toml` (`fixture.rs:495-505`).
Discovery accepts `<fixtures_dir>/<name>.{toml,json}` and
`<fixtures_dir>/<name>/fixture.{toml,json}` (`core/config.rs:577-590`;
`fixture.rs:507-553`), with `list_fixtures` sorting by name and reporting
per-pack validity (`fixture.rs:555-613`). `load_fixture` sets `source_path` and
calls `validate_manifest` (`fixture.rs:475-493,641-658`); `validate_fixture`
returns a `FixtureValidation` with error/warning arrays instead of an error
(`fixture.rs:615-639`).

`validate_manifest_report` (`fixture.rs:660-773`) rejects unsupported versions
and empty names, warns on empty steps, validates declarative state (`:678-680`),
rejects duplicate step names, `retries > 20` (`:687-689`) and zero timeouts
(`:690-692`), requires a non-empty script command (`:693-698`), rejects
absolute/`..` app-private paths (`:706-713`), requires a selector for `assert`
(`:721-741`), requires a `state` block for `apply_state`/`reset_state`
(`:742-760`) and warns when destructive steps lack `requires_confirmation`
(`:761-769`).

### 3.2 Declarative app state

`FixtureState` has three independent parts (`fixture.rs:91-102`):

- `prefs` (`:104-111`): a **fixture-owned** UTF-8 `key=value` file, not Android
  `SharedPreferences` XML. Keys match `[A-Za-z0-9_.-]+` and are ≤128 chars
  (`:898-904`); values contain no control/newline characters (`:790-795`);
  output is sorted and deterministic (`:915-925`). Default path
  `files/androidforge/fixture-prefs.txt` (`:53`).
- `history` (`:113-124`): opaque seeding via a user-supplied **argv array**
  (never a shell string), bounded by `MAX_FIXTURE_HISTORY_COUNT = 1000`
  (`:45-47`), with validated argv (`:882-896`) and env names/values
  (`:813-822`). The writer receives `ANDROIDFORGE_FIXTURE_STATE_MODE`,
  `...HISTORY_COUNT`, `...HISTORY_OUTPUT`, serial/package/adb (`:1197-1222`).
- `installed_version` (`:126-154`): `assert` against `AppManager::status`, or
  `set` stamps `files/androidforge/installed-version.txt` (`:55`). Both modes
  refuse non-debuggable apps (`:1277-1355`).

Paths are validated before any device call: relative, ≤240 bytes, ≤8 components,
no control characters, backslashes, `..`, absolute prefixes (`:845-880`, limits
at `:47-51`). `plan_fixture_state` (`:926-1057`) resolves templates, revalidates
argv and produces a device-free `FixtureStatePlan`; `fixture_state_reset_commands`
(`:1059-1090`) deduplicates declared paths and emits `run-as <pkg> rm -f <path>`
argv, revalidating each path.

### 3.3 Consent, debuggability and execution

Consent is never inferred by core: `require_fixture_data_mutation`
(`fixture.rs:1092-1109`) returns `E_PHYSICAL_DEVICE_MUTATION_BLOCKED` unless the
caller passes `allow_data_mutation`, and `require_fixture_debuggable`
(`:1111-1123`) returns `E_APP_NOT_DEBUGGABLE` (no rooting). `apply_fixture_state`
(`:1155-1364`) checks both gates at `:1164-1165`, writes prefs/history/version
through `AppFiles::push` (`run-as`), captures writer stdout/stderr artifacts
(`:1234-1247`) and verifies asserted versions. `reset_fixture_state`
(`:1366-1403`) removes **only** declared paths and records them in a JSON
artifact.

`run_fixture` (`:1405-1419`) is the backward-compatible entry point that passes
`allow_data_mutation = false`; `run_fixture_with_data_policy` (`:1421-1666`) is
the real runner. Phase selection is `:1438-1449`; destructive-step confirmation
is `:1451-1476`; each step starts a run step (`:1492`), dry-run marks it skipped
(`:1493-1507`), and real execution retries up to `retries` times with a 300 ms
sleep (`:1512-1593`), captures a failure bundle unless `capture = none`
(`:1566-1583`), and applies `on_failure = continue|cleanup|stop`
(`:1609-1638`). Final status is `Failed`/`Partial`/`Planned`/`Success`
(`:1642-1655`). `execute_step` (`:1668-2091`) dispatches `adb` (`:1702-1723`),
`shell` (`:1724-1742`), `install` (`:1743-1790`), uninstall/clear/launch/
force-stop/grant/revoke/appop (`:1791-1850`), push/pull and app-file push/pull
(`:1851-1897`), settings with read-back (`:1898-1918`), bounded `wait`
(`:1919-1926`), UI `assert` via `UiManager::wait` (`:1927-1968`), local `script`
(`:1969-2027`), backup/restore (`:2028-2044`) and apply/reset state
(`:2045-2087`). Templates expand `${PROJECT_ROOT}`, `${VAR}` and
`${ENV:NAME}` to a fixpoint over at most 8 rounds (`:2196-2276`); unresolved
templates are errors. The fixture environment contract is at `:2140-2194`.

CLI: `fixture list|validate|run|apply|reset` (`commands/automation.rs:107-161`).
`fixture run` resolves device, checks `Risk::Data`, and grants data mutation only
for emulators or after a risk flag (`commands/automation.rs:163-188`); failed and
partial statuses become `FixtureFailed`/`PartialFailure` (`:210-239`).
`fixture apply|reset` are single-action aliases that validate on the host before
acquiring a session (`:267-317,330-364,436-445`).

## 4. Hooks (`hook.rs`)

Hook definitions live in project config (`core/config.rs:14-86`): `kind` is one
of `broadcast`, `deep-link`, `shell`, `instrumentation`, `command`; optional
`action`, `component`, `uri`, `package`, `command` argv, `extras`, `timeout_secs`,
`idempotent`, `run_as` and `verify`. The name has no meaning to AndroidForge and
JobScheduler IDs are never guessed. `run_hook` (`hook.rs:56-113`) resolves the
named hook, starts a step, clamps timeout to ≥1 s (`:88`) and honors dry-run
(`:89-107`). Dispatch (`:118-318`) builds audited `adb shell_args`/`run_checked`
argv for broadcast (`:119-182`), deep link (`:183-216`), shell (`:217-238`) and
instrumentation (`:239-268`), or a local `CommandSpec` for `command`
(`:269-318`); `${ENV:NAME}` in extras/argv is expanded via `:688-707`. A nonzero
exit plus an "error" string is a failure (`:320-329`); non-idempotent hooks add a
note (`:330-335`).

**Postconditions.** Without `verify`, success means only "exit 0" and
`verification_state = "unverified"` with an explicit note (`:377-387`). With
`verify`, a pre-hook snapshot is taken best-effort (`:111-117`), then
`run_verification` (`:541-611`) polls until the configured timeout with 300 ms
sleeps (`:586-590`), requiring `must_change` (differs from baseline,
`:713-715`), `expect_contains`, and `expect_not_contains` (`:560-569`).
`verification_once` (`:415-539`) accepts a local `command` (precedence), a
remote `shell`, or UI expectations on text/activity/package via a fresh hierarchy
and `current_focus` (`:459-533`). Results carry `verified`,
`verification_state ∈ {verified, unverified, failed, not_run}` and attempt counts
(`:15-54,388-412`). The hook environment contract is `:644-686`. CLI:
`hook list|run` at `commands/automation.rs:21-105` with `Risk::Data` gating at
`:63-65`.

## 5. Conformance (`conformance.rs`)

Manifest (`:19-36`): `version = 1`, `name`, optional `description`,
`setup_fixture`, a tagged `flow` and `expect`. `ConformanceFlow` is `script`
(argv + optional `timeout_secs`), `maestro` (path + timeout) or `fixture` (name)
(`:42-58`); expectations are optional `status`, `exit_code`, artifact globs and
`json_paths` (`:60-71`). `load_conformance` (`:433-472`) parses **TOML only**,
rejects non-v1 versions and empty script commands, and records `source_path`.
Path resolution honors `--flow` (file or directory probed for
`conformance.toml`, `flow.toml`, `release-smoke.toml`) then configured/default
paths (`:384-431`). Script args expand `${PROJECT_ROOT}` and `${ENV:NAME}`
(`:474-497`).

`run_conformance` (`:108-336`): optional setup fixture (`:130-154`), flow
dispatch (`:156-231`) with 600 s script / 900 s Maestro defaults, expectation
checks (`:235-281`), self-reported external checks (`:282-287`, `:338-382`),
overall `passed = flow_success && all checks` (`:288`), and evidence-rich failure
steps (`:302-335`). Artifact globs are case-insensitive, support `*`/`**`/`?`,
never cross `/` for single `*`, and are matched against sorted relative files
(`:512-575`). `json_path` strips an optional `report.` prefix and walks dot keys
(`:577-584`). Named checks from the last JSON line of stdout are **evidence
only**; the flow exit code remains authoritative (`:92-96,282-287`). CLI:
`conformance run --flow <path>` at `commands/automation.rs:447-504`.

## 6. Maestro and instrumentation

`run_maestro` (`maestro.rs:31-214`) refuses when `[maestro].enabled` is false,
validates the flow file, discovers the launcher from config/PATH/managed install
(`:40-70`), probes `--version` and `test --help` with hard caps of 20 s and 15 s
(`:84-91,216-329`), forwards analytics opt-out env, `JAVA_HOME`/`PATH`
(`:127-141,331-350`) and registers up to 200 output files (`:352-394`). CLI flags
`test maestro <flow> [--timeout]` (`cli.rs:2620-2625`,
`commands/automation.rs:506-558`).

`run_instrumentation` (`instrumentation.rs:25-132`) builds
`am instrument -w -r [-e k v]* <pkg>/<runner>`, writes output to
`logs/instrumentation.txt`, and treats exit status plus the substrings
`failures!!!`, `process crashed`, `instrumentation failed`, `error:` as failure
(`:84-90`), suggesting `report import junit` on failure (`:121-130`). CLI flags
`test instrumentation <package> [--runner --class --method --extra KEY=VALUE
--timeout]` (`cli.rs:2626-2638`, `commands/automation.rs:559-627`).

## 7. Scenario runner

### 7.1 Core (`scenario.rs`)

Design contract is stated at `:1-27`: JSON (`.json`) or TOML (all other
extensions), no YAML dependency, unsafe kinds rejected before serde, dry-run
never dispatches, mutating steps require explicit consent, repeats summarized by
the existing `analyze_flaky`. `SCENARIO_VERSION = 1` (`:42`); the unsafe list
`shell, adb, command, exec, script, run, raw, http, network, file_write, delete`
is at `:47-59`. `AuditedOperation` maps 11 step kinds to labels
`app.launch`, `ui.tap`, `ui.text`, `ui.wait`, `ui.assert`, `ui.bounds`,
`ui.color_check`, `ui.screenshot`, `fixture.apply`, `fixture.reset`, `app.install`
(`:61-94,313-328`). `SelectorSpec`/`AssertSpec` require at least one condition
(`:115-160`); `ColorExpectation` and `BoundsRelation` are `:162-190`; the tagged
`ScenarioStep` enum with per-step `on_error` is `:192-265`. `ScenarioManifest`
(`:423-450`) has `version`, `name`, `description`, `repeat.count` (default 1),
`steps`, `source_path`; `ScenarioConsent` is `{confirmed, allow_device_mutation}`
(`:469-475`). The `ScenarioExecutor` trait is the only dispatch boundary
(`:524-546`); plan/iteration/summary shapes are `:548-618` and `is_pass` is
`:620-624`.

Parsing (`parse_scenario_text`, `:630-663`) does a *pre-pass* into `Value` for
shape validation, then strict serde, then semantic validation. `validate_manifest_shape`
(`:675-699`) rejects unsafe `type` tags case-insensitively with an explicit
"unsafe scenario step" error; `validate_manifest` (`:701-728`) checks version,
name, non-empty steps, `repeat.count >= 1`, and each step (`:730-779`), including
`parse_hex` validation for colors (`:761-764`). `plan_scenario` (`:781-802`) is
pure; `require_mutation_consent` (`:804-825`) gates mutating steps on both consent
bits with `E_PHYSICAL_DEVICE_MUTATION_BLOCKED`; `run_scenario` (`:827-852`) skips
the gate on dry-run and never calls the executor there. `run_iteration`
(`:854-922`) records `planned`/`success`/`failed`/`skipped`, honors
`on_error = fail|continue` (`:893-914`) and stamps per-step durations.

**Repeat/flake math.** `summarize` (`:924-953`) computes pass rate
`passed / total`, then `variance_stats` (`:955-966`) computes the **population**
mean, variance (divide by `n`) and stddev of per-iteration wall-clock durations.
`flake_summary` (`:968-990`) sets `min_runs = max(repeat.count, 2)`, converts each
iteration into a synthetic `RunReport` (`:992-1049`) and delegates to
`androidforge_core::analysis::analyze_flaky`, collecting classifications and
`flaky_steps` where classification == `flaky`. One run therefore yields
`insufficient_evidence` by design.

### 7.2 CLI executor (`commands/scenario.rs`)

`load_manifest` (`:39-66`) detects JSON by extension **or** a leading `{` body
and re-parses through a synthetic `.json` path while preserving `source_path`.
`scenario validate` (`:68-86`) returns the plan without a device. `scenario run`
(`:118-238`) overrides `repeat` with `--repeat`, does a device-free dry-run with
`NoopExecutor` (`:125-144`), otherwise resolves session/device, computes
`allow_device_mutation` from emulator kind or any scoped physical flag
(`:151-161`), begins one `RunScope` (`:171-185`), runs, records skipped steps
(`:240-263`), finalizes pass/fail and emits one NDJSON `iteration` event per
iteration when `--jsonl` (`:88-116,237`).

`CliExecutor` (`:293-298,695-716`) maps steps to audited operations in
`dispatch` (`:317-473`): launch/install via nested pinned contexts (`:328-351`),
tap/text with `Risk::Input` checks (`:352-389`), wait (`:390-410`), assert via
`check_assertions` (`:411-414,475-523`), bounds via `ui.assert_bottom_y*`
(`:415-442`), color via `screencap -p` + `check_pixel` with a 64 MiB cap
(`:443-445,525-559`), screenshot (`:446-464`) and fixture state (`:465-470,561-632`).
`record_step` (`:634-692`) appends one run step per attempt except for
launch/install/fixture steps, which record themselves; success details gain
`step_kind` and `on_error` (`:664-678`). Tests at `:718-763` assert the complete
allowlist mapping. CLI flags: `scenario run <file> [--repeat N]` and
`scenario validate <file>` (`cli.rs:2593-2617`), plus global `--dry-run`,
`--yes`, `--jsonl`, `--allow-physical-*`.

## 8. External `run --` contract (`external.rs`, `report.rs`, `main.rs`)

`ExternalRunOptions` (`:16-39`) defaults to a 600 s timeout with no capture;
`ExternalRunResult` (`:41-59`) carries exit code, success/timed_out flags,
duration, stdout/stderr artifact paths, artifacts, warnings and timestamps.
`run_external` (`:61-285`) rejects an empty program (`:71-76`), optionally
captures start/end screenshots (`:87-100,190-196`), builds `CommandSpec` with
cwd = project root, argv array (no shell), 16 MiB stdout/stderr caps and
injected env (`:102-116`), runs bounded (`:117-124`), writes stdout/stderr
artifacts (`:130-153`), optionally collects raw + filtered logcat tails
(`:155-188`), and on failure captures a failure bundle when any capture flag is
set (`:198-262`). `success = output.success && !output.timed_out` (`:198`).

**Environment contract** (`external_environment`, `:287-325`):
`ANDROIDFORGE_SESSION`, `ANDROIDFORGE_SERIAL`, `ANDROIDFORGE_PACKAGE`,
`ANDROIDFORGE_ARTIFACTS` (run dir), `ANDROIDFORGE_PHASE=run`,
`ANDROIDFORGE_ADB`, `ANDROIDFORGE_ROOT`, `ANDROIDFORGE_RUN_ID` and
`ANDROIDFORGE_EXE` (when discoverable). Hooks use the same set with
`ANDROIDFORGE_PHASE=hook` and adb from config (`hook.rs:644-686`); fixtures add
`ANDROIDFORGE_APK`, `ANDROIDFORGE_PROJECT`, merge `--var` values and allow stage
phases (`fixture.rs:2140-2194`). `ANDROIDFORGE_RUN_ID` lets scripts recursively
call the CLI and join the same run (`run_scope.rs:33`;
root `ARCHITECTURE.md:213-214`).

CLI: `preprocess` rewrites `androidforge run <program>` to `run exec <program>`
(`main.rs:266-306`); flags are `run exec --name --capture-screen --capture-logcat
--timeout -- <program...>` (`cli.rs:2641-2653,2704-2716`), wired at
`commands/report.rs:591-659`.

## 9. JUnit import (`junit.rs`, `report.rs`)

`JunitCase` (`:8-16`) records suite, classname, name, status, time and failure
text; `JunitSummary` (`:18-28`) aggregates passed/suites/tests/failures/errors/
skipped/cases plus the raw XML artifact. `import_junit` (`:30-191`) validates the
file, parses with `roxmltree`, accepts `<testsuite>` or `<testsuites>` roots
(`:49-70`), stores the XML at `junit/<file>` with kind `junit_xml`
(`:71-80`), then counts direct `testcase` children (`:103-149`) and emits one
run step per suite with failure/error details (`:155-187`). Skipped tests are
counted but do not fail the suite; failures/errors do (`:129-140,159-175`).

CLI: `report import junit <paths...>` (`cli.rs:2953-2960`) resolves files or
directories recursively, sorts/dedups (`commands/report.rs:882-949`), joins the
active run or creates an implicit `junit-import` run (`:791-823`), merges all
summaries into one result and fails the run on any failure/error
(`:824-879`). It never executes tests.

## 10. `agent test` pipeline (`commands/agent.rs`)

Dispatch: `brief`, `test`, `matrix` (`:27-33`; matrix delegated out of scope).
`RunState` (`:35-112`) accumulates stages, warnings, artifacts, run/session/
device/APK identity and the first failure; argv builders for the *equivalent*
CLI calls are `:114-209`, so each recorded stage has a reproducible command.
`finalize` (`:235-427`) explains failures via `explain_run` (`:211-220`), adds
`explain_failure` and `consolidated_report` stages, writes
`<state>/agent-tests/agent-test-<ts>-<id>.json` atomically (`:345-378`) and sets
status/exit code from the first failure (`:407-426`). `pipeline_failure`
(`:429-466`) produces a structured result even when config cannot load.

`test` (`:503-1220`) is an explicit stage machine: request validation (`:504-517`),
config validation (`:525-565`), flow argument normalization (`:580-586`),
session resolution/reuse/ensure (`:588-762`), device verification and
`Risk::Data` gate (`:764-801`), APK resolution (`:803-869`), APK inspection
(`:870-921`), installed-build comparison with hash/split proof (`:923-1044`),
conditional install requiring `--install` and never clearing data
(`:1046-1125`), optional fixture (`:1126-1171`) and optional conformance
(`:1173-1216`), then `finalize`. `dry_run` (`:1236-1638`) stops before any
session/device mutation and reports `required_confirmations`,
`state_changing_operations`, `destructive_operations = []` and
`next_actions[0].command.argv` from `dry_run_execute_argv` (`:1640-1686`). The
pipeline never passes `--fresh`, never clears data and never uninstalls
(root `ARCHITECTURE.md:156-162`).

## 11. Public contracts at a glance

**Schemas.** Fixture `schema/fixture.schema.json`, scenario
`schema/scenario.schema.json`, conformance `schema/conformance.schema.json`,
hook `schema/hook.schema.json`, agent result `schema/agent-test.schema.json`
(validated by unit tests at `fixture.rs:2557-2594`, `scenario.rs:1098-1104`).
Scenario/conformance/fixture manifests are `version = 1` and reject unknown
fields; scenario and fixture accept JSON or TOML, conformance accepts TOML only.

**CLI flags.** `fixture run <name> [--phase ... --apk PATH --var KEY=VALUE]`,
`fixture apply|reset <name> [--package PKG --var KEY=VALUE]`,
`hook list|run <name>`, `conformance run [--flow PATH]`,
`test maestro <flow> [--timeout]`,
`test instrumentation <package> [--runner --class --method --extra KEY=VALUE
--timeout]`, `scenario run <file> [--repeat N]`,
`scenario validate <file>`, `run exec --name --capture-screen --capture-logcat
--timeout -- <program...>`, `report import junit <paths...>`,
`agent test [--apk --variant --session-id --avd --serial --owner --profile --ttl
--port --split --install --flow --fixture]` (`cli.rs:449-489,2542-2639,2641-2716,
2953-2960`). Global gates: `--yes`, `--dry-run`, `--json`, `--jsonl`, `--trace`,
`--allow-physical-{mutation,app-control,data,network,install,input}`
(`cli.rs:85-105`; `context.rs:54-74,410-427`).

**Result shapes.** `FixtureRunResult` (`fixture.rs:435-448`),
`FixtureValidation`/`FixtureSummary` (`:388-408`), `HookResult` (`hook.rs:15-41`),
`ConformanceResult`/`ConformanceCheck` (`conformance.rs:73-106`),
`ScenarioRunResult`/`ScenarioSummary`/`FlakeSummary` (`scenario.rs:548-618`),
`ExternalRunResult` (`external.rs:41-59`), `JunitSummary` (`junit.rs:18-28`),
`InstrumentationResult`/`MaestroResult` (`instrumentation.rs:10-23`,
`maestro.rs:15-29`).

## 12. Invariants and safety

- **JSON/TOML only, never YAML.** `fixture.rs:495-505` and `scenario.rs:630-641`
  branch on extension; `conformance.rs:443` is TOML-only. No YAML dependency is
  declared (`Cargo.toml:12-23`).
- **Audited step allowlist.** `UNSAFE_STEP_KINDS` (`scenario.rs:47-59`) is
  rejected before serde (`:675-699`); unknown tags and unknown fields fail via
  `deny_unknown_fields` (`:117,141,165,195,424,438`); the CLI executor maps only
  the 11 audited operations (`commands/scenario.rs:319-473,740-761`).
- **Explicit data consent.** Core never infers consent from device kind
  (`fixture.rs:1092-1109,1421-1434`; `scenario.rs:469-475,804-825`); the CLI
  grants it only for emulators or scoped flags after `Risk::Data` checks
  (`commands/automation.rs:163-173,360-364`; `commands/scenario.rs:151-169,600-601`).
- **Physical gates.** `ensure_risk_allowed` funnels decisions through
  `Risk::{AppControl,Data,Network,Install,Input}` (`context.rs:54-74,410-427`);
  hook/fixture/conformance/Maestro/instrumentation all call it before device
  work (`commands/automation.rs:63-65,166-168,462-463,523,578`).
- **Per-step error policy.** Fixtures use `on_failure = stop|continue|cleanup`
  (`fixture.rs:178-185,1609-1638`); scenarios use `on_error = fail|continue`
  (`scenario.rs:96-113,893-914`).
- **Bounded runs.** Fixture retries ≤20 with 300 ms sleeps
  (`fixture.rs:687-689,1512-1593`); history count ≤1000 and state paths bounded
  (`:45-55,845-880`); waits capped at 120 s (`:1919-1925`); Maestro probes
  capped at 20/15 s and Maestro artifacts at 200 (`maestro.rs:84-91,300-329,363`);
  external output capped at 16 MiB (`external.rs:110-111`); hook verification
  polls only to timeout (`hook.rs:541-590`). See BUG-2 for an unbounded repeat
  edge.
- **Secrets.** `${ENV:NAME}` is resolved at use time and not echoed into step
  descriptions (`fixture.rs:2196-2249`, `describe_action` `:2329-2383`); plain
  report strings/artifacts still pass through the normal redactor
  (root `ARCHITECTURE.md:307-309`).

## 13. Tests covering this area

| File:line | Coverage |
| --- | --- |
| `fixture.rs:2399-2410` | JSON/TOML fixture parsing. |
| `fixture.rs:2413-2436` | Template and fixpoint expansion; unresolved templates. |
| `fixture.rs:2439-2458` | Destructive-action classification and kinds. |
| `fixture.rs:2492-2555` | Declarative state parsing and unknown-field rejection at every level. |
| `fixture.rs:2557-2594` | `fixture.schema.json` conformance and bounds/shell-string rejection. |
| `fixture.rs:2596-2637` | Sorted prefs format, key validation, bounded relative state paths. |
| `fixture.rs:2639-2672` | History writer is argv, not a shell string. |
| `fixture.rs:2674-2722` | Device-free state planning and invalid-bound refusal. |
| `fixture.rs:2732-2794` | Explicit consent, debug-only refusal, deduplicated reset commands. |
| `hook.rs:729-739` | `must_change` baseline semantics and env expansion. |
| `conformance.rs:590-644` | Artifact glob, JSON path, timeout parsing, external check parsing. |
| `scenario.rs:1174-1195` | TOML/JSON parsing and scenario schema conformance. |
| `scenario.rs:1197-1231` | Unsafe/unknown steps and fields rejected. |
| `scenario.rs:1233-1263` | Dry run builds a plan with zero dispatches. |
| `scenario.rs:1265-1297` | Pass rate, population variance and stddev. |
| `scenario.rs:1299-1348` | Flake classification and insufficient-evidence minimum. |
| `scenario.rs:1350-1407` | Per-step `fail`/`continue` propagation. |
| `scenario.rs:1409-1447` | Mutation consent gate and invalid-manifest refusal before dispatch. |
| `scenario.rs:1449-1461` | Every unsafe kind rejected by shape validation. |
| `external.rs:344-369` | External environment contract keys. |
| `maestro.rs:409-441` | Batch-script detection and version extraction. |
| `junit.rs:199-231` | JUnit suite import, failure accounting, run finalization. |
| `commands/scenario.rs:723-762` | Selector mapping and full allowlist/no-unsafe audit. |

## 14. BUGS / RISKS

**BUG-1 — Conformance fixture flows cannot apply declarative state (Medium).**
`conformance.rs:134` and `conformance.rs:218` call `run_fixture`, which is the
compatibility wrapper that hard-codes `allow_data_mutation = false`
(`fixture.rs:1405-1419`). A `setup_fixture` or `fixture` flow whose `apply_state`
step uses `state` therefore fails at `fixture.rs:1164` with
`E_PHYSICAL_DEVICE_MUTATION_BLOCKED`, even on an emulator and even with `--yes`;
the CLI conformance handler (`commands/automation.rs:453-504`) never computes a
data-mutation capability. Workaround: use imperative fixture steps, or run
`fixture apply` separately before `conformance run`.

**BUG-2 — `repeat.count` is unbounded (Medium).** `validate_manifest` rejects
only `count == 0` (`scenario.rs:717-722`); `run_scenario` then reserves capacity
and iterates `1..=count` (`scenario.rs:840-843`), and `--repeat` is a raw `u32`
(`cli.rs:2608-2609`). A large value can allocate gigabytes or spin effectively
forever, violating the bounded-run invariant. No CLI or core cap exists.

**Risks (no confirmed defect):**

- **R-1 (Low).** `expect.status` values other than `success|passed|failure|failed`
  are not rejected at load time (`conformance.rs:433-472`) and silently produce a
  failing check (`:236-248`); a typo looks like a flow failure.
- **R-2 (Low).** `${PROJECT_ROOT}`/`${ENV:NAME}` expansion in conformance command
  args is a single pass (`conformance.rs:474-497`), unlike the fixture fixpoint
  (`fixture.rs:2206-2214`); env values containing templates are left literal.
- **R-3 (Low).** Stdout/stderr artifact write failures in `run_external` are
  swallowed with `.ok().map(...)` (`external.rs:130-153`), so `script_checks`
  may see no stdout with no warning.
- **R-4 (Low).** Fixture `script` argv is only checked for non-emptiness at
  validation (`fixture.rs:693-698`), while `history.command` gets full argv
  validation (`:803-807`); a malformed script argv fails later at dispatch
  (`:1969-2001`).
- **R-5 (Low).** `wait > 60 s` is only a warning (`fixture.rs:714-720`) but
  `> 120 s` is a hard execution error (`:1919-1925`): a "valid" fixture can
  fail at runtime.
- **R-6 (Low).** Reserved `ANDROIDFORGE_*` env keys can be overridden by
  fixture `vars` (`fixture.rs:2192`), history `env` (`:1220-1222`) and hook
  `extras` (`hook.rs:281-283`) because they are inserted last; a project-authored
  manifest can spoof session/run/adb values passed to its own scripts.
- **R-7 (Low).** Hook env expansion errors use `E_FIXTURE_INVALID`
  (`hook.rs:688-707`), and instrumentation failure detection uses substring
  matching such as `error:` (`instrumentation.rs:84-90`), which can misfire on
  benign test output.
- **R-8 (Low).** JUnit import counts only direct `testcase` children
  (`junit.rs:103-106`); nested `<testsuite>` structures and declared `tests`
  attributes are ignored, so summaries can under-count.

## 15. How to extend safely

1. **New manifest field:** add it with `#[serde(default)]` and keep
   `deny_unknown_fields`; add the matching property to `schema/*.schema.json`
   and a test that validates both serde and schema (`fixture.rs:2557-2594`,
   `scenario.rs:1098-1104`).
2. **New scenario step:** add an allowlisted variant to `ScenarioStep`
   (`scenario.rs:192-261`), an `AuditedOperation` label (`:61-94`), validation
   (`:730-779`), a `CliExecutor::dispatch` arm (`commands/scenario.rs:319-473`)
   that forwards to an existing audited operation, and an entry in the mapping
   test (`commands/scenario.rs:740-761`). Never add shell/adb/exec steps or
   bypass `ScenarioExecutor`.
3. **New fixture action:** implement a bounded arm in `execute_step`
   (`fixture.rs:1668-2091`), mark it destructive in `is_destructive` (`:376-385`)
   if applicable, and add confirmation plus a `RunContext` step; never let a
   fixture action skip the run report.
4. **New env var:** add it to every relevant environment builder
   (`external.rs:287-325`, `hook.rs:644-686`, `fixture.rs:2140-2194`) and keep
   names `ANDROIDFORGE_*`.
5. **Consent changes:** keep the capability decision in the CLI after the
   physical gate; never make core infer consent from `DeviceKind`. Update both
   `require_fixture_data_mutation` and `require_mutation_consent` tests.
6. **Bounded work:** any new loop needs a hard cap and a wall-clock timeout;
   add a regression test for the cap. Consider fixing BUG-2 first.
7. **Do not add YAML** or a second test DSL; keep Maestro/conformance external
   and evidence-only, and keep JUnit import read-only.

## 16. Cross-references

- `docs/architecture/01-workspace-build-release.md` — crate graph, workspace
  conventions and release process for this crate.
- `docs/architecture/02-core-foundation.md` — errors/exit codes and config
  (`Risk`, `HookConfig`/`HookVerification`, `fixtures_dir`, `conformance_path`)
  used by every automation entry point.
- `docs/architecture/03-core-state-runs.md` — `RunContext` step/artifact model,
  state layout and report schemas that automation steps append to.
- `docs/architecture/05-emulator-avd.md` — emulator lifecycle and device
  preparation behind `agent test` session resolution.
- `docs/architecture/06-app-apk.md` — `AppManager`, `AppFiles`, permissions/AppOps
  and install identity used by fixture actions and agent stages.
- `docs/architecture/07-ui-core.md` — selector, wait, bounds, colour and
  screenshot primitives that scenario steps wrap.
- Root `ARCHITECTURE.md:290-296` — fixtures/hooks/conformance summary;
  `:204-217` — run/report model and external `run --`; `:42-162` — agent loop,
  stable refs, matrix and `agent test`; `:267-289` — UI/diagnostics primitives
  used by scenario steps; `:307-309` — redaction.
- Other sibling volumes (CLI composition, sessions/ownership, diagnostics and
  testing) are authored in parallel; consult the code anchors above if a link is
  absent.
