# 03 — Core state, sessions, runs and reports

## Scope, authority, and warning

This document describes the *stateful* half of `crates/androidforge-core`: session/lock
ownership, run/report persistence, artifacts and manifests, comparison/flakiness analysis,
recurrence memory, deterministic diagnosis, retry policy, Maestro tool metadata, and the
cross-cutting utilities those systems share. It complements `02-core-foundation.md`, which
covers configuration, errors, paths, output, redaction, toolchain discovery and the shared
model. It deliberately does **not** cover CLI command handlers,
the agent stage machine, or feature crates.

> **Code is truth; docs can be stale.** Every `file:line` anchor below was verified against
> the Rust source at the time of writing. The root `ARCHITECTURE.md` is a useful narrative
> overview, but where it disagrees with an anchor here or with the source, the source wins.
> Line numbers shift as code changes; re-verify before relying on an exact offset.
> No secrets, credentials, device serials from real runs, or personal data appear here;
> all paths and identifiers are generic shapes.

## Inventory of files in scope

Line counts are physical lines from the source files (all paths relative to the repository
root).

| Relative path | Lines | Role |
| --- | ---: | --- |
| `crates/androidforge-core/src/session.rs` | 2035 | Session records, state machine, global/device locks, ownership, leases, heartbeat, GC/prune, session pointer, list/inspect models. |
| `crates/androidforge-core/src/run.rs` | 1352 | Run/report/metadata schemas, `RunContext` lifecycle, step events, checkpoints/resume, finalization, active-run pointer, run listing/resolution. |
| `crates/androidforge-core/src/diagnosis.rs` | 1765 | Deterministic error-code/message → category/confidence mapping, next actions, curated evidence, versioned failure fingerprints. |
| `crates/androidforge-core/src/analysis.rs` | 1443 | Run-to-run comparison, performance metrics and budgets, flaky-step analysis, JSON-schema conformance tests. |
| `crates/androidforge-core/src/recurrence.rs` | 961 | Failure memory derived from stored reports; grouping, coverage proofs, statuses, filters. |
| `crates/androidforge-core/src/util.rs` | 539 | Atomic writes, hashing, IDs/tokens, duration/slug/version helpers, validation of packages/serials. |
| `crates/androidforge-core/src/artifact.rs` | 187 | Path-safe artifact writes/registration and SHA-256 manifest generation. |
| `crates/androidforge-core/src/retry.rs` | 182 | Read-only retry allow-list, transient classification, bounded backoff, retry reports. |
| `crates/androidforge-core/src/maestro.rs` | 108 | Pinned Maestro version/URL/checksum metadata and managed-install discovery. |

`lib.rs` re-exports the public vocabulary (`lib.rs:7-27`): notably `RunReport`, `RunStatus`,
`RunStep`, `StepStatus`, `FailureInfo`, `RunInvocation` (`lib.rs:26`) and `Session`,
`SessionKind`, `SessionState` (`lib.rs:27`). Those re-exports are the stable API surface the
CLI and desktop consume.

## Cross-references

- Root overview: `ARCHITECTURE.md` — "Runs and reports" (lines 204-217), "Sessions and
  ownership" (219-241), "Agent loop" (42-161), "Redaction" (307-309).
- Sibling core foundations doc: `docs/architecture/02-core-foundation.md` — `config.rs`,
  `error.rs`, `output.rs`, `redact.rs`, `paths.rs`, `toolchain.rs`, `model.rs`, `lib.rs`.
  This document imports `ForgePaths`, `Redactor`, `ErrorCode`/`ForgeError`, `Device` and
  `BuildIdentity` from there and does not restate their contracts.
- Companion docs for consumers of these structures are the other numbered files in this
  directory (e.g. `01-workspace-build-release.md`, `06-app-apk.md`) and the CLI/agent and
  remaining feature-crate docs as they are added. Filenames are assigned by the
  documentation set; the scope split is: this file owns persisted state, those files own
  command orchestration and device/app/UI feature behavior.

## Public contract: on-disk state layout

Derived from `paths.rs:55-97`, `session.rs:1117-1174`, `run.rs:387-388,462-536,1004-1006`:

```text
<state>/                                   # state_dir(): ANDROIDFORGE_STATE_DIR /
                                           #   ANDROIDFORGE_HOME/state / LOCALAPPDATA/AndroidForge
  .global.lock                             # fs2 exclusive process-wide state lock
  sessions/<ses-id>/session.json           # one JSON record per session
  locks/devices/<sanitized-serial>.json     # current %XX encoding
  locks/devices/<legacy-serial>.json        # pre-0.13 `_` encoding, still honoured
  active-runs/<scope-key>.json             # run-start join pointers
  tools/maestro/<version>/maestro/bin/maestro[.bat]
<project>/.artifacts/runs/<run-token>_<slug>/
  report.json        metadata.json        manifest.json        events.ndjson
  <relative artifact paths, e.g. screenshots/…, logs/…>
<project>/.androidforge/current-session    # plaintext session id pointer
```

Key contracts:

- State root precedence and fallbacks are in `paths.rs:158-190`; project discovery is
  `paths.rs:19-66`. The artifacts root defaults to `<project>/.artifacts` (`paths.rs:55`).
- Run directory names are `new_run_token() + "_" + slugify(name, 40)`
  (`run.rs:387-388`; token at `util.rs:28-32`, slug at `util.rs:72-96`).
- Every JSON state file is written atomically (`util.rs:144-210`, `util.rs:255-259`):
  unique `.tmp` sibling, `sync_all`, then `MoveFileExW(REPLACE|WRITE_THROUGH)` on Windows
  or `fs::rename` elsewhere (`util.rs:212-244`). An in-process per-path mutex
  (`util.rs:130-142`) plus a 40×25 ms replace loop handle sharing violations.
- Serials used as filenames are percent-encoded (`util.rs:416-427`); session ids used as
  directory names are restricted to `[A-Za-z0-9_-]` (`session.rs:1117-1128`).

## Sessions: schema and state machine

`Session` (`session.rs:57-109`) is a versioned record (`SESSION_SCHEMA_VERSION = 1`,
`session.rs:18`) containing identity (`id`, `owner`, `kind`, `state`), device identity
(`serial`, `avd`, `port`, `headless`, `snapshot_save`, `profile`), process evidence
(`emulator_pid`, `emulator_args`, `created_by_pid`), timestamps (`created_at`,
`heartbeat_at`, `updated_at`), an optional `OperationLock` (`session.rs:40-45`), restored
settings (`device_settings`), cached `build` identity, snapshot history, notes,
`last_error`, `project_root`, and advisory lease fields (`lease_expires_at`,
`lease_ttl_seconds`). `Session::new` seeds `Starting` state and a `ses-<short_id>` id
(`session.rs:111-149`). Load enforces schema equality and maps any mismatch to
`SessionExpired` (`session.rs:163-191`).

State machine (`session.rs:29-38`, transitions at `session.rs:210-227,316-328,343-413,
746-905`):

```text
Starting --mark_ready--> Ready --mark_stopping--> Stopping --release--> Released
    |                      |                         |
    +--mark_failed-------> Failed <--gc reclaim------+      (Abandoned via gc/prune)
Released / Failed / Abandoned = terminal tombstones (release_terminal keeps history)
```

- `mark_ready` clears `last_error` and touches the heartbeat (`session.rs:210-214`);
  `mark_failed` records the error, clears the operation lock, touches, **and releases the
  device lock** (`session.rs:216-222`).
- `release` releases the device lock and marks `Released` under the global lock
  (`session.rs:316-328`). `release_terminal` (`session.rs:343-413`) is a non-destructive
  tombstone cleanup for terminal sessions: owner check unless `force`, live session refusal,
  foreign-lock refusal (never stolen even with `force`), matching-lock-only removal, and
  preservation of the session directory/history.

## Lock semantics and ownership

Two locks cooperate, both fail-closed (`ARCHITECTURE.md:232-239`):

1. **Global state lock** — `StateLock` (`session.rs:1176-1229`) opens `<state>/locks/.global.lock`
   and loops on `try_lock_exclusive()` up to a 10 s default timeout (`session.rs:1185-1222`),
   sleeping 50 ms; timeout is `DeviceBusy`. `Drop` unlocks (`session.rs:1225-1229`).
   `with_global_lock` (`session.rs:1231-1234`) wraps all multi-file transitions: operation
   begin/finish, acquire/release, build cache, GC, prune, terminal cleanup.
2. **Per-device lock** — `DeviceLock` (`session.rs:602-609`) with fields
   `schema_version/session_id/serial/owner/acquired_at`, written at
   `<state>/locks/devices/<sanitized-serial>.json` (`session.rs:1130-1136`).

Acquisition (`acquire_device`, `session.rs:415-527`) under the global lock:

- `device_lock_paths` returns the current `%XX` name **and** the legacy `_` name
  (`session.rs:1147-1174`) so upgrades cannot steal a live 0.13-era lock.
- An **unreadable** lock is never deleted; it becomes `DeviceBusy` with the path and a
  manual-inspection suggestion (`session.rs:426-445`, mirrored in `owner_of_serial` at
  `session.rs:964-1003` and `foreign_lock_owner` at `session.rs:1082-1115`).
- A readable lock whose `serial` field names a *different* device is ignored (or refused if
  it is the primary path) — never overwritten (`session.rs:446-460`).
- A lock owned by another session is removable only if that session is terminal
  (`Released`/`Failed`/`Abandoned`) or is `Starting`/`Stopping` with a dead operation PID
  older than `DEAD_OPERATION_GRACE_SECS` (`session.rs:468-505`; constants at
  `session.rs:18-20`). Otherwise `DeviceBusy` names the owning session and suggests
  `--session` or `session gc --reclaim`.
- On success the primary lock is written atomically and the session's serial/heartbeat are
  persisted (`session.rs:511-525`). A failed acquire writes **no** primary lock.

Release (`release_device_lock` / `_unlocked`, `session.rs:1037-1075`) removes only locks whose
`session_id` **and** `serial` both match, and only via the global lock. `check_serial_ownership`
(`session.rs:1005-1035`) and `owner_of_serial` (`session.rs:964-1003`) let callers verify a
serial before use; terminal owners are ignored (treated as free).

Operation locks (`begin_operation`/`finish_operation`, `session.rs:229-278`) are
in-session mutexes keyed by PID: a live PID younger than one hour holds the session busy; a
dead/old PID is overwritten. `finish_operation` only clears a lock belonging to the current
PID. `operation_active` (`session.rs:594-599`) is the read-only view.

## Lease, heartbeat, and reclamation

- Heartbeat is `now_rfc3339()` on every `touch` (`session.rs:193-198`); a session is stale
  after `DEFAULT_STALE_AFTER_SECS = 2h` (`session.rs:19,529-535`). `age_secs` returns
  `i64::MAX` for unparsable timestamps (`session.rs:1236-1244`), i.e. fail-closed as stale.
- Leases are **advisory only**: `lease_expired`, `lease_expired_at`,
  `lease_remaining_seconds`, `set_lease` (`session.rs:537-587`) mark a session for
  reconciliation but never stop an emulator or interrupt work. `set_lease(None)` clears;
  zero/overflow TTLs are rejected. `bind_project` (`session.rs:589-592`) records project
  scope without changing owner.
- `gc_sessions` (`session.rs:746-820`) clears dead operations older than the 10-minute
  grace, and reclaims stale sessions as `Abandoned` only when no live operation/emulator
  exists (or `stop_live_emulators` is explicitly set). It releases only the session's own
  lock. `prune_sessions` (`session.rs:840-905`) deletes old *terminal* tombstones (keeping
  the newest `keep_last` and any with live operation/emulator), again releasing only owned
  locks. Both are global-lock serialized and support `dry_run`.
- Session pointer helpers (`resolve_session_id`, `set_current_session`, `current_session`,
  `session.rs:907-962`) implement CLI/env/pointer resolution and write
  `<project>/.androidforge/current-session` atomically. `record_build` / `clear_build`
  (`session.rs:719-744`) cache build identity per session so later runs name the tested
  build without re-pulling the APK.

## Public contract: run and report schemas

`REPORT_SCHEMA_VERSION = 1` (`run.rs:20`). `RunStatus` has eight values
`Running/Passed/Failed/Partial/Cancelled/Interrupted/TimedOut/Abandoned`
(`run.rs:22-56`); `is_terminal()` is everything except `Running`, `is_success()` is only
`Passed`. `StepStatus` is `Running/Success/Failed/Skipped` (`run.rs:58-65`).

`RunReport` (`run.rs:192-240`) fields: schema_version, run_id, command, project,
`project_root`, optional exact `invocation` argv/cwd/captured_at, optional `session_id`,
`device_serial`, `device`, free-form `tags`/`meta` (default-empty for legacy reports),
`build`, `status`, `exit_code`, RFC3339 `started_at`/`ended_at`, `duration_ms`, `steps`,
`failure`, `artifacts`, `recovery_suggestions`, `checkpoints`, `resume_count`,
`resumed_from_checkpoint`, `failure_history`. `RunStep` (`run.rs:150-170`) carries id/name/
command/status/exit_code/timestamps/duration/`failure`/`artifacts`/`details`/`retries`.
`FailureInfo` (`run.rs:67-148`) is the shared failure shape built from `ErrorBody` or from a
terminal status (`from_terminal_status`, `run.rs:95-147`) so a manually failed run still has
history to preserve on resume.

`RunMetadata` (`run.rs:298-330`) records tool name/version/host OS/arch, command,
project/project_root/config, session/device, tags/meta/build, `creator_pid`,
`creator_host`, tool versions, `started_at`, and notes; it mirrors report scope so
metadata-only consumers see the same identity. `RunContext` (`run.rs:372-937`) owns both
documents plus the redactor and exposes the three paths (`run.rs:526-536`).

`RunStatus` terminal values are *not strictly immutable*: `resume` (`run.rs:778-833`)
deliberately reopens a terminal run, rotates `failure` into `failure_history`, increments
`resume_count`, and records the checkpoint. The preserved invariant is that history is
never lost, not that the file is never rewritten (see RISK-2 below).

## Run lifecycle, steps, events, finalization

Lifecycle (`RunContext::create/open`, `run.rs:382-524`):

1. `create` builds the id/dir, seeds the report, captures exact argv via `RunInvocation`
   (`run.rs:403-412`), builds metadata with `creator_pid` (`run.rs:414-440`), calls `save`,
   then appends `run_started` (`run.rs:449-458`).
2. `open`/`open_dir` require `report.json`, reject a schema mismatch, and synthesize minimal
   metadata when `metadata.json` is absent (`run.rs:462-524`).
3. `start_step` appends a `Running` step and emits `step_started` (`run.rs:556-587`).
   `finish_step_success` / `_failure` / `_skipped` (`run.rs:589-678`) set status, end time,
   duration, merge artifacts, copy a failure into the report (only if `failure` is still
   `None`), deduplicate recovery suggestions, and emit `step_finished`.
4. `checkpoint` (`run.rs:757-776`) validates a non-empty single-line name, snapshots
   `step_index`/status/session, and emits `checkpoint`. `resume` (`run.rs:778-833`) refuses a
   currently `Running` run, selects a named checkpoint (or an implicit one), preserves the
   prior failure, and emits `resumed`.
5. Finalization (`run.rs:845-928`): `finalize_with_reason` converts any still-`Running`
   step to `Failed` with `ErrorCode::Interrupted` and a reason, sets status/exit/end/duration,
   backfills `report.failure` from a failed step, saves, and emits `run_finalized`.
   `finalize_pass` refuses `Passed` while any step is `Running` and instead finalizes
   `Failed` with exit code 6 (`run.rs:898-912`; test at `run.rs:1192-1210`).
   `finalize_failure` / `finalize_partial` map an error or `PartialFailure` accordingly.
6. Events are appended to `events.ndjson` (`run.rs:733-755`) as JSON lines with
   `schema_version`, `run_id`, `ts`, `event`, `data`, passed through the redactor. Event
   vocabulary: `run_started`, `step_started`, `step_finished`, `artifact`, `checkpoint`,
   `resumed`, `run_finalized`.
7. `save` (`run.rs:835-843`) recomputes duration, redacts and atomically writes report and
   metadata, then rebuilds `manifest.json`.

Active-run joining (`run.rs:964-1053`): `active_run_key` returns the sanitized session id as
workspace identity when a session exists (`run.rs:987-992`), otherwise a
`default-<FNV-1a-64 hex>` hash of the project root so two projects cannot share a pointer
(`run.rs:993-1002`). `get_active_run` self-heals a pointer whose project differs or whose
report is missing (`run.rs:1025-1039`). `list_runs`/`resolve_run_dir` (`run.rs:1069-1138`)
implement `latest`, direct-run-directory and named-run resolution; malformed reports are
skipped rather than failing the whole listing.

## Artifacts and manifests

`artifact.rs` is the path-safety boundary. `safe_join` (`artifact.rs:25-48`) rejects absolute
paths, `ParentDir`/`RootDir`/`Prefix` components, and empty paths, returning
`InvalidArgument` — all artifact writers go through it. `write` atomically writes bytes and
returns an `ArtifactRef` with size and SHA-256 (`artifact.rs:50-67`); `register` hashes an
existing in-run file (`artifact.rs:69-92`); `copy_into` reads and re-writes a source
(`artifact.rs:94-108`). `RunContext` wraps these with redaction for text
(`run.rs:680-725`): `write_text_artifact` runs the redactor before storage, and
`add_artifact` deduplicates by `(kind, path)` via `merge_artifact` (`run.rs:947-954`).

`build_manifest` (`artifact.rs:110-161`) recursively walks the run directory, skips
`manifest.json` and `*.tmp`, sorts entries by relative path, and records `path`,
`size_bytes`, `sha256` with `schema_version: 1`, `run_id` and `generated_at`. The manifest
is intentionally written last by `save` and is not included in its own checksum list
(`ARCHITECTURE.md:109-110`). See RISK-1 for the `events.ndjson` freshness caveat.

## Analysis and comparison

`analysis.rs` is pure/CPU-only: it never touches devices.

- `RunComparison` (`analysis.rs:49-86`, alias `ReportComparison` at `analysis.rs:88-89`)
  records comparability, notes, build/environment `FieldChange`s, `StepComparison`s,
  new/resolved failures, artifact add/remove sets, status and duration deltas.
- `compare_with_budget` (`analysis.rs:782-805`) calls `compare_report_fields`
  (`analysis.rs:807-940`), which defines comparable as **same project name and same command**
  (`analysis.rs:809`); build/device differences are surfaced as notes, not comparability
  blockers (see RISK-6). Performance and budgets are evaluated only when comparable.
- Performance extraction (`analysis.rs:486-773`) flattens numeric step-detail values with
  bounded depth/counts (`MAX_METRIC_DEPTH = 4`, `MAX_METRICS_PER_STEP = 32`,
  `MAX_METRICS_TOTAL = 128`, `MAX_NAMED_COMPARISONS = 64`, `analysis.rs:486-489`), suppresses
  non-comparable jank/sample subtrees (`analysis.rs:583-611`), recognises named metrics
  (startup, jank, frames, APK size, JUnit totals/failures/skips, `analysis.rs:674-738`), and
  keeps the remainder as named deltas.
- `PerformanceBudget` (`analysis.rs:160-287`) supports absolute ceilings and positive-delta
  ceilings plus named metric/delta maps; `evaluate` omits checks whose metric is missing
  (`analysis.rs:213-286`) — a missing metric never fails a budget. `BudgetViolation`
  (`analysis.rs:289-336`) records expected/actual/delta/passed/reason/basis.
- `analyze_flaky` (`analysis.rs:942-1045`) groups steps by `(command, step.name)`, excludes
  cancelled/interrupted/timed-out/abandoned runs, requires at least `max(min_runs, 2)`
  terminal observations and both a success and a failure to classify `flaky`; otherwise
  `stable_success`, `stable_failure` or `insufficient_evidence`. Observations are capped at
  10 and sorted newest-first.

## Recurrence memory

`recurrence.rs` derives everything from existing `report.json` files — no second database
(`recurrence.rs:1-17`). `build_history` (`recurrence.rs:151-222`) accepts in-memory reports,
filters to terminal non-passed runs, sorts by `started_at`/`run_id`/index for determinism,
and groups by `canonical_scope(project_root) + "|" + fingerprint` (`recurrence.rs:178-184`;
scope canonicalization at `recurrence.rs:381-389`). `Unknown` and `Observation` diagnoses are
marked non-comparable so a later pass cannot auto-resolve them (`recurrence.rs:168-175`).

`assemble` (`recurrence.rs:224-367`) derives status: `Unknown` if no comparable failure,
`New` for one, `Recurring` for more than one, and `Regressed` when a comparable passing run
exercised the same step *between* two failures (`recurrence.rs:247-253,269-320`).
`currently_resolved`/`resolved_by_run` are set only by `covering_success`
(`recurrence.rs:454-494`), which requires same canonical project scope, same command,
compatible package (equal or one absent, `recurrence.rs:496-501`), a strictly later timestamp
(or tie broken by run id), and either a matching successful step with no failure or — when no
step name is known — at least one step and no failed steps. `occurrence_from` caps evidence
at 12 (`recurrence.rs:391-423`). `filter_history` (`recurrence.rs:503-561`) supports
project/package/fingerprint/status/device/app-version/since filters;
`find_fingerprint_in_project` (`recurrence.rs:573-585`) enforces project scoping so identical
packages in different projects never merge.

## Diagnosis mapping

`diagnosis.rs` is deterministic and offline (`diagnosis.rs:1-3`). `explain_report`
(`diagnosis.rs:1102-1229`) selects the operative failure via `failure_for`
(`diagnosis.rs:197-227`): an aggregate `CommandFailed`/`Internal`/`Interrupted`
(`is_aggregate_code`, `diagnosis.rs:190-195`) defers to a specific non-aggregate step failure;
otherwise a step with the same code is preferred over the run-level failure.

Mapping pipeline:

1. `category_for_code` (`diagnosis.rs:261-319`) maps stable `ErrorCode`s to the 24
   `DiagnosisCategory` values (`diagnosis.rs:16-101`), e.g. SDK/ADB/tool/Maestro →
   `Environment`; device/session/lease codes → `Device`; install/signature codes →
   `Install`/`Signature`; selector and element-ref families → `Selector`/
   `SelectorAmbiguous`/`ElementReference`; observation codes → `Observation`;
   build-runtime vs build-artifact codes → `Build`/`Artifact`.
2. `category_for_failure` (`diagnosis.rs:321-363`) uses normalized message heuristics with
   confidence: signature-mismatch strings and UIAutomator strings are `High`; ANR/crash,
   task and generic device/timeout strings are `Medium`/`High`; fallback is
   `Unknown`/`Low`. Terminal-status-only reports map to `Cancelled` or `Interrupted`
   (`diagnosis.rs:1110-1119`).
3. `next_actions` (`diagnosis.rs:437-1047`) emits argv arrays (never shell strings) for
   implemented commands, with `destructive`/`warning` on the fresh-install escape hatch
   (`diagnosis.rs:749-769`). Selector/element-recovery actions explicitly forbid raw
   text/coordinate fallback (`diagnosis.rs:604-608`). `generated_commands_have_no_placeholder_arguments`
   (`diagnosis.rs:1560-1607`) guards against placeholder leakage.
4. `relevant_evidence` (`diagnosis.rs:1049-1100`) curates at most 10 artifacts by priority
   (`command_output` → hierarchy → crash → app status → screenshot → filtered logcat →
   build identity), excluding raw logcat/dumpsys from the curated list while leaving them
   in the full artifact array.
5. `fingerprint` (`diagnosis.rs:377-409`) hashes a versioned material string
   `v1|category|code|operation|package|selector|step|normalized-message` with
   `sha256:…` (`FINGERPRINT_VERSION = 1`, `diagnosis.rs:14`). `normalize_message`
   (`diagnosis.rs:365-375`) lowercases and replaces Windows drive paths, `0x…` addresses,
   ≥2-digit numbers, and whitespace runs — so run ids, timestamps, temp paths and dynamic
   ids do not change the fingerprint.

## Retry policy

`retry.rs` is a single bounded policy point (`retry.rs:1-6`). The allow-list
`ReadOnlyOperation` (`retry.rs:17-54`) contains exactly six read-only operations
(`ui.observe`, `ui.diff_capture`, two logcat peeks, `devices.inspect`, `app.status`);
`is_eligible` is an explicit match so a future state-changing command cannot inherit retries
by setting the same flag. `validate_retry_request` (`retry.rs:86-106`) rejects ineligible
operations with `RetryNotAllowed` and caps `--retries` at `MAX_RETRIES = 5`
(`retry.rs:14,99-104`). `is_retryable` (`retry.rs:108-134`) accepts only transient codes
(`DeviceDisconnected`, `DeviceOffline`, `CommandTimeout`, `UiAutomatorUnavailable`) or
`CommandFailed`/`Internal` messages containing transient substrings. `delay_for`
(`retry.rs:136-140`) is exponential from 250 ms capped at 2000 ms; the total window is
bounded by `MAX_TOTAL_RETRY_WINDOW = 20 s` (`retry.rs:15`). `RetryAttempt`/`RetryReport`
(`retry.rs:56-84`) expose every attempt and `retries_used`, so retries are never concealed.
State-changing operations have no retry path.

## Maestro metadata and cross-cutting utilities

- `maestro.rs` pins `2.12.1`, its release URL and SHA-256 (`maestro.rs:10-14`) so a floating
  "latest" cannot change the tested contract. `installed_maestros` scans
  `<state>/tools/maestro/<version>/maestro/bin/maestro[.bat]`, sorts by numeric `version_key`
  descending, and exposes `latest_installed`/`installed_version` (`maestro.rs:24-90`).
  `is_managed_launcher` canonicalizes both paths before checking containment
  (`maestro.rs:72-82`). Tests assert pin consistency (`maestro.rs:102-107`).
- `util.rs` supplies: RFC3339/unix-ms clocks and bounded `elapsed_ms` (`util.rs:12-26`),
  run tokens/short ids (`util.rs:28-36`), duration parsing (`util.rs:38-70`),
  bounded `slugify` (`util.rs:72-96`), SHA-256 of bytes/streamed files (`util.rs:98-126`),
  atomic writes/readers (`util.rs:128-292`), `available_space`/`format_bytes`/
  `tail_lines` (`util.rs:294-321`), certificate fingerprint normalization
  (`util.rs:323-334`), 3-part `version_at_least` (`util.rs:336-357`), writable-dir probing
  (`util.rs:359-382`), package-name validation before remote interpolation
  (`util.rs:384-414`), and injective serial sanitization (`util.rs:416-427`).

## Invariants and safety

1. **Fail-closed locks.** Unreadable device locks are never deleted; callers get
   `DeviceBusy` with the path (`session.rs:426-445,973-991,1091-1106`). Unparsable session
   timestamps fail as maximally stale (`session.rs:1236-1244`). Global lock timeout is
   `DeviceBusy` (`session.rs:1212-1218`).
2. **Never steal devices.** Locks are removed only when `session_id` *and* `serial` match
   (`session.rs:1055-1073`); a foreign live lock survives even `release_terminal --force`
   (`session.rs:388-401`; test `session.rs:1783-1847`). Legacy `%XX`/`_` names are both
   checked so an upgrade cannot bypass a live lock (`session.rs:1147-1174`).
3. **Project/session/device scoping.** Reports carry `project`, `project_root`, `session_id`
   and `device` (`run.rs:192-218`); active-run pointers are session- or project-hash-scoped
   (`run.rs:972-1002`); recurrence fingerprints are project-scoped
   (`recurrence.rs:178-184,573-585`); diagnosis/next actions carry `--session` through
   `session_arg` (`diagnosis.rs:429-435`); leases never change ownership
   (`session.rs:537-587`).
4. **No invented success/outcome.** `finalize_pass` refuses to pass a still-running step
   (`run.rs:898-912`); diagnosis emits only implemented argv and never calls a model
   (`diagnosis.rs:1-3`); a passing run counts as resolution only under the conservative
   coverage proof (`recurrence.rs:450-494`).
5. **Redaction and path containment.** All persisted JSON and text artifacts pass through
   the `Redactor` (`run.rs:723,956-962`, `run.rs:746`); artifact paths cannot escape the run
   directory (`artifact.rs:25-48`).
6. **Bounded work.** Retries, metrics, evidence, observations, backoff and lock timeouts are
   all capped (`retry.rs:14-15,136-140`, `analysis.rs:486-489`, `diagnosis.rs:1095`,
   `recurrence.rs:296,411`, `session.rs:1186`).

## Tests covering this area

- `session.rs:1246-2035` — global-lock exclusion and stale contents (`1289-1306`), full
  lifecycle/lock (`1308-1333`), no stealing (`1335-1369`), legacy-lock visibility
  (`1371-1416`), unreadable-lock fail-closed (`1418-1503`), colliding serials (`1505-1552`),
  new encoding release (`1554-1584`), GC/legacy cleanup (`1586-1624`), dead-operation
  recovery (`1626-1656`), advisory lease (`1676-1714`), project binding (`1716-1726`),
  terminal cleanup variants (`1728-2034`).
- `run.rs:1163-1352` — create/finalize with steps (`1167-1190`), running-step rejection
  (`1192-1210`), checkpoints/resume/NDJSON events (`1212-1262`), manual-failure history
  (`1264-1297`), tags/meta legacy defaults (`1299-1334`), active-run round trip (`1336-1351`).
- `artifact.rs:163-187` — escape rejection and checksummed manifest.
- `recurrence.rs:587-961` — new/recurring (`644-688`), regression (`690-721`), unrelated and
  step-less successes (`723-809`), resolution (`811-837`), project isolation (`839-868,897-918`),
  version retention (`870-895`), observation non-resolution (`748-783`), filters (`920-960`).
- `analysis.rs:1047-1443` — regression/build changes (`1090-1116`), flakiness (`1118-1142`),
  performance deltas (`1199-1230`), budget pass/violations/missing metrics/non-comparable
  (`1232-1372`), legacy defaults and JSON-schema validation (`1374-1442`).
- `diagnosis.rs:1249-1765` — category/confidence mapping, aggregate deferral
  (`1609-1645,1647-1670`), fingerprint stability/selector sensitivity
  (`1424-1447,1540-1558`), action safety (`1489-1510,1560-1607`), signature/downgrade/
  UIAutomator/IME cases (`1512-1528,1672-1710,1712-1764`).
- `retry.rs:142-182`, `util.rs:440-539`, `maestro.rs:92-108` — eligibility/transience/backoff,
  hashing/slug/duration/atomic-write concurrency, pin consistency.

## BUGS / RISKS

No high- or critical-severity correctness bug was found in the in-scope code. The following
lower-severity findings and risks are evidence-backed:

- **RISK-1 (Low) — `manifest.json` can lag `events.ndjson`.** `save` builds the manifest
  (`run.rs:835-843`) *before* the caller's final `append_event` in every mutator (e.g.
  `run.rs:556-587,680-693,845-896`), and `append_event` appends without regenerating the
  manifest (`run.rs:737-755`). The recorded SHA-256/size for `events.ndjson` therefore
  describes the file as of the previous save. Consumers should treat the manifest as a
  point-in-time snapshot, not a live checksum of the append-only event log.
- **RISK-2 (Low) — terminal-run immutability is a caller contract, not enforced in core.**
  `start_step`/`add_artifact`/`finalize` (`run.rs:556-587,680-693,845-896`) do not check
  `RunStatus::is_terminal()`; only `resume` checks for `Running` (`run.rs:778-785`). A
  library caller can append to or re-finalize a terminal report. The CLI/agent layer must
  funnel mutations through `execute_in_run!` and `resume`.
- **RISK-3 (Low) — inconsistent operation-lock grace.** `begin_operation` uses a hard-coded
  one-hour liveness window (`session.rs:237`) while `DEAD_OPERATION_GRACE_SECS` is 10 minutes
  in `acquire_device` and GC (`session.rs:20,475,771`). A dead PID can block a new operation
  for up to an hour even though an explicit GC would clear it after ten minutes.
- **RISK-4 (Low) — broad transient substring matching in retries.** `is_retryable` treats any
  `CommandFailed`/`Internal` message containing `closed`, `timeout`, `uiautomator`, etc. as
  retryable (`retry.rs:115-131`). A non-transient message that happens to contain one of
  these substrings could be retried; the allow-list limits the blast radius to read-only
  operations.
- **RISK-5 (Low) — fingerprint normalization is Windows-path-shaped.** `normalize_message`
  replaces only `[a-z]:\\…` paths (`diagnosis.rs:367-368`); a POSIX temp path such as
  `/tmp/…` is not normalized even though non-Windows builds are supported
  (`util.rs:241-244`). Two otherwise identical failures could get different fingerprints
  on non-Windows hosts.
- **RISK-6 (Informational) — comparison ignores device/build identity for comparability.**
  `compare_reports` sets `comparable` from project name + command only (`analysis.rs:809`);
  build/device differences become notes (`analysis.rs:823-836`) but budgets can still be
  evaluated across devices or builds. This appears intentional; callers should read
  `notes`/`build_changes`/`environment_changes` before trusting a budget verdict.
- **RISK-7 (Low) — timestamp ordering is lexicographic on RFC3339 strings.** Recurrence
  coverage/filtering compares `started_at` as `&str` (`recurrence.rs:279,469-472,539-541`).
  New reports use millisecond precision (`util.rs:12-14`); a legacy second-precision
  timestamp (`…:00Z`) compares *after* a millisecond timestamp (`…:00.123Z`) because `Z` >
  `.`, so a mixed-precision set can misorder strict "later than" checks.

## How to extend safely

- **New session/device behavior:** keep every multi-file mutation inside `with_global_lock`,
  reuse `device_lock_paths` (both encodings), and never delete a lock you cannot parse or
  do not own. Add a test that a second session gets `DeviceBusy` and that the foreign lock
  file survives.
- **New report field:** add it with `#[serde(default)]` (and usually
  `skip_serializing_if`) so pre-1.x reports still load — follow `tags`/`meta`
  (`run.rs:208-215`) and performance/budget fields (`analysis.rs:71-85`). Bump
  `REPORT_SCHEMA_VERSION` only for a genuinely breaking change (the loader rejects
  mismatches at `run.rs:479-487`).
- **New run mutation:** route through `RunContext`, call `save` then `append_event`, merge
  artifacts with `merge_artifact`, and decide explicitly how terminal runs are handled.
  If a mutation should be forbidden on terminal runs, add the guard in core rather than
  relying on callers (RISK-2).
- **New diagnosis category/code:** extend `DiagnosisCategory::ALL` and `as_str`
  (`diagnosis.rs:45-101`), add the code arm in `category_for_code` (`diagnosis.rs:261-319`),
  add an action arm in `next_actions` (`diagnosis.rs:437-1047`), and add a mapping test.
  Leave `FINGERPRINT_VERSION` unchanged unless the fingerprint material itself changes.
- **New retryable operation:** add it to `ReadOnlyOperation` *only if it is strictly
  read-only*, and update `is_eligible`, `as_str` and the eligibility test
  (`retry.rs:28-54,146-153`). Never widen `is_retryable` to state-changing codes.
- **New artifact:** always go through `artifact::safe_join` and `RunContext`'s redacting
  wrappers; keep `manifest.json` written last and exclude it from its own listing.
- **New recurrence/coverage rule:** preserve the conservative "same scope + later + same
  step succeeded" proof (`recurrence.rs:454-494`) and add a negative test proving unrelated
  or non-exercising successes do not resolve a failure.
