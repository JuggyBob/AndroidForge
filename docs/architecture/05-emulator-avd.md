# 05 — Emulator, AVD, ports, snapshots and device preparation

**Scope.** This document covers `crates/androidforge-emulator` in full and the CLI wiring for
`avd`, `ports`, `emulator`, `snapshot`, `doctor --capacity`, plus the session/device handlers that
own emulator lifecycle and preparation/restore state. It is read-only architecture documentation:
no code was changed, no build or test campaign was run, and no device was touched.

> **Code is truth; docs can be stale.** Every anchor below was verified against the source at the
> time of writing (`crates/androidforge-emulator/src/*`, `crates/androidforge-cli/src/*`,
> `crates/androidforge-core/src/session.rs`). The top-level `../ARCHITECTURE.md` is a useful map,
> but where it simplifies (for example its one-paragraph emulator summary at
> `../ARCHITECTURE.md:243-250`), the file and line references in this document win. Do not treat
> this file as a specification to implement against; treat the Rust as the specification and
> update this file when it changes. No secrets, credentials or personal data appear here.

## 1. File inventory (files in scope)

| Relative path | Lines | Role |
| --- | ---: | --- |
| `crates/androidforge-emulator/Cargo.toml` | 21 | Crate manifest; depends on `core`, `process`, `adb`, `serde`, `serde_json`, `tokio`; `tempfile` for tests (`:12-21`). |
| `crates/androidforge-emulator/src/lib.rs` | 24 | Module roots and the complete public re-export surface (`:3-24`). |
| `crates/androidforge-emulator/src/avd.rs` | 683 | AVD inventory from `*.ini` + `emulator -list-avds`, system-image layout scan, all name/image/device validation, `avdmanager create avd` argv builder and guarded execution. |
| `crates/androidforge-emulator/src/port.rs` | 309 | Port constants, TCP reservation, bind probe, free/allocated/occupied mapping, `ports list` row construction. |
| `crates/androidforge-emulator/src/manager.rs` | 842 | `EmulatorManager`: headless launch, boot wait, stop with verified kill, status enrichment, snapshot list/save/load/delete, capacity warning, snapshot-list parsing. |
| `crates/androidforge-emulator/src/prepare.rs` | 741 | `DevicePreparer`: settings/property/`wm`/`uimode` changes with pre-change recording and namespace-dispatched restore. |
| `crates/androidforge-cli/src/cli.rs` | 3041 | Clap tree: top-level `Avd`/`Ports`/`Emulator`/`Snapshot` (`:214-233`), command enums and argument structs (`:852-931`), global `--dry-run`/`--yes` (`:59-65`). |
| `crates/androidforge-cli/src/commands/session.rs` | 2160 | CLI handlers: `avd`/`avd images`/`avd create`, `ports`, session/emulator start, stop, status, snapshot, preparation and restore wiring, cross-process port lock. |
| `crates/androidforge-cli/src/commands/devices.rs` | 1989 | `devices prepare` / `devices restore` handlers and scenario plumbing that reuse `DevicePreparer` (`:506-570`, `:1050-1100`). |
| `crates/androidforge-cli/src/commands/doctor.rs` | 2386 | `doctor --capacity` wiring and all host-capacity/per-AVD estimate primitives (`:393-445`, `:1977-2254`). |
| `crates/androidforge-cli/src/commands/common.rs` | 256 | `prepare_options` translation from CLI flags to `DevicePrepareOptions` (`:148-173`), `default_owner` (`:175-180`). |
| `crates/androidforge-cli/src/commands/mod.rs` | 640 | Command dispatch and command-name mapping (`avd.*` at `:245-248`, emulator/snapshot names at `:343-356`, doctor capacity at `:43-53`). |
| `crates/androidforge-cli/src/context.rs` | 725 | `CliContext::emulator_manager` binds boot/stop timeouts from config (`:213-220`). |
| `crates/androidforge-core/src/session.rs` (`session.json` contract) | 2035 | `Session` fields for emulator PID/args/port/snapshots/device settings (`:57-109`), atomic save (`:151-161`), `SnapshotRecord` (`:47-55`), `record_device_setting` (`:280-288`), `record_snapshot` (`:290-306`). |
| `crates/androidforge-core/src/paths.rs` (paths only) | 221 | `sessions_dir()` = `<state>/sessions` (`:68-70`), `locks_dir()` = `<state>/locks` (`:72-74`). |

Only the first six files are the crate itself; the rest are the wiring/storage surfaces needed to
state the public contract accurately.

## 2. Placement and dependency direction

`lib.rs:3-24` declares four private modules and re-exports their types/functions; there is no
second facade and no trait abstraction over the emulator. The crate depends on `androidforge-core`
(errors, toolchain, model, paths), `androidforge-process` (bounded and detached process control)
and `androidforge-adb` (device/boot queries); it never depends on the CLI (`Cargo.toml:12-18`).
Consequently, all policy that needs sessions, ownership, risk gates or CLI flags lives in the CLI,
while the crate owns primitives that are testable without a device. `CliContext::emulator_manager`
(`context.rs:213-220`) is the single composition point: boot timeout and stop timeout come from
`[timeouts].boot_secs` / `[timeouts].emulator_stop_secs`, each clamped to at least one second.

## 3. AVD inventory and installed system images

`AvdInfo` (`avd.rs:10-25`) carries `name` plus optional `path`, `target`, `abi`, `device`, `tag`
and `ram_mb`. Inventory is deliberately two-source:

1. `read_avd_configs` (`avd.rs:82-129`) scans `toolchain.avd_home` for `*.ini` files (`:90-101`),
   resolves the AVD directory from the `path` key or `<home>/<name>.avd` (`:102-107`), and enriches
   the record from `<avd_dir>/config.ini` (`:107-111`): `abi.type`, `hw.device.name`, `tag.id` and a
   parsed `hw.ramSize` (`:119-125`). `target` comes from the outer `.ini` (`:112`). `parse_ini`
   (`avd.rs:131-143`) is a tiny `key = value` reader that skips blanks and `#` comments; it is not
   a general property parser.
2. `list_avds` (`avd.rs:27-80`) first runs `emulator -list-avds` with a 20 s timeout, hidden window
   and `INFO` lines filtered (`:29-45`). When that returns names, those names are authoritative and
   are merged with any config data (`:46-64`). If no emulator names are available, the sorted config
   inventory is returned (`:68-79`); if that is also empty, the command fails with
   `EmulatorNotFound` and concrete suggestions (`:68-76`). There is no fabricated empty AVD list
   when discovery yields nothing.

System images are discovered entirely from the SDK directory layout: `SystemImageInfo`
(`avd.rs:145-159`) records a full package id, `api_level`, `tag`, `abi`, relative `path` and
`source = "sdk_layout"`. `parse_system_image_parts` (`avd.rs:161-182`) accepts only safe tokens
(`is_safe_token`, `:338-347`: non-empty, ≤120 chars, no `..`, no leading `-`/`.`, ASCII alnum plus
`_`/`-`) and requires `android-<u32>` platform syntax (`:170-173`). `list_system_images`
(`avd.rs:184-216`) errors with `SdkNotFound` when no SDK root is known (`:189-193`), returns an
empty list when `<sdk>/system-images` is absent (`:194-197`), walks sorted directories three deep
(`:198-213`, helper `:218-229`) and de-duplicates by id (`:208`). It never invokes `sdkmanager`
and never writes to the SDK. CLI exposure: `avd list` (`session.rs:100-125`), `avd images`
(`session.rs:127-154`, JSON `{"images", "count"}`), and an explicit structured refusal for
`avd clone` (`session.rs:83-96`).

## 4. AVD creation: validation, argv and opt-in

`CreateAvdRequest` (`avd.rs:231-249`) requires all three fields — `name`, `image`, `device` — with
no defaults; `validate()` (`:242-249`) runs all three validators before any tool lookup.

Naming rules (also documented in the CLI help at `cli.rs:889-899`):

- `validate_avd_name` (`avd.rs:279-285`) → `validate_identifier` (`:321-336`): ≤64 chars, ASCII
  letters/digits/`.`/`_`/`-`, no `..`, no leading `-` or `.`.
- `validate_image_id` (`avd.rs:287-301`): ≤200 chars, must contain `;`, each segment ≤120 chars
  and restricted to the same safe identifier alphabet. Example:
  `system-images;android-35;google_apis;x86_64`.
- `validate_device_id` (`avd.rs:303-319`): ≤120 chars, ASCII alnum plus space/`.`/`_`/`-`, no
  leading `-`/`.`, no `..`, no surrounding whitespace (spaces are allowed inside profile names
  such as `Nexus 5`).

`create_avd_args` (`avd.rs:349-363`) is a pure function producing exactly
`["create", "avd", "-n", name, "-k", image, "-d", device]`; it is called by the CLI before process
discovery (`session.rs:165-167`) so a bad plan never reaches a tool. `find_avdmanager`
(`avd.rs:365-389`) searches `<sdk>/cmdline-tools/*/bin/avdmanager[.bat]`, `<sdk>/tools/bin/...`,
then PATH; a dry run can report a conventional executable name when the tool is absent (`:410`).

`create_avd` (`avd.rs:391-483`) states its safety invariants in a doc comment (`:392-399`):
validation first, dry-run cannot execute, no `yes` means no process, no `--force`/overwrite, argv
passed as a vector. Flow: build argv (`:405`), resolve executable (`:406-410`), assemble
`CreateAvdResult` (`:411-423`), return a plan immediately for dry runs (`:424-435`), refuse without
`yes` (`:436-442`), require the tool for real runs (`:443-447`), refuse if `<avd_home>/<name>.ini`
already exists (`:448-459`), then run through `Runner` with `stdin("no\n")` (so the interactive
"custom hardware?" prompt cannot block), a 180 s timeout and hidden window (`:460-468`). The result
records `executed`, `success` (process exit status), optional stdout/stderr and notes (`:469-482`).

CLI wiring (`session.rs:156-203`): `avd create <name> --image <id> --device <id>`; the global
`--dry-run` and `--yes` flags (`cli.rs:59-65`) are copied into `CreateAvdOptions` (`:168-172`). A
dry run returns `create_avd`'s result plus a human argv preview (`:173-186`); a real run requires
`--yes` at the CLI boundary too (`:187-193`) and reports the same `CreateAvdResult` JSON
(`:194-202`). Output fields are declared at `avd.rs:260-277`: `name`, `image`, `device`,
`executable`, `argv` (array, never a shell string), `dry_run`, `executed`, `success`, optional
`stdout`/`stderr`, `notes`.

## 5. Safe port allocation and occupancy reporting

Constants (`port.rs:7-14`): automatic console range **5554–5682** inclusive, requested console
range **1024–65532** inclusive and even, `GRPC_PORT_OFFSET = 3000`. The wider requested range is
intentional: current emulator builds accept console ports outside the conventional range
(`:9-13`). ADB uses `console + 1`; gRPC uses `console + 3000` when representable.

`PortReservation` (`port.rs:16-38`) owns the live `TcpListener`s and exposes `serial()` =
`emulator-<port>`, `adb_port()` = `port + 1`, `grpc_port()` = checked `port + 3000`, and `release()`
which drops the listeners (`:35-37`). `allocate_port` (`port.rs:40-69`) validates an explicit
request and reserves it (`:44-47`), or scans the conventional range in steps of two (`:49-54`),
failing with `DeviceBusy`, the last bind error in context, and explicit suggestions (`:55-68`).
`validate_port` (`port.rs:71-81`) rejects odd or out-of-range values. `reserve` (`port.rs:83-112`)
binds `0.0.0.0` on console and ADB ports (`:85-100`); the gRPC bind is **best-effort** — a collision
there is not fatal at reservation time (`:101-107`, comment `:102-103`).

Reporting is split between I/O and pure mapping so it is testable: `is_port_occupied` is a
short-lived bind (`:181-186`), `probe_port` produces a `PortProbe { console, adb, grpc }`
(`:153-159`, `:188-195`), and `port_entry` (`:197-225`) maps probe + optional `PortOwnerInfo`
(`:137-151`) to a `PortEntry` (`:161-179`). State precedence is
`occupied > allocated > free` (`:200-209`); owner metadata never invents a process, and
`grpc_port`/`grpc_occupied` stay `None` on overflow (`:212-220`). `list_ports` enumerates only the
conventional range (`:227-234`); `PortState::as_str` and serde use `free`/`allocated`/`occupied`
(`:119-135`).

CLI `ports list` (`session.rs:205-270`) builds owner metadata only from **live** sessions, skipping
`Released`/`Failed`/`Abandoned` (`:210-228`), then reports one row per conventional port and a JSON
summary `{"free", "allocated", "occupied"}` (`:230-269`). It needs no ADB device and no emulator
executable.

`allocate_emulator_port` (`session.rs:272-332`) is the CLI's no-stealing layer on top of the
primitive: it unions emulator serials visible to ADB (`:277-282`) with ports recorded by live
sessions (`:283-297`), rejects an explicitly requested port in that set (`:298-311`), scans
5554–5682 skipping occupied values (`:312-319`), and rechecks the fallback reservation (`:320-331`).
The port decision and the session record that makes it durable are one cross-process critical
section: `PortWindowLock` (`session.rs:615-666`) is acquired at `:416`, held through
`Session::create`/`acquire_device` (`:420-434`), and released after `reservation.release()` at
`:435-436`. `EnsureLock` (`:561-613`) separately serializes identical `session ensure` requests by
a hash of owner/project/target; both locks use `create_new`, PID files and `ensure_lock_is_stale`
(`:668-684`: dead PID and >5 s, or unreadable PID and >300 s), with bounded waits (180 s ensure,
60 s port) and `Drop`-based cleanup (`:609-613`, `:662-666`).

## 6. Emulator lifecycle: start, boot wait, status, stop

`EmulatorManager` (`manager.rs:163-187`) holds toolchain, ADB client, trace flag and the two
timeouts. Its launch path `start` (`manager.rs:193-347`):

1. Require the emulator executable (`:206`) and find the named AVD in the inventory (`:207-221`),
   failing with `EmulatorNotFound` plus the available AVDs in context (`:214-220`).
2. Create the log directory, allocate the port and derive log/stderr paths
   `<log_dir>/emulator-<port>.log` and `.stderr.log` (`:222-227`).
3. Build argv (`:228-263`): `-avd <name> -port <port> -no-audio -no-boot-anim`; `-no-snapshot-save`
   unless manual snapshots were requested (`:236-238`); `-no-window` for headless (`:239-241`);
   `-no-snapshot-load` for cold boot (`:242-244`); `-memory` only when ≥512 MiB (`:245-253`);
   `-cores` only when 1–64 (`:254-262`); then caller `extra_args` verbatim (`:263`).
4. Release the TCP reservation just before `spawn_detached` (`:264-271`) via `DetachedSpec`
   with stdout/stderr paths, hidden window and trace (`:265-270`).
5. Boot loop (`:272-346`): check process liveness first and fail with log/stderr tails if the
   process exited (`:276-294`); poll `adb devices_raw` and `is_boot_complete` (`:295-315`); on
   success `adb.inspect` and return `StartedEmulator` (`:300-313`); on timeout `kill_tree`, attach
   AVD state and log tails, then fail with `EmulatorBootTimeout` (`:320-344`); sleep 500 ms between
   polls (`:345`). `StartedEmulator` fields are at `:17-27` (`pid`, `serial`, `console_port`,
   `avd`, `headless`, `args`, `log_path`, `device`).

CLI `session start` (`session.rs:334-478`) rejects `--headless`+`--windowed` (`:335-339`),
supports a pure dry-run response (`:342-365`), optionally attaches to a warm AVD found by
`find_running_avd` (`:371-410`, helper `:1859-1888`), else takes the port lock, records the session,
acquires the device lock, releases the reservation/lock, starts the emulator, saves PID/args, marks
ready and optionally prepares the device (`:416-462`). The `emulator` object in the result is the
serialized `StartedEmulator` with a compact device (`:463-477`). `emulator start` is an alias for
this handler (`session.rs:1904-1906`), so `emulator start --avd ...` and `session start --avd ...`
share all semantics.

Status: `console_port_from_serial` (`manager.rs:98-106`) accepts only `emulator-<even u16 ≥1024>`;
`status_metadata` (`:136-146`) derives console/ADB/gRPC ports, owner/session id and capacity warning.
`status`/`status_with_context` (`:417-473`) combine PID liveness, ADB inspection, console
`avd name` (`:439-455`) and the derived metadata into `EmulatorStatus` (`:29-60`). CLI `emulator
status` (`session.rs:1907-1985`) resolves the serial from the session or context, refuses non-emulator
serials (`:1913-1920`), measures host capacity through the same read-only primitive as
`doctor --capacity` (`:1922-1942`), and emits ports, owner/session and optional capacity warning
(`:1951-1985`). `EmulatorStatus` fields added later are all `Option` with
`skip_serializing_if`, so older consumers keep parsing (`:32-59`, test `:804-826`).

Stop: `stop` (`manager.rs:349-415`) first tries `adb emu kill` with a 15 s bound (`:355-359`); on
failure it either uses `kill_verified_emulator` when a PID is known or fails with `CommandFailed`
(`:360-379`). It polls process disappearance and ADB disconnection until `stop_timeout`
(`:380-393`), makes one final verified kill attempt (`:394-401`), records notes when either check
did not converge (`:402-407`) and returns `StopResult` (`:148-156`, `:408-414`).
`kill_verified_emulator` (`:697-721`) refuses to kill when the PID is absent, its image name cannot
be read, or the image does not match the configured emulator executable (`:701-718`); only then does
it call `kill_tree` (`:719`). CLI `stop_emulator` (`:1509-1528`) marks the session `stopping`, calls
the manager and treats the stop as failed only when **both** process and ADB checks fail (`:1514`).
`emulator stop` delegates to the session stop handler with `keep_prepared: false` and the
`--attached`/`--owner`/`--force` flags (`session.rs:1987-1998`). Attached emulators require explicit
`--attached` / `--stop-attached` (`:1406-1413`, `:1484-1492`), so an externally started emulator is
not stopped by accident.

## 7. Snapshots

The manager wraps the console commands `avd snapshot list/save/load/delete` through `adb.emu`
(`manager.rs:475-625`): list with a 20 s bound (`:475-490`); save validates the name, uses a 120 s
bound, requires `OK` in combined output, then polls the list 60×500 ms so a slow disk does not
produce a false failure (`:492-536`); load requires `confirmed`, verifies the snapshot exists, uses
a 180 s bound and waits for the device/boot after the ADB reset (`:538-596`); delete uses a 60 s
bound and treats `KO` as `SnapshotNotFound` (`:598-625`). `validate_snapshot_name`
(`manager.rs:632-643`) allows only ASCII alnum plus `-`, `_`, `.`. `parse_snapshot_list`
(`:645-680`) filters protocol words (`OK`, `KO`, "List of snapshots", "no snapshot", "error"),
handles both `snapshot:<name>` lines and the tabular `ID TAG VM SIZE DATE VM CLOCK` form
(`:658-669`), and whitelists names before emitting `SnapshotInfo` (`:670-677`).

CLI `snapshot` (`session.rs:2002-2104`) requires a session and a resolved device (`:2003-2006`).
`list` returns `{"snapshots": [...]}` (`:2008-2022`). `save`, `load` and `delete` all apply the
`Risk::Data` gate (`:2031`, `:2059`, `:2092`); `load` additionally requires global `--yes` at the
CLI (`:2052-2058`) and again inside the manager (`manager.rs:545-552`), records both successful and
failed attempts in the session (`session.rs:2063`, `:2073-2079`), and its dry-run response explicitly
reports `destructive` and `requires_confirmation` (`:2043-2050`). All four commands record a
`SnapshotRecord` via `Session::record_snapshot` (`core/session.rs:290-306`, shape at `:47-55`).
Command enum and argument shapes are at `cli.rs:925-931`.

## 8. Device preparation and restore state

`DevicePrepareOptions` (`prepare.rs:7-34`) defaults to animations disabled, stay-awake and wake
enabled, with locale/timezone/font/dark/orientation/density unset. `PrepareChange`, `PrepareResult`
and `RestoreResult` are declared at `:36-62`. `DevicePreparer::prepare` (`:74-183`) applies wake
(`:84-89`), three animation scales (`:90-106`), stay-awake (`:107-124`), locale (`:125-133`), font
scale (`:134-144`), timezone (`:145-150`), dark mode (`:151-158`), orientation (`:159-169`) and
density (`:170-175`), collecting per-item warnings instead of aborting; `prepared` is true iff at
least one change was applied (`:176-182`).

The critical safety mechanism is in `set_setting` (`prepare.rs:245-292`): read the current value
(`:254`), normalize `null`/empty to "no previous value" (`:255-259`), no-op when already at the
target (`:260-268`), refuse to change a value that could not be read (`:269-275`), **record the
previous value in the session before writing** (`:276`), write (`:277`) and read back to verify
(`:278-284`). The same "record before mutate" order is used by `set_timezone` (`:294-359`),
`set_night_mode` (`:364-432`), `set_orientation` (`:445-487`, two settings) and `set_density`
(`:489-550`, range 72–1000). `set_dark_mode` is a thin alias over night mode (`:434-443`);
`normalize_night_mode` (`:702-715`) accepts `yes/on/true/1`, `no/off/false/0` and `auto`.

`restore` (`prepare.rs:185-243`) iterates a snapshot of `session.device_settings` (`:191`),
dispatches by key prefix (`:195-220`), removes each key from the session only after a successful
restore (`:221-230`) and saves the session at the end (`:232-237`). Handler inventory:
`global:`/`system:`/`secure:` → `settings put` or `settings delete` (`:552-588`);
`prop:` → `setprop` (`:590-601`); `wm:density` → restore `Override density:` or `wm density reset`
(`:603-631`); `wm:size` → `Override size:` or `wm size reset` (`:633-661`);
`cmd:uimode_night` → `cmd uimode night` (`:663-679`); `svc:stayon` → `svc power stayon`
(`:681-699`). Unknown keys fail closed with `UnsupportedOperation` (`:215-220`). Failed keys stay
in the session for a later retry, and failures are returned in `RestoreResult.failed` rather than
silently dropped.

Restore state lives in the session record, not in a parallel database:
`<state>/sessions/<id>/session.json` (atomic write at `core/session.rs:151-161`; directory from
`core/paths.rs:68-70`). Relevant fields are `device_settings: BTreeMap<String, Option<String>>`
(`core/session.rs:88-89`) and `snapshots: Vec<SnapshotRecord>` (`:94-95`). `record_device_setting`
uses `entry().or_insert(...)` (`:280-288`), so the **first** observed value wins and cannot be
overwritten by a later prepare call. `record_snapshot` appends an action/name/time/success/message
record (`:290-306`). `BTreeMap` ordering gives deterministic restore order; the scenario tests
mirror this order (`devices.rs:1598-1625`).

CLI wiring: `devices prepare` and `devices restore` (`devices.rs:506-570`) both support dry-run and
apply the `Risk::Data` gate (`:521`, `:556`). Flag translation is in `common.rs:148-173`, with the
flag struct at `cli.rs:852-872`. Session lifecycle calls `prepare_session`
(`session.rs:1816-1857`) after start/attach/restart (`:401`, `:462`, `:1779`); `restore_prepared`
(`:1530-1551`) is invoked by `release` (`:1415-1419`) and `stop` (`:1494-1498`) unless
`--keep-prepared` is set, and by `gc --stop` paths through the manager. Release restores **before**
stopping/releasing (`:1418-1423`); `stop` does the same (`:1497-1501`). Thus only settings
AndroidForge recorded are restored, and restore is the default on release/stop.

## 9. Host capacity estimates and warnings

The emulator crate's warning primitive is intentionally tiny. `CapacitySnapshot`
(`manager.rs:62-74`) holds optional measured RAM/commit bytes and `is_unknown()`; `capacity_warning`
(`:108-134`) returns a warning only when **both** configured `avd_ram_mb` and a capacity snapshot
are known, estimates need as `ram_mb * 1024 * 1024` with saturating multiplication (`:116`), checks
commit first (`:117-124`) then physical RAM (`:125-132`), and returns `None` for any unknown input
(`:114-115`). It never fabricates a measurement.

`doctor --capacity` (`doctor.rs:393-445`) is read-only: it loads config without requiring a
device, measures the host (`:414`), lists AVDs and tolerates inventory errors as an explicit field
(`:416-425`), computes per-AVD estimates (`:421`), and emits
`{"schema_version":1,"status":"ok"|"partial","read_only":true,"host","avds","estimates","avd_inventory_error","notes"}`
(`:430-439`). `status` is `partial` when RAM or commit is unavailable (`:432`).

Primitives (`doctor.rs:1977-2254`): `CapacityReading` with `value_bytes`, `source` and optional
`unavailable_reason` (`:1981-2009`); `HostCapacity` with physical total/available, commit
limit/available, disk free/path and notes (`:2011-2026`); `HostCapacity::snapshot()` converts only
measured values into the emulator snapshot (`:2029-2038`). On Windows, memory comes from
`GlobalMemoryStatusEx` (`:2057-2095`, `:2109-2126`), where `ullTotalPageFile`/`ullAvailPageFile`
are the commit limit/available; on other OSes all memory readings are explicitly unknown with a
reason (`:2127-2136`). Disk free uses the existing `fs2` helper and is unknown when it fails
(`:2138-2145`). `AvdCapacityEstimate` (`:2040-2055`) reports configured RAM, estimated commit as a
**lower bound**, optional headroom via `checked_sub` (`:2162-2168`), `estimated_disk_bytes: None`
because image/user-data size is not measured (`:2048-2050`, `:2180`), and a warning from
`androidforge_emulator::capacity_warning` (`:2188`). Formatting/summary helpers are at `:2200-2254`.
`emulator status` reuses `HostCapacity::snapshot()` (`session.rs:1925-1943`), so warnings are
suppressed rather than invented when readings are unavailable.

## 10. Public contracts

**CLI commands and flags.** Top-level `avd`, `ports`, `emulator`, `snapshot` are declared at
`cli.rs:214-233`. Subcommands: `AvdCommand::{List, Images, Create(AvdCreateArgs), Clone}`
(`:874-887`, clone is always an unsupported error), `PortsCommand::List` (`:901-906`),
`EmulatorCommand::{Start(SessionStartArgs), Status, Stop(EmulatorStopArgs)}` (`:908-913`),
`SnapshotCommand::{List, Save{name}, Load{name}, Delete{name}}` (`:925-931`). Global flags
`--trace`, `--dry-run`, `--yes` are at `:55-65`; `--yes` is required for AVD creation and snapshot
load, and `Risk::Data` gates snapshot save/delete and device prepare/restore (physical devices
additionally require the explicit mutation flag enforced in `context.rs`). Session start flags
(`--avd`, `--port`, `--headless`, `--windowed`, `--memory`, `--cores`, `--cold-boot`,
`--snapshot-save`, `--reuse`, `--prepare`, `--no-wake`, `--timeout`, `--owner`) are at
`cli.rs:626-655`; stop/release flags (`--attached`, `--stop-attached`, `--keep-prepared`,
`--owner`, `--force`) at `:669-699`, `:915-923`. `doctor --capacity` is a top-level flag
(`cli.rs:161-169`, dispatch `mod.rs:43-53`).

**Output fields.** `avd list` → `{"avds":[AvdInfo...]}` (`session.rs:100-125`); `avd images` →
`{"images":[SystemImageInfo...],"count"}` (`:149-153`); `avd create` → `CreateAvdResult`
(`avd.rs:260-277`); `ports list` → `{"ports":[PortEntry...],"count","summary"}` (`:261-269`,
entry shape `port.rs:161-179`); emulator status → `EmulatorStatus` (`manager.rs:29-60`);
snapshot list/save/load/delete → `{"snapshots":[...]}` or `SnapshotInfo { name }`
(`session.rs:2008-2102`, `manager.rs:158-161`); prepare/restore → `PrepareResult` /
`RestoreResult` (`prepare.rs:48-62`). All commands flow through `CommandSuccess` with command name,
JSON `result`, human text and optional artifacts/device/session fields.

**Port ranges and naming.** Auto console 5554–5682 even; explicit even 1024–65532; ADB `+1`;
gRPC `+3000` when representable; serial `emulator-<console>`. AVD names: ≤64, ASCII alnum/`.`/`_`/`-`,
no `..`, no leading `-`/`.`. Image ids: semicolon-separated SDK package ids, segments ≤120.
Snapshot names: ASCII alnum/`.`/`_`/`-`. Restore keys: `global:`, `system:`, `secure:`, `prop:`,
`wm:density`, `wm:size`, `cmd:uimode_night`, `svc:stayon` in `session.json`.

## 11. Invariants and safety rules

1. **Explicit opt-in for destructive host/device actions.** AVD creation needs `--yes` at both CLI
   and core (`session.rs:187-193`, `avd.rs:436-442`); snapshot load needs `--yes` at both layers
   (`session.rs:2052-2058`, `manager.rs:545-552`); save/delete/prepare/restore are gated by
   `Risk::Data` (`session.rs:2031`, `:2092`, `devices.rs:521`, `:556`). Dry-run never executes a
   process (`avd.rs:424-435`, `session.rs:342-365`, `:2024-2030`, `:2043-2050`, `:511-519`,
   `:546-553`).
2. **No fabricated capacity.** Unknown readings stay `None`/`null` with a reason
   (`doctor.rs:1981-2009`, `:2127-2145`); warnings require known inputs (`manager.rs:108-134`);
   disk estimates are never invented (`doctor.rs:2048-2050`).
3. **No port stealing and no AVD overwriting.** Occupied ports from ADB or live sessions are
   excluded (`session.rs:277-311`); the port decision is serialized by `PortWindowLock`
   (`:416-436`); `create_avd` refuses an existing `<name>.ini` and never passes `--force`
   (`avd.rs:448-459`, `:392-399`). Attaching/stopping a foreign emulator requires explicit owner
   and `--attached`/`--stop-attached` (`session.rs:1406-1413`, `:1484-1492`, `:1380-1397`);
   process kill is image-verified (`manager.rs:697-721`).
4. **Restore on release.** Previous values are recorded before mutation (`prepare.rs:276`, `:316`,
   `:390`, `:517`), first value wins (`core/session.rs:280-288`), and `session release`/`session
   stop` restore unless `--keep-prepared` (`session.rs:1415-1423`, `:1494-1501`). Failed restores
   remain recorded for retry (`prepare.rs:221-230`).
5. **Fail closed where identity is uncertain.** Missing emulator executable or AVD, unreadable
   current setting, unknown process image or unknown restore key all produce errors rather than
   guesses (`manager.rs:206-221`, `:697-718`, `prepare.rs:269-275`, `:215-220`).

## 12. Tests covering this area

| Test anchor (`file:line`) | Coverage |
| --- | --- |
| `avd.rs:489-495` | `.ini` parsing. |
| `avd.rs:497-514` | System-image triple parsing; unsafe/unknown parts rejected. |
| `avd.rs:516-539` | SDK-layout image listing without `sdkmanager`; ordering. |
| `avd.rs:541-550` | Missing SDK root is an error, missing `system-images` is empty. |
| `avd.rs:552-593` | AVD name/image/device validation including traversal and length. |
| `avd.rs:595-620` | Exact create argv and rejection of invalid requests. |
| `avd.rs:622-660` | Dry run executes nothing; explicit opt-in required. |
| `avd.rs:662-682` | Invalid request rejected before dry run. |
| `port.rs:240-247` | Odd/out-of-range ports rejected; even ports accepted. |
| `port.rs:249-255` | Serial/ADB port derivation from a reservation. |
| `port.rs:257-297` | Free/allocated/occupied mapping, owner fields, gRPC overflow honesty. |
| `port.rs:299-309` | Stable serialized `PortState` names. |
| `manager.rs:727-750` | Snapshot list filters protocol words and parses the emulator table. |
| `manager.rs:752-756` | Snapshot name restriction. |
| `manager.rs:758-777` | Status port/owner derivation from serial and context. |
| `manager.rs:779-788` | Non-emulator, odd and out-of-range serials rejected. |
| `manager.rs:790-802` | Capacity warning is conservative when readings are unknown. |
| `manager.rs:804-826` | Backward-compatible `EmulatorStatus` serialization. |
| `manager.rs:828-841` | Unverified PID is never killed. |
| `prepare.rs:721-728` | Night-mode aliases and canonicalization. |
| `prepare.rs:730-740` | Density restore prefers `Override density`. |
| `doctor.rs:2256-2386` | Capacity reading formatting, RAM-only estimates, unknown-value suppression, explicit sources. |
| `session.rs:2121-2159` | Session ownership checks for release/stop and CLI `--owner` parsing. |
| `devices.rs:1598-1625` | Restore key order mirrors `Session::device_settings` and scenario snapshots. |

There is no in-repo test that launches a real emulator or `avdmanager` in these files; the crate is
designed so validation, argv, parsing, port mapping and capacity logic are unit-testable offline.

## 13. BUGS / RISKS

**Confirmed bugs:** none found in the reviewed source. The findings below are risks and design
limits, each with severity and evidence; they are not claims of observed failures.

| Severity | Risk / evidence |
| --- | --- |
| Medium | **Reservation-to-spawn gap.** `manager.rs:264-271` releases the TCP reservation before `spawn_detached`. A caller that bypasses the CLI's `PortWindowLock` (`session.rs:416-436`) can lose the port between those lines. Evidence: the start error path itself suggests "if the console port was claimed between checks" (`manager.rs:291-293`). |
| Medium | **Create success is process-exit based, not AVD-verified.** `avd.rs:468-482` sets `success = output.success` (exit 0) and the CLI prints "Created AVD ..." on that basis (`session.rs:194-202`); no post-create inventory check confirms the AVD directory exists. |
| Low | **gRPC collision is best-effort.** `port.rs:101-107` ignores a failed gRPC bind, so `allocate_port` can succeed on a port whose `+3000` is occupied; `ports` will then show `grpc_occupied=true` (`port.rs:188-225`). Documented intent at `:102-103`, but startup can still fail on some emulator builds. |
| Low | **Windows PATH lookup for `avdmanager`.** `avd.rs:385-389` falls back to `which("avdmanager")` while the SDK candidate uses `avdmanager.bat` (`:368-372`); whether a bare name resolves depends on the `which` crate's PATHEXT handling. SDK-layout discovery normally masks this. |
| Low | **Serial parsing asymmetry.** CLI `parse_emulator_port` (`session.rs:1890-1892`) accepts any `u16` after `emulator-`, while the crate's `console_port_from_serial` (`manager.rs:98-106`) requires even and ≥1024. Occupancy logic could treat an odd serial as a port if one ever appeared. |
| Low | **Snapshot save/load console uncertainty.** Save declares success only if the name appears within 60×500 ms (`manager.rs:520-536`); load trusts `OK` then waits for ADB (`:578-595`). Snapshot support varies by emulator build, so these remain best-effort and time-bounded rather than guaranteed. |
| Low | **Property/Wi-Fi-style restores are best-effort.** `restore_prop` sets an empty value rather than deleting a property (`prepare.rs:590-601`), `setprop` may be refused on read-only builds (`:317-351`), and night-mode restore defaults to `auto` (`:663-679`). Such keys remain in `RestoreResult.failed` for retry. |
| Low | **`wm:size` handler exists without a matching prepare writer.** Restore support is at `prepare.rs:633-661`, but `DevicePrepareOptions` has no size field (`:7-18`), so the key can only originate from scenario code; untrusted key injection would fail closed at `:215-220`. |
| Info | **Owner map overwrites on duplicate session ports.** `session.rs:218-227` inserts by port into a `BTreeMap`; if two live sessions ever recorded the same port, the last wins in `ports list`. `PortWindowLock` is intended to make that unreachable. |

## 14. Cross-references and safe extension

Companion architecture notes in this directory (final filenames belong to the other workstreams;
the root `../ARCHITECTURE.md` remains the stable overview): `01-overview.md` for workspace and
output model, `02-cli-and-output.md` for clap parsing/`CommandSuccess`/exit codes,
`03-core-sessions-and-paths.md` for session records, locks and ownership,
`04-process-and-risk.md` for `Runner`/`DetachedSpec`, timeouts and physical-device gates,
`06-diagnostics-and-runs.md` for evidence artifacts, and `07-agent-and-matrix.md` for
`session ensure` reuse and parallel port contention.

To extend safely:

- **New AVD/image metadata:** add optional, `skip_serializing_if` fields to `AvdInfo`
  (`avd.rs:10-25`) and populate them in `read_avd_configs` (`:82-129`) with no new external command;
  keep `-list-avds` authoritative for names (`:27-80`).
- **New AVD create option:** extend `CreateAvdRequest` and `create_avd_args` (`avd.rs:231-249`,
  `:349-363`) with an explicit value, add a validator in the same file, and extend `AvdCreateArgs`
  (`cli.rs:889-899`). Never add a default that silently chooses an image or device, and preserve
  the argv-vector/no-shell invariant (`:392-399`).
- **New port policy:** change constants/mapping in `port.rs:7-14`, `:83-112`, `:197-225` and keep
  `probe_port`/`port_entry` pure; mirror any range change in `allocate_emulator_port`
  (`session.rs:272-332`) and the `ports` docs. Never remove the live-session occupancy union
  (`:283-297`) or the critical section (`:416-436`).
- **New emulator launch flag:** add it to `start`'s argv construction (`manager.rs:228-263`) and to
  `SessionStartArgs` (`cli.rs:626-655`) only if the CLI needs it; keep headless defaults
  (`-no-audio -no-boot-anim -no-snapshot-save -no-window`) and validated `-memory`/`-cores` bounds.
- **New prepared setting:** add a `set_*` method that records before mutating and verifies after
  (`prepare.rs:245-292` is the template), add a matching restore handler and key prefix
  (`:185-243`), and update `PrepareArgs`/`prepare_options` if exposed on the CLI. Keep first-value
  wins semantics in `core/session.rs:280-288`.
- **New capacity metric:** model it as `CapacityReading` with an explicit source/reason
  (`doctor.rs:1981-2009`), leave it `None` when unmeasured, and only then add it to
  `HostCapacity::snapshot()` (`:2029-2038`) if `capacity_warning` (`manager.rs:108-134`) can consume
  it without inventing numbers.
- **Tests:** every new pure helper should get a unit test in the same module's `#[cfg(test)]` block;
  keep device/process-touching behavior behind primitives so tests remain offline. Update this file
  in the same change as the code — otherwise the "code is truth" rule means this document becomes
  stale immediately.
