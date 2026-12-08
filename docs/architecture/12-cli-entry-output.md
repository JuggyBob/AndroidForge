# Architecture 12 — CLI entry, command surface, dispatch and output envelope

## Scope and authority

This document covers the CLI infrastructure of `androidforge-cli`: process entry and argv
preprocessing, the clap command tree and global flags, dispatch and canonical command naming,
`CliContext` construction with device/session resolution and physical-risk gates, the full/compact/
brief output-planner and its `--jsonl` / `--fields` / `--stats` interactions, run scoping, the shared
command helpers, the `context` command, the clap-derived command catalog, and the MCP server /
dispatch skeleton. MCP tool-generation internals are covered by the sibling MCP/tool-catalog
document (number 14); this document stops at the dispatch boundary and the safety properties the
server inherits from the CLI.

> **Code is truth; docs can be stale.** Every claim below is anchored to source with `file:line`.
> The root `ARCHITECTURE.md` (313 lines), release notes and other prose are treated as *claims to
> verify*, not as evidence. Where they disagree with code, the code wins and the disagreement is
> recorded in **BUGS/RISKS**. There is no `docs/ARCHITECTURE.md`; the root file is the overview.
> Note that `ARCHITECTURE.md:23-35` describes startup and config precedence at a level that does
> not mention the three early-dispatch paths (`main.rs:103-143`) or the argv rewrite limits.

No code was changed and no build, test, cargo, device or commit command was run to produce this
document; it is a read-only audit of the working tree at `A:\Projects\Active\AndroidForge`.

## File inventory (in scope)

Counts are total physical lines including blanks, measured with `Get-Content().Count`.

| Relative path | Lines | Role |
| --- | ---: | --- |
| `crates/androidforge-cli/src/main.rs` | 389 | Process entry, 32 MiB stack thread, current-thread Tokio, argv preprocessing, clap parse/error handling, three early-dispatch paths, output-plan assembly, dispatch/error emission. |
| `crates/androidforge-cli/src/cli.rs` | 3041 | Clap `Parser` root, every global flag, the 41 top-level commands and all nested arg structs; selector/notification conversion helpers. |
| `crates/androidforge-cli/src/commands/mod.rs` | 640 | `execute()` dispatch from `Command` to handlers; `canonical_name()` and per-family name helpers. |
| `crates/androidforge-cli/src/context.rs` | 725 | `CliContext`, `ScopedPhysicalFlags`, `Risk`, path/config/toolchain discovery, session/serial/device resolution, the single physical-mutation choke point, unit tests. |
| `crates/androidforge-cli/src/compact.rs` | 1973 | `OutputPlan`/`CompactLimits`, profile resolution, success/error shaping, per-command projections, one-line summaries, `next` command derivation, 15 unit tests. |
| `crates/androidforge-cli/src/run_scope.rs` | 371 | `RunScope`, `execute_in_run!`, implicit/explicit run selection, step finish, failure-bundle gating, build-identity and tool-version capture. |
| `crates/androidforge-cli/src/commands/common.rs` | 256 | `success()` constructor, read-only retry wrapper, selector/device/prepare/owner helpers, 3 unit tests. |
| `crates/androidforge-cli/src/commands/catalog.rs` | 826 | Clap-derived command catalog, tool-name derivation, hand-maintained safety classes, curated examples, 9 unit tests. |
| `crates/androidforge-cli/src/commands/context.rs` | 836 | `context` command: seven optional sections, advisory session signals, observation freshness, `next_actions`, 6 unit tests. |
| `crates/androidforge-cli/src/commands/mcp.rs` | 4804 | `mcp`/`tools` dispatch, tool catalog schema export, tool/resource definitions, bounded stdio JSON-RPC server, CLI subprocess dispatch and argv construction, 30 unit tests. |

Supporting files read for contracts but outside the requested scope:
`crates/androidforge-core/src/output.rs` (674 — envelope, `OutputOptions`, `--fields`, NDJSON,
stats), `crates/androidforge-core/src/error.rs` (492 — error codes and exit table),
`crates/androidforge-cli/tests/cli.rs`, `crates/androidforge-cli/tests/safety.rs`.

## Detailed architecture

### 1. Process entry and argv preprocessing

`main()` (`main.rs:18-36`) spawns a named thread with a 32 MiB stack because the nested async state
machines (process capture, UI waits, fixtures, diagnostics) overflowed the Windows main-thread
default. It builds a **current-thread** Tokio runtime (`main.rs:27-31`), blocks on `run()`, and exits
with the returned code; a panic in the worker maps to 101 (`main.rs:33-34`).

`run()` (`main.rs:38-255`) does five things in order:

1. Scans **raw** `args_os()` for `--json` / `--jsonl` and `--stats` before any parsing
   (`main.rs:39-44`). These three booleans exist only so a clap parse failure can still be emitted
   as a structured envelope.
2. Rewrites argv with `preprocess()` (`main.rs:45`, `266-329`) and starts the duration clock.
3. Parses with `Cli::try_parse_from` (`main.rs:47-102`). `--help` / `--version` print the clap text
   and return 0 (`main.rs:51-54`). Other clap errors map `InvalidSubcommand`, `UnknownArgument`,
   `InvalidValue` and `InvalidUtf8` to `E_INVALID_COMMAND` and everything else to
   `E_INVALID_ARGUMENT` (`main.rs:57-67`), strip "tip:" lines into suggestions
   (`main.rs:69-74`), append the `--help` suggestion (`main.rs:75-76`), and emit either JSON/NDJSON
   (`main.rs:77-93`) or plain stderr plus a zero-byte stats line (`main.rs:94-99`). The parse-error
   command label is literally `androidforge` (`main.rs:55`).
4. Handles three long-running/streaming commands **before** building `OutputOptions`
   (`main.rs:103-143`): `mcp serve` → `mcp::serve_stdio()`, `diagnostics logcat watch` →
   `stream_logcat_watch()`, `run events` → `stream_events()`. Each returns 0 on success or the
   `ForgeError` exit code on failure, printing only `error.message()` to stderr.
5. Builds the output plan, dispatches, and emits the final envelope (`main.rs:144-255`).

`preprocess()` is deliberately a tiny, unambiguous rewrite, not a second parser
(`ARCHITECTURE.md:27` agrees):

- `top_level_command_index()` (`main.rs:331-389`) skips known global flags: booleans by one token
  (`335-352`), value flags by two (`356-369`), `--flag=value` and any other `-...` by one
  (`370-385`), then returns the first non-flag token (`386`).
- `adb` with a trailing `--json` has that flag moved *before* the command, because raw adb is a
  trailing passthrough (`main.rs:274-285`).
- `run <not-a-subcommand>` inserts `exec` (`main.rs:286-306`); the recognized subcommands are
  `start|end|status|exec|checkpoint|resume|events|--help|-h` (`290-303`).
- `diagnostics ... logcat <not-a-subcommand>` inserts `tail` (`main.rs:307-327`); recognized
  subcommands are `tail|peek|query|watch|start|stop|status|--help|-h` (`318-323`).

### 2. Output-plan assembly and the final envelope

After the early returns, `--jsonl` is forced to imply `--json` for all downstream commands
(`main.rs:144-148`). `canonical_name()` supplies the envelope command label (`main.rs:149`,
`commands/mod.rs:212-295`). `compact::resolve()` produces the profile/limits plan
(`main.rs:150`, `compact.rs:48-82`). `OutputOptions` is then built in a fixed order
(`main.rs:151-195`): `new(json||jsonl, quiet)` → `with_jsonl()` → `with_stats()` → optional
`with_profile(plan.profile)` → optional `with_fields(keys)`. `--fields` is split on commas, trimmed
and empties removed (`main.rs:158-165`); an empty keep-set fails closed **before dispatch**
(`main.rs:166-195`) so no command can silently return `{}`.

Success handling (`main.rs:196-222`): fill a zero duration from `started`, warn when `--run` was
given but the handler did not attach a step (`201-206`), apply compact shaping (`207`), capture the
handler's exit code (`208`), then `emit_success` (`209`). An emit failure is converted into an error
envelope carrying session/device/run ids (`210-219`). Error handling (`main.rs:223-253`) mirrors it:
warn on unused `--run`, apply error shaping, extract session/device/run from the error body
(`233-240`), emit, and return `error.exit_code()`.

The envelope contract lives in `androidforge-core/src/output.rs`: schema version 1
(`output.rs:10`), `Envelope` fields `schema_version`, `status`, `command`, `exit_code`, optional
`run_id`/`session_id`/`device`/`profile`/`summary`/`next`/`result`/`error`, `artifacts`,
`duration_ms` (`output.rs:17-45`). `CommandSuccess` carries command, status (may be `failed`/`blocked`
for pipelines), result, human text, artifacts, ids, duration, exit code, summary, next and the
`stream` vector of pre-envelope NDJSON lines (`output.rs:47-134`). `OutputOptions` is presentation
only: `compact`, `profile`, `jsonl`, `stats`, `fields` (`output.rs:136-188`).

`emit_success()` (`output.rs:279-345`) trims fields first (`282-285`), builds the complete payload in
memory so stats are exact (`286-288`), writes one pretty JSON envelope by default, one minified
envelope with `--jsonl` (preceded by every `stream` line, `308-317`), or human text plus an
`Artifacts:` block (`318-341`). `emit_error()` (`output.rs:347-480`) fills command/session/device
fallbacks, emits an error envelope with `result: None`, or a structured human report to stderr
that abbreviates `report`/`junit`/`external_result` context (`399-461`).

`--fields` is enforced in the core writer, not in `main`: it requires an object result
(`output.rs:196-214`), rejects unknown keys with the sorted available-key list
(`output.rs:215-237`), preserves original key order, and never touches envelope fields. Stream lines
are trimmed only when they carry their own nested `result` (`output.rs:243-252`). Stats are a single
deterministic stderr line with `schema_version:1`, byte count, `estimated_tokens = ceil(bytes/4)`
and newline count (`output.rs:254-277`); human-mode errors report zero stdout bytes because the
payload buffer is empty (`output.rs:478`).

### 3. Dispatch and canonical names

`commands::execute()` (`commands/mod.rs:43-210`) is one exhaustive match over `Command`. Host-only
commands (`Doctor`, `Capabilities`, `Context`, `Agent`, `Mcp`, `Tools`, `Schema`, `Init`, `Config`,
`Build`, `Artifacts`, `Scenario`) receive `cli` or parsed args directly; all device-adjacent families
construct `CliContext::new(cli)?` at the point of dispatch (`mod.rs:64-208`) and hand it to the
handler. This means config/path/toolchain errors surface as ordinary `ForgeError`s before any
handler runs, but only for commands that actually build a context.

`canonical_name()` (`mod.rs:212-295`) maps every `Command` variant to the stable dot-separated label
used in envelopes, compact projections and evidence. Simple families delegate to helpers
(`session_name` 297-314, `devices_name` 316-332, `app_name` 360-385, `ui_name` 387-416,
`capture_name` 418-443, `diagnostics_name` 445-455, `run_name` 467-477, `report_name` 486-502,
`maintenance_name` 479-484) and a generic `NestedName` trait covers notifications/jobs/alarms/
permissions/appops/doze/standby/battery/network/time (`mod.rs:504-640`). Aliases never leak:
`device` → `devices.*` and `ctx` → `context` (`cli.rs:171,209`; `mod.rs:224,240`).

### 4. `CliContext`, resolution and risk gates

`CliContext::new()` (`context.rs:148-171`) discovers `ForgePaths` (honoring `--project`), loads and
validates `ForgeConfig`, applies the configured artifact directory back into both paths and config,
discovers the toolchain, then snapshots the global flags. The struct fields are the contract
consumed by every handler (`context.rs:115-131`): paths, config, toolchain, trace/json/quiet,
dry_run/yes, master physical flag, scoped flags, no_failure_capture, and the `--session`/`--serial`/
`--run` arguments. Manager constructors wrap config timeouts with `max(1)` floors
(`context.rs:173-221`); `redactor()` honors both config switches (`context.rs:223-229`).

Resolution order is explicit and fail-closed:

- `session_id()` resolves `--session` then `ANDROIDFORGE_SESSION` (`context.rs:231-237`).
- `load_session()` rejects terminal states with `E_SESSION_EXPIRED`, refuses cross-project reuse via
  `same_project_root()` (`context.rs:133-146`, `256-272`), and optionally touches the heartbeat
  (`context.rs:239-277`); `require_session()` turns absence into `E_SESSION_NOT_FOUND`
  (`context.rs:279-285`).
- `resolve_serial()` checks session↔`--serial` agreement, then `--serial`, then
  `ANDROIDFORGE_SERIAL`, then `[project].default_device`, then ADB discovery with explicit
  `DeviceNotFound`/`DeviceUnauthorized`/`DeviceOffline`/`DeviceAmbiguous` outcomes
  (`context.rs:294-382`). `serial()` prefers the session serial (`context.rs:287-292`).
- `resolve_device()` enforces serial ownership before inspection and rejects non-operational states
  (`context.rs:384-408`).

Physical consent is a **single choke point**. `ScopedPhysicalFlags` holds five independent opt-ins
(`context.rs:20-52`), `Risk` names them and provides both the narrow flag text and an operation
classifier (`context.rs:54-109`). `CliContext::ensure_risk_allowed()` and
`ensure_physical_mutation_allowed()` (`context.rs:410-437`) both funnel into `check_physical_risk()`
(`context.rs:473-486`), which delegates the actual decision to `check_physical_mutation()`
(`context.rs:488-507`): emulators are always allowed; physical devices require master or scoped
consent and produce `E_PHYSICAL_DEVICE_MUTATION_BLOCKED` (exit 4) with the narrow-flag suggestion.
Unmapped operation strings deliberately stay master-flag-only (`context.rs:79-108,432-437`).

### 5. Output profiles, NDJSON and stats interactions

`compact::resolve()` (`compact.rs:48-82`) chooses a profile in this precedence order: `agent brief`
(command-forced) > `--brief` > `--compact` > `--output-profile` > `[agent].profile` from project
config > Full. Limits default to 40 items / 240 chars (`compact.rs:18-30`) and are clamped to
1..500 and 16..10000 (`compact.rs:70-74`). Config is loaded independently and silently (`compact.rs:84-88`).

`apply_success()` (`compact.rs:91-101`) is a no-op for Full except clearing any handler-supplied
summary/next (`92-95`), which is what keeps default output byte-compatible with the pre-profile CLI.
For compact/brief it computes a one-line summary (`250-442`), derives up to three `next` commands
from `next_actions[].command.argv`, `next[]`, or a fresh `ui.observe` token/ref (`444-514`), caps
artifacts and drops hashes (`239-248`), then applies a per-command projection via `project_result()`
(`516-563`): observations (`565-699`), diffs (`701-741`), UI actions/receipts (`743-829`),
context (`831-891`), agent test (`893-987`), explanations (`989-1028`), performance (`1030-1095`),
installs (`1097-1209`), APK diff/inspect/resolve (`1211-1338`), and a generic recursive cap plus
ellipsis truncation for everything else (`1340-1464`).

`apply_error()` (`compact.rs:104-139`) never removes the code: it truncates suggestions and
artifacts, drops hashes (and sizes/descriptions in brief), bounds context to eight keys by a fixed
priority list (`141-148`), and shrinks known context shapes (`report` → status/failed/total,
`junit` → counts, `external_result` → exit/timeout/duration, nodes and arrays; `150-237`). Flags
compose rather than conflict: `--jsonl` sets `OutputOptions.jsonl` and `json`, `--fields` only trims
the final result object, `--stats` only appends a stderr line, and profile shaping happens earlier
on `CommandSuccess`/`ForgeError` (`main.rs:144-195`).

### 6. Run scope

`RunScope` (`run_scope.rs:14-18`) is created by `execute_in_run!` (`169-194`), a macro used instead
of a generic async function so blocks can borrow CLI args without a `'static` requirement.
`begin()` (`22-104`) resolves an explicit run from `--run`/`ANDROIDFORGE_RUN_ID`, otherwise the
session's active run, clearing a stale active pointer when the report is terminal (`35-48`);
terminal explicit runs are refused (`54-67`); otherwise it creates an implicit run with build
identity, tool versions, project/session/device metadata (`69-85`). It always starts a step when
asked and saves (`93-98`). `finish_success()` finalizes implicit runs and only saves explicit ones
(`110-128`); `finish_success_held()` deliberately leaves the run open for start/stop pairs such as
recording and logcat (`150-166`); `finish_failure()` attaches evidence and finalizes or saves
(`130-148`).

`finish_scope()` (`196-252`) writes run/session/device ids back into the success or error and, on
failure, captures a bounded failure bundle when `should_capture_failure()` allows it. That predicate
(`254-285`) respects `--no-failure-capture`, `--dry-run`, config, `preflight` context and a list of
pre-device error codes. `build_identity_for_run()` (`287-348`) prefers an observed install identity,
then a cached installed package/version, and never copies an *expected* certificate into an
observed field (`287-295`).

### 7. Shared helpers, catalog and MCP skeleton

`commands/common.rs` provides `success()` (`17-23`), `retry_read_only()` which validates the
allow-list, records every attempt and attaches a `retry` context object on failure (`25-104`), plus
selector/device/prepare/owner helpers (`106-190`). Retry is read-only by construction; there is no
state-changing retry path (`ARCHITECTURE.md:142-147` agrees).

`commands/catalog.rs` derives the catalog from clap itself (`catalog.rs:1-6,54-77`): it walks every
non-hidden subcommand (`79-98`), records path, `tool_name`, summary, long description, rendered
usage, safety class, arguments and examples (`99-180`), derives tool names by lowercasing and
collapsing non-alphanumerics (`182-198`), and attaches a curated safety class
(`unsafe` / `long-running` / `destructive` / `device-mutation` / `read-only`, `200-328`) and curated
examples with an argv-derived fallback (`330-507`). Schema version is 1 (`catalog.rs:69`).

`commands/mcp.rs` dispatch skeleton: `mcp()` refuses `serve` as a normal command because it is
long-running (`mcp.rs:21-29`); `tools()` dispatches `schema`, `catalog`, `install`, `status`,
`uninstall` (`31-47`); `tools_schema()` exports mcp/openai/json shapes with schema version 1
(`440-471`). The stdio server (`1593-1662`) reads bounded 16 MiB JSON-RPC lines (`1543-1591`),
routes `initialize`, `ping`, `tools/list`, `tools/call`, `resources/list`, `resources/read` and
`shutdown` with notifications ignored and unknown methods as `-32601` (`1674-1722`). `call_tool()`
validates the tool name against the advertised list before any argv construction (`1732-1755`),
runs the CLI as a child process, and returns text plus optional `structuredContent`
(`1755-1785`). `run_cli()` resolves `current_exe()`, captures bounded stdout/stderr on threads,
polls for 600 s and kills the tree on timeout (`1787-1866`). Generated tools are built from the
catalog (`1392-1470`), with all physical-capability and presentation flags stripped
(`1368-1390`); mutating tools require `confirm=true` before `--yes` is appended
(`3312-3320`). Resources are a fixed list plus per-schema entries (`1493-1541,3343-3411`).

## Public contracts

### Global flags (`cli.rs:15-134`; all `global = true`)

| Flag | Type / source | Contract |
| --- | --- | --- |
| `--json` | bool | Pretty JSON envelope on stdout; stderr carries diagnostics. |
| `--jsonl` | bool | Implies `--json`; one minified envelope per line, preceded by stream lines. |
| `--fields <KEYS>` | `Option<String>` | Comma-separated top-level `result` keys only; envelope is never trimmed. |
| `--stats` | bool | One `{"stats":{...}}` line on stderr after the payload. |
| `--output-profile` | enum, `ANDROIDFORGE_PROFILE` | `full` (default), `compact`, `brief`. |
| `--brief` / `--compact` | bool | Shorthands for the corresponding profiles. |
| `--max-items`, `--max-text-chars` | usize, env | Clamp compact list/text caps. |
| `--trace`, `--dry-run`, `--yes`, `--quiet`, `--no-failure-capture` | bool | Execution/presentation controls. |
| `--wait-for-confirmation`, `--confirm-text` (repeatable), `--confirmation-timeout` | string/list | OEM install-confirmation flow. |
| `--allow-physical-mutation` | bool | Superset grant for every physical risk. |
| `--allow-physical-app-control`, `--allow-physical-data`, `--allow-physical-network`, `--allow-physical-install`, `--allow-physical-input` | bool | Independent narrow grants (`context.rs:20-52`). |
| `--session`, `--serial`, `--project`, `--run` | strings/path | `--session` also from `ANDROIDFORGE_SESSION`; `--run` from `ANDROIDFORGE_RUN_ID`. |

### Canonical command names

41 top-level commands are declared at `cli.rs:158-358`; `canonical_name()` (`commands/mod.rs:212-295`)
produces labels such as `doctor`, `doctor.capacity`, `doctor.fix`, `context`, `agent.brief`,
`agent.test`, `agent.matrix`, `devices.list`, `devices.tag.add`, `devices.input.tap`,
`app.data export`, `ui.audit.a11y`, `capture.record.start`, `diagnostics.logcat`, `report.explain`,
`run.exec`, `adb`. Retained aliases: `ctx`→`context`, `device`→`devices`, `b`→`agent brief`,
`t`→`agent test`, `i`→`app install`, `l`→`app launch`, `o`→`ui observe`, `d`→`ui diff`,
`w`→`ui wait`, `perf`→`diagnostics performance`, `why`→`report explain`
(`cli.rs:171,209,395,398,935,939,1358,1361,1364,1371,2034,2773`).

### Exit behavior

The process exit code comes from `ForgeError::exit_code()` / the stable code table, never from a
generic 1 (`error.rs:9-43,47-100`): `InvalidCommand`/`InvalidArgument` 2, toolchain 3,
device/session/physical gates 4, boot/timeout 5, command/package/install 6, assertion/signature 7.
`--help`/`--version` return 0 (`main.rs:51-54`); an emit failure returns the emit error's code
(`main.rs:209-220`); a worker-thread panic returns 101 (`main.rs:33-34`). Pipeline-style successes
may carry `status: "failed"` with a nonzero `exit_code` while keeping a structured result
(`output.rs:50-53`, tests `output.rs:579-607`).

### Catalog / MCP surface

`tools catalog` serializes `Catalog { schema_version: 1, generated_by, commands }`
(`catalog.rs:47-73`, `mcp.rs:34-42`). `tools schema --format mcp|openai|json` emits versioned
definitions (`mcp.rs:440-471`). MCP advertises exactly the dispatchable tools; hidden/unsafe
catalog entries are rejected by name (`mcp.rs:1736-1750`), and physical or presentation flags are
never advertised (`mcp.rs:1368-1390`), so an MCP caller cannot self-approve a physical mutation.

## Invariants and safety

1. **Default output is unchanged.** With no flags, `OutputOptions` stays pretty/human, profile is
   absent, `apply_success` only clears summary/next, and no result projection runs
   (`main.rs:151-168`; `compact.rs:91-96`). Integration test: `tests/cli.rs:370`.
2. **Envelope schema is 1.** Both success and error writers use `ENVELOPE_SCHEMA_VERSION`
   (`output.rs:10,291,369`); the catalog and tools schema also emit 1 (`catalog.rs:69`,
   `mcp.rs:445,449`); context results carry `schema_version: 1` (`commands/context.rs:437`).
3. **Envelope fields survive all presentation flags.** `--fields` only touches `result`
   (`output.rs:190-241`); profiles shape `CommandSuccess`/`ForgeError`, never the envelope writer.
4. **Fail closed on empty `--fields` before dispatch** (`main.rs:169-195`; `tests/cli.rs:6043`).
5. **Physical gates funnel through `check_physical_mutation()`** (`context.rs:473-507`), with narrow
   scopes layered in `check_physical_risk()`; emulators never need a grant.
6. **No secrets/PII in the CLI surface.** MCP strips physical flags (`mcp.rs:1368-1390`), catalog
   examples use `<ID>`/`<SERIAL>` placeholders (`catalog.rs:330-507`), redaction is applied to
   streams (`diagnostics.rs:2272-2301`) and artifacts through `CliContext::redactor()`
   (`context.rs:223-229`).
7. **Bounded work.** MCP request lines 16 MiB (`mcp.rs:1598`), child stdout 32 MiB / stderr 8 MiB
   and 600 s timeout with tree kill (`mcp.rs:1814-1851`), compact caps and clamps
   (`compact.rs:70-74`), failure-bundle suppression for preflight errors
   (`run_scope.rs:254-285`).

## Tests covering this area

- Entry/output integration tests in `crates/androidforge-cli/tests/cli.rs`: help/version
  (`:81`), structured parse error (`:96`), default/full output (`:370`), config profile precedence
  (`:391`), brief context and agent brief (`:438`,`:473`), alias resolution (`:500`), brief errors
  (`:520`), NDJSON (`:5945`), `--fields` (`:5993`), empty fields fail-closed (`:6043`), JSONL parse
  errors (`:6084`), exact stats bytes (`:6103`), streamed scenario iterations (`:6146`), MCP must
  not expose presentation flags (`:6194`).
- Safety integration tests in `crates/androidforge-cli/tests/safety.rs`: scoped physical flags
  (`:311`), MCP physical-flag filtering (`:334`), catalog safety classifications (`:828`,`:419`),
  UI input gate (`:930`), device shell gates (`:1448`), canonical-vs-alias names (`:1701`),
  performance app-control gate (`:1865`).
- Unit tests: `context.rs:509-725` (five gate/resolution tests), `compact.rs:1466-1973` (16 tests
  including size reduction `:1540`, summary `:1621`, next commands `:1638`, error bounding `:1692`,
  performance/receipt/install projections `:1750-1973`), `commands/context.rs:723-836` (six advisory
  tests), `commands/catalog.rs:509-826` (nine catalog/safety tests), `commands/common.rs:192-256`
  (three retry tests), `commands/mcp.rs:3413-4804` (30 tests including oversized-line resync `:3418`,
  hidden-tool dispatch `:4165,4195`, generated coverage `:4213`, physical-flag exposure `:3885`).
- Core writer tests: `crates/androidforge-core/src/output.rs:552-674` (envelope, pipeline status,
  fields, stats exactness).

## BUGS/RISKS

### Confirmed bugs

- **B1 — `--stats`, `--fields` and `--output-profile` are silently ignored on streaming commands.**
  Severity: **Medium**. Evidence: `main.rs:103-143` returns for `mcp serve`, `diagnostics logcat
  watch` and `run events` *before* `OutputOptions` is assembled at `main.rs:144-195`; the streaming
  handlers write NDJSON straight to stdout (`commands/diagnostics.rs:2302`,
  `commands/report.rs:108-113`) and never call `write_stats()` (`output.rs:273-277`). Consequences:
  a global `--stats` produces no stats line for `logcat watch`/`run events`, and the empty-`--fields`
  fail-closed guard at `main.rs:169-195` never runs for them. `mcp serve` is arguably an intentional
  exception because its stdout is JSON-RPC only (`cli.rs:499`).
- **B2 — Preprocessing's global-flag inventory is incomplete.** Severity: **Low**. Evidence:
  `--confirm-text` and `--confirmation-timeout` are value-taking global flags (`cli.rs:75-80`) but
  are absent from `top_level_command_index()` (`main.rs:331-385`); the generic `-...` branch skips
  only one token (`main.rs:382-385`). `androidforge --confirm-text Install run -- python ...` makes
  `preprocess()` treat `Install` as the top-level token, so the `exec` insertion at
  `main.rs:286-306` is skipped. Clap still parses correctly, so this only breaks the ergonomic
  shorthands; the same gap affects the `adb` and `diagnostics logcat` rewrites.

### Risks (no further confirmed defects)

- **R1 — MCP safety classes are curated, defaulting to `read-only`.** Severity: **Medium**.
  Evidence: `catalog.rs:200-328` ends with `"read-only"` (`327`); `confirm=true` is required only
  for `destructive`/`device-mutation` (`mcp.rs:3312-3320`). A newly added mutating leaf that is not
  added to the DESTRUCTIVE/MUTATING lists is exposed without MCP confirmation. Existing coverage is
  by explicit examples (`catalog.rs:513-819`), not a completeness assertion. Physical devices remain
  protected because the CLI strips physical grants (`mcp.rs:1368-1390`).
- **R2 — `max_text_chars` is a maximum plus an ellipsis.** Severity: **Low**. Evidence:
  `truncate()` takes `max` chars and pushes `'…'` (`compact.rs:1457-1464`), while the flag is
  documented as "Maximum characters for text fields" (`cli.rs:51-53`). Fields can be `max + 1`
  characters.
- **R3 — Shorthands outrank explicit `--output-profile full`.** Severity: **Low**. Evidence:
  `compact.rs:50-68` tests `--brief`/`--compact` before `cli.output_profile`, so
  `--brief --output-profile full` stays brief and there is no CLI escape from a shorthand.
- **R4 — Profile config discovery is silent and duplicated.** Severity: **Low**. Evidence:
  `compact.rs:84-88` swallows all discovery/load errors and falls back to Full; `CliContext::new()`
  repeats the same discovery (`context.rs:150-154`). Fail-safe, but a malformed adapter cannot
  produce a diagnostic at plan time.
- **R5 — Unmapped physical operations stay master-flag-only.** Severity: **Low**. Evidence:
  `Risk::for_operation()` returns `None` by default (`context.rs:79-108`) and
  `ensure_physical_mutation_allowed()` then bypasses scoped flags (`context.rs:432-437`); the
  intentionally unmapped example is "changing device time" (`context.rs:705`). A new state-changing
  physical operation must be added to the classifier or scoped grants will appear broken.
- **R6 — Canonical envelope names and catalog paths use different separators for nested variants.**
  Severity: **Low**. Evidence: `canonical_name()` yields `app.data export` and `devices.input.tap`
  (`commands/mod.rs:379-382,330`) while the catalog path is `app data export` / `devices input tap`
  (`catalog.rs:99-139`, tests `catalog.rs:516-527`). Consumers must not treat the two as the same
  identifier.
- **R7 — `adb` trailing `--json` is captured as a global flag.** Severity: **Low**. Evidence:
  `main.rs:274-285` pops the final `--json` from a raw adb passthrough and reinserts it before the
  command. Documented in code, but a literal adb argument `--json` at the end cannot reach adb.

## Cross-references

- `docs/architecture/01-workspace-build-release.md` — workspace/crate layout, version and exit-code
  gates, release packaging of the CLI binary; the envelope schema probe used by desktop update is
  described there.
- `docs/architecture/03-core-state-runs.md` — `ForgePaths`, `ForgeConfig`, `RunContext`, error codes
  and redaction used by `CliContext` and `RunScope`.
- `docs/architecture/06-app-apk.md` — the install/APK commands dispatched through
  `commands/mod.rs:96-124` and compacted at `compact.rs:1097-1338`.
- Sibling document **14 (MCP/tool catalog)** — full tool-definition generation, tool/resource
  schemas and argv construction (`mcp.rs:532-1367,1953-3227`); this document deliberately stops at
  the server/dispatch skeleton.
- Root `ARCHITECTURE.md` — startup (`:23-27`), output model (`:36-40`), agent loop (`:42-161`),
  runs/reports (`:204-217`) and redaction (`:307-309`).

## How to extend safely

**Adding a command.** (1) Add the clap variant/args in `cli.rs`, keeping every cross-command control
`global = true` and reusing existing flag names; (2) add a dispatch arm in `commands::execute()`
(`mod.rs:43-210`) and a `canonical_name()` arm/helper (`mod.rs:212-640`) — both matches are
exhaustive, so the compiler finds omissions; (3) if any device is touched, build `CliContext` and
call `ensure_risk_allowed()` for each mutation (`context.rs:419-437`), never `check_physical_mutation()`
directly; (4) if the handler records steps, use `execute_in_run!` (`run_scope.rs:174-194`) and set
run/session/device ids on `CommandSuccess`; (5) add a catalog safety classification in
`catalog.rs:200-328` (**especially if mutating — see R1**), a curated example in `catalog.rs:330-507`,
and unit tests; (6) add a compact projection only if the result has a stable shape that benefits
from capping (`compact.rs:516-563`), keeping decision fields and totals; (7) add integration tests in
`tests/cli.rs` / `tests/safety.rs`, including the no-session and no-device paths.

**Adding a global flag.** (1) Declare it in `Cli` with `global = true` (`cli.rs:15-134`); (2) if it
can appear before a top-level command and takes a value, add it to **both** value lists in
`top_level_command_index()` (`main.rs:335-381`) — this is the B2 trap; (3) decide whether it is
presentation-only (like `--stats`/`--fields`, handled in `OutputOptions`) or a command input copied
into `CliContext` (`context.rs:115-171`); (4) if it must never be supplied by MCP callers, add it to
`is_stripped_global()` (`mcp.rs:1371-1390`) and assert that in `mcp.rs:3885`; (5) verify default
output is byte-identical when the flag is absent (invariant 1).

**Changing output.** Never remove envelope fields; add optional fields with
`skip_serializing_if`. Keep `schema_version = 1` until a deliberate version bump coordinated with
the desktop compatibility probe. Preserve the pretty-JSON default and put any new shaping behind a
profile so full output remains the contract baseline.

---

Document path: `docs/architecture/12-cli-entry-output.md`. This is the only file written by this
read-only audit. Findings: 2 confirmed bugs (B1 medium, B2 low), 7 risks (R1–R7), no high-severity
defects and no secrets or PII included.
