# Architecture 01 — Workspace, build, release and distribution machinery

## Scope and authority

This document covers the workspace manifest and lockfile, toolchain/license policy, GitHub Actions CI
and release workflows, Windows packaging (`package.ps1`, Inno Setup, Scoop), the `schema/` registry and
file inventory, `dist/` conventions, repository top-level layout, versioning/exit-code/count gates and
asset-hash behavior.

> **Code is truth; docs can be stale.** Every claim below is anchored to source with `file:line`.
> Prose in `ARCHITECTURE.md`, `SCHEMA.md`, `EXIT_CODES.md`, `packaging/README.md`,
> `packaging/scoop/README.md`, release notes and ledgers is treated as a *claim to verify*, not as
> evidence. Where they disagree with code or generated artifacts, the code/artifact wins and the
> discrepancy is recorded in **BUGS/RISKS**. The canonical architecture overview is the root
> `ARCHITECTURE.md` (313 lines); there is no `docs/ARCHITECTURE.md`.

No code was changed, no build/test/device command was run and no commit was made to produce this
document; it is a read-only audit of the working tree at `A:\Projects\Active\AndroidForge`.

## File inventory (in scope)

Counts are total physical lines including blanks, measured with `File.ReadAllLines().Count`.

| Relative path | Lines | Role |
| --- | ---: | --- |
| `Cargo.toml` | 63 | Workspace manifest: members, package metadata, dependency policy, release profile. |
| `Cargo.lock` | 5429 | Cargo v4 lockfile; pins every registry checksum and all 11 workspace packages. |
| `rust-toolchain.toml` | 4 | Rustup channel `stable`, components `rustfmt`/`clippy`, minimal profile. |
| `deny.toml` | 46 | `cargo-deny` advisory/license/ban/source policy used by the CI supply-chain job. |
| `.github/workflows/ci.yml` | 152 | Six parallel CI jobs: fmt, clippy, test, release-hygiene, supply-chain, build. |
| `.github/workflows/release.yml` | 202 | Single tag-triggered `release-windows` job: validate → build → package → hash gate → publish. |
| `packaging/package.ps1` | 112 | Builds CLI/desktop ZIPs, optional installer, screenshot ZIP and `SHA256SUMS.txt`. |
| `packaging/README.md` | 41 | Human packaging guide and installer properties (partly stale; see B1). |
| `packaging/windows/androidforge.iss` | 73 | Inno Setup 6/7 script: per-user install, files, icons, uninstall. |
| `packaging/scoop/androidforge.json` | 33 | Scoop manifest: version, URL, SHA-256, `bin`, `shortcuts`, `checkver`, `autoupdate`. |
| `packaging/scoop/README.md` | 13 | Scoop limitations note (stale hash claim; see B1). |
| `dist/SHA256SUMS.txt` | 5 | Generated checksum manifest for the five published assets. |
| `dist/androidforge-cli-windows-x86_64.zip` | n/a | CLI-only asset consumed by desktop update/repair. |
| `dist/androidforge-desktop-windows-x86_64.zip` | n/a | Portable desktop + CLI asset consumed by Scoop and desktop update. |
| `dist/androidforge-windows-x86_64-setup.exe` | n/a | Per-user Inno Setup installer. |
| `docs/release-notes/v1.1.0.md` | 162 | Current release notes; contains the final asset hash table checked by release CI. |
| `ARCHITECTURE.md` | 313 | Root overview; workspace table at 5–21, CI recommendation at 311. |
| `SCHEMA.md` | 510 | Schema contract/run-layout reference; 38-schema table at 16–57. |
| `EXIT_CODES.md` | 144 | Stable code/exit/recoverability table machine-checked by a Rust test. |
| `.gitignore` | 45 | Ignores `/dist/` (23), SPEC drafts (20), runtime state (6–16), secrets (29–35). |
| `tests/README.md` | 37 | Local release harness inventory; explicitly not `cargo test`. |
| `tests/supply-chain.ps1` | 104 | Local license/duplicate/wildcard inventory; never edits `Cargo.lock`. |
| `crates/androidforge-cli/src/commands/doctor.rs` | 2386 | `schema list|show` implementation and the embedded 38-entry schema registry. |
| `crates/androidforge-cli/src/commands/catalog.rs` | 826 | Clap-derived command catalog and MCP tool generation source. |
| `crates/androidforge-cli/tests/schema_validation.rs` | 1137 | Integration tests for registry and schema validation. |
| `crates/androidforge-core/src/error.rs` | 492 | `ErrorCode` macro table and exit-code documentation/stability tests. |
| `desktop/src/backend/compatibility.rs` | 63 | Exact CLI version + envelope schema probe before desktop actions are enabled. |
| `desktop/src/backend/update.rs` | 380 | Release lookup, asset names, `SHA256SUMS.txt` parsing, URL allowlist. |

### `schema/` file inventory (38 JSON files, line counts)

`a11y` 158, `action-receipt` 97, `adapter` 194, `agent-brief` 32, `agent-test` 54, `analysis` 220,
`androidforge` 63, `apk-diff` 81, `apk-resolution` 68, `app-data` 20, `app-verify` 15, `bundle` 63,
`capture-launch` 116, `conformance` 57, `context` 69, `diagnosis` 138, `fixture` 133, `frames` 110,
`health` 82, `hook` 38, `maintenance` 183, `matrix` 64, `network-mock-scenario` 45, `network-mock` 30,
`observation` 131, `performance` 156, `recurrence` 83, `repair-plan` 90, `report` 77, `scenario` 190,
`session-ensure` 44, `session-list` 41, `tools-catalog` 49, `ui-diff` 82, `ui-wait` 21,
`visual-baseline` 68, `visual-diff` 59, `wireless` 17. Each is a versioned JSON Schema (`schema_version
= 1`, `adapter_version = 1`, fixture/conformance `version = 1`) per `SCHEMA.md:59–61`.

## Repository top-level layout

- `crates/` — ten workspace library/binary crates named in `Cargo.toml:4–13`; each declares
  `version.workspace = true` (e.g. `crates/androidforge-cli/Cargo.toml:3`) and `publish = false`
  (`crates/androidforge-cli/Cargo.toml:10`). `androidforge-test-support` is test-only.
- `desktop/` — eleventh workspace member (`Cargo.toml:14`); egui/eframe sidecar binary, not a library
  dependency of the CLI. It talks to the CLI via argv/JSON (`ARCHITECTURE.md:163–202`).
- `schema/` — machine-checkable JSON Schemas embedded into the CLI at compile time via `include_str!`
  (`doctor.rs:1634–1789`).
- `packaging/` — `package.ps1`, Inno Setup script, Scoop manifest and their guides.
- `dist/` — **generated and gitignored** (`.gitignore:22–23`); contains only the four local artifacts
  listed above (no screenshot ZIP for v1.1.0, consistent with `docs/release-notes/v1.1.0.md:126`).
- `docs/` — `architecture/`, `release-notes/` (19 versions, v0.3.0…v1.1.0), `screenshots/v1.0.0/`,
  and maintained guides `COOKBOOK.md`, `SUPPLY_CHAIN.md`, `VERIFICATION`-adjacent notes.
- `tests/` — six PowerShell release harnesses (`tests/README.md:7–13`); not part of `cargo test`.
- `examples/`, `case-studies/` — adapter/example projects and evidence-ledger layouts; case-study
  run JSON is gitignored (`.gitignore:13–17`) because it may contain machine paths/app data.
- Root docs — `README.md`, `ARCHITECTURE.md`, `SCHEMA.md`, `EXIT_CODES.md`, `CHANGELOG.md`,
  `ACCEPTANCE.md`, `CAPABILITIES.md`, `COMPATIBILITY.md`, `VERIFICATION.md`,
  `RELEASE_1.1.0_LEDGER.md`, `AGENT_GUIDE.md`, etc. `SPEC-v0/1/2.md` are local drafts
  (`.gitignore:19–20`) and are not authoritative contracts.

## Workspace and dependency architecture

`Cargo.toml:1–15` declares `resolver = "3"` and an explicit 11-member list; there is no `exclude`.
All members inherit `version = "1.1.0"`, `edition = "2024"`, `rust-version = "1.95"`, MIT license and
repository URL from `[workspace.package]` (`Cargo.toml:17–23`). `[workspace.dependencies]`
(`Cargo.toml:25–58`) centralizes the eleven internal path crates and the external runtime/dev set
(clap 4.6, serde 1.0, tokio 1.54, zip 9.6.0, ureq 3.5.2, rustls 0.23, `jsonschema` only as a
dev-dependency at `crates/androidforge-cli/Cargo.toml:47`). `profile.release` uses `codegen-units = 1`,
`lto = "thin"`, `strip = true` (`Cargo.toml:60–63`) — the two shipped executables are therefore
single-codegen-unit, thin-LTO, symbol-stripped builds.

`Cargo.lock:1–3` is Cargo lockfile `version = 4`; registry packages carry `source` and `checksum`
(e.g. `Cargo.lock:5–14`). The eleven workspace packages are at `Cargo.lock:196–379`: every one is
`version = "1.1.0"`, and the dependency lists confirm the acyclic direction described in
`ARCHITECTURE.md:21` — `cli` depends on all feature crates (246–279), `desktop` depends on none of them
(302–323), `test-support` has no dependencies (366–367). All builds/tests use `--locked` in CI
(`ci.yml:37,47,114`; `release.yml:74`), so the lockfile is the build authority.

`rust-toolchain.toml:1–4` selects a **floating** `stable` channel with minimal profile and both
components; CI independently installs `@stable` with the needed component (`ci.yml:22–25,33–36,45–46,
112–113`). `deny.toml` denies yanked crates and four named unmaintained advisories
(`deny.toml:1–12`), allows a permissive license list with `confidence-threshold = 0.8` (14–35), warns
on multiple versions/wildcards (37–41, deliberately because workspace path deps are unversioned), and
denies registries/git sources other than crates.io (43–46). `docs/SUPPLY_CHAIN.md:3–19` documents the
same policy; `tests/supply-chain.ps1:29–64` provides a local, evidence-writing inventory.

## Versioning, exit codes and count gates

**Version fields.** Single source is `Cargo.toml:18`. Derived fields: CLI binary `[[bin]] name =
"androidforge"` (`crates/androidforge-cli/Cargo.toml:12–14`) prints `androidforge <version>` from
clap/`CARGO_PKG_VERSION`; catalog `generated_by` uses the same macro (`catalog.rs:70`); desktop probe
requires exact equality (`compatibility.rs:15–23`) and rejects unknown schema lists (25–38); installer
metadata is `MyAppVersion`/`VersionInfo*` (`androidforge.iss:5–10,37–42`) with
`VersionInfoVersion = <version>.0`; Scoop `version` and URL must contain `v<version>`
(`androidforge.json:2,8`; gates at `ci.yml:75–78`, `release.yml:44–47`); release notes live at
`docs/release-notes/v<version>.md` (`ci.yml:80–85`, `release.yml:49–54`).

**Exit codes.** `crates/androidforge-core/src/error.rs:47–121` defines the code/exit/recoverability
table via a macro that generates `as_str`, `exit_code`, `default_recoverable` and `from_code`
(18–43). `EXIT_CODES.md:31–110` is machine-checked against that table by
`exit_codes_document_matches_the_error_enum` (`error.rs:420–464`), which parses each Markdown row and
fails on unknown codes, exit drift, recoverability drift or missing entries. Stability tests pin the
family codes (`error.rs:466–478`) and 1.1.0 additions (`error.rs:480–491`). Envelope
`exit_code` is populated from the error (`output.rs:372`), and partial/performance outcomes map to 10/11
(`error.rs:120–121`, `run.rs:923–927`).

**Count gates.** Both workflows hardcode three magic numbers: 219 catalog commands, 221 MCP tools,
38 schema files (`ci.yml:126–145`; `release.yml:91–110`). The catalog is derived from clap itself
(`catalog.rs:4–6,54–73`), so parser changes move the count; the MCP surface is generated from it. The
filesystem count is `Get-ChildItem schema -Filter *.json`, **not** a comparison against the registry.
Rust tests assert only `count >= 20` (`schema_validation.rs:109`) and spot-check named schemas
(`schema_validation.rs:846–856`) — exact counts are enforced only in CI/release YAML.

## CI job graph (`ci.yml`)

Triggers: push/PR to `main` plus `workflow_dispatch` (`ci.yml:3–8`); `permissions.contents: read` (10–11).
All six jobs are independent — **there are no `needs:` edges** — and run in parallel:

1. `fmt` (17–26): `cargo fmt --all -- --check`.
2. `clippy` (28–37): `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings`.
3. `test` (39–47): `cargo test --locked --workspace`, 25-minute timeout.
4. `release-hygiene` (49–96): version extraction (57–58), four installer version regexes (60–73),
   Scoop version/URL (75–78), release notes + CHANGELOG section/link (80–85), required license files
   and their presence in both `package.ps1` and the `.iss` (87–95). No hash check by design.
5. `supply-chain` (98–105): ubuntu-latest `cargo-deny-action@v2` with
   `check advisories bans licenses sources`.
6. `build` (107–152): release build, `--version` smoke (114–115), version consistency across
   Cargo.toml/CLI/installer (116–125), count gates (126–145), and upload of
   `androidforge-windows-x86_64-binaries` containing both EXEs with `if-no-files-found: error`
   (146–152).

All jobs except `supply-chain` run on `windows-latest`. Cache is `Swatinem/rust-cache@v2` throughout.

## Release workflow behavior (`release.yml`)

Single job `release-windows` (14–17), triggered only by tag `v*` (3–6), with
`permissions.contents: write` (8–9). Steps, sequentially:

1. **Validate release version and content** (23–65): the same checks as `release-hygiene` plus
   required assets. Failure here stops before any build.
2. **Install Inno Setup** (67–69): `choco install innosetup --no-progress -y`.
3. **Build and verify** (71–89): `cargo build --locked --workspace --release`, then `GITHUB_REF_NAME`
   must start with `v`, the suffix must equal `Cargo.toml:18`, and CLI `--version` must equal
   `androidforge <version>`.
4. **Count gates** (91–110): identical 219/221/38 constants to CI (duplicated, not shared).
5. **Package** (112–122): `./packaging/package.ps1 -SkipBuild`; hard-fails if the installer or
   portable ZIP is absent, converting `package.ps1`'s soft warning into a release blocker.
6. **Final asset hash gate** (124–157): release-only (comment at 127 notes normal CI must stay green
   while hashes are pending). Parses `SHA256SUMS.txt`, requires a 64-hex Scoop hash (132–136), needs
   ≥3 hash-table rows in the release notes with no `PENDING` (138–144), then requires each of five
   assets to appear in `SHA256SUMS.txt` and its hash to occur somewhere in the notes (146–156). The
   desktop ZIP hash must equal the Scoop hash (153–155).
7. **Upload artifact** (159–170): `androidforge-windows-x86_64-release` with CLI ZIP, desktop ZIP,
   screenshot wildcard, installer, checksums and both EXEs; `if-no-files-found: error`.
8. **Create or update GitHub release** (172–202): `GH_TOKEN` comes from `github.token` (174–175) — no
   stored secret. Notes are `--notes-file docs/release-notes/<tag>.md` when present, otherwise
   `--generate-notes` (177–180). Six fixed assets plus an optional screenshot ZIP (181–190). Existing
   releases are updated with `gh release upload --clobber` and `gh release edit` (191–198); new ones
   use `gh release create` (199–201). Reruns are idempotent by design.

## Packaging architecture

`packaging/package.ps1:1–4` accepts `-SkipBuild`/`-SkipInstaller`; `$ErrorActionPreference = 'Stop'`
and `Set-Location` to the repository root (6–8). It extracts the workspace version with an
**unanchored** regex (10–12), optionally builds (15–18), and hard-fails if either EXE or `LICENSE` is
missing (20–22). `dist` is created at 24.

- CLI ZIP (`26–29`): only `target\release\androidforge.exe`; consumed by desktop repair/update.
- Portable ZIP (`31–62`): a temp staging dir with both EXEs adjacent (36–37), five docs (38–40), two
  font OFL texts (41–43) and a generated `PORTABLE.txt` (44–59) that documents unsigned status and
  out-of-folder state locations. Compressed to `androidforge-desktop-windows-x86_64.zip` (60–62).
- Screenshot ZIP (`64–74`): deletes other-version `androidforge-screenshots-*.zip` files unconditionally,
  then zips `docs\screenshots\v<version>` if present.
- Installer (`76–95`): finds `iscc.exe` on PATH or six conventional locations (77–88), compiles
  `packaging\windows\androidforge.iss` (90), and only warns if Inno Setup is absent (93).
- Hashes (`97–112`): hashes whatever of six candidate assets exist, writes lowercase SHA-256 with
  two spaces + basename to `dist\SHA256SUMS.txt`, then prints it and the `dist` listing.

`androidforge.iss:5–10` defines names/version; `[Setup]` (12–42) installs per-user to
`{localappdata}\Programs\AndroidForge` with `PrivilegesRequired=lowest`, x64-only, `CloseApplications=yes`,
`OutputDir=..\..\dist` and `OutputBaseFilename=androidforge-windows-x86_64-setup`. `[Files]` (50–59)
places both EXEs adjacent in `{app}` plus LICENSE/README/USER_GUIDE/CHANGELOG/THIRD_PARTY_NOTICES and
both OFL texts. `[Icons]` (61–65) adds Start Menu items, an uninstall shortcut and an optional desktop
icon; `[Run]` (67–68) launches the cockpit; `[UninstallDelete]` (70–73) removes only `*.bak-*`, so
`%APPDATA%`/`%LOCALAPPDATA%` config and project artifacts survive upgrade/uninstall.

`packaging/scoop/androidforge.json:1–33` version-pins the desktop ZIP URL (8) and hash (9), exposes
both EXEs as `bin` (12–15) and a desktop `shortcut` (16–18), with `checkver.github` (19–21) and
`autoupdate` URL/hash-regex driven by `SHA256SUMS.txt` (22–31).

## Schema registry, `dist/` conventions and public contracts

`doctor.rs:1592–1605` implements `schema list` from `schema_files()`; `show` validates JSON and returns
an `E_INVALID_ARGUMENT` with available names for unknown inputs (1606–1632). The registry at
`doctor.rs:1634–1789` is a static list of 38 `(filename, include_str!(...))` pairs — schemas are
compiled into the binary, so the CLI works without a `schema/` directory at runtime. `SCHEMA.md:16–57`
lists the same 38 files; the count gate independently checks the filesystem at `ci.yml:143–144`.

`dist/` is generated, ignored (`.gitignore:22–23`), and **not** an input to source control: release
rebuilds its contents from `target/release` on every tag. Naming is fixed:
`androidforge-cli-windows-x86_64.zip`, `androidforge-desktop-windows-x86_64.zip`,
`androidforge-windows-x86_64-setup.exe`, `androidforge-screenshots-v<version>.zip` (optional), and
`SHA256SUMS.txt`. `desktop/src/backend/update.rs:9–13` hardcodes the CLI/desktop checksum asset names
and parses `SHA256SUMS.txt` with a whitespace-split, 64-hex-only parser (139–165) after allowlisting
the GitHub download host (167–175). `packaging/README.md:10–17` documents the same five outputs.

Install layout: both executables in `{app}` (or beside each other in the portable ZIP), docs/font
licenses alongside, config in `%APPDATA%\AndroidForge` and state in `%LOCALAPPDATA%\AndroidForge`,
project artifacts in `.artifacts` (`package.ps1:44–59`; `androidforge.iss:21,50–59,70–73`).

## Invariants and safety

- **Single version source / no drift:** all version-bearing files are gated in both workflows
  (`ci.yml:57–95,119–125`; `release.yml:26–65,77–89`). Unlocked builds are never released.
- **Count gates:** 219/221/38 enforce catalog/MCP/schema surface deliberately, so silent command
  removal or schema loss fails CI (`ci.yml:131–145`).
- **Hash gates:** `SHA256SUMS.txt` must contain every published asset, release notes must contain
  each hash, Scoop must equal the desktop ZIP hash and be real 64-hex (`release.yml:124–157`).
- **No-publish rules:** all workspace crates set `publish = false`; CI has `contents: read`
  (`ci.yml:10–11`); only a `v*` tag gets `contents: write` and invokes `gh release`
  (`release.yml:3–9,172–202`); release notes must exist and CHANGELOG must have a matching section/link.
- **Installer behavior:** per-user/no-admin, adjacent binaries preserved for sidecar discovery,
  user state outside `{app}`, optional desktop shortcut only, no silent state deletion, unsigned
  binaries explicitly disclosed (`package.ps1:44–51`; `androidforge.iss:3,70–73`;
  `packaging/README.md:36–41`).
- **Release idempotence:** existing tag releases are updated with `--clobber` rather than failing
  (`release.yml:191–198`).
- **Tooling:** `--locked` everywhere; `cargo-deny` gates advisories/yanked/licences/sources; the
  four advisory ignores are explicit and documented (`deny.toml:4–12`).

## Tests and CI verification for this area

- `ci.yml:17–47` — fmt, strict clippy and full locked workspace test suite; `ARCHITECTURE.md:311`
  expects exactly these plus the genericity test (which runs as part of `cargo test --workspace`).
- `ci.yml:49–96` / `release.yml:23–65` — release-hygiene checks.
- `ci.yml:98–105` — `cargo deny` policy; documented in `docs/SUPPLY_CHAIN.md:10–19`.
- `ci.yml:107–152` / `release.yml:71–110` — build, `--version`, version consistency and count gates.
- `release.yml:112–157` — packaging presence checks and final hash gate.
- `crates/androidforge-core/src/error.rs:420–491` — exit-code doc-parity and stability tests.
- `crates/androidforge-cli/tests/schema_validation.rs:846–856` and `:109` — registry membership and
  minimum-count assertions (weaker than the CI exact gates).
- `tests/supply-chain.ps1:29–64`, `tests/README.md:7–13` — local harnesses, **not** run by `cargo test`.
- `docs/release-notes/v1.1.0.md:83–92,143–162` and `VERIFICATION.md` record the human-executed host
  gates (784 pre-fix tests / 375 post-fix CLI tests, 219/221/38 counts, asset hashes).

## BUGS / RISKS

| ID | Severity | Area | Evidence and impact |
| --- | --- | --- | --- |
| B1 | Low | Stale doc | `packaging/README.md:31–34` and `packaging/scoop/README.md:3–10` still say the Scoop hash is the v1.0.0 placeholder `8066ea28…` and must be replaced. Code says otherwise: `packaging/scoop/androidforge.json:9` is `7a8d2325…`, matching `dist/SHA256SUMS.txt:2`, `docs/release-notes/v1.1.0.md:120` and `docs/release-notes/v1.1.0.md:126`. A maintainer may "fix" a correct hash and break `release.yml:153–155`. |
| B2 | Medium | Fragile assumption | Version extraction is inconsistent: `package.ps1:10–12` uses an unanchored first-match regex, CI uses `^version = …` (`ci.yml:57`, `release.yml:26`). Any inline `version = "…"` moved ahead of `Cargo.toml:18` silently packages the wrong version locally while CI disagrees. |
| B3 | Medium | Fragile gate / test gap | 219/221/38 are duplicated in four places (`ci.yml:135,141,144`; `release.yml:100,106,109`); no Rust test asserts exact counts (`schema_validation.rs:109` only `>= 20`). Adding a command/schema requires editing up to five files; a missed edit blocks release. |
| B4 | Medium | Test gap | No test ties the `schema/` filesystem file set to `doctor.rs:1634–1789`. `schema_validation.rs:846–856` spot-checks two names. A schema added to disk *and* to the hardcoded count but not registered would ship undiscoverable. |
| B5 | Low | Convention risk | `/dist/` is gitignored (`.gitignore:22–23`) yet release notes/ledgers cite those local files as verification evidence. Local `dist/` may be stale; only tag rebuilds are authoritative. |
| B6 | Medium | Reproducibility | Toolchain is floating `stable` (`rust-toolchain.toml:2`; `ci.yml:22,33,45,112`) while MSRV is `1.95` (`Cargo.toml:20`). No exact compiler pin; released hashes are only reproducible with the same toolchain. |
| B7 | Medium | Time-bomb policy | `deny.toml:7–12` permanently ignores four advisories; any new advisory fails `ci.yml:98–105`. Documented as post-0.9.4 migration debt (`docs/SUPPLY_CHAIN.md:16–19`). |
| B8 | Medium | Process gap | Release is tag-triggered (`release.yml:3–6`) with no dependency on CI (`ci.yml:3–8` has no fan-in). A red `main` can still publish a tag; gates are duplicated inside the release job rather than inherited. |
| B9 | Low/Medium | Weak gate | `release.yml:138–155` requires ≥3 rows, no `PENDING`, and each hash to appear *somewhere* in the notes; it does not bind a hash to its named asset row. A swapped hash table passes. |
| B10 | Low | Silent degradation | `package.ps1:97–104` filters missing assets with `Where-Object { Test-Path $_ }`; local packaging can emit an incomplete `SHA256SUMS.txt` without failing CI locally. `release.yml:117–122,146–156` catches this only on tag. |
| B11 | Low | Destructive local action | `package.ps1:64–70` deletes every other-version `androidforge-screenshots-*.zip` in `dist` even when no new gallery exists (no `-Yes` gate). |
| B12 | Medium | Documented risk | Assets are unsigned (`package.ps1:44–51`; `androidforge.iss:3`; `packaging/README.md:36–41`); SmartScreen warnings are expected and no verified publisher is claimed. |
| B13 | Low | Installer behavior | `androidforge.iss:35` `CloseApplications=yes` can terminate running AndroidForge processes during upgrade; no explicit consent prompt beyond installer UX. |
| B14 | Low | Documented limitation | Scoop manifest is not in an official bucket (`packaging/scoop/README.md:7–8`); `autoupdate` will only work once a maintainer publishes it. |
| B15 | Low | Late failure | Hash/release-note consistency is intentionally excluded from CI (`release.yml:127`); broken hash tables are discovered only after a tag is pushed. |
| B16 | Low | Divergence | CI uploads its own binaries (`ci.yml:146–152`) but the release rebuilds from the tag (`release.yml:71–89`). Published hashes come from the release job; the CI artifact is never reused or compared. |
| B17 | Low | Asymmetry | `gh release edit` passes `--prerelease=false` (`release.yml:197`) while `gh release create` does not (`release.yml:200`); the default is non-prerelease so behavior currently matches. |
| B18 | Low | Doc mismatch | `ARCHITECTURE.md:5–21` lists the workspace but says nothing about release/hash gates; `ARCHITECTURE.md:311` phrases mandatory CI checks as "CI should run". Docs must be read as claims, not controls. |

## Cross-references to sibling architecture docs

At the time of this audit `docs/architecture/` contains only this file; sibling documents are being
written in parallel by other workstreams. The intended connection map (verify against the actual files
when they land; `ARCHITECTURE.md:5–21` is the canonical crate map):

- **CLI/output/envelope contract** (`schema_version`, `status`, `exit_code`, `--json`, `--fields`,
  `--stats`) — consumes the version from `Cargo.toml:18` and the exit codes from
  `error.rs:47–121`; `SCHEMA.md:263–315` and `EXIT_CODES.md`.
- **Core runtime, runs and reports** — `report.json` hashes are the per-run analogue of
  `SHA256SUMS.txt` (`SCHEMA.md:317–450`); install/report integrity relies on the same SHA-256 policy.
- **ADB/emulator/app and UI/diagnostics layers** — feature crates listed in `Cargo.toml:4–13` and
  `Cargo.lock:196–379`; no release-specific behavior beyond inclusion in the two binaries.
- **Automation, agent loop and desktop cockpit** — `tools catalog`/MCP counts are the 219/221 gates;
  desktop compatibility probe (`compatibility.rs:15–45`) and update/repair asset names
  (`update.rs:9–13`) are the consumer side of this document's release contract.
- **Schemas/evidence** — `SCHEMA.md:16–57` and the 38-file registry in `doctor.rs:1634–1789`.

## How to extend safely

1. **Version bump:** edit `Cargo.toml:18` only, then update `androidforge.iss:6,37–39`,
   `packaging/scoop/androidforge.json:2,8–9`, `CHANGELOG.md`, add
   `docs/release-notes/v<version>.md` with a five-row hash table, and refresh the checksum manifest by
   running packaging. Do **not** hand-edit `Cargo.lock` workspace versions or `dist/`.
2. **New schema:** add `schema/<name>.schema.json`, register the `include_str!` pair in
   `doctor.rs:1634–1789`, document it in `SCHEMA.md:16–57`, and update the hardcoded `38` in
   `ci.yml:144` and `release.yml:109` (preferably replace all magic counts with a shared check).
3. **New command/MCP tool:** expect 219/221 to move in both workflows; verify with
   `tools catalog --json` and `tools schema --format mcp --json`, then update the four constants and
   `tools-catalog.schema.json` if the catalog shape changes.
4. **Packaging change:** keep both EXEs adjacent, keep `THIRD_PARTY_NOTICES.md` and both OFL texts in
   `package.ps1`, `androidforge.iss` and `ci.yml:87–95`; re-check the desktop ZIP hash against Scoop.
5. **Policy change:** edit `deny.toml` with a dated rationale and update `docs/SUPPLY_CHAIN.md`; never
   add a new advisory ignore silently.
6. **Release process change:** keep validation before build, keep the hash gate before upload, and
   preserve `--clobber` idempotence; any new asset must be added to `package.ps1:97–104`, the release
   upload arrays (`release.yml:181–190`) and the hash gate list (`release.yml:130`).
