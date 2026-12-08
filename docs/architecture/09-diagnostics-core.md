# 09 — Diagnostics Core

## Scope and reading rule

This document audits `crates/androidforge-diagnostics` in full and the CLI wiring in
`crates/androidforge-cli/src/commands/diagnostics.rs`. It covers performance/jank/CPU guards,
gfxinfo frames, bounded launch first-frame capture, screenshots and recordings, logcat/crashes/ANR,
health, device state, dumpsys failure bundles, named baselines and secret scanning. It also notes the
*consumers* of these APIs that live in other CLI files (`devices.rs`, `artifacts.rs`, `bundle.rs`,
`system.rs`) because the public contract of a library is only visible at its call sites.

> **Code is truth; docs can be stale.** Every claim below is anchored to `file:line` in the current
> tree. `ARCHITECTURE.md` at the repository root was read first, then checked against source. Where
> they disagree, the source is described and the divergence is recorded in **BUGS / RISKS**. No
> device was touched, no build/test was run, and no code was changed to produce this document.

Anchors use these path prefixes:

- `diag/` → `crates/androidforge-diagnostics/`
- `cli/` → `crates/androidforge-cli/`
- `core/` → `crates/androidforge-core/`

## File inventory (every file in scope)

| Relative path | Lines | Role |
| --- | ---: | --- |
| `diag/Cargo.toml` | 26 | Package manifest; depends on `core`, `process`, `adb`, `app`, `ui`, `serde`, `regex`, `chrono`, `tokio`; dev deps `tempfile`, `png`. |
| `diag/src/lib.rs` | 61 | Module tree and the entire public re-export surface (all collectors, parsers and report types). |
| `diag/src/performance.rs` | 1550 | Explicit startup/jank/memory/CPU collection, screen preflight, quality verdicts, CPU guards, unit tests. |
| `diag/src/capture_launch.rs` | 1427 | Bounded repeated-`screencap` sampler, first-frame detection, colour assertions, cancellation, artifact bounds, tests. |
| `diag/src/frames.rs` | 865 | Focused gfxinfo frame parser, histogram/window extraction, frame percentiles, baseline comparison, tests. |
| `diag/src/logcat.rs` | 1010 | Bounded one-shot logcat, peek, package filter, threadtime parser, crash/ANR parser, detached capture lifecycle, tests. |
| `diag/src/device_state.rs` | 822 | Doze, standby, battery, proxy, network and time inspect/mutate managers plus parsers and tests. |
| `diag/src/capture.rs` | 786 | Binary PNG screenshot/frame capture and detached screen recording lifecycle, remote PID verification, tests. |
| `diag/src/notifications.rs` | 758 | Notification record/channel parsers, wait/assert/tap/clear operations, tests. |
| `diag/src/health.rs` | 671 | Read-only health collection, bounded evidence, per-metric parsers, threshold warnings, tests. |
| `diag/src/jobs.rs` | 421 | JobScheduler parser, selector, run/cancel/wait operations, tests. |
| `diag/src/collect.rs` | 342 | `collect_diagnostics` evidence bundle and `capture_failure_bundle`; artifact naming and warning funnel. |
| `diag/src/alarms.rs` | 228 | AlarmManager parser, list/wait, best-effort notes, tests. |
| `diag/src/secrets.rs` | 88 | Thin re-export plus wrapper over `core::redact` scanner; tests prove previews never contain matched bytes. |
| `diag/tests/fixtures/frames/gfxinfo_typical.txt` | 24 | Modern gfxinfo fixture (all counters present). |
| `diag/tests/fixtures/frames/gfxinfo_legacy.txt` | 13 | Older dialect without p99/max; legacy counters present. |
| `diag/tests/fixtures/frames/gfxinfo_histogram.txt` | 19 | Histogram rows with and without percentages. |
| `diag/tests/fixtures/frames/gfxinfo_one_frame.txt` | 11 | One-frame sample used to prove "no inferred 100% jank". |
| `diag/tests/fixtures/frames/gfxinfo_missing.txt` | 1 | "No process" output used to prove "unavailable, not zero". |
| `cli/src/commands/diagnostics.rs` | 3068 | Composition root for `capture`, `diagnostics`, `baseline` and logcat commands; redaction, run scope, exit codes and CLI unit tests. |

Total: 20 files, 12,191 lines. Line counts are physical lines (`Get-Content().Count`).

## Architecture

### Layering and public surface

`diag/src/lib.rs:3–14` declares thirteen private modules; `diag/src/lib.rs:16–61` re-exports their
types and functions. There is no trait object at the crate boundary except two deliberately small
extension traits: `LaunchFrameSource` and `LaunchArtifactSink` (`diag/src/capture_launch.rs:426–454`),
which let the sampler be exercised without ADB. Everything else is a concrete async function over
`AdbClient`, `RunContext` and plain report structs. Dependency direction is one-way: the diagnostics
crate never imports the CLI; the CLI imports it through `cli/src/commands/diagnostics.rs:14–23`.

### Performance engine: guards, sample quality and CPU validity

`collect_performance` (`diag/src/performance.rs:293–732`) is a fixed pipeline, not a general runner:
screen preflight → `pm path` → activity resolve → optional cold force-stop → gfxinfo reset →
`am start -W` (or `monkey`) → settle/warmup/frame window → focus check → gfxinfo → meminfo →
cpuinfo/proc sampling → quality evaluation → report.

- **Screen preflight** happens before any other device interaction
  (`diag/src/performance.rs:304–332`). `screen_preflight` (`diag/src/performance.rs:765–787`) is a
  pure function: `--no-screen-check` short-circuits to `Continue`; `Some(false)` without `--wake`
  returns `E_SCREEN_OFF` with exit code 4; `Some(false)` with `--wake` returns `Wake`, and only then
  does the collector call `adb.wake` and re-check (`diag/src/performance.rs:310–330`). An explicit
  wake failure becomes `screen_off_error` (`diag/src/performance.rs:789–796`). `None` (unknown
  display state) continues rather than inventing a failure — consistent with the no-inferred-value
  rule, but see R6.
- **Cold start is opt-in** (`diag/src/performance.rs:395–426`): only `--cold` issues `am force-stop`
  and a 750 ms settle. The CLI enforces physical-device app-control consent *before* the run begins
  (`cli/src/commands/diagnostics.rs:507–516`), and dry runs return earlier
  (`cli/src/commands/diagnostics.rs:471–506`), so no state-changing ADB call happens in a dry run.
- **Jank parsing and sample floor** (`diag/src/performance.rs:820–867`): `DEFAULT_MIN_FRAMES = 30`
  (`diag/src/performance.rs:21`). Fewer frames forces `sample_status = "insufficient"` and nulls
  `janky_percent` even when gfxinfo printed one (`diag/src/performance.rs:857–863`). Missing total
  frames yields `"unavailable"` with a reason derived from `"No process"`, empty output, or generic
  absence (`diag/src/performance.rs:845–856`). Frame percentiles come from the
  `50th/90th/95th/99th percentile:` lines (`diag/src/performance.rs:838–842`,
  `diag/src/performance.rs:1250–1262`); the baseline frame budget `FRAME_DEADLINE_MS = 16.67` is
  recorded but never inferred from jank counts (`diag/src/performance.rs:23–25`).
- **Comparability** is attached by `finalize_jank_sample` (`diag/src/performance.rs:869–894`): a
  sample is comparable only when status is `ok`, a percentage exists, and both window endpoints are
  known. `compare_jank_samples` (`diag/src/performance.rs:898–942`) additionally requires equal
  frame counts, equal deadlines and windows differing by at most 1 ms. It is currently
  `#[allow(dead_code)]` and not called by the collection path (`diag/src/performance.rs:210–220`).
- **CPU guards** prefer PID-specific `/proc` deltas (`diag/src/performance.rs:660–678`,
  `diag/src/performance.rs:1117–1160`): `CLK_TCK` (default 100), two `cat /proc/<pid>/stat` samples
  500 ms apart, `utime`/`stime` parsed after the final `)` (`diag/src/performance.rs:1185–1191`),
  user/kernel percentages from saturated deltas. If that fails, `dumpsys cpuinfo` is accepted only
  through `validate_cpuinfo_sample` (`diag/src/performance.rs:996–1057`): a `CPU usage from Xms to
  Yms ago` header is mandatory (`diag/src/performance.rs:979–992`), a window ending more than
  `CPU_STALE_WINDOW_MS = 2000` ms before collection is `"stale"`
  (`diag/src/performance.rs:29`, `diag/src/performance.rs:1013–1026`), a window that does not overlap
  the run is rejected (`diag/src/performance.rs:1027–1035`), and the pid must match the PID reported
  by meminfo (`diag/src/performance.rs:1036–1053`). Line selection prefers an exact package name and
  otherwise the highest-percentage `package:*` process (`diag/src/performance.rs:1059–1115`).
- **Quality verdict** (`diag/src/performance.rs:734–758`) surfaces per-metric `status`/`reason` in
  `PerformanceReport.sample_quality` and emits a single warning when *both* jank and CPU are
  unusable. The CLI human renderer refuses to print a percentage for an insufficient sample
  (`cli/src/commands/diagnostics.rs:603–641`) and sets exit code 10 when any warning exists
  (`cli/src/commands/diagnostics.rs:570–572`).
- Other parsers: `parse_am_start` (`diag/src/performance.rs:798–813`) records `TotalTime`,
  `WaitTime`, `ThisTime` and an explicit unknown reason when `TotalTime` is absent;
  `parse_meminfo` (`diag/src/performance.rs:943–966`) reads pid, PSS/RSS and Java/Native heaps.

### Frames/gfxinfo data layer

`diag/src/frames.rs:1–11` states the additive contract explicitly: this parser does not change
`diagnostics performance`. `FRAMES_SCHEMA_VERSION = 1` (`diag/src/frames.rs:19`); every metric on
`FramesSample` is `Option` with serde defaults and legacy aliases (`diag/src/frames.rs:66–141`).

- `parse_frames_gfxinfo_with` (`diag/src/frames.rs:263–312`) is the core: total frames, jank counters
  (including `Janky frames legacy`), missed vsync, slow UI, deadline misses, p50/p90/p95/p99, max,
  histogram and window. `jank_counter` (`diag/src/frames.rs:514–527`) requires the label immediately
  followed by a colon, so `Janky frames legacy:` cannot be misread as `Janky frames:`.
- `FramesSample::jank_percent` (`diag/src/frames.rs:143–156`) returns the device-reported percent if
  present, otherwise computes one only when total frames clear the same 30-frame floor; otherwise
  `None`.
- **Frame percentiles** are found by `frame_percentile` (`diag/src/frames.rs:529–541`), which scans
  all `Nth percentile:` rows and picks the requested ordinal (so dialects with 1st/99th suffixes
  work). `frame_max_ms` (`diag/src/frames.rs:543–554`) tries three spellings in priority order:
  `Max`, `Longest frame`, `100th percentile`.
- **Histogram** parsing (`diag/src/frames.rs:315–335`) accepts `a-bms: N frames (p%)`, keeps at most
  `MAX_HISTOGRAM_BUCKETS = 128` rows (`diag/src/frames.rs:22`) and makes the percentage optional.
- **Window metadata** (`diag/src/frames.rs:338–379`) extracts pid/package/uptime/realtime/stats-since
  and a verbatim header excerpt capped at `RAW_HEADER_MAX_CHARS = 500` (`diag/src/frames.rs:25`) so a
  future parser can recover unrecognised fields.
- **Comparison** (`diag/src/frames.rs:409–451`): `comparability_reason`
  (`diag/src/frames.rs:461–480`) refuses non-`ok` samples, unknown counts or unequal frame counts;
  `metric_delta` (`diag/src/frames.rs:482–512`) defines delta as `current - baseline` and uses
  `DELTA_EPSILON = 1e-9` (`diag/src/frames.rs:29`) so floating point noise is not a regression.
  Defaults are strict: any increase in jank %, p99 or max regresses (`diag/src/frames.rs:205–213`).
- CLI mapping: `frames_thresholds` and validation (`cli/src/commands/diagnostics.rs:710–731`),
  exit contract 0/10/11 (`cli/src/commands/diagnostics.rs:733–747`), baseline load and comparison
  (`cli/src/commands/diagnostics.rs:926–955`), regression error with artifact references
  (`cli/src/commands/diagnostics.rs:974–1001`), artifact `frames/report.json`
  (`cli/src/commands/diagnostics.rs:956–961`).

### Capture launch: bounded sampler, first-frame detection and assertions

The module avoids ffmpeg and MP4 decoders: each sample is one in-memory PNG from
`adb exec-out screencap -p`, decoded through the single PNG decoder in `androidforge_ui`
(`diag/src/capture_launch.rs:1–8`). The three-layer design (source → pure analysis → assertion) is
stated at `diag/src/capture_launch.rs:10–21`.

- **Bounds** (`diag/src/capture_launch.rs:37–58`): fps 1–30 (default 10), duration 100–30,000 ms
  (default 5,000), frame timeout ≤ 15,000 ms (default 5,000), frames ≤ 900 (default 150), frame
  bytes ≤ 64 MiB (default 16 MiB), total artifact bytes ≤ 512 MiB (default 256 MiB), white/black
  thresholds 245/10 and colour tolerance 16.
- `effective_limits` (`diag/src/capture_launch.rs:749–815`) clamps every requested value and records
  a warning per clamp; the total-bytes floor is raised to at least one frame's byte limit
  (`diag/src/capture_launch.rs:797–805`).
- `AdbLaunchFrameSource::next_frame` (`diag/src/capture_launch.rs:485–539`) validates the PNG
  signature and 24-byte minimum, reads `current_focus` under a timeout, and only falls back to
  `uiautomator dump /dev/tty` when `--ui-dump-package` is set and focus does not match
  (`diag/src/capture_launch.rs:541–568`). No device temp file is created.
- `sample_launch_capture` (`diag/src/capture_launch.rs:817–1013`) paces samples by fps, checks
  cancellation before every wait and every sample, terminates on `FrameLimit`, `Cancelled`,
  `Timeout`, `ArtifactLimit`, `SourceExhausted` or first-frame detection, and counts oversize frames
  in `dropped_frames` before they reach the sink (`diag/src/capture_launch.rs:897–921`). Frames are
  persisted as `capture-launch/frame-NNNN.png` via `LaunchArtifactSink` (`diag/src/capture_launch.rs:443–454`).
- **First-frame detection** is pure: `analyze_launch_frames` (`diag/src/capture_launch.rs:593–619`)
  decodes each PNG, samples the centre pixel, computes the dominant colour, counts white/black
  frames by *dominant* colour (`diag/src/capture_launch.rs:621–627`), and records the first frame whose
  focus or UI package matches (`LaunchFrame::belongs_to`, `diag/src/capture_launch.rs:190–196`). The
  result upgrades status to `FirstFrameFound` and marks the matching artifact
  (`diag/src/capture_launch.rs:942–956`); a terminal state with no frame gets an explicit
  `no_frame_reason` (`diag/src/capture_launch.rs:957–979`).
- `assert_first_frame` (`diag/src/capture_launch.rs:632–747`) returns `E_UI_ASSERTION_FAILED` with
  `actual`/`expected`/`tolerance` context for `--expect-first-frame`, `--no-splash` and
  `--expected-color`; centre or dominant sampling is chosen by `--color-sample`. The CLI maps flags
  to options in `launch_options` (`cli/src/commands/diagnostics.rs:1013–1037`), enforces app-control
  consent (`cli/src/commands/diagnostics.rs:1078–1083`) and adds result context on assertion failure
  (`cli/src/commands/diagnostics.rs:1111–1122`).

### Screenshots, preview frames and recordings

`diag/src/capture.rs:17–18` fixes the two capture constants: 180-second recording cap and the PNG
signature. `capture_screenshot` (`diag/src/capture.rs:48–127`) uses bounded `exec-out screencap -p`
(64 MiB), validates PNG and reads width/height big-endian from bytes 16–23, writes a binary artifact
and a sidecar JSON with display-size mismatch notes. `capture_frame` (`diag/src/capture.rs:129–189`)
is the run-less desktop preview path: it writes directly to a local path and never registers a
manifest entry.

`Recorder` (`diag/src/capture.rs:240–625`) owns the detached recording lifecycle. `start`
(`diag/src/capture.rs:272–407`) clamps the time limit to 180 s with an explanatory note, validates
`WIDTHxHEIGHT`, builds a remote script that records its own PID, and persists state under
`<state>/recordings/<session>.json`. `status` (`diag/src/capture.rs:409–449`) reports local process
liveness and remote file size. `stop` (`diag/src/capture.rs:451–624`) verifies the remote PID before
sending `kill -2`, falls back to local process-tree kill, pulls and checksums the MP4, rejects an
empty file, cleans up remote files and writes a metadata sidecar. The `finalize_on_stop` flag
(`diag/src/capture.rs:211–214`, `cli/src/commands/diagnostics.rs:258–270`,
`cli/src/commands/diagnostics.rs:332–337`) prevents a recording from closing a caller-owned run.
Remote identity classification is at `diag/src/capture.rs:657–719` (see R5).

CLI capture wiring is `cli/src/commands/diagnostics.rs:39–49`: screenshot with optional baseline diff
(`:51–173`), frame (`:175–196`), launch (`:1039–1165`), assert-colour/contrast (`:1200–1845`), named
baselines (`:1351–1662`) and record start/stop/status (`:198–361`). Baseline names are validated by
`crate::commands::visual_baseline`; fresh captures are written under `screens/baseline-*.png`.

### Logcat, crashes and ANR

- `collect_logcat_tail` (`diag/src/logcat.rs:162–251`) runs `logcat -d -v threadtime -t N` with a byte
  cap, samples `pidof <pkg>` (never assuming the app is running), filters, reads the `crash` buffer
  with a separate 500-line cap, and returns a bounded 40-line preview.
- `collect_logcat_peek` (`diag/src/logcat.rs:253–348`) clamps lines to 1–20,000, supports `since` and
  minimum priority, and reports `truncated` plus notes when a package has no PID.
- `parse_threadtime_line` (`diag/src/logcat.rs:107–139`) requires at least six whitespace fields, a
  date/time pair, priority in `VDIWEAF`, and explicitly returns `None` for buffer markers such as
  `--------- beginning of main`.
- **One predicate for both bounded and streaming reads**: `logcat_line_matches_package`
  (`diag/src/logcat.rs:375–390`) keeps package-name matches, buffer markers and lines whose pid is in
  the sampled pid list. `filter_logcat` (`diag/src/logcat.rs:392–407`) extracts the pid with a strict
  regex; the CLI stream uses the same predicate via `watch_record_allowed`
  (`cli/src/commands/diagnostics.rs:2326–2348`). Filters in the stream are combined as OR
  (`cli/src/commands/diagnostics.rs:2813–2843`).
- **Crash/ANR parsing** (`diag/src/logcat.rs:409–548`): event buffer lines `am_crash:`, `am_anr:` and
  `am_proc_died:` are matched by package (`diag/src/logcat.rs:561–582`); main buffer FATAL EXCEPTION
  blocks are accumulated up to 80 lines and only kept when they mention the package
  (`diag/src/logcat.rs:467–534`, `diag/src/logcat.rs:550–559`); `ANR in` and native fatal signals are
  separate kinds; the event list is truncated to 200 and the report is explicitly `best_effort`
  with two explanatory notes (`diag/src/logcat.rs:535–547`).
- **Detached continuous capture**: `LogcatStream` (`diag/src/logcat.rs:593–882`) stores state under
  `<state>/logcat/<session>.json`, refuses a second capture per session with `DeviceBusy`
  (`:625–644`), launches `timeout N logcat -v threadtime -T 1 | head -c M` as a detached process
  (`:658–671`), treats a byte-cap exit as `completed` rather than failure (`:678–693`,
  `:897–899`), and on `stop` verifies run ownership (`SessionOwnershipMismatch`, `:762–771`), kills
  the tree, redacts in place, registers raw/filtered/crash artifacts and removes state
  (`:753–881`). The CLI persists custom redaction prefixes in a sidecar *before* starting
  (`cli/src/commands/diagnostics.rs:2371–2392`) and applies them before the stream reads the raw file
  (`cli/src/commands/diagnostics.rs:2486–2550`). `logcat watch` is an NDJSON stream handled directly
  by the CLI entry point (`cli/src/commands/diagnostics.rs:1892–1895`, `:2177–2312`).

### Health, device state and ancillary collectors

`collect_health` (`diag/src/health.rs:198–407`) is read-only and bounded: each `shell` call uses a
10-second timeout and records an `HealthEvidence` entry with a ≤1,200-char excerpt or an explicit
unavailable reason (`diag/src/health.rs:162–196`). Sources: `dumpsys battery`, `dumpsys
thermalservice`, `df -k /data`, `/proc/meminfo`, two `settings get global` reads, `ip route`,
`dumpsys power`, `dumpsys window`, `/proc/uptime` and `adb get-state`
(`diag/src/health.rs:215–358`). Parsers are pure and null-preserving: battery status/health code maps
(`diag/src/health.rs:425–460`), thermal code map (`:462–491`), storage KiB→bytes with saturating
multiplication (`:493–515`), memory (`:517–541`), active interface/wakefulness/lock state/uptime
(`:543–602`). Thresholds come from configuration, not hardcoded policy
(`diag/src/health.rs:130–145`), and only add warnings (`diag/src/health.rs:360–385`). The CLI consumer
is `cli/src/commands/devices.rs:395–439` with `--no-evidence` support.

`DeviceStateManager` (`diag/src/device_state.rs:87–688`) exposes read methods (`doze`, `battery`,
`proxy`, `network`, `time`, `standby`) and mutating methods. Every disruptive mutation requires an
explicit `--yes`/`confirmed` boolean: force Doze (`:111–181`), airplane mode (`:427–492`) and time
change (`:597–650`); setters re-read state and fail if the device did not accept it
(`:256–303`, `:494–548`, `:652–687`). Parsers and bucket normalisation are at `:690–791`. CLI
consumers live in `cli/src/commands/system.rs` and are outside the audited file but part of the
contract.

Ancillary best-effort collectors all expose `best_effort: true`, a `notes` vector and a `#[serde(skip)]`
raw field: alarms (`diag/src/alarms.rs:24–33`, parser `:110–192`, bounded to 100 entries at `:190`),
jobs (`diag/src/jobs.rs:26–35`, parser `:247–346`, raw excerpts capped at 4,000 chars at `:262`),
notifications (`diag/src/notifications.rs:29–40`, parser `:512–624`, excerpts capped at 4,000 chars
at `:532`, channel catalog `:626–668`). `Notifications::clear` refuses to clear without a selector
(`diag/src/notifications.rs:393–407`) and reports partial success on failure (`:457–488`).

`collect_diagnostics` (`diag/src/collect.rs:74–280`) is the failure-bundle assembler: screenshot →
UI hierarchy + focused nodes → redacted logcat raw/filtered/crash → crash report → app status →
optional dumpsys services → metadata. Each collector failure is converted to a warning, never a hard
error (`:95–251`); `capture_failure_bundle` (`:282–324`) fixes log budgets at 800/300 lines and
4 MiB. Artifact names are timestamped with `%Y%m%d-%H%M%S` (`:86`).

### Secret scanning bounds

`diag/src/secrets.rs:1–18` is a thin wrapper over `core::redact::SecretScanner::default()`; it re-exports
the constants and finding types from `core/redact.rs:8–10`. Bounds are defined in
`core/redact.rs:6–13`: `SECRET_SCAN_MAX_BYTES = 1 MiB` and `SECRET_SCAN_MAX_FINDINGS = 100`.
`Redactor::scan_secrets` (`core/redact.rs:282–319`) truncates input on a UTF-8 char boundary, collapses
overlapping matches in favour of the earlier/more specific rule, and stops after 100 findings.
`SecretFinding` exposes only `kind`, byte range, 1-based line and a *synthesised* preview built from
category and length (`core/redact.rs:43–84`); the matched value is never stored. Provider token
prefixes are recognised by category (`core/redact.rs:17–41`). Consumers add their own outer bounds:
`artifacts scan-secrets` limits 4,000 files / 64 MiB total / depth 12 and per-file 1 MiB
(`cli/src/commands/artifacts.rs:20–24`, `:58–99`), and `report bundle` reuses the scanner
(`cli/src/commands/bundle.rs:20`, `:887`). Tests assert previews never contain the matched bytes
(`diag/src/secrets.rs:52–57`) and that redaction removes exactly what scanning reports
(`diag/src/secrets.rs:74–87`).

## Public contracts

### Command tree and flags

Top-level commands are declared in `cli/src/cli.rs:251–315` (`capture`, `artifacts`, `diagnostics`,
`notifications`, `jobs`, `alarms`, `doze`, `standby`, `battery`, `time`). The dispatched surface is:

| Command | Flags / subcommands | Result and artifacts |
| --- | --- | --- |
| `diagnostics collect` | `--package`, `--full`, `--log-lines` (`cli/src/cli.rs:2100–2108`) | `CollectionResult`; `logs/logcat-*.txt`, `logs/logcat-filtered-*.txt`, optionally crash buffer, `diagnostics/*.json`; warnings set exit 10 (`cli/src/commands/diagnostics.rs:385–441`). |
| `diagnostics app <pkg>` | none | Sugar for `collect --full --log-lines 800` (`cli/src/commands/diagnostics.rs:366–376`). |
| `diagnostics performance` | positional `package?`, `--activity`, `--cold`, `--settle`, `--timeout`, `--wake`, `--no-screen-check`, `--min-frames` (default 30), `--frame-window`, `--warmup`; alias `perf` (`cli/src/cli.rs:2033–2035`, `:2067–2098`) | `PerformanceReport` + run/run_dir/artifacts injected; `performance/report.json`; exit 10 on warnings. |
| `diagnostics frames <pkg>` | `--reset`, `--duration`, `--timeout`, `--baseline`, `--max-janky`, `--max-p99`, `--max-frame-ms` (`cli/src/cli.rs:2041–2065`) | `FramesReport` with optional `comparison`; `frames/report.json`; exit 0/10/11. |
| `diagnostics inspect <service>` | service ∈ activity/jobs/alarms/package/notifications/deviceidle/battery/connectivity (+ aliases), `--package` (`cli/src/cli.rs:2228–2234`) | raw dumpsys text + 80-line preview; `diagnostics/<service>.txt`. |
| `diagnostics logcat tail` | `--package`, `--lines`, `--duration`, `--crash`, `--redact-patterns`, `--retries` (`cli/src/cli.rs:2181–2197`) | `LogcatResult`; `logs/logcat-tail.txt`, filtered, optional crash buffer. |
| `diagnostics logcat peek/query` | `--package`, `--lines`, `--level`, `--since`, `--until`, `--grep`, `--limit`, `--redact-patterns`, `--retries` (`cli/src/cli.rs:2110–2151`, `:2199–2217`) | `LogcatPeek` or structured `{records,matched,returned,…}`; no run created. |
| `diagnostics logcat watch` | `--package`, `--level`, `--grep`, `--crash`, `--anr`, `--timeout`, `--max-events`, `--redact-patterns` (`cli/src/cli.rs:2153–2179`) | NDJSON lines `{event,serial,session_id,timestamp,pid,tid,level,tag,message,raw}`; stdout stream, no envelope. |
| `diagnostics logcat start/stop/status` | `--package`, `--redact-patterns` on start (`cli/src/cli.rs:2219–2226`) | `LogcatCapture` / `LogcatStopResult` / `LogcatStatus`; `logs/logcat-<id>.txt`, `-filtered.txt`, optional crash buffer. |
| `diagnostics crashes <pkg>` | none | `CrashReport` (`best_effort: true`); `diagnostics/crashes.json`. |
| `capture screenshot` | `--label`, `--output`, `--timeout`, `--compare`, `--region`, `--max-diff-ratio`, `--diff-threshold`, `--diff-output` (`cli/src/cli.rs:1866–1889`) | `ScreenshotResult` + path/output_path/comparison; `screenshots/<ts>_<label>.png` + `.json`. |
| `capture frame --output` | `--output`, `--timeout` (`cli/src/cli.rs:1891–1898`) | `FrameResult`; local PNG only, no run. |
| `capture launch <pkg>` | `--activity`, `--fps`, `--duration`, `--ui-dump-package`, `--expect-first-frame`, `--no-splash`, `--expected-color`, `--color-sample centre|dominant`, `--tolerance` (`cli/src/cli.rs:1900–1931`) | `LaunchCaptureResult` + assertion + launched; `capture-launch/frame-NNNN.png`. |
| `capture baseline save/update/compare/list` | `--name`, `--source`, `--current`, `--region`, `--max-diff-ratio`, `--diff-threshold`, `--diff-output`, `--output`, `--timeout` (`cli/src/cli.rs:1779–1833`) | schema_version 1 entries; `screens/baseline-*.png`, `visual/baseline-diff.png`. |
| `capture record start/stop/status` | `--time-limit`, `--bit-rate`, `--size` (`cli/src/cli.rs:1955–1971`) | `RecordingState` / `RecordingOutcome`; `recordings/<ts>_<session>.mp4` + `.json`. |
| `artifacts scan-secrets` | `--path` (`cli/src/cli.rs:1973–1984`) | counts, `truncated`, findings with path/line/kind/preview/start/end; no device. |

### Report shapes and schemas

Schemas are all version 1: `PerformanceReport.schema_version` (`diag/src/performance.rs:16`),
`FramesReport.schema_version` (`diag/src/frames.rs:19`), `CAPTURE_LAUNCH_SCHEMA_VERSION`
(`diag/src/capture_launch.rs:37`), `HEALTH_SCHEMA_VERSION` (`diag/src/health.rs:15`),
`LogcatCapture.schema_version` (`diag/src/logcat.rs:695`), `RecordingState.schema_version`
(`diag/src/capture.rs:382`) and `ENVELOPE_SCHEMA_VERSION = 1` (`core/src/output.rs:10`). Every optional
metric uses `#[serde(default, skip_serializing_if = "Option::is_none")]`, so an unavailable metric is
absent rather than zero. Numeric statuses are strings: jank `ok|insufficient|unavailable|unknown`
(`diag/src/performance.rs:83–85`), CPU `ok|unavailable|stale|unknown` (`diag/src/performance.rs:151–153`),
delta `pass|regression|unknown` (`diag/src/frames.rs:167–175`), capture status
`first_frame_found|timeout|cancelled|frame_limit|artifact_limit|source_exhausted`
(`diag/src/capture_launch.rs:198–226`).

### Artifact names

| Artifact | Producer |
| --- | --- |
| `screenshots/<UTC timestamp>_<slug>.png` (+ `.json`) | `diag/src/capture.rs:83–114` |
| `capture-launch/frame-<attempt:04>.png` | `diag/src/capture_launch.rs:443–453` |
| `recordings/<UTC>_<session>.mp4` (+ `.json`) | `diag/src/capture.rs:321–325`, `:592–613` |
| `logs/logcat-<shortid>.txt`, `.stderr.txt`, `-filtered.txt`, `logs/crash-buffer.txt` | `diag/src/logcat.rs:645–648`, `:818–858` |
| `logs/logcat-tail.txt`, `logs/logcat-filtered.txt` | `cli/src/commands/diagnostics.rs:1943–1963` |
| `performance/report.json`, `frames/report.json`, `diagnostics/crashes.json` | `cli/src/commands/diagnostics.rs:544–549`, `:956–961`, `:2628–2633` |
| `diagnostics/<service>-<stamp>.txt`, `logs/*-<stamp>.txt`, `diagnostics/metadata-<stamp>.json` | `diag/src/collect.rs:133–266` |
| `diagnostics/<service>.txt` | `cli/src/commands/diagnostics.rs:2678–2683` |
| `screens/baseline-<name>.png`, `screens/baseline-current.png`, `visual/*.png` | `cli/src/commands/diagnostics.rs:1463–1470`, `:1576–1581`, `:95–96` |

State files: `<state>/logcat/<session>.json` (`diag/src/logcat.rs:604–609`),
`<state>/recordings/<session>.json` (`diag/src/capture.rs:251–256`) and
`<state>/logcat-redact/<session>.json` (`cli/src/commands/diagnostics.rs:1870–1885`). Session keys are
sanitised to ASCII alphanumeric/`-`/`_` (`diag/src/logcat.rs:884–895`, `diag/src/capture.rs:636–647`).

Exit codes used here: `E_SCREEN_OFF`/`E_SESSION_OWNERSHIP_MISMATCH` = 4, `E_UI_ASSERTION_FAILED` = 7,
`E_PERFORMANCE_REGRESSION` = 11 (`core/src/error.rs:76–121`); warning-only exit 10 is set explicitly by
the CLI (`cli/src/commands/diagnostics.rs:434–436`, `:570–572`, `:735–747`).

## Invariants and safety

1. **Nulls, never inferred zero.** gfxinfo/health/cpuinfo parsers return `Option::None` plus a reason;
   `frames.rs:291–310`, `performance.rs:845–866`, `health.rs:425–541` are the canonical examples.
2. **No jank percentage from a small sample.** Both parsers null the percentage below 30 frames
   (`diag/src/performance.rs:21`, `:857–863`; `diag/src/frames.rs:302–308`) and the CLI renderer refuses
   to display one (`cli/src/commands/diagnostics.rs:603–610`).
3. **Bounded samples and artifacts.** Line/byte caps, 128 histogram buckets, 200 crash events, 100
   alarms, 4,000-character excerpts, 900 launch frames and 512 MiB launch artifacts are all hard
   constants (`diag/src/frames.rs:22`, `diag/src/logcat.rs:16–17`, `:535`, `diag/src/alarms.rs:190`,
   `diag/src/jobs.rs:262`, `diag/src/capture_launch.rs:47–52`).
4. **Screen off is a hard error.** `E_SCREEN_OFF` is returned by pure preflight before any device
   interaction; waking is opt-in only (`diag/src/performance.rs:765–796`).
5. **Physical app-control consent.** `capture launch` and `diagnostics performance` call
   `Risk::AppControl` on physical devices; dry runs never reach the gate
   (`cli/src/commands/diagnostics.rs:507–516`, `:1078–1083`). Doze/time/airplane mutations require
   `--yes` (`diag/src/device_state.rs:111–119`, `:427–439`, `:597–611`).
6. **No secrets in findings.** Secret scanners return category-derived previews only
   (`core/src/redact.rs:43–84`); text artifacts are redacted by `RunContext::write_text_artifact`
   (`core/src/run.rs:716–725`); extra logcat prefixes are persisted before capture starts
   (`cli/src/commands/diagnostics.rs:2371–2392`).
7. **Ownership and run scoping.** Stop operations verify `state.run_id == run.run_id`
   (`diag/src/logcat.rs:762–771`, `diag/src/capture.rs:465–475`); a recording finalises a run only when
   AndroidForge created it implicitly (`diag/src/capture.rs:211–214`).
8. **Best-effort probes are labelled.** Crash, alarm, job and notification parsers set
   `best_effort: true` and preserve raw dumps for manual inspection
   (`diag/src/logcat.rs:535–547`, `diag/src/alarms.rs:60–73`, `diag/src/jobs.rs:337–345`,
   `diag/src/notifications.rs:617–623`).

## Tests covering this area

| Area | Tests (`file:line`) |
| --- | --- |
| Performance parsers | `diag/src/performance.rs:1356–1424` (am start, gfxinfo, meminfo, cpuinfo, proc stat); `:1433–1482` (one-frame, absent pid, stale window fixtures); `:1484–1549` (screen-off, defaults, quality warning). |
| Frames/gfxinfo | `diag/src/frames.rs:587–722` (typical/one-frame/missing/legacy/histogram/serialisation); `:724–864` (comparison pass/regression/unknown/non-comparable). |
| Launch capture | `diag/src/capture_launch.rs:1135–1183` (focus and UI-package first frame); `:1185–1239` (timeout, white/black counts); `:1249–1295` (colour tolerance, no-splash); `:1297–1386` (artifact/frame bounds, oversize, cancellation); `:1388–1426` (defaults, clamp). |
| Capture | `diag/src/capture.rs:725–785` (duration origin, PNG endianness, key sanitisation, remote identity). |
| Logcat | `diag/src/logcat.rs:913–1009` (package/pid filter, threadtime parsing, byte-cap completeness, event crash, ANR). |
| Health | `diag/src/health.rs:608–670` (battery, thermal, storage, memory, network/screen). |
| Device state | `diag/src/device_state.rs:797–821` (doze, battery, bucket mapping). |
| Alarms / jobs / notifications | `diag/src/alarms.rs:205–227`; `diag/src/jobs.rs:375–420`; `diag/src/notifications.rs:700–757`. |
| Collect / secrets | `diag/src/collect.rs` has no dedicated unit test; `diag/src/secrets.rs:32–87` covers provider shapes, non-secrets and redaction round-trip; `core/src/redact.rs:380–412` covers default patterns. |
| CLI handlers | `cli/src/commands/diagnostics.rs:2760–2843` (watch filters); `:2866–2887` (insufficient jank not printed as 100%); `:2895–2974` (frames thresholds, exit codes, comparison); `:2976–3021` (launch flag mapping); `:3036–3067` (colour sampling). |

## BUGS / RISKS

Findings are confirmed from source; none required running a device or a build.

| ID | Severity | Finding and evidence |
| --- | --- | --- |
| B1 | Medium | **Doc mismatch / result redaction gap.** `ARCHITECTURE.md` ("Redaction") claims report strings pass through the default redactor, but `collect` redacts only `logcat.preview`/`logcat.raw` (`diag/src/collect.rs:129–147`). `CollectionResult.crashes` and `focused_nodes` (`diag/src/collect.rs:36`, `:40`, `:123`, `:177–195`, `:326–342`) and `CrashReport.evidence` (`diag/src/logcat.rs:141–160`) are serialised unredacted into the JSON envelope (`cli/src/commands/diagnostics.rs:430`, `:2634–2636`). Artifacts on disk *are* redacted (`core/src/run.rs:716–725`), so the exposure is limited to stdout/`--json` consumers. |
| B2 | Medium | **`capture launch` assertion failure drops artifact references.** On assertion error the CLI returns `Err` with context only (`cli/src/commands/diagnostics.rs:1114–1122`) and never calls `.with_artifacts(...)`, although PNGs were already written (`diag/src/capture_launch.rs:923–937`, `cli/src/commands/diagnostics.rs:1124–1135`). Compare the frames regression path, which does attach them (`cli/src/commands/diagnostics.rs:996`). |
| B3 | Medium | **Remote recording PID fallback is weak.** When `/proc/<pid>/cmdline` is unreadable, a process name of `screenrecord` alone is accepted as verified without matching the recording path (`diag/src/capture.rs:675–681`); that identity then receives `kill -2` (`diag/src/capture.rs:478–493`). A PID reuse race could signal an unrelated recorder. |
| B4 | Medium | **Notification text is not redacted in the envelope.** `list` requests `dumpsys notification --noredact` (`diag/src/notifications.rs:148–174`) and returns parsed `title`/`text` directly (`cli/src/commands/system.rs:63–90`). This is outside the audited CLI file but is the practical contract of the in-scope parser (`diag/src/notifications.rs:512–624`). |
| R5 | Low | **Screen state `None` continues.** `screen_preflight` only fails on `Some(false)` (`diag/src/performance.rs:773–786`), so an unreadable display state still permits a measurement whose jank evidence may be invalid. |
| R6 | Low | **Failure-bundle error path is effectively dead.** `collect_diagnostics` (`diag/src/collect.rs:74–280`) funnels every collector failure into `warnings` and never uses `?`, so the `Err` branch of `capture_failure_bundle` (`diag/src/collect.rs:313–323`) cannot be reached; degraded bundles are silent to callers that only inspect `is_err()`. |
| R7 | Low | **`frames_human` percentage expression is misleading.** `FramesSample::jank_percent()` already returns a percentage, yet the renderer computes `(percent * 100.0).round() / 100.0` (`cli/src/commands/diagnostics.rs:777–781`), which is only a two-decimal rounding. Harmless today, fragile if the unit changes. |
| R8 | Low | **`df` selection assumes one data row.** `parse_storage` takes the last line with ≥4 numeric fields (`diag/src/health.rs:493–509`); a multi-mount `df -k /data` response would report the wrong filesystem. |
| R9 | Low | **Doc scope is stale.** `ARCHITECTURE.md:16–17` describes this crate as "Screenshots, recordings, logcat lifecycle, crashes/ANRs, dumpsys, failure bundle" but it also owns performance/jank/CPU, frames, capture-launch, health, device state, jobs, alarms, notifications and secret scanning (`diag/src/lib.rs:16–61`). |

## Cross-references to sibling architecture docs

At the time of this audit `docs/architecture/` contains `01-workspace-build-release.md` and this
file; other workstreams are landing in parallel. The intended connection map (verify against files
as they appear):

- **Workspace/build/release** (`docs/architecture/01-workspace-build-release.md`) — this crate's
  inclusion in both binaries, workspace dependency versions and CI gates; no diagnostics-specific
  release behaviour.
- **Core, errors and runs/reports** — exit codes `E_SCREEN_OFF`/`E_UI_ASSERTION_FAILED`/
  `E_PERFORMANCE_REGRESSION` (`core/src/error.rs:76–121`), `RunContext` artifact/redaction contract
  (`core/src/run.rs:695–744`) and envelope schema (`core/src/output.rs:10–45`).
- **ADB/process layer** — `exec_out_args`, `shell_args` caps, detached processes and Windows
  process-tree kill used by `diag/src/capture.rs`, `diag/src/logcat.rs` and
  `diag/src/capture_launch.rs`.
- **UI layer** — PNG decoding and colour helpers from `androidforge_ui::visual`/`color`
  (`diag/src/capture_launch.rs:32`, `:601–604`) and hierarchy parsing used by `diag/src/collect.rs`.
- **CLI/output contract** — clap arg structs in `cli/src/cli.rs:1757–2234` and command dispatch in
  `cli/src/commands/mod.rs:418–434`; `--json`, `--fields`, `--stats` and exit-code mapping.
- **Schemas/evidence** — generated schema/docs registry and the `doctor` file inventory; every
  report shape in this document carries `schema_version: 1`.
- **Automation/agent loop** — `report bundle` reuse of the secret scanner
  (`cli/src/commands/bundle.rs:20`, `:887`) and health preflight in `agent matrix`
  (`cli/src/commands/matrix.rs:15–16`, `:446`).

## How to extend safely

1. **New gfxinfo counter:** add an `Option` field with serde default/alias to `FramesSample`
   (`diag/src/frames.rs:68–141`), parse it in `parse_frames_gfxinfo_with` (`diag/src/frames.rs:263–312`),
   keep `FRAMES_SCHEMA_VERSION = 1` for additive fields, and add a fixture-driven test under
   `diag/src/frames.rs:576–585`.
2. **New metric or parser:** keep it pure and null-preserving, return an explicit reason when input is
   missing, and re-export from `diag/src/lib.rs:16–61`. Do not change an existing field from `Option`
   to a concrete number — that breaks the no-inferred-value invariant.
3. **New sample-based metric:** apply a quality floor comparable to `DEFAULT_MIN_FRAMES = 30`, add a
   status field, and surface it through `SampleQuality` (`diag/src/performance.rs:201–208`,
   `:734–758`) so a single bad sample cannot look like a measurement.
4. **New bounded artifact:** define absolute and default caps as constants (pattern at
   `diag/src/capture_launch.rs:37–58`), clamp in an `effective_limits`-style function with warnings
   (`diag/src/capture_launch.rs:749–815`), and add a test that proves the bound is enforced.
5. **New state-changing operation:** require an explicit confirmation flag, re-read state and fail if
   the device did not accept it (pattern at `diag/src/device_state.rs:256–303`), and add the
   `Risk::AppControl` gate in the CLI if it launches or force-stops an app
   (`cli/src/commands/diagnostics.rs:507–516`).
6. **New log text surface:** pass it through the caller's `Redactor` before putting it in a
   `CommandSuccess.result`, not only through `RunContext::write_text_artifact`; this closes B1/B4 for
   new code.
7. **New command:** add the clap arg struct in `cli/src/cli.rs`, dispatch from
   `cli/src/commands/diagnostics.rs:363–383` (or `capture` at `:39–49`), use `execute_in_run!` for
   run-scoped commands and `RunScope::begin`/`finish_success_held` for start/stop pairs, and add CLI
   unit tests beside the handler.
8. **Before editing:** re-read `AGENTS.md`; no test campaign may run in the primary session, and any
   device-verification work must be delegated with the mandated `#high` model. This document was
   produced read-only and did not run tests or touch devices.
