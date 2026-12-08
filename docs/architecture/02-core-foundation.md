# 02 — Core Foundation (`androidforge-core`)

## Scope, method, and warning

This document describes the shared foundation crate of AndroidForge: structured
errors and exit codes, configuration loading/validation, path discovery, shared
data models, the JSON envelope/output pipeline, and secret redaction. It also
covers the closely related foundation helpers that these modules depend on
(atomic writes, artifact safety, bounded retries, tool discovery, pinned tools).

**Code is truth; docs can be stale.** The root `ARCHITECTURE.md` is a useful
map but is intentionally high-level and in places predates the current code
(see RISK-1 below). `EXIT_CODES.md` is *checked against code* by a unit test
(`crates/androidforge-core/src/error.rs:420-464`), and the JSON Schemas under
`schema/` are checked against representative payloads by integration tests
(`crates/androidforge-cli/tests/schema_validation.rs:95-110`). When this text
and code disagree, the code anchors here win.

No code was changed to produce this document; no devices, builds, or tests were
run. Every claim is derived from reading the files cited below.

## File inventory

All paths are relative to the repository root. Line counts are exact at the
time of writing (`Get-Content ... .Count`, including final line).

| Relative path | Lines | Role |
| --- | ---: | --- |
| `crates/androidforge-core/src/lib.rs` | 27 | Crate root: module declarations and public re-exports of the foundation vocabulary. |
| `crates/androidforge-core/src/error.rs` | 492 | `ErrorCode` macro table, `ErrorBody`, `ForgeError`, `Result`, conversions from process/IO/TOML/JSON errors, drift tests. |
| `crates/androidforge-core/src/config.rs` | 1502 | Full TOML adapter schema with defaults, merge/load, accessors, validation report, init templates, tests. |
| `crates/androidforge-core/src/paths.rs` | 221 | `ForgePaths` discovery (cwd walk, overrides), global/state directory env rules, artifact/run directory helpers. |
| `crates/androidforge-core/src/model.rs` | 306 | Shared serde models: `Device`, `DeviceState`, `DeviceKind`, `BuildIdentity`, `ArtifactRef`, `ToolInfo`. |
| `crates/androidforge-core/src/output.rs` | 674 | `Envelope`, `CommandSuccess`, `OutputOptions`, JSON/human emitters, `--fields` trimming, NDJSON, stats line, table formatter. |
| `crates/androidforge-core/src/redact.rs` | 547 | Bounded secret patterns, `Redactor` (text/bytes/JSON), `SecretScanner` findings with safe previews. |
| `crates/androidforge-core/src/artifact.rs` | 187 | Closely related: `safe_join`, atomic artifact write/register/copy, deterministic manifest with SHA-256. |
| `crates/androidforge-core/src/util.rs` | 539 | Closely related: atomic JSON/byte writes, canonicalization, relative paths, hashes, fingerprint/version/package validators. |
| `crates/androidforge-core/src/retry.rs` | 182 | Closely related: read-only retry allow-list, transient classification, bounded exponential backoff. |
| `crates/androidforge-core/src/maestro.rs` | 108 | Closely related: pinned optional Maestro version/URL/hash and managed-install discovery. |
| `crates/androidforge-core/src/toolchain.rs` | 383 | Closely related: SDK/tool discovery with config + env + PATH precedence; foundation for capability reporting. |

Out of scope here (owned by other foundation modules): `session.rs`, `run.rs`,
`diagnosis.rs`, `analysis.rs`, `recurrence.rs`, `diagnostics`-side collectors,
and all CLI command handlers. They are referenced only where they consume the
contracts defined above.

## Layer map and control flow

1. **Vocabulary** — `lib.rs:7-22` declares 15 modules; `lib.rs:24-27` re-exports
   `ErrorBody`, `ErrorCode`, `ForgeError`, `Result`, the shared models, run
   types, and session types. No module in the crate contains project-specific
   package names, app labels, or hooks (`lib.rs:1-5`).
2. **Location** — the CLI asks `ForgePaths::discover` (`paths.rs:18-66`) for a
   canonical cwd, project root, optional project config path, global config
   path, state dir, and artifact dir.
3. **Configuration** — `ForgeConfig::load` (`config.rs:475-540`) merges global
   TOML then project TOML, deserializes into `ForgeConfigFile`, enforces
   `adapter_version`, checks `min_androidforge_version`, and resolves the
   artifact directory.
4. **Redaction** — callers build `Redactor` from config (`crates/androidforge-cli/src/context.rs:223-229`);
   `RunContext` stores one and applies it to text artifacts, events, and
   serialized reports (`run.rs:716-724`, `run.rs:737-755`, `run.rs:956-962`).
5. **Execution/evidence** — runs and artifacts produce `ArtifactRef` values
   (`model.rs:230-268`, `artifact.rs:50-92`) and `RunReport`s.
6. **Presentation** — command handlers return `CommandSuccess` or `ForgeError`;
   `main` builds `OutputOptions` and emits one envelope (`crates/androidforge-cli/src/main.rs:144-254`).

Dependency direction is strictly inward: `config` → `paths`/`error`/`util`;
`artifact` → `util`/`model`/`error`; `output` → `error`/`model`; `redact` is
standalone. Nothing in these modules imports the CLI or a feature crate except
`error.rs:324-388`, which accepts `androidforge_process::ProcessError` as an
input type for conversion (the only inbound dependency).

## Errors and exit codes

### Table-driven definition

`ErrorCode` is generated by the `error_codes!` macro (`error.rs:9-45`). Each of
the 74 variants (`error.rs:47-124`) carries three constants: machine code,
process exit code, and default recoverability. The macro emits:

- `ErrorCode::ALL` for exhaustive tests (`error.rs:17`);
- `as_str()` (`error.rs:19-23`), `exit_code()` (`error.rs:25-29`),
  `default_recoverable()` (`error.rs:31-35`), and `from_code()` (`error.rs:37-42`).

Serialization is by string code, not by variant name (`error.rs:126-144`):
`Serialize` writes `as_str()`; `Deserialize` rejects unknown codes with
`unknown error code <value>`. Codes always match `^E_[A-Z0-9_]+$`.

### Exit-code families (public contract)

| Exit | Family | Examples |
| ---: | --- | --- |
| 2 | Invalid command/argument | `E_INVALID_COMMAND`, `E_INVALID_ARGUMENT`, `E_WIRELESS_ENDPOINT_INVALID`, `E_RETRY_NOT_ALLOWED`, `E_MATRIX_TARGET_INVALID` |
| 3 | Environment/tooling/capability | `E_SDK_NOT_FOUND`, `E_ADB_NOT_FOUND`, `E_MAESTRO_NOT_FOUND`, `E_UNSUPPORTED_OPERATION`, `E_HOOK_NOT_FOUND` |
| 4 | Device/emulator/session/observation | `E_DEVICE_BUSY`, `E_SESSION_OWNERSHIP_MISMATCH`, `E_ELEMENT_REF_STALE`, `E_PHYSICAL_DEVICE_MUTATION_BLOCKED` |
| 5 | Timeouts/boot/build timeout | `E_COMMAND_TIMEOUT`, `E_EMULATOR_BOOT_TIMEOUT`, `E_BUILD_TIMEOUT` |
| 6 | Command/install/package/permission | `E_COMMAND_FAILED`, `E_INSTALL_SIGNATURE_MISMATCH`, `E_BUILD_ARTIFACT_AMBIGUOUS`, `E_PERMISSION_DENIED` |
| 7 | UI/assertion/postcondition/signature | `E_SELECTOR_NOT_FOUND`, `E_SELECTOR_AMBIGUOUS`, `E_TEXT_VERIFICATION_FAILED`, `E_SIGNATURE_VERIFICATION_FAILED` |
| 8 | Invalid static input | `E_CONFIG_INVALID`, `E_ADAPTER_INVALID`, `E_FIXTURE_INVALID`, `E_JUNIT_INVALID`, `E_BUILD_COMMAND_NOT_CONFIGURED` |
| 9 | Internal/artifact write | `E_INTERNAL`, `E_ARTIFACT_WRITE_FAILED` |
| 10 | Partial success | `E_PARTIAL_FAILURE` |
| 11 | Performance regression | `E_PERFORMANCE_REGRESSION` |
| 130 | Interrupted | `E_INTERRUPTED` |

Recoverability is a separate field, not derivable from exit code: e.g.
`E_APK_INVALID` (6), `E_SIGNATURE_VERIFICATION_FAILED` (7), all exit-8 codes,
`E_BUILD_IDENTITY_MISMATCH` (6), `E_INTERNAL` (9) and
`E_PERFORMANCE_REGRESSION` (11) are non-recoverable (`error.rs:70-71`,
`error.rs:105-107`, `error.rs:117-118`, `error.rs:121-123`). The complete,
human-readable table lives in `EXIT_CODES.md:31-110`; the drift test parses it
and fails on missing codes or changed exit/recoverability values
(`error.rs:420-464`). Stable values are additionally pinned by
`error.rs:466-478` and `error.rs:480-491`.

### Error body and builder

`ErrorBody` (`error.rs:146-166`) is the serialized JSON object: `code`,
`message`, `recoverable` (defaulted to `false` on deserialization), and omitted
when empty: `suggestions`, `context` (a `BTreeMap<String, serde_json::Value>`),
`command`, `device_serial`, `session_id`, `cause`, `artifacts`. Ordering is
deterministic because the map is a `BTreeMap` and artifact vectors preserve
insertion order. `ErrorBody::new` seeds recoverability from the code
(`error.rs:168-184`).

`ForgeError` wraps `Box<ErrorBody>` plus an optional `exit_code_override`
(`error.rs:186-192`). Builders (`error.rs:194-282`) add suggestions (deduplicated,
`error.rs:218-224`), context, cause, command/device/session identity, artifacts,
and the exit override. Accessors (`error.rs:284-313`) expose the body, code,
message, and effective exit code: the override wins, otherwise the code's exit
code is used (`error.rs:304-307`). `ForgeError::interrupted()` supplies the
canonical Ctrl+C error and a report-inspection suggestion (`error.rs:309-313`).
`Display` renders `CODE: message` (`error.rs:316-320`).

### Conversion and error paths

- `From<ProcessError>` (`error.rs:324-388`) maps timeouts to
  `E_COMMAND_TIMEOUT` with `program`/`timeout_ms`/stderr context, failures to
  `E_COMMAND_FAILED` with program/exit/stdout/stderr context, spawn failures to
  `E_COMMAND_FAILED` plus an executable-check suggestion, and IO failures to
  `E_COMMAND_FAILED`.
- `From<io::Error>` → `E_INTERNAL` (`error.rs:390-394`); `From<toml::de::Error>`
  → `E_CONFIG_INVALID` (`error.rs:396-400`); `From<serde_json::Error>` →
  `E_INTERNAL` (`error.rs:402-406`).
- **argv parse failures** are converted to `E_INVALID_COMMAND`/`E_INVALID_ARGUMENT`
  in `main.rs:60-100`, with clap `tip:` lines promoted to suggestions; when
  `--json`/`--jsonl` is present they still emit a structured error envelope.
- **dispatch failures** flow through `compact::apply_error` then `emit_error`
  and return `error.exit_code()` (`main.rs:223-253`).
- **special streaming commands** (`mcp serve`, `logcat watch`, `run events`)
  print to stderr and return the error's exit code without an envelope
  (`main.rs:103-143`).
- `emit_error` (`output.rs:347-480`) backfills command/session/device identity
  on the body, emits the envelope in JSON mode, and in human mode prints code,
  message, cause, context, suggestions, and evidence to stderr. Three large
  context objects get compact one-line renderings: `report` (status + failed
  step count), `junit` (counts), and `external_result`
  (`output.rs:399-461`). JSON mode keeps the full objects.

## Configuration schema, loading, and validation

### Schema surface

`ForgeConfigFile` (`config.rs:400-419`) is the merged adapter schema; defaults
are in `config.rs:421-442`. Almost every struct uses `#[serde(default,
deny_unknown_fields)]`, so omitting a section is fine but misspelled or unknown
keys are hard errors — verified by `config.rs:1250-1261` and `config.rs:1490-1501`.
Top-level keys and defaults:

| Key | Type / defaults | Anchor |
| --- | --- | --- |
| `adapter_version` | `u32`, must equal `ADAPTER_VERSION = 1` | `config.rs:11-12`, `config.rs:402-404`, `config.rs:503-512` |
| `min_androidforge_version` | optional string, semver-ish lower bound | `config.rs:404`, `config.rs:514-523` |
| `[project]` | name/package/debug_package, `expected_cert_sha256` (string **or** array), default AVD/device, locale/timezone, `artifact_dir=".artifacts"`, `retention_days=14`, `verify_installed_apk=true`, `auto_prune=false` | `config.rs:88-123`, `config.rs:1059-1075` |
| `[fixtures]` | `directory=".androidforge/fixtures"`, optional `default` | `config.rs:125-139` |
| `[conformance]` | optional `flow` | `config.rs:141-145` |
| `[ui]` | `backend="uiautomator"`, timeouts/poll/settle, `text_verify=true`, `tap_clickable_ancestor=true` | `config.rs:147-169` |
| `[maestro]` | `enabled=true`, `binary="maestro"`, `timeout_secs=900` | `config.rs:171-187` |
| `[diagnostics]` | `logcat_tail_lines=2000`, `max_log_bytes=5 MiB`, `capture_on_failure=true`, `redact=true`, `include_dumps=true`, `record_max_seconds=180`, `logcat_max_seconds=900` | `config.rs:189-213` |
| `[agent]` | `profile=full` (`full`/`compact`/`brief`), `max_items=40`, `max_text_chars=240` | `config.rs:215-253` |
| `[storage]` | `observation_retention=20` | `config.rs:255-271` |
| `[timeouts]` | command/adb 30, install/boot 300, ui 15, fixture 300, emulator_stop 30, app_launch 60, screenshot 30 | `config.rs:273-301` |
| `[sdk]` | optional root/adb/emulator/build_tools/aapt2/apksigner/zipalign/apkanalyzer/java/maestro | `config.rs:303-316` |
| `[health]` | battery 15%, storage 512 MiB, thermal code 3, matrix preflight on | `config.rs:318-340` |
| `[redaction]` | `enabled=true`, `patterns=[]` | `config.rs:342-356` |
| `[build]` | default_variant/module, variant→glob map, `conventional_fallback=true`, `max_candidates=64`, variant→argv commands, safe relative `cwd`, optional `timeout_secs`, `env_passthrough` names | `config.rs:358-398` |
| `[hooks.<name>]` | `type`/`kind` (broadcast, deep-link, shell, instrumentation, command), action/component/uri/package/command/extras, `timeout_secs`, `idempotent=true`, `run_as=false`, optional `verify` block | `config.rs:14-86` |

`HookVerification` (`config.rs:47-76`) can require shell output, local command
output (takes precedence), `expect_contains`/`expect_not_contains`, visible UI
text/activity/package, `must_change`, `timeout_secs`, and `env`.

### Load flow and merge semantics

`ForgeConfig::load` (`config.rs:475-540`):

1. Start from an empty TOML table.
2. If the global config path is a file, parse it with `ErrorCode::ConfigInvalid`
   and merge (`config.rs:480-483`, `config.rs:957-965`).
3. If the project config exists, parse with `ErrorCode::AdapterInvalid` and
   merge on top; otherwise push an `init` warning (`config.rs:485-493`).
4. `toml::Value::try_into::<ForgeConfigFile>`; schema mismatch becomes
   `E_CONFIG_INVALID` with a `config validate` suggestion (`config.rs:495-501`).
5. Strict `adapter_version == 1` check (`config.rs:503-512`) and version floor
   check via `version_at_least` (`config.rs:514-523`, `util.rs:336-357`).
6. Resolve `artifact_dir`: absolute as-is, otherwise join to project root
   (`config.rs:525-532`).

`merge_toml` (`config.rs:967-980`) recursively merges tables; all other values,
including arrays, are **replaced** wholesale by the overlay. Therefore a
project `[project] expected_cert_sha256` replaces the global array rather than
appending to it. Effective precedence in the core is global < project; CLI
flags, environment profile, and project `[agent]` profile are resolved later in
the CLI (`crates/androidforge-cli/src/cli.rs:16-53`,
`crates/androidforge-cli/src/main.rs:144-168`,
`crates/androidforge-cli/tests/cli.rs:391-436`). `ARCHITECTURE.md:34` describes
a broader five-layer precedence; see RISK-1.

Accessors: `project_name` falls back to the project directory name
(`config.rs:542-554`), `debug_package` falls back to `package`
(`config.rs:560-566`), `fixtures_dir`/`conformance_path` resolve relative paths
against the project root (`config.rs:568-608`), `fixture_path` probes
`<name>.toml`, `<name>.json`, `<name>/fixture.toml`, `<name>/fixture.json`
(`config.rs:577-590`), and `maestro_binary` prefers `[sdk].maestro` over
`[maestro].binary` (`config.rs:614-619`).

### Validation report

`ForgeConfig::validate` (`config.rs:621-954`) returns `ValidationReport` with
`valid`, `issues`, `project_root`, and optional config paths
(`config.rs:466-473`); issues are `Severity::Error` or `Warning` with a stable
dotted `field` name (`config.rs:452-464`). Error checks include: adapter/version
(`config.rs:625-644`), package names (`config.rs:646-663`,
`util.rs:384-405`), positive retention (`config.rs:664-670`), SHA-256
fingerprint normalization (`config.rs:671-679`, `util.rs:323-334`), relative and
non-traversing build patterns (`config.rs:680-706`), non-empty/valid variant
keys and argv (`config.rs:714-737`, `config.rs:1014-1019`), constrained build
`cwd` (`config.rs:738-746`, `config.rs:1023-1038`), positive build timeout
(`config.rs:747-753`), env variable *names only* (`config.rs:754-762`,
`config.rs:1043-1053`), health ranges (`config.rs:763-776`), the single
supported UI backend and positive poll/settle intervals (`config.rs:777-800`),
all nine timeouts (`config.rs:801-822`), agent/storage bounds
(`config.rs:823-843`), and per-hook required fields (`config.rs:871-920`).
Warnings cover small log caps, missing fixture/conformance files
(`config.rs:844-869`), and hook `extras` entries whose key looks secret-bearing
but whose value does not use `${ENV:NAME}` (`config.rs:921-937`).

`default_project_toml` and `default_global_toml` (`config.rs:1081-1172`) are
the init templates; both explicitly warn against storing signing secrets, and
the project template sets `redact = true`.

## Path discovery and layout

`ForgePaths` (`paths.rs:7-16`) holds `cwd`, `project_root`,
`project_config_path`, `global_config_path`, `global_dir`, `state_dir`, and
`artifact_dir`. `discover` (`paths.rs:18-66`) canonicalizes the cwd via
`canonicalize_or_self`; an explicit project override must be a directory
(otherwise `E_INVALID_ARGUMENT`, `paths.rs:28-39`); without an override it walks
upward until a config is found, otherwise returns the original cwd with no
config (`paths.rs:40-51`). `find_project_config` (`paths.rs:110-131`) prefers
`.androidforge/project.toml`, then legacy `.androidforge/config.toml`, then a
root `project.toml` containing the substring `adapter_version`.

Directory helpers (`paths.rs:68-107`): `<state>/sessions`, `<state>/locks`,
`<state>/active-runs`, `<state>/tools`, `<project>/.androidforge/current-session`,
`<project>/.androidforge`, `<artifacts>/runs/<run_id>`, plus
`with_artifact_dir` for callers that move evidence.

Environment precedence (`paths.rs:133-184`):

| Purpose | Variable order | Fallback |
| --- | --- | --- |
| Global config dir | `ANDROIDFORGE_HOME` → `ANDROIDFORGE_CONFIG_DIR` → `%APPDATA%/AndroidForge` (Windows) → `$XDG_CONFIG_HOME/androidforge` → `$HOME/.config/androidforge` | `.androidforge-global` |
| State dir | `ANDROIDFORGE_HOME/state` → `ANDROIDFORGE_STATE_DIR` → `%LOCALAPPDATA%/AndroidForge` → `$XDG_STATE_HOME/androidforge` → `$HOME/.local/state/androidforge` | `.androidforge-state` |
| Managed tools | derived from state dir (`paths.rs:186-190`) | `<state>/tools` |

Canonicalization is best-effort: `canonicalize_or_self` returns the input on
failure and strips the Windows `\\?\` prefix for readable JSON/logs
(`util.rs:276-286`). Artifact paths are deliberately relative: `ArtifactRef.path`
is documented as relative to the run directory (`model.rs:232-234`),
`artifact::write` normalizes separators to `/` (`artifact.rs:60-62`), and
`safe_join` rejects absolute paths, `..`, roots, prefixes, and empty paths
(`artifact.rs:25-48`).

## Shared models

- `DeviceState` (`model.rs:5-51`) has eight snake_case variants parsed from ADB
  text by `from_adb` (`model.rs:20-32`); only `Device` is operational
  (`model.rs:34-36`). `DeviceKind` (`model.rs:53-78`) infers emulator from the
  `emulator-` serial or `ro.kernel.qemu=1`, physical from `ro.product.model` or
  any alphanumeric serial, else unknown.
- `Device` (`model.rs:80-113`) requires `serial`, `state`, `kind`; every other
  field is `#[serde(default, skip_serializing_if = ...)]`, making the wire
  format additive. `compact()` clears the full `getprop` map for summaries and
  run metadata (`model.rs:175-181`); `basic`, `display_name`, `short_summary`,
  `kind_label` are at `model.rs:115-174`.
- `BuildIdentity` (`model.rs:184-228`) is all-optional except `verified=false`
  and `notes=[]`: package, versions, local/installed APK path and SHA-256,
  certificate SHA-256, `debug_signed`, `verified`, `notes`. `for_package` and
  `summary` are convenience constructors (`model.rs:210-228`).
- `ArtifactRef` (`model.rs:230-268`) — `kind`, `path`, optional `sha256`,
  `size_bytes`, `description`, with fluent builders. The envelope schema fixes
  the checksum shape to 64 hex characters (`schema/androidforge.schema.json:48-59`).
- `ToolInfo` (`model.rs:270-280`) records `name`, `available`, optional
  `path`/`version`/`note`; `missing` and `available` constructors at
  `model.rs:282-306`. `toolchain.rs:23-120` discovers each tool by config path,
  `ANDROIDFORGE_*` env override, SDK layout, then `PATH`.

## JSON envelope and output profiles

`ENVELOPE_SCHEMA_VERSION = 1` (`output.rs:10`). `Envelope` (`output.rs:17-45`)
always carries `schema_version`, `status`, `command`, `exit_code`, `duration_ms`;
optional fields are `run_id`, `session_id`, `device` (`DeviceRef`,
`output.rs:12-15`), `profile`, `summary`, `next`, `result`, `error`, `artifacts`.
`status` is `"success"`, `"error"` (from `emit_error`), or pipeline-style
`"failed"`/`"blocked"` from `CommandSuccess::with_status`
(`output.rs:47-69`, `output.rs:95-98`); consumers must branch on `exit_code` and
`result.final_status` rather than assuming `status == "success"`
(`EXIT_CODES.md:27-29`). The published contract is
`schema/androidforge.schema.json:6-29` with `$defs` for error and artifact at
`schema/androidforge.schema.json:30-61`.

`CommandSuccess` (`output.rs:47-134`) carries command/status/result/human text,
artifacts, session/device/run ids, duration, exit code, compact summary/next
actions, and a `stream` vector of extra NDJSON lines that never enter the
envelope. `OutputOptions` (`output.rs:136-188`) controls `json`, `quiet`,
`compact`, `profile`, `jsonl`, `stats`, and `fields`; `with_jsonl` implies JSON
(`output.rs:173-177`), `with_profile` sets compact mode (`output.rs:167-171`).

`emit_success` (`output.rs:279-345`) clones the result and stream, applies
`--fields` trimming, serializes into an in-memory buffer, and writes once to
stdout so stats are exact. `emit_error` (`output.rs:347-480`) emits one envelope.
`write_json_bytes` pretty-prints unless compact/NDJSON (`output.rs:482-490`);
`write_raw_stdout` is the only stdout writer (`output.rs:492-498`). Progress and
diagnostics go to stderr (`output.rs:500-504`). `format_table` is the shared
human table renderer (`output.rs:506-550`).

Presentation-only trimming: `trim_result_fields` keeps only requested
top-level keys of a JSON object result and fails closed with `E_INVALID_ARGUMENT`
for non-object results or unknown keys, listing the available keys
(`output.rs:196-241`); `trim_stream_fields` touches only nested `result`
objects (`output.rs:243-252`). Envelope-level fields are never removed. Stats
are a single deterministic stderr JSON line with `bytes_div_4` token estimation
(`output.rs:254-277`). CLI wiring is at `main.rs:144-195` (including the
fail-closed empty `--fields` check) and `main.rs:196-254` (success/error paths).

## Secret redaction and scanning

`SECRET_SCAN_MAX_BYTES = 1 MiB` and `SECRET_SCAN_MAX_FINDINGS = 100` bound every
scan (`redact.rs:6-13`). `SecretKind` (`redact.rs:15-57`) has eight stable labels
(`key_value`, `bearer_token`, `private_key`, `aws_access_key`, `github_token`,
`google_api_key`, `openai_key`, `custom_pattern`); `redacted_preview` synthesizes
a preview from category and byte length only — no matched bytes are copied
(`redact.rs:43-56`). `SecretFinding` exposes kind, byte range, 1-based line, and
the safe preview (`redact.rs:59-84`).

Built-in patterns (`redact.rs:86-136`) cover quoted/unquoted password/secret/
token/API-key/authorization assignments, bearer tokens, PEM private-key blocks,
AWS access-key IDs, GitHub token prefixes, Google API keys, and OpenAI keys.
Regexes use simple character classes to keep matching linear. Two patterns set
`preserve_boolean_values=true` so structural values such as `password="false"`
survive (`redact.rs:99-104`).

`Redactor::new` (`redact.rs:151-181`) builds only successfully compiled regexes;
configured patterns and extra patterns are appended as `SecretKind::Custom`.
`with_literal_prefixes` (`redact.rs:183-201`) escapes caller-provided prefixes
so untrusted input is never treated as regex syntax — used by diagnostics for
pairing codes (`crates/androidforge-cli/src/commands/diagnostics.rs:1853-1864`).
`redact` replaces matches with capture-preserving `[REDACTED]`
(`redact.rs:214-242`); `redact_bytes` passes invalid UTF-8 through untouched
(`redact.rs:244-252`); `redact_value` recursively redacts JSON strings and
replaces values of exact sensitive keys unless they are booleans/null
(`redact.rs:254-280`, `redact.rs:368-374`). `scan_secrets` truncates input at a
char boundary, sorts candidates by position then rule order so specific rules
win, collapses overlaps, counts lines, and caps findings (`redact.rs:282-345`).
`SecretScanner` is the always-enabled reusable scanner (`redact.rs:347-366`).
Default redaction is enabled in `RunContext`, which redacts text artifacts,
events, and both `report.json`/`metadata.json` on save (`run.rs:716-724`,
`run.rs:737-755`, `run.rs:956-962`); bundles force a fresh redactor
(`crates/androidforge-cli/src/commands/bundle.rs:126`) and refuse to ship
unredactable opted-in media (`crates/androidforge-cli/tests/cli.rs:5811-5873`).

## Invariants and safety rules

1. **Schema version 1 is fixed.** `ENVELOPE_SCHEMA_VERSION`, manifest
   `schema_version`, event `schema_version`, and every result schema's
   `const: 1` are pinned (`output.rs:10`, `artifact.rs:110-120`,
   `run.rs:737-745`, `schema/*.schema.json`). Consumers should reject unknown
   versions rather than mis-parse; the desktop probe does this for the CLI
   (`ARCHITECTURE.md:180-183`).
2. **Additive fields only within v1.** New optional envelope/result fields must
   use `Option`/`skip_serializing_if` so old payloads remain valid and new
   payloads remain readable by tolerant consumers (`output.rs:23-44`,
   `model.rs:85-112`). The observation schema explicitly tests additive
   `semantics`/`test_tag` fields (`schema_validation.rs:57-93`). Note RISK-2:
   the envelope schema currently sets `additionalProperties: false`.
3. **No secrets in artifacts or findings.** Findings store only category,
   offsets, line, and synthesized preview (`redact.rs:43-84`); secret-looking
   hook extras are warned about (`config.rs:921-937`); init templates warn
   against secrets (`config.rs:1089-1091`, `config.rs:1145-1147`).
4. **Canonical and contained paths.** Discovery canonicalizes or falls back
   explicitly (`paths.rs:26`, `util.rs:276-286`); artifact writes go through
   `safe_join` (`artifact.rs:25-48`); artifact refs are relative with `/`
   separators (`artifact.rs:60-62`, `util.rs:288-292`).
5. **Fail-closed presentation.** Unknown/empty `--fields` keys and non-object
   results error before dispatch (`output.rs:196-241`, `main.rs:169-195`);
   element refs and retries fail closed (`EXIT_CODES.md:142-144`,
   `retry.rs:86-106`).
6. **Bounded work.** Secret scans are byte/finding capped (`redact.rs:6-13`);
   retries are at most 5 attempts over a 20 s window with ≤2 s backoff
   (`retry.rs:14-15`, `retry.rs:136-140`); artifact manifests exclude `.tmp`
   and `manifest.json` and sort deterministically (`artifact.rs:110-161`).

## Tests covering this area

Unit tests (in-file):

| Area | Anchors |
| --- | --- |
| Error codes round-trip / doc drift / stability | `error.rs:412-418`, `error.rs:420-464`, `error.rs:466-478`, `error.rs:480-491` |
| Config merge, profile/storage bounds, unknown fields, packages/fingerprints, fixture resolution, build commands/cwd/timeout/env | `config.rs:1191-1200`, `config.rs:1202-1248`, `config.rs:1250-1283`, `config.rs:1285-1330`, `config.rs:1332-1501` |
| Path discovery from nested cwd and override precedence | `paths.rs:196-210`, `paths.rs:212-220` |
| Envelope serialization, pipeline `failed` status, field trimming, NDJSON stream trimming, exact stats line, table alignment | `output.rs:556-577`, `output.rs:579-607`, `output.rs:609-647`, `output.rs:649-663`, `output.rs:665-673` |
| Redaction shapes, boolean preservation, JSON keys, configured patterns, bounded scanner, safe previews, byte passthrough | `redact.rs:380-442`, `redact.rs:452-481`, `redact.rs:483-530`, `redact.rs:532-546` |
| Artifact safe-join and checksum manifest | `artifact.rs:167-186` |
| Atomic writes (including 8-thread concurrency), duration/fingerprint/version/slug/sanitizer helpers, structured JSON read errors | `util.rs:444-538` |
| Retry allow-list, transient classification, bounded backoff | `retry.rs:146-181` |
| Pinned Maestro metadata consistency | `maestro.rs:96-107` |

Integration tests:

- `crates/androidforge-cli/tests/cli.rs:96-118` — invalid command is a
  structured error with suggestion; `:349-388` compact vs full envelope;
  `:391-436` profile from config/CLI/env; `:520-548` brief errors keep profile
  and bound suggestions; `:1778-1796` retry rejected on state-changing command.
- `crates/androidforge-cli/tests/cli.rs:5745-5809` — `artifacts scan-secrets`
  reports kinds without echoing values and discloses skipped binary/oversized
  files; `:5811-5893` bundle refuses unredactable media without leaking values.
- `crates/androidforge-cli/tests/cli.rs:5945-6145` — NDJSON, `--fields`,
  empty-fields failure, parse-error envelope, exact stderr stats, streamed
  iterations.
- `crates/androidforge-cli/tests/schema_validation.rs:57-93` additive
  observation fields; `:95-110` all schemas valid Draft 2020-12; `:113-146`
  context/agent profiles validate. Schemas live in `/schema` (39 files).
- `crates/androidforge-cli/tests/safety.rs:274` constructs a v1 envelope payload
  as part of the safety surface checks.

## BUGS / RISKS

No confirmed functional correctness bug was found in the audited files. The
following are compatibility, documentation, and defense-in-depth risks, with
severity and code evidence:

- **RISK-1 (Low, documentation drift).** `ARCHITECTURE.md:34` claims precedence
  CLI/profile > environment contract > project adapter > global config >
  defaults. Core `load` only merges global then project (`config.rs:475-493`);
  profile/CLI layers are applied in the CLI (`cli.rs:36-53`,
  `main.rs:144-168`). The architecture page should be updated, not the code.
- **RISK-2 (Medium, forward compatibility).** The envelope schema declares
  `additionalProperties: false` (`schema/androidforge.schema.json:6-29`, `:61`)
  while the Rust `Envelope` is explicitly designed for additive optional fields
  (`output.rs:23-44`). Adding a new envelope field in v1 requires a coordinated
  schema change or older validators will reject otherwise-compatible payloads.
- **RISK-3 (Medium, forward compatibility).** `ErrorCode::deserialize` rejects
  unknown codes (`error.rs:135-144`). A newer CLI emitting a new code cannot be
  deserialized by an older consumer (desktop models or test harnesses), even
  though `status`/`exit_code` are stable; `ARCHITECTURE.md:180-183` only
  schema-gates report payloads, not error codes.
- **RISK-4 (Medium, secret leakage).** Scans are capped at 1 MiB and 100
  findings (`redact.rs:6-13`, `redact.rs:292-296`). A secret after the cap is
  never found, and `report bundle --redact-secrets` refusal depends on the scan
  (`cli.rs:5811-5873`), so an oversized artifact could ship an unreported
  secret. The bounded-scan test intentionally asserts this behavior
  (`redact.rs:509-517`).
- **RISK-5 (Low, documentation drift).** `ARCHITECTURE.md:309` says
  `[diagnostics].redact = false` disables default redaction; the effective gate
  is `redaction.enabled && diagnostics.redact`
  (`crates/androidforge-cli/src/context.rs:223-229`). Either flag alone
  silently disables both built-in and configured patterns.
- **RISK-6 (Low, false positives).** Boolean preservation applies only to the
  two password patterns (`redact.rs:86-109`); structural booleans named
  `token`, `secret`, `api_key`, or `authorization` can be rewritten to
  `[REDACTED]`. The test only covers `password="false"`
  (`redact.rs:398-404`).
- **RISK-7 (Low, coverage gap).** `is_sensitive_key` uses an exact normalized
  key match (`redact.rs:368-374`); derived keys such as `client_secret_value`
  rely on value-shape regexes. `redact_value` preserves booleans/null under
  sensitive keys (`redact.rs:270-272`), so a boolean `password=true` is kept by
  design.
- **RISK-8 (Low, discovery heuristic).** Root `project.toml` is accepted when
  its raw text contains `adapter_version` (`paths.rs:123-129`); an unrelated
  file mentioning the token in a comment would be treated as an adapter.
- **RISK-9 (Low, path handling).** `canonicalize_or_self` strips the Windows
  extended-length prefix (`util.rs:276-286`), and `relative_to` falls back to
  the absolute path string when `strip_prefix` fails (`util.rs:288-292`); an
  artifact registered from outside the run root could disclose a host path in
  the envelope. `safe_join` prevents this for `artifact::write`
  (`artifact.rs:25-48`) but not for all `register` callers.
- **RISK-10 (Low, version comparison).** `version_at_least` splits on
  `.`/`-`/`+` and takes three numeric parts (`util.rs:336-357`), so
  `1.2.0-beta.1` compares as `1.2.0`; prerelease constraints are not modeled.
- **RISK-11 (Low, error taxonomy).** State JSON read/parse failures map to
  `E_CONFIG_INVALID` (`util.rs:261-274`) rather than `E_INTERNAL`, so corrupted
  runtime state exits 8. The exit-code override (`error.rs:279-307`,
  used at `crates/androidforge-cli/src/commands/report.rs:553-564`) also means
  `exit_code` can differ from `error.code`'s canonical exit; consumers must
  read both.

## Cross-references

- `docs/architecture/01-workspace-build-release.md` — workspace crates, build,
  and release context for this foundation crate.
- Sibling documents in this `docs/architecture/` series cover the consumers of
  these contracts: sessions and ownership, runs/reports/artifacts, CLI/output
  and agent profiles, and diagnostics/redaction flows. The root
  `ARCHITECTURE.md` sections "Output model" (`:36-40`), "Runs and reports"
  (`:204-218`), "Sessions and ownership" (`:219-241`), and "Redaction"
  (`:307-309`) are the current cross-topic summaries.
- Machine contracts: `EXIT_CODES.md:31-110` (error/exit table),
  `schema/androidforge.schema.json` (envelope), `schema/adapter.schema.json`
  (adapter config), `schema/report.schema.json` (evidence), and the JSON
  Schemas exercised by `crates/androidforge-cli/tests/schema_validation.rs`.

## How to extend safely

1. **New error code:** add a row to the `error_codes!` table
   (`error.rs:47-124`) and a matching row to `EXIT_CODES.md` with the same exit
   code and recoverability; the drift test (`error.rs:420-464`) enforces this.
   Treat the code string and exit number as permanent once released.
2. **New config key:** add a struct field with `#[serde(default,
   skip_serializing_if = ...)]` under an existing `deny_unknown_fields` section
   (`config.rs:400-419`), add a default in `Default`, add validation with a
   dotted `field` name in `validate` (`config.rs:621-954`), and update both init
   templates (`config.rs:1081-1172`) plus `schema/adapter.schema.json`.
3. **New envelope field:** keep it optional and omitted when absent
   (`output.rs:17-45`), thread it through `CommandSuccess`/`OutputOptions`,
   update `schema/androidforge.schema.json` (see RISK-2), and add a
   representative payload to `schema_validation.rs`. Never remove or rename a
   v1 field; bump the schema version only for a incompatible change.
4. **New output profile or flag:** implement presentation-only changes in
   `OutputOptions`/`compact` (`output.rs:136-188`, `crates/androidforge-cli/src/compact.rs:47-70`);
   never mutate the stored `result`, report, or artifacts. Add both a unit test
   in `output.rs` and a CLI test alongside `cli.rs:349-436`.
5. **New secret shape:** add a linear-time pattern to `DEFAULT_PATTERNS`
   (`redact.rs:86-136`) with a `SecretKind` label and a value-free preview; add
   positive and near-miss tests (`redact.rs:380-546`). For caller-supplied
   prefixes use `with_literal_prefixes` (`redact.rs:183-201`), never raw regex
   input. Keep scan bounds intact.
6. **New path/dir:** add a `ForgePaths` helper (`paths.rs:68-107`) rather than
   recomputing env fallbacks; keep artifact references relative and pass them
   through `artifact::safe_join` (`artifact.rs:25-48`).
7. **Retries:** only extend the explicit allow-list in `retry.rs:17-54`;
   state-changing operations must remain single-dispatch (`retry.rs:86-106`,
   `EXIT_CODES.md:142-144`).
