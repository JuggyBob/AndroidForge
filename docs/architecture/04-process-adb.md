# 04 — Process execution and ADB command layer (`androidforge-process`, `androidforge-adb`)

## Scope and authority

This document covers, in full, the two crates that own every external process launch in AndroidForge:

- `crates/androidforge-process` — bounded foreground execution, byte-accurate capture, timeouts,
  process-tree termination, detached managed children, POSIX shell quoting and text encoding.
- `crates/androidforge-adb` — ADB argv construction, device/shell/exec-out/wireless/reverse protocol
  wrappers, output parsing and error mapping.

Closely related code outside the two crates is cited where it establishes the contract (ADB discovery in
`androidforge-core`, timeout config and redaction in `androidforge-cli`, detached-child consumers in
`androidforge-emulator`/`androidforge-diagnostics`), but those crates are owned by other architecture
documents.

> **Code is truth; docs can be stale.** Every claim below is anchored to source with `file:line`.
> The root `ARCHITECTURE.md`, this document's siblings, release notes and schema docs are claims to
> verify, not evidence. Where they disagree with the code, the code wins and the discrepancy is
> recorded in **BUGS/RISKS**. Notably, `ARCHITECTURE.md:136-138` says pairing codes are "sent through
> stdin when requested", but the implementation always passes the six-digit code as an ADB argv
> (`client.rs:890`); and `ARCHITECTURE.md:303` says decoding is "lossless", while
> `encoding.rs:6-13` uses `String::from_utf8_lossy`.

This is a read-only audit of the working tree at `A:\Projects\Active\AndroidForge`. No code was edited,
no build/test/device command was run, and no commit was made.

## File inventory (in scope)

Line counts are total physical lines including blanks (`Get-Content … .Count`).

| Relative path | Lines | Role |
| --- | ---: | --- |
| `crates/androidforge-process/Cargo.toml` | 19 | Package manifest: workspace metadata, `tokio` + `thiserror`, `tempfile` dev-dep, empty Windows target section (`:19`). |
| `crates/androidforge-process/src/lib.rs` | 25 | Crate root; module list (`:12-16`), public re-exports (`:18-22`), `SPAWN_FAILURE_EXIT_CODE = 127` (`:25`). |
| `crates/androidforge-process/src/runner.rs` | 449 | Foreground execution core: `CommandSpec` (`:15-103`), `CommandOutput` (`:105-172`), `ProcessError` (`:176-236`), `Runner::run` (`:252-390`), bounded readers (`:393-422`), creation flags (`:436-449`). |
| `crates/androidforge-process/src/process_util.rs` | 144 | `process_exists` (`:8-41`), `process_image_name` (`:45-76`), `kill_tree` (`:83-133`), identity test (`:135-144`). |
| `crates/androidforge-process/src/detached.rs` | 231 | `DetachedSpec` (`:13-82`), `DetachedChild` (`:84-89`), `spawn_detached` (`:91-140`), log-file stdio (`:142-155`), Windows flags/inherited-handle clearing (`:160-231`). |
| `crates/androidforge-process/src/shell.rs` | 86 | `shell_quote` (`:7-28`), `shell_quote_join` (`:30-35`), `escape_input_text` (`:45-61`), unit tests (`:63-86`). |
| `crates/androidforge-process/src/encoding.rs` | 27 | `decode_text`/`decode_lossless` (`:6-13`), `looks_like_text` (`:17-27`). |
| `crates/androidforge-process/tests/runner.rs` | 70 | Integration tests: capture (`:5-14`), Windows path spaces/Unicode (`:16-33`), timeout (`:35-53`), output cap (`:55-70`). |
| `crates/androidforge-adb/Cargo.toml` | 22 | Package manifest: `core`, `process`, `serde(_json)`, `thiserror`, `regex`, `tokio`; `tempfile` dev-dep. |
| `crates/androidforge-adb/src/lib.rs` | 13 | Crate root; module list (`:7-8`), re-exports (`:10-13`). |
| `crates/androidforge-adb/src/devices.rs` | 249 | `parse_devices_output` (`:7-58`), attribute/kind inference (`:60-86`), getprop/wm parsers (`:90-155`), boot helper (`:157-166`), tests (`:168-249`). |
| `crates/androidforge-adb/src/client.rs` | 1423 | `AdbClient` and all protocol wrappers (`:47-1034`), helper parsers (`:1036-1193`), error mapping (`:1195-1305`), tests (`:1307-1423`). |

## Architecture at a glance

1. `androidforge-cli` discovers the ADB binary through `androidforge-core::toolchain::Toolchain::discover`
   (`toolchain.rs:23-141`, ADB precedence at `:25-43`; `require_adb` at `:143-150`) and builds an
   `AdbClient` in `CliContext::adb` (`cli/src/context.rs:173-180`) with the configured
   `[timeouts].adb_secs` default (config default 30: `core/src/config.rs:277,291`).
2. Every ADB method funnels through `AdbClient::run_raw` / `run_checked` (`client.rs:75-114`) or the
   two specialised paths `shell_args_with_stdin` (`:263-300`) and `run_secret` (`:841-855`). Those four
   construct a `CommandSpec` and call `Runner::run` (`runner.rs:252-390`).
3. `Runner` never invokes a shell. It calls `tokio::process::Command::new(program).args(args)`
   (`runner.rs:269-292`), pipes stdout/stderr, optionally pipes stdin, applies Windows creation flags
   (`:436-449`), drains both streams in separate tasks (`:301-308,393-412`) and enforces one timeout
   (`:323-351`).
4. Long-lived children (emulator, logcat, screenrecord, matrix children) deliberately bypass
   `Runner` and use `spawn_detached` (`detached.rs:91-140`) with explicit PID state and stop commands
   in the owning crates.

Dependency direction is `cli → adb → process → core` for error types only; `process` itself depends only
on `tokio` and `thiserror`. There is no daemon, no socket protocol and no Java/Android SDK code inside
either crate.

## 1. Process crate: foreground execution

### 1.1 `CommandSpec` and defaults (`runner.rs:15-103`)

`CommandSpec` is a builder-owned value object with public fields: `program`, `args: Vec<String>`,
`cwd`, `env: Vec<(String, Option<String>)>`, `timeout`, `max_stdout`, `max_stderr`, `stdin`, `trace`,
`hide_window`. `CommandSpec::new` (`:29-43`) sets:

- `timeout = 30 s` (`:36`);
- `max_stdout = max_stderr = DEFAULT_MAX_CAPTURE = 8 MiB` (`:12,:37-38`);
- `stdin = None`, `trace = false`, `hide_window = true` (`:39-42`).

Builders append args one at a time (`:45-48`) or from an iterator (`:50-57`), add/remove env vars
(`:69-77`), and override timeout, cwd, stdin, trace, window and each cap independently (`:59-103`).
No builder concatenates or interprets shell syntax; the argv vector is the contract.

### 1.2 `CommandOutput`, `ProcessError`, rendering (`runner.rs:105-236`)

`CommandOutput` (`:105-117`) always carries the original `program`/`args`, `exit_code: Option<i32>`,
`success`, raw `stdout`/`stderr: Vec<u8>`, `*_truncated` flags, `duration_ms` and `timed_out`. Text
views decode with `decode_lossless` (`:119-138`); `combined_text` inserts a newline between stdout and
stderr only when stdout lacks a trailing newline (`:128-138`). `command_line` (`:140-149`) and the
internal `display_command` (`:424-434`) quote each part with `shell_quote_join` for human/trace output
only — those strings are never fed back to a shell.

`require_success` (`:151-171`) converts a timed-out output into `ProcessError::Timeout` using
`duration_ms` as `timeout_ms` (the measured elapsed time, not the configured limit), and a failed
output into `ProcessError::Failed`, preserving both buffers. `ProcessError` (`:176-209`) has four
variants: `Spawn` (source I/O error), `Timeout`, `Failed` and `Io`; helpers expose text, exit code and
`is_timeout` (`:211-236`). Note that `Runner::run` itself returns `Ok(CommandOutput)` for wait errors
and non-zero exits (`:325-333,359-389`); status interpretation is left to callers such as
`AdbClient::run_checked`.

### 1.3 Spawn, streams and stdin (`runner.rs:252-321`)

Trace is enabled when either the `Runner` or the spec requests it (`:253`); the line includes quoted
argv, timeout and cwd (`:257-267`) but never stdout/stderr. The spawn (`:269-299`) sets:

- `stdin = piped` only if a byte buffer was supplied, otherwise `null` (`:272-276`);
- `stdout`/`stderr = piped`, `kill_on_drop(true)` (`:277-279`);
- `current_dir`, env overrides/removals (`:280-292`);
- on Windows, `CREATE_NEW_PROCESS_GROUP` plus optional `CREATE_NO_WINDOW` (`:436-446`); a no-op
  elsewhere (`:448-449`).

The PID is captured with `child.id().unwrap_or(0)` (`:299`) for tree termination. stdout and stderr
are detached into `tokio::spawn(drain_stream(...))` tasks with independent caps (`:301-308`). stdin is
written by a third task (`:309-321`); broken pipes and shutdown errors are intentionally ignored
(`:313-317`) because the exit status is authoritative. The stdin task is later bounded to 1 s
(`:353-355`).

`drain_stream` (`:393-412`) reads 16 KiB chunks into a 64 KiB-minimum capacity buffer, saturating the
byte counter, keeping only the first `max` bytes and setting `truncated = total > max`. It keeps
reading after the cap is reached so the child never blocks on a full pipe. `Interrupted` is retried
and all other read errors end the stream (`:407-408`). `join_reader` (`:414-422`) waits at most
`READER_GRACE = 5 s` (`:13`) per stream; on timeout it returns an **empty** buffer, discarding
whatever was captured.

### 1.4 Timeout, kill and result flow (`runner.rs:323-389`)

1. `tokio::time::timeout(spec.timeout, child.wait())` (`:323`).
2. Normal completion: status is kept or, on wait error, `None` with a trace line (`:326-334`).
3. Timeout (`:335-350`): set `timed_out`, call `kill_tree(pid)` when `pid != 0` (`:337-339`), then
   `child.start_kill()` (`:340`), then wait again with `READER_GRACE` (`:341-348`); a second timeout
   only emits a trace line. `kill_on_drop` is the last-resort direct-child guarantee.
4. Join stdin reader, stdout reader, stderr reader (`:353-357`).
5. Compute `duration_ms` saturated to `u64::MAX` (`:359`), `exit_code`, and
   `success = status.success() && !timed_out` (`:360-361`). The final `CommandOutput` is returned
   as `Ok` even for timeouts/failures (`:378-389`).

Worst-case wall time after the configured timeout is therefore up to ~15 s (5 s post-kill wait +
5 s stdout join + 5 s stderr join), plus up to 8 s inside `kill_tree` on Windows.

### 1.5 Process utilities (`process_util.rs`)

`process_exists` (`:8-41`) rejects PID 0, uses `tasklist /FI "PID eq N" /FO CSV /NH` on Windows with
`CREATE_NO_WINDOW` and CSV column 2 matching (`:12-35`), or `/proc/<pid>` on Unix (`:37-40`).
`process_image_name` (`:45-76`) performs the same query and returns column 1; it is the best-effort
PID-reuse guard used by `kill_verified_emulator` (`emulator/src/manager.rs:697-721`), **not** by
`Runner`. `kill_tree` (`:83-133`) rejects PID 0, runs `taskkill /PID N /T /F` on Windows, polls
`try_wait` every 50 ms for at most 8 s and then kills the helper (`:87-116`); on Unix it sends TERM,
sleeps 150 ms and sends KILL (`:117-132`). All helper processes have null stdio.

### 1.6 Detached children (`detached.rs`)

`DetachedSpec` (`:13-82`) mirrors the foreground spec minus timeout/caps/stdin, adding
`stdout_path`/`stderr_path`. `spawn_detached` (`:91-140`) traces a quoted command line (`:92-98`),
builds the argv and env identically (`:100-119`), opens append-mode log files via `open_stdio`
(`:142-155`, silent `Stdio::null()` fallback on failure), then clears the inheritable bit on the
caller's three standard Windows handles around `CreateProcess` (`:121-127,184-218`) before dropping
the `Child` without waiting (`:132-134`). Windows flags are `CREATE_NEW_PROCESS_GROUP |
CREATE_NO_WINDOW` when hidden and `CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS` otherwise
(`:160-179`); the comment at `:166-172` explains that the emulator passes its console to qemu, so
full `DETACHED_PROCESS` would open a visible terminal. Native interop is declared at `:223-231`.

The handle-clearing step addresses a real inherited-pipe hazard: a detached grandchild holding the
caller's stdout/stderr pipe prevents `drain_stream` from ever seeing EOF. The same hazard explains why
parallel matrix children redirect stdout/stderr to files (`ARCHITECTURE.md:128-131`).

### 1.7 Shell quoting and text (`shell.rs`, `encoding.rs`)

`shell_quote` (`:7-28`) returns `''` for empty values, passes through an allow-list
(`[A-Za-z0-9_@%+=:,.\\/-]`) and otherwise single-quotes the value, escaping an embedded `'` as
`'\\''`. `shell_quote_join` (`:30-35`) joins quoted args with spaces. This is for the **device** shell:
ADB concatenates argv into a command string, so every remote argument must be quoted exactly once.

`escape_input_text` (`:45-61`) maps spaces to `%s` for Android `input text`, rejects NUL, CR/LF and a
verbatim `%s`, and deliberately does *not* shell quote; callers must pass its result through
`shell_args` so quoting happens once. `decode_text` (`:6-8`) is `from_utf8_lossy`; `decode_lossless`
(`:11-13`) is an alias with a misleading name; `looks_like_text` (`:17-27`) rejects NUL, invalid UTF-8
and control characters other than `\n`, `\r`, `\t` and ESC so CLI JSON can choose base64 instead.

## 2. ADB crate

### 2.1 Client and argv construction (`client.rs:47-114`)

`AdbClient` (`:47-63`) holds the discovered `adb: PathBuf`, a `Runner`, `default_timeout` and `trace`.
`command_line` (`:65-73`) is display-only: it prepends `-s <serial>` when a serial is supplied and
shell-quotes all parts. `run_raw` (`:75-100`) builds the real argv as
`[-s, serial]? + args`, program = `adb.to_string_lossy()`, timeout = explicit or default,
`trace`/`hide_window` from the client, and caps only stdout when `max_output` is provided. It maps
`ProcessError` through `map_process_error` (`:99`). `run_checked` (`:102-114`) adds status checking and
maps non-success through `map_adb_failure`.

`shell_args` (`:242-261`), `exec_out_args` (`:314-333`) and `shell_args_with_stdin` (`:263-300`) all
shell-quote every argument with `shell_quote` and join them into **one** remote string, then pass
`["shell", remote]` or `["exec-out", remote]` to `run_checked`. Empty arg lists are rejected with
`E_INVALID_ARGUMENT` (`:249-253,:271-275,:321-325`). `shell_args_with_stdin` builds its spec directly
so it can attach stdin (`:281-299`) and, unlike the other two, does **not** check exit status.

### 2.2 Command mapping and bounds (`client.rs:116-1033`)

| Method | ADB argv after optional `-s SERIAL` | Timeout | Output cap |
| --- | --- | ---: | --- |
| `devices_raw` (`:116-126`) | `devices -l` | 15 s | default |
| `enrich` (`:173-240`) | `shell getprop` / `shell wm size` / `shell wm density` / `shell dumpsys power` / `shell dumpsys window policy` | 15/8/8/8/8 s | 2/8/8/0.5/2 MiB |
| `getprop_all` / `getprop` (`:346-373`) | `shell getprop` / `shell getprop KEY` | 15/10 s | 2 MiB / default |
| `wait_for_device` (`:375-464`) | repeated `devices -l` + `is_boot_complete` | caller deadline, 500 ms poll | default |
| `screen_on`, `keyboard_shown` (`:486-510`) | `shell dumpsys power` / `shell dumpsys input_method` | 8 s | 0.5/2 MiB |
| `keyevent`, `input_text`, `input_tap`, `input_swipe` (`:530-642`) | `shell input …` | 30/20/15/20 s | default |
| `reverse_list/add/remove/remove_all` (`:555-606`) | `reverse --list` / `reverse REMOTE LOCAL` / `reverse --remove REMOTE` / `reverse --remove-all` | 15 s | default |
| `wake` (`:644-710`) | `wm dismiss-keyguard`, `input keyevent`, `input swipe`, `dumpsys window policy` | 8-30 s (swipe 20 s) | 2 MiB for dumpsys |
| `display_size`, `current_focus` (`:712-736`) | `shell wm size` / `shell dumpsys window` | 8/10 s | default/2 MiB |
| `settings_get/put` (`:738-778`) | `shell settings get\|put NS KEY [VALUE]` | 10 s | default |
| `version`, `start_server` (`:780-802`) | `version` / `start-server` | 10/30 s | default |
| `pair`, `connect`, `disconnect` (`:876-981`) | `pair HOST:PORT CODE` / `connect HOST:PORT` / `disconnect HOST:PORT` | 60/30/15 s | 1 MiB each stream |
| `raw_passthrough` (`:983-991`) | arbitrary argv | caller | caller (stdout only) |
| `dumpsys` (`:993-1003`) | `shell dumpsys SERVICE` | 30 s | 16 MiB |
| `pull`, `push` (`:1005-1033`) | `pull REMOTE LOCAL` / `push LOCAL REMOTE` | 120 s | default |
| `emu` (`:335-344`) | `emu …` | caller | default |

There is no `adb forward` wrapper in this crate; host-side `adb reverse` is owned here
(`:555-606`) and consumed by `cli/src/commands/system.rs:758-873` and `mock.rs:752-766` (see doc 10).
`max_output` always means **stdout only**; stderr remains at the 8 MiB `CommandSpec` default for
every path except `run_secret`.

### 2.3 Device parsing (`devices.rs`)

`parse_devices_output` (`:7-58`) skips banner/daemon/error lines (`:11-19`), splits each row on
whitespace, preserves unknown states, and special-cases `no permissions (...)` by joining the human
text into `boot_state` while still extracting `key:value` attributes (`:27-47`). `apply_attribute`
(`:60-75`) recognises `model`, `product`, `device` (fallback model) and `transport_id`. `kind_for`
(`:77-86`) labels serials starting with `emulator-` as Emulator and everything else Physical, with
an explicit comment that model strings must not downgrade a physical device; `fill_from_properties`
(`client.rs:1040-1077`) later *promotes* to Emulator on `ro.kernel.qemu == 1` (`:1072-1076`).

`parse_getprop_output` (`:90-104`) splits on `"]: ["` and strips the trailing `]`, so values may
contain brackets/colons. `parse_wm_size`/`parse_wm_density` (`:107-145`) prefer `Override` over
`Physical` values and reject zero dimensions (`:147-155`). `boot_completed` (`:157-166`) accepts
`sys.boot_completed == "1"` or `dev.bootcomplete == "1"`.

`is_boot_complete` (`client.rs:466-484`) additionally probes `shell pm path android` without pipes so
the package manager is ready. `fill_from_properties` (`:1040-1077`) maps properties onto `Device`
identity, API level, boot state and kind.

### 2.4 Wireless, redaction and error mapping (`client.rs:804-1296`)

`validate_endpoint` (`:804-839`) trims, requires `HOST:PORT` via `rsplit_once(':')`, rejects empty or
whitespace-containing hosts and wildcard bind addresses (`*`, `0.0.0.0`, `::`), parses the port as
nonzero `u16`, and returns the canonical `host:port`. `pair` (`:876-921`) requires exactly six ASCII
digits and builds `["pair", endpoint, code]`; `connect`/`disconnect` (`:923-981`) use the same
endpoint validator. Success is decided by text markers (`"successfully paired"`, `"already paired"`,
`"connected to"`, `"already connected"`) plus `output.success` (`:857-866`).

`run_secret` (`:841-855`) forces `trace(false)` both on the spec and via `Runner::new(false)`, caps both
streams at 1 MiB, and passes `serial = None` to error mapping. `redact_secret` (`:868-874`) replaces
literal occurrences of the code with `[REDACTED]`; `pair` applies it to stdout and stderr **after**
`run_secret` returns (`:892-894`) and truncates context to 4000 chars (`:1298-1305`). The CLI reads
`--code-stdin` from its own stdin (`cli/src/commands/devices.rs:321-338`) but still calls `pair`, so
the code ends up in ADB argv.

`map_process_error` (`:1195-1228`) maps spawn failure to `E_ADB_NOT_FOUND`, timeouts to
`E_COMMAND_TIMEOUT` with stderr context, and everything else through the core `From<ProcessError>`
impl (`core/src/error.rs:324-369`). `map_adb_failure` (`:1230-1296`) lowercases stdout+stderr and
classifies into offline / unauthorized / not-found / ambiguous / disconnected / permission-denied /
generic-command-failed, attaches `adb`, `exit_code`, bounded stderr/stdout context and a
device-specific suggestion.

## 3. Public contracts

### 3.1 Process API (`process/src/lib.rs:18-25`)

Re-exported: `DetachedSpec`, `spawn_detached`, `decode_lossless`, `decode_text`, `looks_like_text`,
`kill_tree`, `process_exists`, `process_image_name`, `CommandOutput`, `CommandSpec`, `ProcessError`,
`ProcessResult`, `Runner`, `escape_input_text`, `shell_quote`, `shell_quote_join`, and
`SPAWN_FAILURE_EXIT_CODE = 127` (used by the build layer, not by `Runner`). `DetachedChild`
(`detached.rs:84-89`) is public in a private module and is **not** re-exported; callers use inference.

### 3.2 ADB client API (`adb/src/lib.rs:10-13`, `client.rs:55-1033`)

Public DTOs: `ForegroundApp`, `WakeResult`, `WirelessResult` (`client.rs:16-45`; the wireless wire shape
is also declared in `schema/wireless.schema.json:6-16`). Public constants `BOOT_COMPLETED_PROP` and
`BOOT_COMPLETE_PROP` (`:13-14`). Methods: `new`, `command_line`, `run_raw`, `run_checked`,
`devices_raw`, `list_devices`, `inspect`, `enrich`, `shell_args`, `shell_args_with_stdin`,
`shell_text`, `exec_out_args`, `emu`, `getprop_all`, `getprop`, `wait_for_device`,
`is_boot_complete`, `screen_on`, `keyboard_shown`, `hide_keyboard`, `keyevent`, `input_text`,
`reverse_list/add/remove/remove_all`, `input_tap`, `input_swipe`, `wake`, `display_size`,
`current_focus`, `settings_get/put`, `version`, `start_server`, `validate_endpoint`, `pair`,
`connect`, `disconnect`, `raw_passthrough`, `dumpsys`, `pull`, `push`.

### 3.3 Limits and timeouts

- Foreground default: 30 s timeout, 8 MiB per stream (`runner.rs:12,:36-38`).
- Post-kill grace: 5 s for wait and each reader (`runner.rs:13,:341,:414-419`); `kill_tree` helper:
  8 s on Windows (`process_util.rs:107`).
- ADB default timeout: `[timeouts].adb_secs` (default 30), clamped to at least 1 s
  (`cli/src/context.rs:173-180`); per-method overrides in the table above.
- ADB cap overrides: 0.5-16 MiB depending on method; wireless 1 MiB; raw passthrough CLI 64 MiB
  stdout (`cli/src/commands/adb.rs:46-53`) and default 8 MiB stderr.
- Error context truncation: 4000 chars (`client.rs:1298-1305`).
- CLI `--timeout` parses `ms/s/m/h/d/w` and rejects non-positive/out-of-range values
  (`core/src/util.rs:38-70`; `cli/src/context.rs:443-448`).

## 4. Invariants and safety

1. **No unbounded output.** Both streams are drained into capped buffers (`runner.rs:393-412`);
   readers keep consuming beyond the cap so children cannot deadlock on a full pipe. Every ADB
   method supplies an explicit or default cap, and error context is truncated (`client.rs:1298-1305`).
2. **No orphan foreground processes.** `kill_on_drop(true)` (`runner.rs:279`), `kill_tree` on timeout
   (`:337-339`) and a second bounded wait (`:341-348`) combine to terminate descendants. Detached
   children are the deliberate exception and are tracked by PID/state by their owners.
3. **No shell interpolation where argv is required.** All local launches use argv arrays
   (`runner.rs:269-271`, `detached.rs:100-102`); quoting is applied only when constructing the
   remote device shell string (`client.rs:254-259,:326-331`) or for display (`runner.rs:140-149`).
   `escape_input_text` separates `input text` encoding from shell quoting (`shell.rs:37-61`).
4. **UTF-8-safe capture.** Device bytes are never decoded through the Windows console code page;
   invalid bytes become U+FFFD (`encoding.rs:1-13`). Binary payloads use `exec-out` and are written
   byte-for-byte by callers (`app/src/files.rs:198-210`, `ui/src/manager.rs:294`).
5. **No secrets in logs/results.** Wireless paths force trace off (`client.rs:841-855`), redact the
   code from returned text (`:868-893`), and never put it in `WirelessResult` (`:912-920`). The CLI
   redactor is available for artifacts (`cli/src/context.rs:223-229`) and has a dedicated pairing-code
   test (`cli/src/commands/bundle.rs:1332-1344`). Residual gaps are in **BUGS/RISKS**.
6. **Bounded Windows inheritance.** Detached spawns temporarily clear inherited std-handle bits so a
   managed emulator/logcat cannot hold a caller's captured pipe open (`detached.rs:121-127,184-231`).

## 5. Tests covering this area

- `crates/androidforge-process/src/shell.rs:63-86` — quoting of metacharacters/quotes, `%s` encoding,
  rejection of unrepresentable text.
- `crates/androidforge-process/src/process_util.rs:135-144` — `process_image_name` for the test PID.
- `crates/androidforge-process/tests/runner.rs:5-14` — UTF-8-ish stdout/stderr capture and no
  truncation; `:16-33` — Windows paths with spaces/parentheses/Unicode; `:35-53` — timeout produces
  `ProcessError::Timeout`; `:55-70` — exact byte cap and truncation flag.
- `crates/androidforge-adb/src/devices.rs:168-249` — multi-state device rows, daemon noise,
  `no permissions`, getprop values with brackets, wm override precedence, boot props.
- `crates/androidforge-adb/src/client.rs:1307-1423` — screen/keyguard/keyboard parsing, foreground
  component extraction, endpoint validation, pairing/connect success markers and helper-level code
  redaction (`:1376-1393`).
- `crates/androidforge-cli/tests/cli.rs:1709-1713,1761-1774` — `--code-stdin` help and rejection of
  wildcard endpoints; `cli/src/commands/bundle.rs:1332-1344` and
  `cli/tests/cli.rs:1395-1422` — redaction of pairing-code-shaped text in bundles.
- `crates/androidforge-cli/tests/safety.rs:736-782` — fake ADB used to exercise device resolution
  without hardware; `:784-803` — JSON harness that pins `ANDROIDFORGE_ADB`.
- `crates/androidforge-emulator/src/manager.rs:697-721` — verified-identity kill path that consumes
  the process utilities (unit tests at `:723+`).

**Coverage gaps:** no test exercises `shell_args` argv construction or exact quoting; no test asserts
that timeout output is discarded or that no descendant survives; no test covers `spawn_detached` or
the Windows handle-clearing path; no end-to-end test drives `pair`/`connect` against a fake ADB and
asserts that a code echoed by ADB never reaches error JSON.

## 6. BUGS / RISKS

| ID | Severity | Evidence | Finding |
| --- | --- | --- | --- |
| B1 | **High** | `client.rs:263-300` vs `client.rs:102-114`; `app/src/files.rs:395-429` | `shell_args_with_stdin` builds its own `CommandSpec` and returns `Ok(CommandOutput)` even for non-zero exit, without `map_adb_failure`. `restore_data` treats that as success and reports `remote_hash_verified: false` but no error. A failed `tar -xf` (bad archive, full device, offline device) is silently reported as a successful restore, and stable error codes such as `E_DEVICE_OFFLINE` are never produced on this path. |
| B2 | **High** | `client.rs:1072-1076`; `core/src/model.rs:62-69`; `devices.rs:77-85`; `cli/src/context.rs:488-491`; `cli/src/commands/devices.rs:1030` | Device kind is promoted to `Emulator` whenever the device reports `ro.kernel.qemu=1`, and physical-mutation gates short-circuit on `Emulator`. A device-controlled property can therefore bypass the consent gate that `devices.rs:78-81` claims to protect. `DeviceKind::from_adb` documents the same behavior, so the `devices.rs` comment is stale, but the security consequence remains. |
| B3 | **Medium** | `client.rs:841-855,868-874,891-893`; `core/src/error.rs:324-369`; `ARCHITECTURE.md:136-138` | Pairing-code redaction happens only after `run_secret` succeeds. Timeout/failure paths propagate raw stdout/stderr through `ProcessError` into error context unredacted; ADB may echo the code. The code is always passed as argv (`client.rs:890`), visible to other local processes; `--code-stdin` only hides it from shell history, contrary to the root architecture claim. |
| B4 | **Medium** | `detached.rs:121-127,184-231` | Inherited-handle clearing mutates process-global Windows handles with no synchronisation. Two concurrent `spawn_detached` calls can restore flags while the other is spawning, re-leaking captured pipes or clearing inheritance for unrelated threads. `open_stdio` also silently falls back to `Stdio::null()` (`:142-155`), so a failed log-file open loses diagnostics without an error. |
| B5 | **Medium** | `runner.rs:338`; `process_util.rs:102-115,119-131`; `ARCHITECTURE.md:25` | Timeout cleanup is synchronous inside an async `run`: `kill_tree` polls `try_wait` with `thread::sleep` for up to 8 s, and Unix `kill`/`tasklist` helpers have no timeout. On the current-thread Tokio runtime this stalls every other task, including UI/output work. |
| B6 | **Medium** | `process_util.rs:16,53,91,119,126` | `tasklist`, `taskkill` and `kill` are resolved by name through PATH (and, on Windows, the inherited current directory), not by absolute path. A hostile `taskkill.exe` in a project directory could receive `/PID … /T /F`; a hostile `tasklist.exe` can spoof liveness/identity checks. |
| B7 | **Low** | `runner.rs:341-348,414-422` | On timeout, readers that do not reach EOF within 5 s return an empty buffer, discarding already captured diagnostic output. Worst-case added latency is ~15 s beyond the configured timeout, which exceeds the caller's deadline. |
| B8 | **Low** | `encoding.rs:6-13`; `ARCHITECTURE.md:303` | `decode_lossless` is a misnamed alias for lossy UTF-8 decoding (U+FFFD replacement). The public name and root documentation promise a property the code does not provide. |
| B9 | **Low** | `process/src/lib.rs:18-22`; `detached.rs:84-89` | `DetachedChild` is not re-exported from the crate root, so downstream crates cannot name the type returned by `spawn_detached` and must rely on inference. |
| B10 | **Low** | `client.rs:385,418-419,462-463` | `wait_for_device` swallows all `devices_raw` failures with `unwrap_or_default()` and reports `DeviceNotFound` at deadline, masking a persistent ADB/server failure. |
| B11 | **Low** | `client.rs:93-95,293-295`; `cli/src/commands/adb.rs:46-53` | `max_output` caps stdout only; stderr is always the 8 MiB default, and raw passthrough allows 64 MiB stdout. Bounded, but the public parameter name suggests a total bound. |
| B12 | **Low** | `client.rs:804-839`; `shell.rs:7-28` | Endpoint validation accepts `+80`-style ports and arbitrary hostnames (not just IPs), and `shell_quote` does not reject an interior NUL; such values fail later as spawn/ADB errors instead of clear `E_INVALID_ARGUMENT`. |

## 7. Cross-references

- `docs/architecture/01-workspace-build-release.md` — workspace dependency policy (`Cargo.toml:25-40`)
  that fixes the `tokio` feature set used by `Runner`.
- `docs/architecture/02-core-foundation.md` — `ForgeError`/`ErrorCode` mapping and exit codes,
  `[timeouts]`/`[sdk]` config, redactor, and `DeviceKind` model (`model.rs:53-78`).
- `docs/architecture/03-core-state-runs.md` — session ownership checks invoked before ADB resolution
  (`cli/src/context.rs:384-392`) and run artifacts that store captured command output.
- `docs/architecture/05-emulator-avd.md` — consumer of `spawn_detached`, `kill_tree`,
  `process_exists` and `process_image_name` (`emulator/src/manager.rs:276-400,697-721`).
- `docs/architecture/06-app-apk.md` — consumer of `shell_args_with_stdin`, `exec_out_args` and
  `shell_quote` (`app/src/files.rs:155-210,373-429`); see B1.
- `docs/architecture/07-ui-core.md` — `exec_out_args` for hierarchy/screenshot bytes
  (`ui/src/manager.rs:294`).
- `docs/architecture/09-diagnostics-core.md` — detached logcat/screenrecord lifecycle
  (`diagnostics/src/logcat.rs:673-775`, `capture.rs:285-515`).
- `docs/architecture/10-device-services-network.md` — consumer of `AdbClient::reverse_*`
  (`cli/src/commands/system.rs:758-873, mock.rs:752-766`).
- `docs/architecture/12-cli-entry-output.md`, `13-cli-session-device-build-report.md` — CLI
  timeout parsing, raw `adb` passthrough (`commands/adb.rs:11-96`) and `devices pair` handler
  (`commands/devices.rs:305-349`).
- `docs/architecture/11-automation.md` — external `run --` processes that also use `CommandSpec`/`Runner`.

## 8. How to extend safely

1. Add a new ADB operation as a thin method on `AdbClient` using `run_checked`/`shell_args`; never let
   a caller concatenate device shell commands. Use `shell_quote` on every remote argument exactly
   once and keep `escape_input_text` separate from quoting.
2. Give every new operation an explicit timeout and an explicit `max_output`; prefer the existing
   per-family values in the table above. If stderr can be large, add a cap parameter instead of
   relying on the 8 MiB default (B11).
3. If a method must attach stdin, base it on `run_checked` semantics (B1): check `output.success` and
   call `map_adb_failure` so stable error codes survive.
4. Any new secret-bearing argument must go through a `run_secret`-style path: `trace(false)` on both
   `Runner` and `CommandSpec`, caps on both streams, and redaction applied to **all** return paths
   including errors (B3). Do not add the secret to `WirelessResult`, trace lines or error context.
5. Do not classify devices as emulators from device-reported properties in new code; prefer the ADB
   transport and keep physical consent gates conservative (B2).
6. Keep `Runner` non-blocking: move any new process-tree helper to an async-safe implementation or a
   `spawn_blocking`, and bound every external helper with a timeout (B5/B6).
7. Extend tests alongside code: an argv-construction assertion, a non-zero-exit assertion, a timeout
   assertion that checks both status and bound, and (for Windows detach changes) a test that a child
   does not hold the parent's stdout pipe open. Update this document's inventory, anchors and BUGS
   table in the same change.
