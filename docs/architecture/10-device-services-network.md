# 10 — Device services, local mocks and network state

## Scope and warning

This document covers the device "service" commands (notifications, JobScheduler, alarms,
runtime permissions, AppOps, Doze, standby buckets, battery, time), all network state
commands (status, airplane/Wi-Fi/data, proxy, named profiles, `adb reverse`, restore) and
the bounded local mock HTTP(S) server with its named scenarios. It also covers the
scenario-control bridge and host-only device tags/ports that are not part of
`05-emulator-avd.md`.

**Warning: code is truth; docs can be stale.** Every claim below is anchored to
`file:line` in the workspace as read on 2026-11-29. If an anchor and a prose statement
disagree, the code wins and this document must be updated. No command was executed, no
device touched and no build/test run while writing this document.

## File inventory

| Relative path | Lines | Role |
| --- | ---: | --- |
| `crates/androidforge-cli/src/commands/system.rs` | 1434 | Primary handlers for every service/network/time command; risk gates, profile catalog, reverse mapping, proxy/state recording and restore. |
| `crates/androidforge-cli/src/commands/mock.rs` | 1859 | Local bounded HTTP/1.1 server, TLS, fixtures, named scenarios, NDJSON request log, redaction, run integration. |
| `crates/androidforge-cli/src/cli.rs` | 3041 | Top-level command tree (`:266-315`) and all service/network flag types (`:2236-2540`); global `--dry-run`, `--yes`, physical flags (`:59-105`). |
| `crates/androidforge-cli/src/commands/mod.rs` | 640 | Dispatch from `Command::*` to `system::*` (`:137-176`); nested command names used in telemetry/catalog (`:512-640`). |
| `crates/androidforge-cli/src/context.rs` | 725 | `CliContext`, target/session resolution, `Risk`, physical consent flags and `ensure_risk_allowed` (`:20-113,239-274,410-437,473-507`). |
| `crates/androidforge-cli/src/commands/common.rs` | 256 | `success()` envelope builder (`:17-23`) and retry helper. |
| `crates/androidforge-cli/src/commands/devices.rs` | 1989 | Scenario model (`DeviceScenario`, `NetworkScenario`, consent, dry-run plans) at `:613-806,906-1127`; host-only device tag store at `:1130-1500`; CLI tag handlers at `:195-303`. |
| `crates/androidforge-cli/src/commands/scenario.rs` | 763 | `scenario run` consent assembly (`--yes` plus coarse device mutation) at `:146-183`; cross-references the scenario model above. |
| `crates/androidforge-cli/src/commands/diagnostics.rs` | 3068 | `diagnostics inspect` raw dumpsys alias/exposure for the same services (`:2650-2702`). |
| `crates/androidforge-cli/src/commands/catalog.rs` | 826 | Safety classification of every command in this area (`:200-328`), examples (`:426-430`) and MCP tool names. |
| `crates/androidforge-cli/src/commands/mcp.rs` | 4804 | MCP tool definitions for mock/proxy/profile/reverse (`:820-860,1220-1258`) and argv construction with bounded-mock guard (`:2587-2649`). |
| `crates/androidforge-cli/src/main.rs` | 389 | Global argv preprocessing, including `--yes`/`--dry-run` (`:340-351`). |
| `crates/androidforge-diagnostics/src/notifications.rs` | 758 | `Notifications`, selector matching, wait/assert, tap, clear and regex parsers. |
| `crates/androidforge-diagnostics/src/jobs.rs` | 421 | `Jobs`, `cmd jobscheduler run/cancel`, `JobSelector` and `parse_jobs`. |
| `crates/androidforge-diagnostics/src/alarms.rs` | 228 | `Alarms` list/wait, `parse_alarms` with bounded output (100 records). |
| `crates/androidforge-diagnostics/src/device_state.rs` | 822 | `DeviceStateManager`: Doze, standby, battery, proxy, network, time; parsers and verification. |
| `crates/androidforge-app/src/permissions.rs` | 427 | `Permissions` check/grant/revoke with `pm`, `dumpsys package` and AppOps fallbacks. |
| `crates/androidforge-app/src/appops.rs` | 231 | `AppOps` get/set/reset, mode allow-list and read-back verification. |
| `crates/androidforge-adb/src/client.rs` | 1423 | Thin `adb reverse --list/add/--remove/--remove-all` wrappers (`:555-606`). |
| `crates/androidforge-core/src/session.rs` | 2035 | `device_settings` snapshot store (`:89,140`), atomic save/touch (`:151-161,193-277`) and `record_device_setting` (`:280-288`). |
| `crates/androidforge-core/src/redact.rs` | 547 | Default secret patterns (`:6-13,86-136`), `redact` (`:214-260`) and bounded `scan_secrets` (`:287-342`) used by mock logs and run artifacts. |
| `crates/androidforge-core/src/run.rs` | 1352 | Run-scoped artifact writes pass text through the redactor (`:723`). |
| `crates/androidforge-emulator/src/prepare.rs` | 741 | `DevicePreparer::restore` handles only known keys and warns on unknown ones like `network:*`/`time:*` (`:185-243`). |
| `schema/network-mock.schema.json` | 30 | Result schema for `network mock serve`; `stopped_by` enum includes `offline`. |
| `schema/network-mock-scenario.schema.json` | 45 | Catalog/scenario config schema; scenario names and route shape. |
| `crates/androidforge-cli/tests/cli.rs` | 6240 | E2 host-only mock scenario tests (`:4341-4688`). |
| `crates/androidforge-cli/tests/safety.rs` | 1980 | Physical consent and dry-run tests for scenario/reverse paths (`:67-128,982-1018`). |
| `crates/androidforge-cli/tests/schema_validation.rs` | 1137 | Schema validation for scenario catalog/offline serve result (`:759-844`). |

## Architecture

### Dispatch, target resolution and result envelope

All ten top-level commands are declared once in `cli.rs:266-315`; `commands/mod.rs:137-176`
creates a `CliContext` and delegates to the corresponding `system::*` function. Every
handler that needs a device calls `system::target` (`system.rs:24-28`), which loads the
selected session (touching its heartbeat) and resolves exactly one device. Read-only
catalog paths deliberately bypass this: `network profile list` (`system.rs:630-638`) and
`network mock scenarios` (`system.rs:639-668`) work with no session/device.

Results are built with `commands/common.rs:17-23` → `CommandSuccess::new`, carrying a
stable dotted command name, a JSON `result`, human text, optional session/device ids and
optional artifacts. Dotted names come from the handler (for example `notifications.list`
at `system.rs:87`, `jobs.wait` at `system.rs:298`, `network.reverse.add` at `system.rs:825`)
while `mod.rs:512-640` supplies the nested CLI name for catalog/report purposes. State
changes return the *post-change* device state where the underlying engine supplies one
(`system.rs:533-542,618-627,734-746`).

### Risk gates, `--dry-run` and `--yes`

`Risk` has five independent capabilities (`context.rs:54-62`). `ScopedPhysicalFlags` maps
global flags one-for-one (`context.rs:20-52,64-75`); the master
`--allow-physical-mutation` is a superset (`context.rs:111-113,410-414`). Emulators are
always allowed; physical devices require the narrow flag or the master flag, and failures
are `E_PHYSICAL_DEVICE_MUTATION_BLOCKED` with the exact flag named in a suggestion
(`context.rs:473-507`). `Risk::for_operation` is only a legacy adapter for unmapped
callers (`context.rs:76-108,429-437`); the system handlers pass an explicit `Risk`, so the
legacy map is not authoritative here.

The risk assignment is: notification tap → `Risk::Input` (`system.rs:124`), clear →
`Risk::Data` (`system.rs:149`); job run/cancel → `Risk::AppControl`
(`system.rs:239,262`); permissions and AppOps writes, Doze, standby, battery, time →
`Risk::Data` (`system.rs:401,416,463,486,516,529,571,601,614,1306,1348`); all network
writes, profiles, proxy, reverse and restore → `Risk::Network`
(`system.rs:661,699,715,729,816,846,872,941,1003,1174`). `devices.rs:726-732` applies the
same split to scenarios.

`--dry-run` is checked *before* the risk gate in every system path (for example
`system.rs:115-123,139-148,230-238,392-400,507-515,690-698,799-815,995-1002,1165-1173`).
The shared helper `dry_run` (`system.rs:30-54`) emits
`{"dry_run":true,"operation":...,"serial":...}` and never dispatches a shell command.
`--yes` is enforced only where the underlying primitive requires it: `doze force`
(`system.rs:506-518` → `device_state.rs:111-119`), `network airplane`
(`system.rs:701` → `device_state.rs:427-439`), `time set` (`system.rs:1268-1276` →
`device_state.rs:597-611`). Named network profiles hardcode `confirmed=true`
(`system.rs:1087-1107`) because the caller already passed the `Risk::Network` gate and
recorded state.

### Notifications, jobs and alarms: selectors and parsing

Notification parsing is best-effort regex over `dumpsys notification --noredact`, with a
fallback to plain `dumpsys notification` and a 30 s / 16 MiB bound
(`notifications.rs:148-190`). `parse_notifications` splits on `NotificationRecord{`
blocks, extracts package/id/tag/channel/importance/title/text and caps each
`raw_excerpt` at 4000 characters (`notifications.rs:512-624`); channel catalog parsing is
a separate pass (`notifications.rs:626-668`). `NotificationSelector::matches` is exact on
package/tag/channel/id and substring on title/text (`notifications.rs:42-108`), with
`has_conditions()` refusing an empty selector for wait and clear
(`notifications.rs:227-231,398-407`). `list`, `wait`/`assert`, `channels`, `tap` and
`clear` are wired at `system.rs:56-194`. `tap` first waits up to one second, expands the
shade with `cmd statusbar expand-notifications`, taps by exact text then `text_contains`
through the audited UI manager, and collapses the shade (`notifications.rs:301-391`).
`clear` refuses to clear everything, tries two `cmd notification cancel` shapes and
verifies absence after 300 ms (`notifications.rs:393-509`).

Jobs use `dumpsys jobscheduler` (30 s / 16 MiB) and a block parser that handles both
classic and Android 16 headers, `Ready/Running/Pending`, constraints and `pkg=` fallback
(`jobs.rs:79-102,247-346`). `JobSelector` matches package, job id and one of
`running|ready|pending` (`jobs.rs:37-45,182-245`). `cmd jobscheduler run -f` classifies
rejection text and sets `confirmed` only when the output says "running job" or "job
scheduled"; cancel is explicitly best-effort (`jobs.rs:104-180`).

Alarms use `dumpsys alarm`, parse `Alarm{...}` lines into epoch/ISO time, type and tag,
carry the previous type across lines and cap results at 100
(`alarms.rs:45-74,110-192`). `alarms wait` polls every 500 ms until any alarm appears or
the timeout expires (`alarms.rs:76-107`); `AlarmsCommand::Next` and `List` are aliases in
the handler (`system.rs:313-338`). All wait helpers take their timeout from the global
default (`context.rs:443-448`) and fail with `E_UI_ASSERTION_FAILED` including the
selector and attempt count.

Raw dumpsys evidence for the same services remains available through
`diagnostics inspect` (`diagnostics.rs:2650-2702`): it aliases the CLI service names to
dumpsys services (`diagnostics.rs:2656-2666`), writes a bounded artifact and returns an
80-line preview.

### Permissions, AppOps, Doze, standby, battery and time

`Permissions::check` normalizes short permission names to `android.permission.*`
(`permissions.rs:291-300`), tries `pm check-permission`, falls back to
`dumpsys package <pkg>` and finally maps a matching AppOps mode to granted/denied
(`permissions.rs:35-144,313-363`). grant/revoke re-read state after mutation and also try
the corresponding AppOps operation for five special permissions
(`permissions.rs:146-237,302-311`). `AppOps` allow-lists modes
`allow|deny|ignore|default|foreground`, verifies read-back after set and parses output
case-insensitively (`appops.rs:29-152,155-199`). CLI handlers resolve `--package` from
config when omitted (`system.rs:356-384,438-480`) and validate package names via
`context.rs:450-469`.

`DeviceStateManager` owns all power/network/time state engines. Doze status parses
`mState`, `mLightState`, `mCharging`, `mScreenOn` from `dumpsys deviceidle`
(`device_state.rs:97-109,690-727`); force requires `--yes`, turns the screen off and
unplugs power when needed, issues `cmd deviceidle force-idle` and only succeeds when the
read-back state is `IDLE` (`device_state.rs:111-181`). Unforce issues `cmd deviceidle
unforce`, resets the battery simulator and requires `ACTIVE` (`device_state.rs:183-227`).
Standby bucket values are restricted to the six Android names and are verified by
`am get-standby-bucket` with numeric normalization (`device_state.rs:229-303,761-783`).
Battery status parses `dumpsys battery` and `unplug`/`reset` re-read state
(`device_state.rs:305-349,729-759`).

Time reading combines `date`, `settings get global auto_time`/`auto_time_zone` and
`persist.sys.timezone` (`device_state.rs:550-595`). `time set` accepts exactly one of
`--epoch` or RFC3339/`%Y-%m-%d %H:%M:%S` `--iso` (`system.rs:1277-1293`), requires
`--yes`, issues `date @<epoch>` and accepts only a read-back within five seconds
(`device_state.rs:597-650`). Both `time set` and `network profile apply` record prior
values in `session.device_settings` before mutating (`system.rs:1307-1323,1118-1141`;
`session.rs:280-288`); the emulator preparer does not have handlers for these keys and
therefore leaves them for the explicit restore commands while warning about them during
generic restore (`prepare.rs:185-243`).

### Network: status, toggles, proxy, profiles, reverse and restore

`network()` merges `dumpsys connectivity` with three `settings get global` reads and
records an explicit note when `wifi_on` is unavailable (`device_state.rs:379-425`).
`--enable/--disable` are mutually exclusive and validated by `bool_switch`
(`system.rs:1239-1247`). Wi-Fi and mobile data use `svc wifi|data enable|disable` and
verify read-back (`device_state.rs:494-548`); airplane uses `cmd connectivity
airplane-mode`, falling back to `settings put` plus an `AIRPLANE_MODE` broadcast, and
verifies read-back (`device_state.rs:427-492`).

Proxy get/set/clear operates on `global http_proxy`, treating empty and `:0` as "no
proxy" and recording the previous raw value in the session before a set
(`device_state.rs:351-377`, `system.rs:912-956`). The static profile catalog is
`default`, `offline`, `wifi-only`, `data-only`, `no-proxy` (`system.rs:958-967`); listing
is device-free (`system.rs:1024-1035`). Applying a profile requires a session, snapshots
network state, then calls the same `DeviceStateManager` primitives
(`system.rs:969-1022,1080-1116`). `network restore` refuses when no `network:*` key is
recorded, restores each saved value, converts the sentinel proxy back to `None`, removes
the keys, and returns warnings with exit code 10 if any restoration failed
(`system.rs:1143-1237`).

Reverse mappings are thin wrappers over `adb reverse` (`adb/client.rs:555-606`). Parsing
of `reverse list` keeps rows with at least three whitespace fields
(`system.rs:757-792`). `add` requires `tcp:PORT` with a nonzero `u16`
(`system.rs:897-910`), defaults the local side to the remote port, gates `Risk::Network`,
and records `network:reverse:<remote>` in the session (`system.rs:793-834`). `remove`
and `clear` gate the same risk and delete the corresponding session keys
(`system.rs:835-893`). All four paths support `--dry-run` without touching ADB.

### Mock server lifecycle, loopback bounds and redaction

`network mock serve` resolves routes either from a JSON file/inline `--route` specs
(`mock.rs:829-853`) or from a named fixture scenario (`mock.rs:607-641`). Inline routes
are `METHOD PATH=STATUS[:BODY]` (`mock.rs:884-913`); validation requires a leading `/`,
HTTP status 100–599 and CR/LF-free header names/values (`mock.rs:856-882`). Route
matching is first-wins with `*` wildcard for method and path (`mock.rs:1314-1319`).

Safety defaults are compile-time constants: 64 KiB header cap, 1 MiB request-body cap,
256 KiB default scenario response cap, 64 requests, 30 s duration and bind
`127.0.0.1` (`mock.rs:28-42`). Raw serves refuse a non-loopback bind unless
`--allow-external-bind` is passed, because the server has no authentication
(`mock.rs:622-636`; CLI flag `cli.rs:2475-2477`). Named scenarios reject *any* non-loopback
bind, `redact=false`, zero-valued bounds, response bodies above 1 MiB or above the
fixture's own `max_response_bytes`, and reject `--reverse` outright
(`mock.rs:446-512,616-621`). The offline scenario creates no listener and reports a
deterministic zero-request outcome (`mock.rs:514-527,926-932`).

Lifecycle: argument/scenario validation → optional dry-run result
(`mock.rs:686-725`) → `execute_in_run!` (`mock.rs:727-826`) → create NDJSON log under
`<run>/mock/requests.ndjson` or `--log` (`mock.rs:735-746,1457-1463`) → optional
`adb reverse` (`mock.rs:747-759`) → `serve_inner` (`mock.rs:915-1063`) → reverse cleanup
with an explicit error context on failure (`mock.rs:762-773`) → artifact registration
or copy into the run (`mock.rs:775-789`). The accept loop stops on `max_requests`,
duration, Ctrl-C or the internal `Notify`; concurrency is capped at 64 tasks with a
15 s per-connection timeout (`mock.rs:955-1047`). Scenario logs always use the default
redactor even if host config disabled redaction (`mock.rs:968-974`).

Each connection parses one request, enforces `Content-Length <= 1 MiB`, emits a
`413` for oversize bodies, chooses a route or default status/body, applies delay, writes
`connection: close` and appends one NDJSON record
(`mock.rs:1076-1227,1280-1312,1346-1371`). Sensitive headers are replaced with
`[redacted]` using a fixed list including authorization, cookies and API-key headers
(`mock.rs:1321-1344`); query strings and body previews go through `Redactor`
(`mock.rs:1109-1112,1229-1236`). TLS is optional and requires both PEM paths; it uses
rustls with no client authentication and never logs the key
(`mock.rs:660-668,948-954,1373-1428`).

Four built-in scenarios are fixture JSON constants with generic paths and data
(`mock.rs:262-326`): `newer-release`, `offline`, `bad-digest` and `no-APK`. External
fixtures may override routes via `--fixture`-style options in the typed API and must
declare the requested scenario (`mock.rs:379-443`). Catalog entries expose canonical
name, description, mode and conventional `.androidforge/network-mock/*.json` path
(`mock.rs:343-377`). Schemas for catalog entries and serve results are
`schema/network-mock-scenario.schema.json:1-45` and `schema/network-mock.schema.json:1-30`;
unit tests validate both (`mock.rs:1814-1858`). MCP advertises the same tools and refuses
unbounded raw serves (`mcp.rs:832-860,2587-2649`).

### Scenario controls and host-only tags

`NetworkScenario` values (`offline|online|wifi-only|data-only`) with aliases map onto the
same profile names, so scenario code has no second network engine
(`devices.rs:613-659`). `DeviceScenario::parse` accepts `key=value` or `key:value` for
night mode, locale, font scale and network (`devices.rs:661-806`). Locale and font values
are validated before reaching `settings put` (`devices.rs:808-859`). Consent is explicit
rather than read from global flags: `ScenarioConsent { master, data, network }`
(`devices.rs:906-936`), `plan_scenario`/`scenario_dry_run` are pure and I/O-free
(`devices.rs:1007-1019`), `ensure_scenario_consent` gates physical devices
(`devices.rs:1021-1048`), and `apply_device_scenario` delegates network scenarios to
`system::apply_network_scenario` (`devices.rs:1050-1127`, `system.rs:1037-1078`).

Device tags are a filesystem-only manifest `device-tags.json` under the state directory,
never a device mutation (`devices.rs:1130-1145`). Tags and serials are strictly validated,
the store is size-bounded (1 MiB), version-checked and re-validated on load
(`devices.rs:1151-1285`); `tag:<name>` target expansion is deterministic
(`devices.rs:1294-1500`). Emulator console/ADB/gRPC port allocation is covered in
`05-emulator-avd.md`; this document only owns the `tcp:PORT` reverse mappings and mock
listener ports described above.

## Public contracts

| CLI | Key flags | Result shape / behavior |
| --- | --- | --- |
| `notifications list\|channels --package` | optional package | `notification`/channel arrays, `best_effort`, `notes`; raw dumpsys not serialized. |
| `notifications wait\|assert`, `jobs wait\|assert` | selector flags, `--not_exists`, `--timeout`, `--job_id`, `--state` | `present`, `matched`, `attempts`, `duration_ms`, optional matched record; timeout is `E_UI_ASSERTION_FAILED`. |
| `notifications tap\|clear`, `jobs run\|cancel` | selector or `PACKAGE JOB_ID` | risk-gated; tap returns the notification; clear returns cleared records; jobs return `accepted_by_command`, `confirmed`, bounded `output`. |
| `alarms next\|list\|wait` | `--package`, `--timeout` | `alarms[]`, `best_effort`, `notes`; wait succeeds on any parsed alarm. |
| `permissions check\|grant\|revoke`, `appops get\|set\|reset` | `--package`, permission/operation/mode | `PermissionState`/`AppOpState` with `granted`/`mode`, `determined`, `source`, `notes`, bounded `raw`. |
| `doze status\|force\|unforce`, `standby get\|set`, `battery status\|unplug\|reset` | bucket name | state structs with `raw` dumpsys; force requires `--yes`; standby buckets are allow-listed. |
| `network status\|airplane\|wifi\|data` | `--enable`/`--disable` (exclusive) | `airplane_mode`, `wifi_enabled`, `mobile_data_enabled`, `active_network`, `notes`. |
| `network proxy get\|set\|clear` | proxy string | `ProxyState { proxy, raw }`; previous raw value recorded for restore. |
| `network profile list\|apply`, `network restore` | profile name | catalog `{profiles:[{name,description}]}`; apply/restore return `NetworkState` and require a session. |
| `network reverse list\|add\|remove\|clear` | `tcp:PORT`, `--local` | `{mappings:[{transport,remote,local}]}` or the affected spec; `Risk::Network` gate. |
| `network mock scenarios` | none | `{scenarios:[ScenarioInfo...]}`; no session/device/host network change. |
| `network mock serve` | `--scenario`, `--port`, `--bind`, `--allow-external-bind`, `--routes`, `--route`, `--default-status`, `--default-body`, `--delay-ms`, `--tls-cert`, `--tls-key`, `--log`, `--max-requests`, `--duration`, `--reverse`, `--max-body-bytes` | `{bind,port,tls,requests,routes,stopped_by,log_path,reverse,scenario,scenario_mode}` plus an NDJSON artifact. `stopped_by ∈ {signal,duration,max_requests,offline}`. |
| `time get\|set\|restore` | `--epoch` xor `--iso` | `TimeState` with `device_time`, `epoch_seconds`, `auto_time`, `auto_time_zone`, `timezone`, `changed`, `notes`; set requires `--yes`. |

Network gating matrix: catalog reads are ungated; all reads (list/status/get) resolve a
device but do not require physical flags; all writes require the narrow risk flag on a
physical device; mock scenarios require loopback and forbid reverse; raw mock serve
requires loopback unless `--allow-external-bind`, and `--reverse` triggers the
`Risk::Network` gate before any device resolution (`system.rs:630-747`). Command safety
labels are in `catalog.rs:200-328`: `network mock serve` is `long-running`, mock scenarios
and all list/status/get paths are `read-only`, network/profile/reverse writes are
`device-mutation`, and selected destructive paths (permissions, AppOps, Doze force,
battery, time, notification clear, job run/cancel) are `destructive`.

## Invariants and safety

1. Dry runs never touch a device or session state: they return before `ensure_risk_allowed` and before any `adb`, `settings`, `cmd` or reverse call (`system.rs:30-54,115-123,686-725,995-1002,1165-1173`).
2. Physical mutation is opt-in per risk; emulator state is treated as disposable (`context.rs:20-52,473-507`). `--allow-physical-network` does not grant data/app-control/input.
3. `--yes` is required where the engine changes power/time state; every `--yes` check is mirrored in the engine (`system.rs:506-518,1268-1276`; `device_state.rs:111-119,427-439,597-611`).
4. Every network write is `Risk::Network`, including proxy, profiles and reverse mappings (`system.rs:661,699,715,729,816,846,872,941,1003,1174`).
5. Mock listeners are loopback-only; scenarios never bind external interfaces, never change host proxy/profile settings and never accept `--reverse` (`mock.rs:37-38,446-512,616-636`).
6. Mock loads are bounded: 64 KiB headers, 1 MiB request bodies, 64 concurrent connections, 15 s per connection, fixture-controlled response caps and explicit stop conditions (`mock.rs:28-36,955-1047,1238-1264`).
7. Mock logs are bounded by `max_body_bytes` for previews and carry hashes, not raw secrets; sensitive headers and redacted query/body previews are enforced even when global redaction is off (`mock.rs:968-974,1109-1112,1229-1236,1321-1344`). The run artifact writer also redacts text (`run.rs:723`).
8. No secrets/PII are stored in session snapshots: only scalar setting values such as `"1"`, `"0"`, proxy strings and epoch values are recorded (`system.rs:1124-1140,1307-1322`). Request logs are local run artifacts, and stream paths are never used.
9. State restoration is explicit and key-scoped: `network restore` and `time restore` remove only the keys they own (`system.rs:1213-1221,1392-1395`); generic preparer restore warns on unknown keys instead of guessing (`prepare.rs:215-229`).

## Tests

- `system.rs:1410-1433` — profile names unique/documented; reverse specs require `tcp:` and a valid nonzero `u16`.
- `mock.rs:1465-1858` — inline route parsing/wildcards, header redaction, catalog names, scenario parsing/resolution, external fixture overrides, non-loopback/oversized/unbounded/unredacted rejection, redacted NDJSON records and schema validation.
- `notifications.rs:686-757` — record/channel parsing, selector conditions and text matching.
- `jobs.rs:360-421` — classic and Android 16 job headers, selector state filtering.
- `alarms.rs:194-228` — Android 16 and classic alarm-line parsing.
- `device_state.rs:793-822` — Doze/battery parsing and bucket normalization.
- `permissions.rs:383-427`, `appops.rs:209-231` — permission normalization/parsing and AppOps mode parsing.
- `context.rs:509-705` — scoped physical flags, narrow suggestions and legacy operation mapping.
- `devices.rs:1515+` and `devices.rs:1738+` — scenario request parsing, consent and device-tag add/remove/list/invalid-input behavior.
- `crates/androidforge-cli/tests/cli.rs:4341-4688` — E2: catalog, dry-run scenario plans, unknown scenario/loopback/reverse guards, offline serve with an empty log, help and MCP catalog entries. All are host-only or dry-run.
- `crates/androidforge-cli/tests/safety.rs:67-128` — scenario data/network risks and pure dry run; `:982-1018` — reverse add gated on network consent with dry-run bypass.
- `crates/androidforge-cli/tests/schema_validation.rs:759-844` — scenario catalog and offline serve result validate against their JSON schemas.

## BUGS / RISKS

| Class | Severity | Evidence | Finding |
| --- | --- | --- | --- |
| Bug | Medium | `system.rs:1350-1372` | `time restore` checks `saved.is_empty()` over *all* session settings, not over `time:*` keys. A session with only a network setting (for example `network:proxy`) skips the "no recorded time state" error, defaults `auto_time`/`auto_time_zone` to `true`, writes those settings and returns a successful "restore attempted" even though `time set` never ran. Compare the correct key-scoped guard in `system.rs:1157-1164`. |
| Bug | Low | `system.rs:1268-1276` vs `system.rs:1297-1305` | `time set --dry-run` without `--yes` is rejected before the dry-run branch, unlike every other mutation in this area (for example `doze force` at `system.rs:506-515` and mock serve at `mock.rs:686-725`). A preview that cannot mutate requires confirmation anyway. |
| Bug | Low | `system.rs:92-100,163-169`; `cli.rs:2258-2259` | `notifications assert` is silently aliased to `wait`; the `_assertion` flag is unused and the emitted command name is always `notifications.wait`, so JSON consumers cannot distinguish an assertion from an observation. |
| Risk | Medium | `mock.rs:747-773` vs `system.rs:818-823,1143-1237` | A reverse mapping created by `network mock serve --reverse` is cleaned up only in the normal return path and is not recorded in `session.device_settings`. If the CLI is killed before cleanup, `network reverse list` shows a stale mapping and `network restore` cannot remove it. |
| Risk | Low | `mock.rs:415-443,275-281,928-932,343-356` | Scenario `mode` comes from the fixture JSON, so an external fixture named `offline` can declare `mode:"serve"` with routes while the catalog still advertises "No listener". Bounds, loopback and redaction are still enforced; this is a data-driven override, not an escape. |
| Risk | Low | `notifications.rs:148-189,512-624`; `system.rs:63-90`; `diagnostics.rs:2684-2693` | Notification dumps explicitly request `--noredact`, and titles/text/4000-char excerpts plus inspect previews are placed in JSON results without an explicit `ctx.redactor()` pass. Mock logs and run artifacts are redacted, but stdout envelopes can still carry notification content. |
| Risk | Info | `catalog.rs:208-228` vs `system.rs:356-432,586-628` | Several commands labelled `destructive` in the catalog (permissions/AppOps writes, battery unplug/reset, notification clear, job run/cancel) do not require `--yes`; they rely on the physical-device risk gate only. The catalog label is advisory, not an enforced confirmation contract. |
| Risk | Info | `prepare.rs:195-229` | `network:*`, `time:*` and `network:reverse:*` keys have no generic restore handler, so `session release`/`stop` emit "no restore handler" warnings and leave them recorded until the dedicated restore command runs. This is deliberate but noisy. |

No device was available or used; all findings are from static reading, and the two
functional bugs above should be confirmed with a host-only unit test before a fix.

## Cross-references

- `docs/ARCHITECTURE.md` — output envelope, sessions, redaction and process-control overview.
- `docs/architecture/01-workspace-build-release.md` — crate layout and CLI binary composition.
- `docs/architecture/02-core-foundation.md` — error codes, output and redaction primitives.
- `docs/architecture/03-core-state-runs.md` — runs, artifacts and `execute_in_run!` used by `mock.rs:727-826`.
- `docs/architecture/05-emulator-avd.md` — emulator ports, preparation/restore and why `network:*`/`time:*` keys are handled separately.
- `docs/architecture/06-app-apk.md` — `Permissions` and `AppOps` crate-level implementation.
- `docs/architecture/07-ui-core.md` — selectors and UI manager used by `notifications tap`.
- `docs/architecture/11-automation.md` — scenario manifests, conformance and scoped consent for `scenario run`.

## How to extend safely

1. Add a CLI subcommand/flag in `cli.rs` and a nested name in `mod.rs:512-640`; classify it in `catalog.rs:200-328` and add an MCP tool only if the bounded argv shape is representable (`mcp.rs:2587-2649` for the mock pattern).
2. Put every mutation behind `--dry-run` first and then the exact `Risk` variant; never add a device write that calls a primitive without `ensure_risk_allowed` or `ensure_scenario_consent` (`context.rs:419-427`, `devices.rs:1024-1048`).
3. Reuse `DeviceStateManager`, `Notifications`, `Jobs`, `Alarms`, `Permissions`, `AppOps` and `AdbClient::reverse_*` rather than introducing a second shell path. Verify state after mutation, as `device_state.rs:478-491,507-519,535-547` does.
4. For any new snapshot key, add both a recorder and a restore path. If the generic preparer cannot restore it (`prepare.rs:215-229`), add a dedicated `*_restore` command with a key-scoped guard and warning/exit-code behavior like `system.rs:1143-1237`.
5. For mock changes, preserve the four constants in `mock.rs:28-38`, keep all fixture data generic, keep `validate_scenario` strict about loopback/bounds/redaction, and extend the schema tests at `mock.rs:1814-1858` and `tests/schema_validation.rs:759-844` in the same change.
6. Never relax `redact_headers`, query/body redaction or the `--noredact` exposure without an explicit security review; add a unit test proving no secret value appears in the NDJSON record.
7. Keep parsing best-effort and bounded: caps at 4000/2000-char excerpts, 100 alarms and explicit `notes` are the contract, not implementation details. Update the matching parser tests whenever Android dump shapes change.
