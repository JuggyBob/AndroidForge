# AndroidForge — Full Architecture Synthesis

**Date:** 2026-11-29
**Main internal workspace:** `A:\Projects\Active\AndroidForge`
**Scope:** synthesis of the complete 15-file `docs/architecture/` area set plus the root `ARCHITECTURE.md`.

> ## ⚠ WARNING — EXPLANATORY, NOT AUTHORITATIVE
>
> **These documents explain the system; they are not the source of truth.** The actual Rust/TOML/JSON/YAML/PS1 code wins on every discrepancy. Docs can be stale — line anchors drift, counts change, and several area files were written while siblings were still being created (some still claim the directory is "empty"). Before acting on any claim here, open the cited code. The canonical high-level overview is the root [`ARCHITECTURE.md`](../ARCHITECTURE.md) (313 lines); there is **no** `docs/ARCHITECTURE.md`. No code, build, test, device, or commit operation was performed to produce this synthesis.

---

## How to use this

- **Future agents:** start here for the map, then open the specific area file listed in the [area index](#architecture-area-index-15-files). Use the area file's `file:line` anchors as *leads*, and verify against live source before changing anything. Never treat a doc statement as an executable contract.
- **Maintainers:** use the [consolidated bug/risk register](#consolidated-bugsrisks-register) as a review queue, starting with the [High/Medium shortlist](#inspect-these-first). When you fix code, update the owning area file and this synthesis in the same change.
- **Contributors:** read the [cross-cutting contracts](#cross-cutting-contracts) before adding commands, schemas, flags, artifacts, or MCP tools — most release gates and safety invariants live there, not in feature code. Follow the "How to extend safely" notes in each area file.
- **Read-only rule:** this file, like the 15 area files, is documentation. It does not authorize builds, device mutation, or physical tests. Any verification campaign must be delegated per `AGENTS.md` with the mandated `opencode-go/hy4-flash-free#high` subagent model.

---

## System at a glance

### Purpose and supported deployment shape

AndroidForge is a **single-process, no-daemon Rust CLI plus a separate native desktop cockpit**. Each CLI invocation discovers configuration, claims or checks a session, performs bounded work, records evidence in a run, emits one JSON envelope (or human text), and exits. Long-lived work (emulators, screen recordings, continuous logcat, mock servers) is represented by **explicit managed subprocesses** with state files and `status`/`stop` commands — never by a resident daemon.

Primary deployment is **Windows x86_64**: a per-user Inno Setup installer (`androidforge-windows-x86_64-setup.exe`), a portable desktop ZIP, a CLI-only ZIP consumed by desktop repair, an optional screenshot ZIP, and `SHA256SUMS.txt`. Scoop manifest support exists but is not published to an official bucket. CI runs most jobs on `windows-latest` (supply-chain `cargo deny` on `ubuntu-latest`); the code contains Unix paths, but the desktop process-group kill path is Windows-shaped (see H-4). The toolchain is floating `stable` with MSRV `1.95`; release artifacts are unsigned and SmartScreen warnings are expected. The desktop uses egui/eframe 0.37 with glow — no WebView, JS, Node, or browser frontend, and no network service of its own. [01](../architecture/01-workspace-build-release.md), [12](../architecture/12-cli-entry-output.md), [15](../architecture/15-desktop-tests-support.md).

### Binary and crate map

| # | Crate / binary | Role | Owning area doc |
| ---: | --- | --- | --- |
| 1 | `androidforge-cli` (bin `androidforge`) | argv preprocessing, clap tree, dispatch, output envelope, `CliContext`, run scope, all command handlers, MCP server | [12](./architecture/12-cli-entry-output.md), [13](./architecture/13-cli-session-device-build-report.md), [14](./architecture/14-cli-app-ui-diagnostics-mcp.md) |
| 2 | `androidforge-core` | errors/exit codes, config, paths, sessions/locks, runs/reports, artifacts, redaction, retry, diagnosis, recurrence, analysis, toolchain | [02](./architecture/02-core-foundation.md), [03](./architecture/03-core-state-runs.md) |
| 3 | `androidforge-process` | bounded foreground execution, byte-accurate capture, timeouts, `kill_tree`, detached children, shell quoting, encoding | [04](./architecture/04-process-adb.md) |
| 4 | `androidforge-adb` | ADB argv construction, device parsing, shell/exec-out/pull/push, wireless pairing, reverse, error mapping | [04](./architecture/04-process-adb.md) |
| 5 | `androidforge-emulator` | AVD inventory/creation, port allocation, headless launch/boot/stop, snapshots, device preparation and restore | [05](./architecture/05-emulator-avd.md) |
| 6 | `androidforge-app` | APK inspection/verification, artifact splitting, install state machine, app status/process probes, files/data transfer, permissions/AppOps | [06](./architecture/06-app-apk.md) |
| 7 | `androidforge-ui` | hierarchy XML, selectors, stable `el-` refs, `UiManager`, a11y/colour/PNG primitives | [07](./architecture/07-ui-core.md), [08](./architecture/08-observation-bounds-a11y-visual.md) |
| 8 | `androidforge-diagnostics` | performance/jank/CPU, gfxinfo frames, launch capture, screenshots/recordings, logcat/crash/ANR, health, device state, failure bundles, secret scanning | [09](./architecture/09-diagnostics-core.md) |
| 9 | `androidforge-automation` | fixtures, hooks, conformance, scenarios, Maestro/instrumentation, external `run --`, JUnit, agent test pieces | [11](./architecture/11-automation.md) |
| 10 | `androidforge-test-support` (bin `fake-android-tool`) | test-only placeholder; currently unused | [15](./architecture/15-desktop-tests-support.md) |
| 11 | `androidforge-desktop` (bin `androidforge-desktop`) | egui cockpit: CLI locator/runner, compatibility probe, typed models, evidence viewer, process manager, updater, 15 views | [15](./architecture/15-desktop-tests-support.md) |

All members inherit `version = "1.1.0"`, `edition = "2024"`, `rust-version = "1.95"`, MIT, and `publish = false`. The release profile uses `codegen-units = 1`, `lto = "thin"`, `strip = true`. [01](./architecture/01-workspace-build-release.md).

### Dependency layering

`cli` is the sole composition root. Feature crates depend inward on `core`, `process`, `adb` and each other only in the direction of their responsibility; **no feature crate depends on `cli`**, and the cycle `cli → adb → process → core` exists only for error types. `process` depends on `tokio`/`thiserror` only. `desktop` depends on **none** of the runtime feature crates and talks to the CLI exclusively via argv/JSON. `androidforge-test-support` has no dependencies. The graph is acyclic and checked by a `genericity` test that scans every runtime crate for app-specific tokens. [01](./architecture/01-workspace-build-release.md), [21 of root ARCHITECTURE.md](../ARCHITECTURE.md).

### Where state, artifacts, schemas and config live

| Concern | Location / rule | Source |
| --- | --- | --- |
| Global config | `ANDROIDFORGE_HOME` → `ANDROIDFORGE_CONFIG_DIR` → `%APPDATA%/AndroidForge` → XDG/HOME fallbacks; `config.toml` | [02](./architecture/02-core-foundation.md) |
| State root | `ANDROIDFORGE_HOME/state` → `ANDROIDFORGE_STATE_DIR` → `%LOCALAPPDATA%/AndroidForge` → XDG/HOME fallbacks | [02](./architecture/02-core-foundation.md) |
| Sessions/locks | `<state>/sessions/<id>/session.json`, `<state>/locks/.global.lock`, `<state>/locks/devices/<sanitized-serial>.json`, `<project>/.androidforge/current-session` | [03](./architecture/03-core-state-runs.md) |
| Runs/evidence | `<project>/.artifacts/runs/<token>_<slug>/{report.json,metadata.json,manifest.json,events.ndjson,…}` | [03](./architecture/03-core-state-runs.md) |
| Observations | `<state>/observations/<session>/<token>.json` plus raw `.xml`, default retention 20, 24 h expiry | [08](./architecture/08-observation-bounds-a11y-visual.md) |
| Managed subprocess state | `<state>/tools/maestro/…`, `<state>/logcat/<session>.json`, `<state>/recordings/<session>.json`, `<state>/agent-tests/…`, `<state>/observations/…` | [03](./architecture/03-core-state-runs.md), [09](./architecture/09-diagnostics-core.md) |
| Schemas | `schema/*.json` — **38** files confirmed in this checkout; embedded into the CLI via `include_str!` in `doctor.rs:1634–1789`; no runtime `schema/` directory needed | [01](./architecture/01-workspace-build-release.md) |
| Config precedence (actual) | core merges global → project (`config.rs:475-493`); CLI/profile layer applied later in `cli.rs`/`main.rs` | [02](./architecture/02-core-foundation.md) |
| Project discovery | `.androidforge/project.toml` → legacy `.androidforge/config.toml` → root `project.toml` containing `adapter_version` | [02](./architecture/02-core-foundation.md) |
| Generated distributions | `dist/` is generated and gitignored; rebuilt from `target/release` on every `v*` tag | [01](./architecture/01-workspace-build-release.md) |

---

## End-to-end flows

### 1. CLI invocation and envelope

`main()` spawns a 32 MiB-stack thread with a current-thread Tokio runtime. `run()` reads raw `--json`/`--jsonl`/`--stats` before parsing, calls `preprocess()` for the two/three unambiguous argv rewrites (`run <not-subcommand>`→`run exec`, `diagnostics logcat <not-subcommand>`→`tail`, trailing `adb --json` relocation), parses clap, handles `mcp serve`/`logcat watch`/`run events` as early streaming paths, then builds `OutputOptions`, dispatches via `commands::execute()`, and emits one envelope. Every output field is presentation-only; default output is byte-compatible with the pre-profile CLI. [12](./architecture/12-cli-entry-output.md).

### 2. Session and device ownership

A global `fs2` exclusive lock serializes multi-file transitions; a per-device lock file records the owning session. A different live session gets `E_DEVICE_BUSY` with alternatives; unreadable locks are never deleted; legacy `%XX` and `_` serial encodings are both checked; terminal owners are reclaimable only through explicit `session gc --reclaim`. `session ensure` adds a per-identity `EnsureLock` and reuses only same-owner/project/profile sessions. Heartbeats are advisory; leases never change ownership. Emulators are always allowed; physical mutations require a scoped flag. [03](./architecture/03-core-state-runs.md), [13](./architecture/13-cli-session-device-build-report.md).

### 3. UI observation, action and refs

`ui observe` takes one `uiautomator dump`, reads focus/size/boot id, allocates an `obs-` token under a `StateLock`, stores a compact projection, and assigns `el-<hex>` refs from the shared `v2|path|class|package|masked-text|…|bounds|role` SHA-256 formula (token deliberately **excluded**). `--ref` actions require `--expect-token` and resolve through `resolve_element_reference` (token load, boot/device/session checks, actionability). Dispatch happens exactly once against a fresh hierarchy; postconditions only re-observe; an `ActionReceipt` classifies the effect with fixed precedence. Stale/identity-changed nodes fail closed with no coordinate fallback. [07](./architecture/07-ui-core.md), [08](./architecture/08-observation-bounds-a11y-visual.md).

### 4. Install / build / launch

`build` runs a configured argv (no Gradle invocation), bounds and redacts the log, resolves an APK deterministically, and optionally calls the same audited `install_request`/`launch_request` used by `app` and scenarios. `app install` inspects with aapt2/apksigner, checks certificate policy, skips only on a proven byte-equivalent base with unambiguous splits, gates `Risk::Install` on physical devices, and records `build/install-identity.json` plus session build metadata. `--fresh --yes` is the only automatic uninstall; signature mismatch is diagnosed, never auto-uninstalled. OEM confirmation is opt-in and taps exactly one matched button. [06](./architecture/06-app-apk.md), [13](./architecture/13-cli-session-device-build-report.md), [14](./architecture/14-cli-app-ui-diagnostics-mcp.md).

### 5. Run / report / evidence

`execute_in_run!` resolves an explicit `--run`/`ANDROIDFORGE_RUN_ID`, the session's active run, or creates an implicit run; it starts a step, executes, and finalizes implicit runs (explicit runs are saved, not closed). `RunContext` writes `report.json`/`metadata.json`, redacts text, appends NDJSON events, and writes `manifest.json` last with SHA-256 per file. `run start`/`run end` manage long explicit runs; `report` covers list/show/reconcile/compare/flaky/explain/history/recurrences/prune/bundle. `report bundle` plans payloads under caps, refuses suspected secrets when `--redact-secrets`, builds the ZIP in memory, and reopens it to verify checksums. [03](./architecture/03-core-state-runs.md), [13](./architecture/13-cli-session-device-build-report.md).

### 6. Diagnostics / capture

`diagnostics collect`, `performance`, `frames`, logcat tail/peek/query/watch/start/stop/status, `crashes`, `inspect`, and `capture screenshot|frame|launch|baseline|record` share one diagnostics crate. Metrics are null-preserving; jank percentages are suppressed below 30 frames; CPU samples are validity-checked; recordings cap at 180 s with verified remote PID; logcat streams are detached, redacted in place, and ownership-checked on stop. Result JSON uses warning exit 10 and regression exit 11. [09](./architecture/09-diagnostics-core.md), [14](./architecture/14-cli-app-ui-diagnostics-mcp.md).

### 7. Automation / scenario

Fixtures are project-authored state programs (JSON/TOML, templates, declarative prefs/history/installed version) gated by confirmation and `Risk::Data`; hooks are named config-defined triggers with optional postconditions; conformance is a thin manifest with script/Maestro/fixture flow and expectations. Scenarios are **allowlisted wrappers** over 11 audited operations — no shell, raw adb, or exec step — and use one `RunScope` with NDJSON iteration events. `agent test` is an explicit stage machine that never passes `--fresh`, clears data, or uninstalls; `agent matrix` fans out to child `agent test --parallel 1` processes with file-backed output. [11](./architecture/11-automation.md).

### 8. MCP server

`mcp serve` is a bounded stdio JSON-RPC server (16 MiB request lines, 600 s child timeout). Tools come from a curated catalog plus generated catalog leaves; `adb`, `run exec`, and `mcp serve` are hidden. All six `--allow-physical-*` flags are stripped from advertised schemas and argv; destructive/device-mutation generated tools require `confirm=true` before `--yes`. `call_tool` validates names against advertised definitions before constructing argv. [12](./architecture/12-cli-entry-output.md), [14](./architecture/14-cli-app-ui-diagnostics-mcp.md).

### 9. Desktop cockpit

The desktop locates the CLI (configured path → adjacent binary → workspace targets → install dirs → PATH), probes exact version equality plus `schema list`, then fans out read-only refreshes over typed envelopes. All actions build argv arrays and run CLI child processes on worker threads; the UI only drains `mpsc` events. Destructive intents go through `ConfirmAction`; cancellable operations (install/fixture/conformance/hook) kill process trees deepest-first but never call `session stop`, and unfinished runs are reconciled as `cancelled`. Update/repair verifies `SHA256SUMS.txt`, stages a version-checked binary, then backs up and rolls back on failure. [15](./architecture/15-desktop-tests-support.md).

---

## Architecture area index (15 files)

Every file below was read in full; links are relative to `docs/architecture/`.

| # | Area document | What it covers (summary) | Key directories / files | Bugs / risks headline |
| ---: | --- | --- | --- | --- |
| 01 | [01-workspace-build-release.md](./architecture/01-workspace-build-release.md) | Workspace manifest and lockfile, toolchain/license policy, six CI jobs, tag-triggered release workflow, Windows packaging (package.ps1, Inno Setup, Scoop), the 38-schema registry and `dist/` conventions, version/exit-code/count gates and asset-hash behavior. Anchors every claim to source and treats release notes/ledgers as claims to verify. Also documents the five-layer version-derivation map and the release hash gate that binds five assets to the notes table. | `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `deny.toml`, `.github/workflows/{ci,release}.yml`, `packaging/**`, `dist/**`, `schema/**`, `doctor.rs`, `catalog.rs`, `error.rs`, `desktop/src/backend/{compatibility,update}.rs` | **18 findings** (8 Medium, 10 Low): duplicated 219/221/38 gates, unanchored local version regex, floating toolchain, four ignored advisories, tag release with no CI dependency, unsigned assets; no High. |
| 02 | [02-core-foundation.md](./architecture/02-core-foundation.md) | Shared foundation of `androidforge-core`: table-driven `ErrorCode` (74 variants), config schema/defaults/merge/validation, `ForgePaths`, shared models, JSON envelope and output pipeline, secret redaction/scanning, plus atomic writes, artifact safety, bounded retries, tool discovery and pinned Maestro. Documents exit-code families 2–130 and the drift test that machine-checks `EXIT_CODES.md`. | `core/src/{lib,error,config,paths,model,output,redact,artifact,util,retry,maestro,toolchain}.rs`, `schema/androidforge.schema.json`, `EXIT_CODES.md` | **11 risks, no confirmed functional bug**: envelope `additionalProperties:false`, unknown ErrorCode deserialization, 1 MiB/100-finding secret-scan cap; remaining are doc drift and defense-in-depth gaps. |
| 03 | [03-core-state-runs.md](./architecture/03-core-state-runs.md) | Stateful half of core: session records/state machine, global and per-device locks, leases/heartbeat/GC, run/report/metadata schemas and lifecycle, `events.ndjson`, artifacts/manifests, comparison/performance budgets, flakiness, recurrence memory, deterministic diagnosis, retry policy and Maestro metadata. Explains the fail-closed lock rules and conservative resolution proof. | `core/src/{session,run,diagnosis,analysis,recurrence,util,artifact,retry,maestro}.rs` | **7 risks, none High/Critical**: manifest can lag event log, terminal immutability caller-enforced, inconsistent lock grace, lexicographic timestamp ordering; one informational comparability note. |
| 04 | [04-process-adb.md](./architecture/04-process-adb.md) | Both process-owning crates in full: `CommandSpec`/`Runner`, bounded capture, `kill_tree`, detached children with Windows handle clearing, POSIX shell quoting, lossy decoding; ADB argv construction, per-method timeouts/caps, device parsing, wireless pair/connect, redaction, error mapping. Includes a method-by-method ADB argv/timeout/cap table. | `process/src/{runner,process_util,detached,shell,encoding}.rs`, `adb/src/{client,devices}.rs`, `cli/src/context.rs`, `app/src/files.rs` | **12 findings, 2 High**: silent failure of `shell_args_with_stdin` on non-zero exit, and device-controlled `ro.kernel.qemu=1` promoting a physical device to Emulator to bypass the consent gate; four Medium including pairing-code and handle-clearing hazards. |
| 05 | [05-emulator-avd.md](./architecture/05-emulator-avd.md) | `androidforge-emulator` plus CLI wiring for `avd`, `ports`, `emulator`, `snapshot`, `doctor --capacity`: two-source AVD inventory, validated `avdmanager create`, safe even-port allocation with ADB/live-session occupancy union, headless launch/boot/stop with image-verified kill, snapshot console protocol, prepare/restore with record-before-mutate, conservative host-capacity estimates. | `emulator/src/{avd,port,manager,prepare}.rs`, `cli/src/commands/{session,devices,doctor}.rs`, `core/src/session.rs` | **9 risks, no confirmed bugs**: reservation-to-spawn gap and exit-based create success (both Medium); seven Low/Info including best-effort gRPC/snapshot restores and serial parsing asymmetry. |
| 06 | [06-app-apk.md](./architecture/06-app-apk.md) | `androidforge-app` in full: aapt2/apksigner inspection, split/`.apks` artifact loading with size/path hardening, the eight-stage install state machine, three-valued identity comparison, force-stop/new-PID verified launch, app status probes, data/file transfer with debuggability checks, and the OEM confirmation driver. End-to-end ownership boundary between library and CLI is explicit. | `app/src/{apk,artifact,install,diff,package,files,permissions,appops}.rs`, `cli/src/commands/{app,apk}.rs`, `tests/safety.rs` | **12 findings** (3 confirmed defects, 9 risks): Medium OEM substring matcher can tap "Don't install"; state-changing launch retry contradicts the no-retry contract; rest are bounded-transfer/identity-conservatism risks. |
| 07 | [07-ui-core.md](./architecture/07-ui-core.md) | Read-only UI core and dispatch layer: XML→node model, 21-field selector resolution with ambiguity gate, `el-` ref formula and `NodeExpectation` identity proofs, `UiManager` dump recovery/tap/text/wait/scroll flows, receipts/postconditions, and UI error-code mapping. Explicitly documents that password masking is not enforced at every output boundary. | `ui/src/{lib,hierarchy,selector,reference,manager}.rs`, `cli/src/commands/{observation,receipt,ui}.rs`, `core/src/{error,output}.rs` | **10 findings, no failing-test bug**: three Medium (password text in `FindResult`, typed secrets in error context, read-only dump running `pkill -9`) and one confirmed root-doc drift on ref material; six Low. |
| 08 | [08-observation-bounds-a11y-visual.md](./architecture/08-observation-bounds-a11y-visual.md) | Evidence layer: compact observations and tokens, refs, semantic diff with bounds-stability filtering, action receipts, structural/WCAG a11y audit, colour sampling, PNG decoding, screenshot diff and named baselines. Documents seven schemas and the two-pass retention invariant that never evicts the new token. | `cli/src/commands/{observation,receipt,visual,visual_baseline}.rs`, `ui/src/{a11y,color,visual}.rs`, `schema/{observation,action-receipt,ui-wait,a11y,visual-diff,visual-baseline,ui-diff}.schema.json` | **7 findings**: one confirmed Medium doc defect (root ref-token claim, duplicates doc 07) and six Low (two PNG decoders, unchecked region arithmetic, cap-derived counts, inconsistent `--region` grammar). |
| 09 | [09-diagnostics-core.md](./architecture/09-diagnostics-core.md) | Full diagnostics crate: performance/jank/CPU with sample floors and validity checks, gfxinfo frame parsing and comparison, bounded launch first-frame capture, screenshots/recordings, logcat/crash/ANR, health, device state, alarms/jobs/notifications, failure bundles and secret scanning; plus the CLI composition root and artifact naming table. | `diagnostics/src/*.rs` (13 modules), `diagnostics/tests/fixtures/frames/**`, `cli/src/commands/diagnostics.rs`, `core/src/redact.rs` | **9 findings, all confirmed from source**: four Medium (result redaction gap, assertion failure dropping artifact refs, weak recording PID verification, unredacted notification text) and five Low. |
| 10 | [10-device-services-network.md](./architecture/10-device-services-network.md) | Device service commands (notifications, jobs, alarms, permissions, AppOps, Doze/standby/battery/time), all network state commands and profiles/`adb reverse`/restore, the bounded loopback-only mock HTTP(S) server with named scenarios, scenario-control bridge and host-only device-tag store. Includes the network risk assignment matrix. | `cli/src/commands/{system,mock,scenario,devices,diagnostics}.rs`, `context.rs`, `catalog.rs`, `mcp.rs`, `diagnostics/src/{notifications,jobs,alarms,device_state}.rs`, `app/src/{permissions,appops}.rs`, `schema/network-mock*.json` | **8 findings**: three bugs (Medium `time restore` key-scope error, two Low) and five risks (Medium leaked mock reverse mapping; notification redaction duplicates doc 09; two Info). |
| 11 | [11-automation.md](./architecture/11-automation.md) | `androidforge-automation` in full plus CLI wiring: fixture manifests and declarative state, hooks with postconditions, conformance flows, allowlisted scenario runner with flake math, `run --` external process wrapper and environment contract, Maestro/instrumentation, JUnit import, and the `agent test` stage machine. Contrasts project-authored fixtures with allowlisted scenarios. | `automation/src/{fixture,hook,conformance,scenario,external,maestro,instrumentation}.rs`, `cli/src/commands/{automation,scenario,agent}.rs`, `cli/src/junit.rs` | **10 findings**: two confirmed Medium (conformance fixture flows cannot apply declarative state; unbounded `repeat.count`) and eight Low including env-spoofing and shallow JUnit counting (duplicated in doc 14). |
| 12 | [12-cli-entry-output.md](./architecture/12-cli-entry-output.md) | CLI infrastructure: process entry/argv preprocessing, clap tree and global flags, dispatch and canonical names, `CliContext` resolution and physical gates, full/compact/brief planner with `--jsonl`/`--fields`/`--stats`, run scope, shared helpers, catalog and the MCP server/dispatch skeleton (generation internals deferred to doc 14). | `cli/src/{main,cli,context,compact,run_scope}.rs`, `cli/src/commands/{mod,common,catalog,context,mcp}.rs`, `core/src/output.rs` | **9 findings**: two confirmed bugs (Medium streaming commands ignore presentation flags, Low incomplete flag inventory) and seven risks, including Medium curated MCP safety-class default. |
| 13 | [13-cli-session-device-build-report.md](./architecture/13-cli-session-device-build-report.md) | Eleven CLI handler files: session/AVD/port/emulator/snapshot, devices/device, matrix, build, doctor, maintenance, report, bundle, apk, artifacts. Covers entry points, flag semantics, state machines, run/log integration, result shapes, gates, error mapping and retention/bundle safety patterns. Internal primitives are cross-referenced, not duplicated. | `cli/src/commands/{session,devices,device,matrix,build,doctor,maintenance,report,bundle,apk,artifacts}.rs` | **10 findings**: three bugs (two Medium: matrix releases reused sessions; `report prune` trusts recorded paths; one Low ignored `--timeout`) and seven Low risks. |
| 14 | [14-cli-app-ui-diagnostics-mcp.md](./architecture/14-cli-app-ui-diagnostics-mcp.md) | CLI composition handlers for app, UI/OCR, diagnostics/capture, mock, device shell/input, scenario, agent, JUnit import and the MCP server/tool catalog/argv mapping. Focused on wiring, flags, result shapes, safety classes and MCP confirm/physical-flag policy. | `cli/src/commands/{app,ui,ocr,diagnostics,mock,device,scenario,agent,mcp}.rs`, `cli/src/junit.rs`, `cli/src/commands/catalog.rs` | **9 findings**: one High (MCP `run_cli` pipe-join hang), four Medium (text forwarded twice, two catalog/MCP confirm mismatches, `logcat stop` finalizing caller runs), three Low (after dedup with doc 11). |
| 15 | [15-desktop-tests-support.md](./architecture/15-desktop-tests-support.md) | Full desktop app (egui/eframe, state, backend CLI runner/locator/process manager/update/evidence/project, 15 views, smoke harness), `androidforge-test-support`, Rust integration/schema test infrastructure, PowerShell release gates, examples and case studies. Includes four end-to-end verification traces and desktop public contracts. | `desktop/**`, `crates/androidforge-test-support/**`, `crates/*/tests/**`, `tests/*.ps1`, `examples/**`, `case-studies/**` | **14 findings, all evidence-backed**: one High (non-Windows process-group kill), seven Medium (operation timeout unused, update version check discarded, smoke binary mismatch, stub test support, fixed-timing flakes, case-study privacy, UI-thread freeze) and six Low. |

### Area-by-area notes

The 01 file additionally supplies the only complete CI job graph and release hash-gate walkthrough; its cross-reference section still says siblings are "being written in parallel", which is now stale. The 02 file is the authority for exit-code families and the `ForgeConfig` key/default table; it is explicit that no confirmed functional bug was found. The 03 file is the authority for lock semantics, including the legacy serial encodings and the `finalize_pass` refusal to pass a running step. The 04 file contains the only two High-severity *confirmed* code defects in the set and a per-ADB-method timeout/cap table. The 05 file documents that capacity warnings require known inputs and never fabricate measurements. The 06 file is the only place the OEM confirmation tracker and `SignatureDiagnosis` are fully specified. The 07/08 pair must be read together: 07 owns refs at dispatch, 08 owns refs at observation and receipt boundaries. The 09 file's inventory is 20 files / 12,191 lines and is the only place CPU-sample validity is detailed. The 10 file defines the five independent `Risk` capabilities and the mock-scenario strictness rules. The 11 file contrasts two safety models (fixtures as programs vs scenarios as allowlisted wrappers) that must not be confused. The 12 file is the entry/output authority and stops deliberately at the MCP dispatch boundary. The 13 file supplies state-machine transition tables and a representative error-mapping catalogue. The 14 file is the MCP authority, including the 56 curated tools and confirm gates. The 15 file is the desktop/test authority and records the public desktop↔CLI protocol version probe.

---

## Cross-cutting contracts

### Error and exit codes

`ErrorCode` is generated by a macro in `core/src/error.rs:9-124` with **74 variants**; each carries a stable string code (`^E_[A-Z0-9_]+$`), an exit code and a default recoverability flag. Serialization uses the string code; unknown codes are rejected on deserialize ([02 RISK-3](#medium)). `EXIT_CODES.md:31-110` is machine-checked by `error.rs:420-464`; stability tests pin family and 1.1.0 codes.

| Exit | Family | Representative codes |
| ---: | --- | --- |
| 2 | Invalid command/argument | `E_INVALID_COMMAND`, `E_INVALID_ARGUMENT`, `E_RETRY_NOT_ALLOWED` |
| 3 | Environment/tooling/unsupported | `E_SDK_NOT_FOUND`, `E_ADB_NOT_FOUND`, `E_UNSUPPORTED_OPERATION` |
| 4 | Device/emulator/session/ref/physical gate | `E_DEVICE_BUSY`, `E_SESSION_OWNERSHIP_MISMATCH`, `E_ELEMENT_REF_STALE`, `E_PHYSICAL_DEVICE_MUTATION_BLOCKED` |
| 5 | Boot/build/command timeout | `E_COMMAND_TIMEOUT`, `E_EMULATOR_BOOT_TIMEOUT`, `E_BUILD_TIMEOUT` |
| 6 | Command/install/package/permission | `E_COMMAND_FAILED`, `E_INSTALL_SIGNATURE_MISMATCH`, `E_PERMISSION_DENIED` |
| 7 | UI/assertion/signature | `E_SELECTOR_NOT_FOUND`, `E_SELECTOR_AMBIGUOUS`, `E_TEXT_VERIFICATION_FAILED` |
| 8 | Invalid static input/config | `E_CONFIG_INVALID`, `E_ADAPTER_INVALID`, `E_FIXTURE_INVALID`, `E_JUNIT_INVALID` |
| 9 | Internal/artifact write | `E_INTERNAL`, `E_ARTIFACT_WRITE_FAILED` |
| 10 | Partial success / warning-only | `E_PARTIAL_FAILURE`; diagnostics warnings set 10 explicitly |
| 11 | Performance regression | `E_PERFORMANCE_REGRESSION` |
| 130 | Interrupted | `E_INTERRUPTED` |

`ForgeError` can override exit code, so consumers must read both `error.code` and `exit_code`; pipeline-style successes may carry `status: "failed"` with a nonzero exit. [02](./architecture/02-core-foundation.md), [12](./architecture/12-cli-entry-output.md), [13](./architecture/13-cli-session-device-build-report.md).

### Envelope and report schema v1 / additive compatibility

`ENVELOPE_SCHEMA_VERSION = 1` (`core/output.rs:10`); envelope fields are `schema_version`, `status`, `command`, `exit_code`, `duration_ms` plus optional `run_id`, `session_id`, `device`, `profile`, `summary`, `next`, `result`, `error`, `artifacts`. `REPORT_SCHEMA_VERSION = 1`, `SESSION_SCHEMA_VERSION = 1`, `adapter_version = 1`, and every result/report schema (frames, capture-launch, health, logcat, recording, observation, receipt, scenario, fixture, conformance, a11y, visual, bundle, matrix…) declares version 1. The 38 JSON Schemas are embedded via `include_str!`; runtime consumers need no `schema/` directory.

Additive compatibility relies on `#[serde(default, skip_serializing_if)]`; new v1 fields must be optional. Two caveats: the envelope schema currently sets `additionalProperties: false` ([02 RISK-2](#medium)), and the desktop probe checks exact CLI version plus `schema list` rather than full schema equivalence ([15 B9](#low--info)). Consumers should reject unknown versions rather than mis-parse. [01](./architecture/01-workspace-build-release.md), [02](./architecture/02-core-foundation.md), [15](./architecture/15-desktop-tests-support.md).

### Risk / physical capability model

`Risk` names five independent capabilities — `AppControl`, `Data`, `Network`, `Install`, `Input` — mapped one-for-one to `--allow-physical-app-control/-data/-network/-install/-input`; `--allow-physical-mutation` is the master superset. Emulators are always allowed; physical devices require the narrow or master flag, with `E_PHYSICAL_DEVICE_MUTATION_BLOCKED` (exit 4) naming the exact flag. All decisions funnel through `check_physical_mutation()`; unmapped operations stay master-only. `Risk::for_operation()` is a legacy adapter, not authoritative in system handlers. MCP strips all six flags from schemas and argv, so an MCP caller cannot self-approve. [10](./architecture/10-device-services-network.md), [12](./architecture/12-cli-entry-output.md), [14](./architecture/14-cli-app-ui-diagnostics-mcp.md).

### Run / step / artifact model

`RunContext` owns `report.json`, `metadata.json`, `manifest.json` and `events.ndjson` under `.artifacts/runs/<token>_<slug>/`. `RunStatus` has 8 values (`Running/Passed/Failed/Partial/Cancelled/Interrupted/TimedOut/Abandoned`); `StepStatus` has 4. `resume` reopens a terminal run, rotating `failure` into `failure_history` — history preservation, not file immutability, is the invariant. Artifact writes go through `artifact::safe_join` (no absolute paths, `..`, roots, prefixes); paths are relative with `/` separators; the manifest is written last, excludes itself and `*.tmp`, and records size + SHA-256. Start/stop pairs (recording, logcat) keep a run open only for the capture and finalize only implicit runs — logcat currently violates this symmetry ([14 #6](#medium)). [03](./architecture/03-core-state-runs.md), [12](./architecture/12-cli-entry-output.md).

### Redaction and secret policy

`Redactor`/`SecretScanner` recognize passwords, bearer tokens, private-key blocks, AWS/GitHub/Google/OpenAI token shapes and custom patterns, with bounded scans (1 MiB, 100 findings) and category-derived previews that never copy matched bytes. Redaction is default-on for text artifacts, run events and `report.json`/`metadata.json` via `RunContext`; the effective config gate is `redaction.enabled && diagnostics.redact`. Bundles force a fresh redactor and refuse suspected secrets. Documented gaps include secrets beyond the scan cap, `additionalProperties` envelope exposure of typed text, `--noredact` notification content, full `SignatureDiagnosis.install_output`, and desktop raw previews when an adapter disables redaction. [02](./architecture/02-core-foundation.md), [07](./architecture/07-ui-core.md), [09](./architecture/09-diagnostics-core.md), [13](./architecture/13-cli-session-device-build-report.md), [15](./architecture/15-desktop-tests-support.md).

### Output profiles, JSONL, fields and stats

Profile precedence: `agent brief` (forced) > `--brief` > `--compact` > `--output-profile` > `[agent].profile` > Full; limits default 40 items / 240 chars, clamped 1..500 and 16..10000. `--jsonl` implies `--json` and emits minified envelopes preceded by `stream` lines; `--fields` trims only top-level `result` keys and fails closed on unknown/empty keys before dispatch; `--stats` appends one deterministic stderr JSON line with `estimated_tokens = ceil(bytes/4)`. All three presentation flags are ignored on the three streaming commands ([12 B1](#medium)). Full output remains the byte-compatible baseline. [02](./architecture/02-core-foundation.md), [12](./architecture/12-cli-entry-output.md).

### Versioning and release gates

Single source is `Cargo.toml:18` (`1.1.0`); CLI/installer/Scoop/release-notes/desktop probe derive from it. Both workflows hardcode **219 catalog commands / 221 MCP tools / 38 schema files** (duplicated in four places). CI has six parallel jobs with no `needs:`; the tag-triggered release validates, builds, packages, then runs a five-asset hash gate and publishes idempotently via `gh release` with `--clobber`. `/dist/` is generated/gitignored. Assets are unsigned. [01](./architecture/01-workspace-build-release.md).

### MCP confirm / physical-flag policy

Curated tools plus generated catalog leaves; `unsafe` (`adb`, `run exec`) and `long-running` (`mcp serve`, `network mock serve`) are skipped. Generated destructive/device-mutation tools require `confirm=true` before `--yes`; curated high-risk arms implement their own gates. All six physical flags, plus session/project/serial/profile, are stripped from generated schemas and argv; `call_tool` validates advertised names first; stdio lines are capped at 16 MiB with resync; child runs are capped at 600 s with tree kill. Known mismatches: curated `fixture_run`/`session_ensure`/`app data export` confirm policies differ from generated/catalog policy ([14 #3/#4/#5](#medium)), and MCP safety classes default to `read-only` ([12 R1](#medium)). [12](./architecture/12-cli-entry-output.md), [14](./architecture/14-cli-app-ui-diagnostics-mcp.md).

---

## Consolidated BUGS/RISKS register

Aggregated from the BUGS/RISKS sections of all 15 area files, deduplicated (three duplicate cross-area findings merged: ref-token doc drift 07/08, notification redaction 09/10, shallow JUnit parsing 11/14). **152 distinct findings: 4 High, 46 Medium, 102 Low/Info.** `Class` preserves each source document's own wording: "Bug"/"Confirmed" = confirmed defect, "Risk" = risk/design limit, "Doc drift" = stale prose, "Finding" = source presented it in a BUGS/RISKS table without an explicit confirmed/risk split (docs 01 and 15). Docs 02, 03, 05 explicitly report **no confirmed bugs**; 07 and 08 report no failing-test functional bug; 09 findings are all confirmed from static source.

> **1.1.1/1.2 status (historical register preserved).** The four Highs **H-1-H-4** below were
> fixed in **v1.1.1** (see [v1.1.1 release notes](./release-notes/v1.1.1.md)). The **unreleased 1.2
> pass (Milestones 1-7)** addresses the Medium findings in scope for those milestones - including
> the two 1.1.1 deliberate non-changes, tap obscuration (`E_ELEMENT_OBSCURED`) and
> `session status --watch` supervision - alongside durable background jobs, privacy-safe report
> export, the desktop Timeline/Multi-device pages, and the remote ADB server (see the
> [draft v1.2.0 release notes](./release-notes/v1.2.0.md)). This note does not re-audit every
> Medium row below: the tables remain the historical record until each owning area file is
> updated, and 1.2 is still draft - `Cargo.toml` remains at `1.1.1`.

### Inspect these first

1. **H-1 / H-2 (doc 04)** — two confirmed High defects in the process/ADB boundary: silent restore success on failed `tar`, and device-controlled emulator classification bypassing physical consent.
2. **H-3 (doc 14)** — MCP `run_cli` can hang past its timeout on Windows pipe inheritance; a maintainer should switch to file-backed child output as matrix already does.
3. **H-4 (doc 15)** — non-Windows process-group kill is ineffective; blocks reliable cancellation outside Windows.
4. **M-18 / M-19 / M-24 / M-30 / M-31 / M-32 / M-34** — confirmed Medium defects with operator-visible consequences: OEM negative-button tap, state-changing launch retry, unredacted result strings, conformance fixture state failure, unbounded scenario repeats, ignored streaming flags, matrix releasing reused sessions.
5. **M-09 / M-23 / M-33 / M-36–M-39** — compatibility and MCP contract gaps that silently change behavior for consumers.

### High

| ID | Source area | Class | Evidence (`file:line`) | Finding |
| --- | --- | --- | --- | --- |
| H-1 | 04 B1 | Bug | `adb/src/client.rs:263-300` vs `:102-114`; `app/src/files.rs:395-429` | `shell_args_with_stdin` builds its own spec and returns `Ok(CommandOutput)` on non-zero exit without `map_adb_failure`; `restore_data` treats it as success with `remote_hash_verified: false`. Failed `tar -xf`, full/offline device is silently "restored"; `E_DEVICE_OFFLINE` never produced. |
| H-2 | 04 B2 | Bug | `client.rs:1072-1076`; `core/src/model.rs:62-69`; `adb/src/devices.rs:77-85`; `cli/src/context.rs:488-491`; `commands/devices.rs:1030` | Kind promoted to Emulator whenever the device reports `ro.kernel.qemu=1`, and physical-mutation gates short-circuit on Emulator. A device-controlled property bypasses the consent gate. |
| H-3 | 14 #1 | Confirmed (static) | `cli/src/commands/mcp.rs:1801-1815,1841-1842`; `commands/matrix.rs:920-936` | `run_cli` pipes stdout/stderr and joins reader threads with no deadline; detached grandchildren can inherit pipe handles on Windows, so `join()` can wait past the 600 s timeout. Exposed via `androidforge_session_ensure`, `capture_record_start`, `logcat_start`. |
| H-4 | 15 B1 | Finding (non-Windows) | `desktop/src/backend/process_manager.rs:285-292`; `cli_runner.rs:123-135,187-199` | `kill -TERM -<pid>` targets a process group but no new group/session is created; on Linux/macOS the signal commonly fails, so timeouts and cancellation cannot terminate a hung CLI. |

### Medium

| ID | Source area | Class | Evidence (`file:line`) | Finding |
| --- | --- | --- | --- | --- |
| M-01 | 01 B2 | Finding | `packaging/package.ps1:10-12`; `ci.yml:57`; `release.yml:26` | Unanchored local version regex vs anchored CI regex; an inline version ahead of `Cargo.toml:18` silently packages the wrong version locally. |
| M-02 | 01 B3 | Finding | `ci.yml:135,141,144`; `release.yml:100,106,109`; `schema_validation.rs:109` | 219/221/38 duplicated in four places; Rust tests assert only `>=20`; missed edit blocks release. |
| M-03 | 01 B4 | Finding | `doctor.rs:1634-1789`; `schema_validation.rs:846-856` | No test ties the `schema/` file set to the embedded registry; an unregistered schema can ship undiscoverable. |
| M-04 | 01 B6 | Finding | `rust-toolchain.toml:2`; `ci.yml:22,33,45,112`; `Cargo.toml:20` | Floating `stable` vs MSRV 1.95; released hashes reproducible only with the same toolchain. |
| M-05 | 01 B7 | Finding | `deny.toml:7-12`; `ci.yml:98-105`; `SUPPLY_CHAIN.md:16-19` | Four advisories permanently ignored; any new advisory fails supply-chain CI. |
| M-06 | 01 B8 | Finding | `release.yml:3-6`; `ci.yml:3-8` | Tag-triggered release has no dependency on CI; a red `main` can still publish. |
| M-07 | 01 B9 | Finding | `release.yml:138-155` | Hash gate requires ≥3 rows, no `PENDING`, each hash somewhere in notes; a swapped hash table passes. |
| M-08 | 01 B12 | Finding | `package.ps1:44-51`; `androidforge.iss:3`; `packaging/README.md:36-41` | Released assets are unsigned; SmartScreen warnings expected, no verified publisher claimed. |
| M-09 | 02 RISK-2 | Risk | `schema/androidforge.schema.json:6-29,61`; `core/src/output.rs:23-44` | `additionalProperties:false` conflicts with additive envelope design; new v1 fields need coordinated schema change. |
| M-10 | 02 RISK-3 | Risk | `core/src/error.rs:135-144`; root `ARCHITECTURE.md:180-183` | Unknown error codes fail deserialization, so older consumers cannot read newer codes. |
| M-11 | 02 RISK-4 | Risk | `core/src/redact.rs:6-13,292-296,509-517`; `cli.rs:5811-5873` | 1 MiB / 100-finding scan cap allows an oversized artifact to bundle an unreported secret. |
| M-12 | 04 B3 | Risk | `client.rs:841-855,868-874,891-893`; root `ARCHITECTURE.md:136-138` | Pairing-code redaction only after success; timeout/error paths propagate raw stdout/stderr; code always passed as ADB argv. |
| M-13 | 04 B4 | Risk | `process/src/detached.rs:121-127,142-155,184-231` | Unsynchronized mutation of process-global Windows inherited-handle flags; two concurrent spawns can interfere; log-file failure silently falls back to `Stdio::null()`. |
| M-14 | 04 B5 | Risk | `process/src/runner.rs:338`; `process_util.rs:102-115,119-131`; root `ARCHITECTURE.md:25` | Blocking `thread::sleep` process-tree polling inside async `run`; helpers have no timeout — stalls the current-thread runtime. |
| M-15 | 04 B6 | Risk | `process/src/process_util.rs:16,53,91,119,126` | `tasklist`/`taskkill`/`kill` resolved by name via PATH/current directory; hostile binary can be invoked on timeout/identity checks. |
| M-16 | 05 risk | Risk | `emulator/src/manager.rs:264-271,291-293`; `cli/src/commands/session.rs:416-436` | TCP reservation released before `spawn_detached`; callers bypassing `PortWindowLock` can lose the port. |
| M-17 | 05 risk | Risk | `emulator/src/avd.rs:468-482`; `session.rs:194-202` | Create success is exit-0 based; no post-create inventory check confirms the AVD exists. |
| M-18 | 06 #2 | Bug | `cli/src/commands/app.rs:1412-1440,1127-1153,1354-1372` | OEM confirmation substring matcher can select a negative button ("Don't install" contains "install"); denial guard only runs when the affirmative list is empty. |
| M-19 | 06 #3 | Bug (low/medium) | `app/src/package.rs:343-391`; root `ARCHITECTURE.md:142-147` | State-changing `am start` is retried once after 700 ms, contradicting the no-retry-for-mutations contract. |
| M-20 | 07 RISK-1 | Risk | `ui/src/selector.rs:454-470`; `manager.rs:404-412`; `core/src/output.rs:279-317` | Password text copied verbatim into `UiMatch`/`FindResult` and emitted without the redactor. |
| M-21 | 07 RISK-2 | Risk | `ui/src/manager.rs:866-874,907-934`; `core/src/output.rs:347-387` | Literal typed text placed in `E_TEXT_VERIFICATION_FAILED` context, reachable for password fields. |
| M-22 | 07 RISK-3 | Risk | `ui/src/manager.rs:364-371,2007-2024`; `tests/safety.rs:418-470` | Nominally read-only `dump` runs `pkill -9 -f uiautomator`; no physical-mutation gate. |
| M-23 | 08 confirmed defect + 07 DOC-DRIFT-1 | Doc drift (confirmed) | root `ARCHITECTURE.md:112-120`; `ui/src/selector.rs:423-432`; `cli/src/commands/observation.rs:564-570,2151-2158` | Root claims ref material includes the observation token and refs are not reused; code excludes the token and tests assert reuse. Doc 07 rated Low, doc 08 Medium. |
| M-24 | 09 B1 | Confirmed | `diagnostics/src/collect.rs:129-147,36,40,123,177-195,326-342`; `logcat.rs:141-160`; `cli/src/commands/diagnostics.rs:430,2634-2636` | Only logcat preview/raw redacted; `CollectionResult.crashes`, `focused_nodes` and `CrashReport.evidence` serialized unredacted into the JSON envelope. Disk artifacts are redacted. |
| M-25 | 09 B2 | Confirmed | `cli/src/commands/diagnostics.rs:1114-1122`; `diagnostics/src/capture_launch.rs:923-937` | `capture launch` assertion failure returns `Err` with context only and drops already-written artifact references. |
| M-26 | 09 B3 | Confirmed | `diagnostics/src/capture.rs:675-681,478-493` | Unreadable `/proc/<pid>/cmdline` → process name `screenrecord` alone accepted as verified; `kill -2` can signal an unrelated reused PID. |
| M-27 | 09 B4 + 10 risk | Confirmed/Risk | `diagnostics/src/notifications.rs:148-174,512-624`; `cli/src/commands/system.rs:63-90`; `diagnostics.rs:2684-2693` | `--noredact` dumps and title/text/4000-char excerpts placed in JSON results without an explicit redactor pass. |
| M-28 | 10 Bug | Bug | `cli/src/commands/system.rs:1350-1372` vs `:1157-1164` | `time restore` checks `saved.is_empty()` over *all* session settings; a network-only session defaults `auto_time*` to true and reports restore attempted. |
| M-29 | 10 Risk | Risk | `cli/src/commands/mock.rs:747-773` vs `system.rs:818-823,1143-1237` | `--reverse` mapping from mock serve cleaned only on normal return and not recorded in session; a killed CLI leaves a stale mapping `network restore` cannot remove. |
| M-30 | 11 BUG-1 | Bug | `automation/src/conformance.rs:134,218`; `fixture.rs:1405-1419,1164`; `cli/src/commands/automation.rs:453-504` | Conformance fixture flows call the compatibility wrapper with `allow_data_mutation=false`; declarative `apply_state` fails even on emulator with `--yes`. |
| M-31 | 11 BUG-2 | Bug | `automation/src/scenario.rs:717-722,840-843`; `cli.rs:2608-2609` | `repeat.count` unbounded (only `==0` rejected); `--repeat` raw `u32` → gigabyte allocation or effectively infinite loop. |
| M-32 | 12 B1 | Bug | `cli/src/main.rs:103-143,144-195`; `commands/diagnostics.rs:2302`; `commands/report.rs:108-113` | `--stats`/`--fields`/`--output-profile` ignored on the three streaming commands; empty-`--fields` fail-closed guard skipped. |
| M-33 | 12 R1 | Risk | `cli/src/commands/catalog.rs:200-328,327`; `mcp.rs:3312-3320` | MCP safety classes curated with `read-only` default; a new mutating leaf not added to destructive/mutating lists is exposed without `confirm`. |
| M-34 | 13 BUG-1 | Bug | `cli/src/commands/matrix.rs:578-582`; `session.rs:931,981,1004,1023`; `agent.rs:756,1271`; root `ARCHITECTURE.md:132` | Cleanup guard checks unproduced sentinel `"existing_session"`; reused same-owner sessions are released, contradicting documented policy and dry-run promise. |
| M-35 | 13 BUG-3 | Bug (local-tamper) | `cli/src/commands/report.rs:1525-1527,1491-1521`; `maintenance.rs:489-525,291-304` | `report prune` joins recorded `run.path` without canonicalization/traversal checks or active-pointer/keep-tag guards. |
| M-36 | 14 #2 | Confirmed | `cli/src/commands/mcp.rs:2117-2128,1908-1938,666-674`; `cli.rs:1591-1595`; `ui.rs:1681-1687` | `androidforge_ui_text` forwards text twice (positional plus `--text`), likely `E_SELECTOR_NOT_FOUND` or the wrong field. |
| M-37 | 14 #3 | Confirmed (mismatch) | `mcp.rs:991-1005,2743-2776,3312-3320`; `catalog.rs:241`; `automation.rs:179` | Curated `fixture_run` appends `--yes` on confirm but never rejects missing confirm, despite destructive description/catalog class. |
| M-38 | 14 #4 | Confirmed (medium/low) | `mcp.rs:594-610,2008-2033`; `catalog.rs:280`; `mcp.rs:3312-3320` | `session_ensure` curated tool has no `confirm` property/gate though catalog class is `device-mutation`. |
| M-39 | 14 #6 | Risk | `cli/src/commands/diagnostics.rs:2394-2402,2572-2573,2587-2590`; `diagnostics/src/logcat.rs:52-69` | `logcat_stop` unconditionally finalizes/clears the active run; `LogcatCapture` has no `finalize_on_stop`, unlike recording — can close a caller-owned run. |
| M-40 | 15 B2 | Finding | `desktop/src/backend/process_manager.rs:56-131`; `cli_runner.rs:27,127` | `Invocation.timeout` unused by `spawn_operation`; cancellable operations can run indefinitely. |
| M-41 | 15 B3 | Finding | `desktop/src/backend/update.rs:309-322,263-269,358-371` | Installed `--version` read then discarded; only exit status validated, so a file changed between stage and install passes. |
| M-42 | 15 B4 | Finding | `desktop/tests/smoke.ps1:264-265` vs `cli_locator.rs:32-97`; `app.rs:243-249` | Harness sets `ANDROIDFORGE_EXE` but the locator never reads it; version check may validate a different binary than the desktop resolves. |
| M-43 | 15 B5 | Finding | `crates/androidforge-test-support/src/main.rs:1-4`; `cli.rs:16-42,1797-1834,2211-2261,2805-2858,3739-3778,4712-4778`; `safety.rs:741-782,1242-1295,1775-1840` | `fake-android-tool` is an unused stub; each suite hand-rolls a different fake ADB with no device-state model, multi-process trees, stdin/pairing or corruption injection. |
| M-44 | 15 B6 | Finding (flake) | `desktop/tests/backend.rs:92-99,101-129,131-158`; `crates/androidforge-process/tests/runner.rs:37-53`; `smoke.ps1:20-21,284-344` | Fixed timing assumptions (250 ms timeout, 500 ms sleeps, 8 s UIA, 20 s page) cause nondeterministic CI failures. |
| M-45 | 15 B7 | Finding (privacy) | `case-studies/README.md:3-6`; `case-studies/IronPulse-smoke/conformance-run/report.json:61,86,90,95`; `examples/*/.artifacts/runs/**` | README says raw runs are not published, but committed reports contain absolute host paths, emulator identifiers and raw logcat/dumpsys. |
| M-46 | 15 B8 | Finding (UI freeze) | `desktop/src/app.rs:187,205-251`; `compatibility.rs:15-45`; `cli_runner.rs:174-198` | `connect`/`probe` run CLI processes synchronously on the UI thread; `--version` has no timeout — a stalled CLI blocks startup/reconnect. |

### Low / Info

| ID | Source area | Class | Evidence (`file:line`) | Finding |
| --- | --- | --- | --- | --- |
| L-01 | 01 B1 | Doc drift | `packaging/README.md:31-34`, `packaging/scoop/README.md:3-10` vs `androidforge.json:9`, `SHA256SUMS.txt:2` | Stale placeholder Scoop hash; "fixing" it breaks the release hash gate. |
| L-02 | 01 B5 | Finding | `.gitignore:22-23`; release notes/ledgers | `/dist/` is gitignored yet cited as verification evidence; local files may be stale. |
| L-03 | 01 B10 | Finding | `packaging/package.ps1:97-104`; `release.yml:117-122,146-156` | Missing assets silently filtered from local `SHA256SUMS.txt`; only caught on tag. |
| L-04 | 01 B11 | Finding | `package.ps1:64-70` | Deletes other-version screenshot ZIPs unconditionally, even when no new gallery exists. |
| L-05 | 01 B13 | Finding | `packaging/windows/androidforge.iss:35` | `CloseApplications=yes` can terminate running AndroidForge processes during upgrade. |
| L-06 | 01 B14 | Finding | `packaging/scoop/README.md:7-8` | Scoop manifest not in an official bucket; `autoupdate` inert until published. |
| L-07 | 01 B15 | Finding | `release.yml:127` | Hash/note consistency excluded from CI; broken tables discovered only after a tag. |
| L-08 | 01 B16 | Finding | `ci.yml:146-152` vs `release.yml:71-89` | CI uploads its own binaries; release rebuilds and never compares the two. |
| L-09 | 01 B17 | Finding | `release.yml:197,200` | `gh release edit --prerelease=false` vs create default; currently matches by coincidence. |
| L-10 | 01 B18 | Doc drift | root `ARCHITECTURE.md:5-21,311` | Overview omits release/hash gates and phrases mandatory CI checks as "should". |
| L-11 | 02 RISK-1 | Doc drift | root `ARCHITECTURE.md:34`; `config.rs:475-493`; `cli.rs:36-53`, `main.rs:144-168` | Five-layer precedence described in root; core merges only global→project, profile/CLI applied later. |
| L-12 | 02 RISK-5 | Doc drift | root `ARCHITECTURE.md:309`; `cli/src/context.rs:223-229` | Effective redaction gate is `redaction.enabled && diagnostics.redact`, not a single flag. |
| L-13 | 02 RISK-6 | Risk | `redact.rs:86-109,398-404` | Boolean preservation only in two password patterns; `token="false"` etc. can be rewritten. |
| L-14 | 02 RISK-7 | Risk | `redact.rs:368-374,270-272` | Sensitive-key match exact-normalized; derived keys rely on value regex; booleans kept under sensitive keys. |
| L-15 | 02 RISK-8 | Risk | `paths.rs:123-129` | Root `project.toml` accepted when its text merely contains `adapter_version`. |
| L-16 | 02 RISK-9 | Risk | `util.rs:276-286,288-292`; `artifact.rs:25-48` | `register` callers outside `artifact::write` can disclose a host path in an envelope. |
| L-17 | 02 RISK-10 | Risk | `util.rs:336-357` | Three-part `version_at_least` treats `1.2.0-beta.1` as `1.2.0`. |
| L-18 | 02 RISK-11 | Risk | `util.rs:261-274`; `error.rs:279-307`; `report.rs:553-564` | State JSON parse failure → `E_CONFIG_INVALID`; exit override can differ from canonical code exit. |
| L-19 | 03 RISK-1 | Risk | `run.rs:835-843,737-755` | `manifest.json` can lag `events.ndjson` (manifest built before final append). |
| L-20 | 03 RISK-2 | Risk | `run.rs:556-587,680-693,845-896,778-785` | Terminal-run immutability is a caller contract; core mutators do not check `is_terminal()`. |
| L-21 | 03 RISK-3 | Risk | `session.rs:237` vs `:20,475,771` | One-hour operation-lock liveness vs ten-minute device-lock/GC grace. |
| L-22 | 03 RISK-4 | Risk | `retry.rs:115-131` | Broad transient substring matching could retry a non-transient message; allow-list limits blast radius. |
| L-23 | 03 RISK-5 | Risk | `diagnosis.rs:367-368`; `util.rs:241-244` | POSIX temp paths not normalized in fingerprints; different fingerprints on non-Windows hosts. |
| L-24 | 03 RISK-6 | Informational | `analysis.rs:809,823-836` | Comparability based on project+command only; budgets may be evaluated across devices/builds. |
| L-25 | 03 RISK-7 | Risk | `recurrence.rs:279,469-472,539-541`; `util.rs:12-14` | Lexicographic RFC3339 ordering misorders mixed-precision timestamps. |
| L-26 | 04 B7 | Risk | `runner.rs:341-348,414-422` | Readers not reaching EOF in 5 s return empty, discarding captured diagnostics; ~15 s added latency. |
| L-27 | 04 B8 | Doc drift | `process/src/encoding.rs:6-13`; root `ARCHITECTURE.md:303` | `decode_lossless` is an alias for `from_utf8_lossy`; public name/doc promise losslessness. |
| L-28 | 04 B9 | Risk | `process/src/lib.rs:18-22`; `detached.rs:84-89` | `DetachedChild` not re-exported; callers rely on inference. |
| L-29 | 04 B10 | Risk | `client.rs:385,418-419,462-463` | `wait_for_device` swallows `devices_raw` failures and reports `DeviceNotFound` at deadline. |
| L-30 | 04 B11 | Risk | `client.rs:93-95,293-295`; `cli/src/commands/adb.rs:46-53` | `max_output` caps stdout only; stderr default 8 MiB, raw passthrough 64 MiB stdout. |
| L-31 | 04 B12 | Risk | `client.rs:804-839`; `shell.rs:7-28` | Endpoint validation accepts `+80`-style ports/arbitrary hosts; `shell_quote` accepts interior NUL. |
| L-32 | 05 risk | Risk | `emulator/src/port.rs:101-107,188-225` | gRPC bind best-effort; allocation can succeed with `+3000` occupied. |
| L-33 | 05 risk | Risk | `emulator/src/avd.rs:385-389,368-372` | Bare `avdmanager` PATH lookup vs `.bat` SDK candidate; PATHEXT-dependent. |
| L-34 | 05 risk | Risk | `cli/src/commands/session.rs:1890-1892` vs `manager.rs:98-106` | Serial parsing asymmetry: CLI accepts any `u16`; crate requires even ≥1024. |
| L-35 | 05 risk | Risk | `manager.rs:520-536,578-595` | Snapshot save/load best-effort across emulator builds, time-bounded rather than guaranteed. |
| L-36 | 05 risk | Risk | `prepare.rs:590-601,317-351,663-679` | `restore_prop` sets empty value; `setprop` may be refused; night-mode restores to `auto`. |
| L-37 | 05 risk | Risk | `prepare.rs:633-661` vs `:7-18` | `wm:size` restore handler without a matching prepare writer. |
| L-38 | 05 risk | Informational | `cli/src/commands/session.rs:218-227` | Duplicate live-session ports overwrite in `ports list` owner map (intended unreachable). |
| L-39 | 06 #1 | Bug (doc) | `app/src/diff.rs:94-95` vs `:140-156` | Stale comment "splits listed but not pulled"; code pulls and hashes every split. |
| L-40 | 06 #4 | Risk | `install.rs:672-683,399-407` | Any `pm path` failure → `Ok(None)`, can misreport install verification or "not installed". |
| L-41 | 06 #5 | Risk | `apk.rs:624-631,37-44` | Only `Signer #1` DN/digest recorded; multi-signer APKs expose one identity. |
| L-42 | 06 #6 | Risk | `files.rs:10,92-97,198-228,324-350` | Up to 256 MiB buffered in host memory; pressure on low-memory hosts. |
| L-43 | 06 #7 | Risk | `package.rs:1084-1090,872` | `alive:true` with `pidof_only_best_effort` when `ps` unavailable; task/activity best-effort. |
| L-44 | 06 #8 | Risk | `artifact.rs:20-21,290-295`; `files.rs:501-510` | Archive entry cap and 2 GiB budget are constants, not configuration. |
| L-45 | 06 #9 | Risk | `artifact.rs:514-529,405-408` | `.apks` selector prefers every `splits/` entry without device targeting; warning is only mitigation. |
| L-46 | 06 #10 | Risk | `cli/src/commands/app.rs:778`; `diff.rs:293-297` | `verify_installed` requires split-set hash equality; conservative, can surprise consumers. |
| L-47 | 06 #11 | Risk | `install.rs:563-566,601,609` | `install_failed_update_incompatible` always classified as signature mismatch. |
| L-48 | 06 #12 | Risk | `install.rs:601` vs `:806-811`, `package.rs:1168-1174`, `apk.rs:661-667` | Full raw `install_output` in `SignatureDiagnosis` bypasses truncation/redaction helpers. |
| L-49 | 07 RISK-4 | Risk | `ui/src/selector.rs:403-405`; `observation.rs:635-645` | Fixed 12-hex refs in selector output can collide (diagnostics-only; CLI lengthens on collision). |
| L-50 | 07 RISK-5 | Risk | `ui/src/hierarchy.rs:13-40,315` | Lenient `Rect::parse` silently substitutes `Rect::default()` for malformed bounds. |
| L-51 | 07 RISK-6 | Risk | `ui/src/selector.rs:309-348,121-158` | Relational predicates use `any()` over reference rects and inclusive edges. |
| L-52 | 07 RISK-7 | Risk | `ui/src/hierarchy.rs:294-298` | Path ids encode traversal order; inserting a node can mark later nodes stale. |
| L-53 | 07 RISK-8 | Risk | `ui/src/reference.rs:172-182` | Password identity ignores text by design; changed value undetectable. |
| L-54 | 07 RISK-9 | Risk | `ui/src/manager.rs:1341-1383,1407-1425` | Selector-path `ui scroll` has ancestor/display/`(1080,2400)` fallbacks; `scroll_expected` has none. |
| L-55 | 08 risk 1 | Risk | `ui/src/visual.rs:1-6`; `cli/src/commands/visual.rs:198-270` | Two PNG decoders despite "single decoder" claim; format changes must be made twice. |
| L-56 | 08 risk 2 | Risk | `cli/src/commands/visual.rs:114,128` | Programmatic region/capacity arithmetic can overflow `u32`; CLI parser prevents it, typed callers may not. |
| L-57 | 08 risk 3 | Risk | `cli/src/commands/observation.rs:1452-1455` | i32 bounds subtraction without `right < left` guard. |
| L-58 | 08 risk 4 | Risk | `cli/src/commands/visual.rs:51-76`; `diagnostics.rs:1183-1198` | Same `--region` flag means `x1,y1,x2,y2` for diff and `x,y,w,h` for contrast. |
| L-59 | 08 risk 5 | Risk | `ui/src/a11y.rs:391-401`; `cli/src/commands/ui.rs:1228-1233` | Cap-derived counts are lower bounds; `truncated` must be honored by consumers. |
| L-60 | 08 risk 6 | Risk | `ui/src/a11y.rs:521-526` | Contrast sampling uses node's own bounds; dense glyphs can make text colour the "background". |
| L-61 | 09 R5 | Risk | `diagnostics/src/performance.rs:773-786` | Unknown screen state (`None`) continues instead of failing; jank evidence may be invalid. |
| L-62 | 09 R6 | Risk | `diagnostics/src/collect.rs:74-280,313-323` | Collector failures become warnings; `capture_failure_bundle` `Err` branch unreachable. |
| L-63 | 09 R7 | Risk | `cli/src/commands/diagnostics.rs:777-781` | `frames_human` percentage expression is only a rounding; fragile if units change. |
| L-64 | 09 R8 | Risk | `diagnostics/src/health.rs:493-509` | `df` parser takes last numeric row; multi-mount response reports wrong filesystem. |
| L-65 | 09 R9 | Doc drift | root `ARCHITECTURE.md:16-17`; `diagnostics/src/lib.rs:16-61` | Overview omits performance/jank/CPU, frames, capture-launch, health, device state, jobs, alarms, notifications, secret scanning. |
| L-66 | 10 Bug (Low) | Bug | `cli/src/commands/system.rs:1268-1276` vs `:1297-1305` | `time set --dry-run` without `--yes` rejected before dry-run branch, unlike every other mutation. |
| L-67 | 10 Bug (Low) | Bug | `system.rs:92-100,163-169`; `cli.rs:2258-2259` | `notifications assert` aliased to `wait`; `_assertion` unused; command name always `notifications.wait`. |
| L-68 | 10 Risk (Low) | Risk | `cli/src/commands/mock.rs:415-443,275-281,928-932,343-356` | External fixture can declare `offline` with `mode:"serve"` while catalog advertises no listener. |
| L-69 | 10 Risk (Info) | Risk | `catalog.rs:208-228` vs `system.rs:356-432,586-628` | Several `destructive` catalog labels are advisory only; no `--yes` required. |
| L-70 | 10 Risk (Info) | Risk | `emulator/src/prepare.rs:195-229` | `network:*`/`time:*`/`network:reverse:*` have no generic restore handler; warnings until dedicated restore. |
| L-71 | 11 R-1 | Risk | `automation/src/conformance.rs:433-472,236-248` | Invalid `expect.status` not rejected; typo looks like a flow failure. |
| L-72 | 11 R-2 | Risk | `conformance.rs:474-497` vs `fixture.rs:2206-2214` | Single-pass template expansion leaves nested templates literal. |
| L-73 | 11 R-3 | Risk | `automation/src/external.rs:130-153` | stdout/stderr artifact write failures swallowed with `.ok()`; `script_checks` may see no output. |
| L-74 | 11 R-4 | Risk | `fixture.rs:693-698,803-807,1969-2001` | Fixture `script` argv only checked non-empty; malformed argv fails at dispatch. |
| L-75 | 11 R-5 | Risk | `fixture.rs:714-720,1919-1925` | `wait > 60 s` only warns but `> 120 s` is a hard runtime error. |
| L-76 | 11 R-6 | Risk | `fixture.rs:2192,1220-1222`; `hook.rs:281-283` | Reserved `ANDROIDFORGE_*` values can be overridden by project-authored vars/env/extras inserted last. |
| L-77 | 11 R-7 | Risk | `hook.rs:688-707`; `instrumentation.rs:84-90` | Env errors use `E_FIXTURE_INVALID`; substring failure detection can misfire on benign output. |
| L-78 | 11 R-8 (+14 #8) | Risk | `cli/src/junit.rs:50-64,103-106` | Shallow JUnit counting: only direct children; nested suites and `tests` attributes ignored. |
| L-79 | 12 B2 | Bug (Low) | `cli/src/main.rs:331-385`; `cli.rs:75-80` | `--confirm-text`/`--confirmation-timeout` missing from flag inventory; shorthand rewrites skipped. |
| L-80 | 12 R2 | Risk | `cli/src/compact.rs:1457-1464`; `cli.rs:51-53` | `--max-text-chars` is a maximum plus ellipsis: fields can be `max + 1`. |
| L-81 | 12 R3 | Risk | `cli/src/compact.rs:50-68` | Shorthands outrank explicit `--output-profile full`; no CLI escape from a shorthand. |
| L-82 | 12 R4 | Risk | `compact.rs:84-88`; `context.rs:150-154` | Profile config discovery silent and duplicated; malformed adapter gives no plan-time diagnostic. |
| L-83 | 12 R5 | Risk | `context.rs:79-108,432-437,705` | Unmapped physical operations remain master-flag-only; new operations must be classified. |
| L-84 | 12 R6 | Risk | `commands/mod.rs:379-382,330`; `catalog.rs:99-139` | Canonical names use spaces (`app.data export`) vs catalog paths (`app data export`). |
| L-85 | 12 R7 | Risk | `cli/src/main.rs:274-285` | Trailing adb `--json` relocated; a literal adb argument `--json` at the end cannot reach adb. |
| L-86 | 13 BUG-2 | Bug (Low) | `cli.rs:732`; `cli/src/commands/session.rs:1734-1787` | `session restart --timeout` declared but never read. |
| L-87 | 13 RISK-1 | Risk | `session.rs:335-340` | `--headless` used only for conflict check; effective value is `!windowed`. |
| L-88 | 13 RISK-2 | Risk | `device.rs:138-145` | Deny tokens are token-global; harmless values containing `start`/`set`/`stop` rejected. |
| L-89 | 13 RISK-3 | Risk | `session.rs:668-684,583,639` | Lock staleness PID/mtime based; PID reuse or clock jumps can misclassify. |
| L-90 | 13 RISK-4 | Risk | `matrix.rs:699-702,987-996` | Parallel fail-fast best-effort: running children finish, queued targets may start. |
| L-91 | 13 RISK-5 | Risk | `bundle.rs:375-381` | Bundled screenshots/recordings opt-in but not text-redacted. |
| L-92 | 13 RISK-6 | Risk | `bundle.rs:436` | Small `--max-bytes` silently clamped to 1024. |
| L-93 | 13 RISK-7 | Risk | `cli.rs:369-370`; `doctor.rs:1124` | `doctor fix --plan` flag inert; `--check` only echoed as `check_only`. |
| L-94 | 14 #5 | Confirmed (Low) | `mcp.rs:2398-2443,4089-4108`; `catalog.rs:211` | Curated `app data export` needs no confirm while generated tool requires it; same operation, two policies. |
| L-95 | 14 #7 | Risk (Low) | `cli/src/commands/ocr.rs:135-181` | `ANDROIDFORGE_OCR_COMMAND` executes an unconstrained local command (opt-in, host-local). |
| L-96 | 14 #9 | Risk (Low) | `cli/src/commands/mcp.rs:1739-1741` | `tool_definitions()` rebuilt on every `tools/call` validation; unnecessary cost. |
| L-97 | 15 B9 | Finding (Low) | `desktop/src/backend/compatibility.rs:30-44`; `doctor.rs:1634-1789` | Probe checks only one schema's presence and hardcodes `report_schema = 1`. |
| L-98 | 15 B10 | Finding (Low) | `desktop/src/backend/evidence.rs:73-110`; `cli.rs:5744-5810` | Raw-text preview shows content verbatim if an adapter disables CLI redaction. |
| L-99 | 15 B11 | Finding (Low) | `desktop/src/backend/update.rs:242-247,270-271` | `staging.keep()` leaks the temp directory containing the staged executable. |
| L-100 | 15 B12 | Doc drift (Low) | `desktop/README.md:17-19` vs `cli_locator.rs:32-69`; root `ARCHITECTURE.md:180-183` | README lists "beside desktop" before "configured path"; code and root doc have the correct order. |
| L-101 | 15 B13 | Finding (Low) | `desktop/tests/backend.rs:31-37`; `desktop/src/lib.rs:1`; `app/events.rs:722` | Test harness requires `rustc` (non-hermetic); workspace `allow(dead_code)` can hide unused code. |
| L-102 | 15 B14 | Finding (Low) | `crates/androidforge-cli/tests/cli.rs:12-14` | Real ADB inheriting captured stdio can hang `Command::output()`; no global per-test timeout guard. |

---

## Contradictions and doc drift

| # | Conflict | Sides | Which side matches code | Sources |
| ---: | --- | --- | --- | --- |
| C-1 | Ref material includes the observation token; refs not reused across observations | Root `ARCHITECTURE.md:112-120` vs code | **Code**: `selector.rs:423-432` hashes `v2|path|…|bounds` with no token; `observation.rs:564-570` deliberately excludes it and `2151-2158` asserts reuse | 07 DOC-DRIFT-1, 08 confirmed defect; see [M-23](#medium) |
| C-2 | Five-layer config precedence (CLI/profile > env > project > global > defaults) | Root `ARCHITECTURE.md:34` vs core | **Layered split**: core merges global→project (`config.rs:475-493`); profile/CLI resolved in `cli.rs:36-53`/`main.rs:144-168` | 02 RISK-1 |
| C-3 | Pairing codes sent through stdin when requested | Root `ARCHITECTURE.md:136-138` vs ADB client | **Code**: `client.rs:890` always passes the code as argv; `--code-stdin` only reads CLI stdin | 04 preamble + B3 |
| C-4 | UTF-8 decoding is "lossless" | Root `ARCHITECTURE.md:303` vs `encoding.rs` | **Code**: `decode_lossless` is `from_utf8_lossy` (U+FFFD) | 04 B8 |
| C-5 | State-changing operations have no retry path | Root `ARCHITECTURE.md:142-147` vs `AppManager::launch` | **Code**: `package.rs:343-391` retries `am start` once | 06 #3 |
| C-6 | Only matrix-created sessions are released | Root `ARCHITECTURE.md:132` / `matrix.rs:642` vs cleanup guard | **Code defect**: `matrix.rs:578-582` checks unproduced `"existing_session"`; `session.rs` emits `reused_session`/`attached_existing`/`launched_emulator` | 13 BUG-1 |
| C-7 | All report strings pass through the default redactor | Root `ARCHITECTURE.md:307-309` vs `collect` | **Code**: only logcat preview/raw redacted; crashes/focused nodes serialized raw | 09 B1 |
| C-8 | `[diagnostics].redact = false` disables default redaction | Root `ARCHITECTURE.md:309` vs `context.rs` | **Code**: gate is `redaction.enabled && diagnostics.redact` | 02 RISK-5 |
| C-9 | Diagnostics crate scope is screenshots/recordings/logcat/dumpsys | Root `ARCHITECTURE.md:16-17` vs `diagnostics/src/lib.rs` | **Code**: crate also owns performance/jank/CPU, frames, capture-launch, health, device state, jobs, alarms, notifications, secret scanning | 09 R9 |
| C-10 | CI "should run" genericity/fmt/clippy vs enforced workflows | Root `ARCHITECTURE.md:311` vs `.github/workflows/ci.yml` | **Code/workflows**: jobs are mandatory; release gates duplicated inside release job | 01 B18 |
| C-11 | Desktop CLI resolution order: "beside desktop" before configured path | `desktop/README.md:17-19` vs `cli_locator.rs:32-69` | **Code/root doc**: configured path first; root `ARCHITECTURE.md:180-183` is correct | 15 B12 |
| C-12 | Compatibility probe validates the CLI's schema registry | Root `ARCHITECTURE.md:180-183` (narrative) vs probe | **Code**: only presence of `androidforge.schema.json` and hardcoded `report_schema = 1` | 15 B9 |
| C-13 | Emulator summary says console/ADB/gRPC collisions all checked before launch | Root `ARCHITECTURE.md:243-250` vs `port.rs` | **Code**: gRPC bind is best-effort and can collide | 05 Low risk |
| C-14 | `docs/architecture/` is "empty"/"only this file"/"siblings being written in parallel" | 01 §Cross-references, 09 §Cross-references, 13 preamble, 14/15 cross-refs | **Filesystem**: all 15 area files now exist; these statements are stale | Multiple area files |
| C-15 | Schema count is 38 vs 39 | 01 (`38` files, CI gate, `doctor.rs` registry), 15 (`38`) vs 02 line 444 (`39`) | **Read-only check**: `schema/*.json` count is **38**; doc 02 is stale | 01, 02, 15 |
| C-16 | `main.rs` line count 389 vs 382 | 12 (389) vs 14 (382) | **Read-only check**: 389 physical lines (`Get-Content .Count`); 382 matches non-blank lines | 12, 14 |
| C-17 | Canonical path `docs/ARCHITECTURE.md` | 10 cross-refs vs 01/12/15 | **Filesystem**: no `docs/ARCHITECTURE.md`; canonical is root `ARCHITECTURE.md` | 01, 10, 12, 15 |
| C-18 | `devices shell --read-only` is fully read-only | Root/14 safety narrative vs `dump` recovery | **Code**: `pkill -9 -f uiautomator` can run inside a read-only UI dump path | 07 RISK-3, 14 §11 |
| C-19 | Matrix cleanup and `ARCHITECTURE.md:132` agree | Root vs `matrix.rs` sentinel | **Code defect**: sentinel mismatch (see C-6) | 13 BUG-1 |
| C-20 | Catalog destructive label implies `--yes` enforcement | 10 catalog labels vs handlers | **Code**: labels are advisory; physical risk gate only | 10 Info risk |

Where a doc explicitly states which side matches code, that side is reported above; where it does not, the "which matches" column records the code anchor(s) supplied by the area docs, not an independent build/test verification.

---

## Documentation maintenance

- `docs/architecture/` and **this** `docs/FULL_ARCHITECTURE.md` must be refreshed when asked, and especially **before any public release**. Version bumps, new commands/MCP tools, new schemas, packaging changes and safety-gate changes all invalidate anchors and count gates.
- The set is intentionally split into **15 numbered area files** (01–15). Keep that split: do not merge areas or renumber existing files, because cross-references in all 15 area files and in this index use the numbers.
- To add a **16th area**: create `docs/architecture/16-<short-topic>.md` following the same shape (scope + warning, file inventory with `file:line`, architecture, invariants, tests, BUGS/RISKS, cross-references, how to extend safely); add a row to the [area index](#architecture-area-index-15-files) here with a relative link and finding headline; add reciprocal cross-references from the closest existing area files; and update the title/index wording from "15 files" to "16 files". Do **not** repurpose an existing number.
- When adding a schema or command, update the 219/221/38 constants in **both** workflows (preferably replace them with a shared check), the embedded registry in `doctor.rs`, `SCHEMA.md`, and the doc inventories — otherwise the release gate or the docs drift.
- Treat prose in `ARCHITECTURE.md`, `SCHEMA.md`, `EXIT_CODES.md`, release notes, ledgers and these docs as **claims to verify**. When code and docs disagree, fix the doc and record the discrepancy in the owning area file's BUGS/RISKS section, then reflect it here.

---

## File and directory map

| Path | One-line role |
| --- | --- |
| `Cargo.toml` | Workspace manifest: 11 members, shared metadata/dependencies, release profile. |
| `Cargo.lock` | Cargo v4 lockfile; pinned checksums, authority for `--locked` builds. |
| `rust-toolchain.toml` | Floating `stable` channel, rustfmt/clippy, minimal profile. |
| `deny.toml` | cargo-deny advisory/license/ban/source policy used by CI supply-chain job. |
| `ARCHITECTURE.md` | Canonical high-level overview (313 lines). |
| `SCHEMA.md` | Schema contract and run-layout reference; 38-schema table. |
| `EXIT_CODES.md` | Stable code/exit/recoverability table machine-checked by a Rust test. |
| `README.md`, `CHANGELOG.md`, `ACCEPTANCE.md`, `CAPABILITIES.md`, `COMPATIBILITY.md`, `VERIFICATION.md`, `AGENT_GUIDE.md`, `RELEASE_1.1.0_LEDGER.md` | Maintained human-facing guides and release evidence claims. |
| `SPEC-v0/1/2.md` | Local ignored drafts, not authoritative contracts. |
| `.gitignore` | Ignores `/dist/`, SPEC drafts, runtime state, secrets. |
| `crates/androidforge-cli/` | Binary crate: entry, clap tree, dispatch, context, compact, run scope, handlers, MCP, tests. |
| `crates/androidforge-core/` | Foundation and state: errors/config/paths/model/output/redact + session/run/diagnosis/analysis/recurrence/artifact/retry. |
| `crates/androidforge-process/` | Bounded process execution, tree kill, detached children, shell quoting, decoding. |
| `crates/androidforge-adb/` | ADB client/protocol wrappers and device-output parsing. |
| `crates/androidforge-emulator/` | AVD/port/manager/prepare primitives. |
| `crates/androidforge-app/` | APK inspect/artifact/install/diff/package/files/permissions/appops. |
| `crates/androidforge-ui/` | hierarchy/selector/reference/manager + pure a11y/colour/visual modules. |
| `crates/androidforge-diagnostics/` | performance/capture-launch/frames/logcat/device-state/capture/notifications/health/jobs/collect/alarms/secrets. |
| `crates/androidforge-automation/` | fixture/hook/conformance/scenario/external/maestro/instrumentation. |
| `crates/androidforge-test-support/` | Test-only `fake-android-tool` placeholder binary. |
| `desktop/` | egui/eframe cockpit: app, state, backend, views, dialogs, components, models, assets, tests. |
| `schema/` | 38 version-1 JSON Schemas embedded into the CLI via `include_str!`. |
| `packaging/` | `package.ps1`, Windows Inno Setup script, Scoop manifest and guides. |
| `dist/` | Generated, gitignored release assets + `SHA256SUMS.txt`. |
| `docs/architecture/` | The 15 numbered area documents synthesized here. |
| `docs/release-notes/` | 19 versioned release notes including the hash table consumed by the release gate. |
| `docs/screenshots/`, `docs/COOKBOOK.md`, `docs/SUPPLY_CHAIN.md` | Screenshots and maintained operator/supply-chain guides. |
| `tests/` | Six PowerShell release/fault-injection/real-device/MCP gates plus `README.md`; not `cargo test`. |
| `examples/`, `case-studies/` | Adapter projects, fixtures/conformance scripts and curated evidence ledgers. |
| `.github/workflows/` | `ci.yml` (six parallel jobs) and `release.yml` (tag-triggered publish). |

---

## Glossary

| Term | Meaning |
| --- | --- |
| **session** | Versioned JSON record under `<state>/sessions` owning a device/emulator; states `Starting → Ready → Stopping → Released` plus `Failed`/`Abandoned` tombstones; cooperative ownership via global + per-device locks. |
| **run** | Evidence unit: a directory with `report.json`, `metadata.json`, `manifest.json` and `events.ndjson`; can be explicit (`run start`) or created implicitly by `execute_in_run!`. |
| **receipt** | `ActionReceipt`: before/after observations, dispatch state and a deterministic effect classification (`navigated`, `content_changed`, `element_disappeared`, …) for one dispatched UI action; never retries the action. |
| **observation / ref** | Compact, token-scoped projection of one hierarchy (`obs-…`), expiring after 24 h; an `el-<hex>` ref is a handle into that stored observation, hashed from node identity + bounds and valid only with its token/session/device. |
| **artifact** | Any file registered in a run with a relative path, kind, size and SHA-256; writes pass through `safe_join` and the redactor. |
| **envelope** | The single JSON object emitted per CLI invocation (`schema_version`, `status`, `command`, `exit_code`, `result`/`error`, `artifacts`, `duration_ms`, optional ids); schema version 1. |
| **Risk** | Named physical capability (`AppControl`, `Data`, `Network`, `Install`, `Input`) checked before mutating a physical device; emulators are always allowed. |
| **scoped physical flag** | One of `--allow-physical-{app-control,data,network,install,input}`; independent narrow grants, with `--allow-physical-mutation` as the master superset; stripped from MCP. |
| **fixture** | Project-authored, versioned manifest describing deterministic app state and/or imperative steps (adb/shell/script/install/assert) with templates, confirmation and bounded retries. |
| **scenario** | Allowlisted declarative wrapper over 11 audited operations; no shell/raw adb/exec steps, with pure dry-run planning, repeats and flake summarization. |
| **conformance** | Thin manifest with a `script`/`maestro`/`fixture` flow plus expectations (status, exit code, artifact globs, JSON paths); external output is evidence, the flow exit code is authoritative. |
| **AVD** | Android Virtual Device; inventoried from `*.ini` plus `emulator -list-avds`, launched headless on an even console port (ADB `+1`, gRPC `+3000`) with image-verified stop. |
| **MCP** | Model Context Protocol stdio JSON-RPC server exposed by `mcp serve`; advertises curated + catalog-derived tools and resources, with `confirm=true` for mutating tools and no physical-capability flags. |
