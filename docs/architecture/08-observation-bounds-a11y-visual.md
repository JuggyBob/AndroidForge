# 08 — Observation, refs/bounds, accessibility and visual baselines

## Scope and authority

This volume documents the *evidence layer* of AndroidForge: compact UI observations and their
tokens, stable `el-` element references, semantic diffs with bounds-stability filtering, action
receipts, structural/WCAG accessibility audits, colour sampling, PNG decoding and comparison, and
named screenshot baselines. It covers the four CLI handlers
`crates/androidforge-cli/src/commands/{observation,receipt,visual,visual_baseline}.rs`, the three
`crates/androidforge-ui/src/{a11y,color,visual}.rs` primitives, and the seven schemas
`observation`, `action-receipt`, `ui-wait`, `a11y`, `visual-diff`, `visual-baseline`, `ui-diff`.
CLI wiring that invokes these handlers (`commands/ui.rs`, `commands/diagnostics.rs`, `cli.rs`) and
the shared ref formula (`ui/src/selector.rs`) are cited as verification anchors but are not
inventoried as in-scope files.

> **Code is truth; docs can be stale.** The root `ARCHITECTURE.md` was read as an intent document
> and every claim below was re-verified against source. Where prose and code disagree, the
> `file:line` anchors here win; one such divergence is recorded in **Bugs/Risks**. This document is
> read-only architecture documentation: no code was edited, no build/test was run, no device was
> touched. Examples use synthetic paths and values only; no secrets or PII appear.

## File inventory (in scope)

| Relative path | Lines | Role |
| --- | ---: | --- |
| `crates/androidforge-cli/src/commands/observation.rs` | 2423 | Observation model, token store, ref assignment, diff engine, `ui observe`/`ui diff` handlers, unit tests. |
| `crates/androidforge-cli/src/commands/receipt.rs` | 748 | `ActionReceipt` model/builder, deterministic effect classification, dialog evidence, unit tests. |
| `crates/androidforge-cli/src/commands/visual.rs` | 417 | `VisualDiff` model, region parsing, PNG pixel comparison, diff-image writer, unit tests. |
| `crates/androidforge-cli/src/commands/visual_baseline.rs` | 863 | Named baseline validation, manifest store, size/pixel/hash checks, named compare, unit tests. |
| `crates/androidforge-ui/src/a11y.rs` | 976 | Pure structural + contrast audit primitives, bounded findings, unit tests. |
| `crates/androidforge-ui/src/color.rs` | 591 | Hex parsing, RGB/Rgba, sampling, majority/average, tolerance metric, WCAG ratio, unit tests. |
| `crates/androidforge-ui/src/visual.rs` | 193 | Single library PNG decoder to row-major RGBA, `Image` type, unit tests. |
| `schema/observation.schema.json` | 131 | Compact observation / `--semantics` / `--full` payload contract. |
| `schema/action-receipt.schema.json` | 97 | Action receipt contract (dispatch, effect, completeness, postcondition). |
| `schema/ui-wait.schema.json` | 21 | Wait/assert/settle result contract. |
| `schema/a11y.schema.json` | 158 | `ui audit a11y` report contract. |
| `schema/visual-diff.schema.json` | 59 | Screenshot comparison contract. |
| `schema/visual-baseline.schema.json` | 68 | Baseline record and manifest contract (`oneOf`). |
| `schema/ui-diff.schema.json` | 82 | Semantic UI diff contract. |

Supporting files read for verification (not inventoried above): `crates/androidforge-ui/src/selector.rs:395-435`
(shared ref formula), `crates/androidforge-cli/src/commands/ui.rs:1155-1290` (`ui audit a11y`),
`crates/androidforge-cli/src/commands/diagnostics.rs:60-129,1183-1198,1351-1662` (screenshot compare,
baselines), `crates/androidforge-cli/src/cli.rs:1395-1492,1756-1833` (arguments),
`crates/androidforge-core/src/config.rs:255-268` (retention default),
`crates/androidforge-cli/src/commands/doctor.rs:1668-1779` (schema registry).

## 1. Observation model and data shapes

`Observation` (`commands/observation.rs:253-297`) is the authoritative compact projection of one
`uiautomator dump`. It carries `schema_version` (constant `1`, line 23), both `id` and a preferred
`token` alias (lines 256-259), `session_id`, `device_serial`, RFC3339 `observed_at`, computed
`age_ms`/`stale`, display and foreground metadata, and five bounded node collections:
`actionable`, `context`, `semantics`, `scrollable`, `visible_text`, plus optional `focused` and
optional full `nodes`. Every collection that can be capped carries an exact `*_total` and a
`*_truncated` flag (lines 269-293). `ObservationHierarchyMeta` (lines 299-305) records raw and
compact node counts. The persisted form is `ObservationRecord` (lines 307-312): the observation
plus a `boot_id` and a redundant `session_id` used for cross-session detection.

`ObservationNode` (lines 44-98) is deliberately small: `ref`, `actionable_via`, `role`, `path`,
`depth`, optional text/description/hint/resource-id/test-tag/class/package, `bounds`, and seven
state booleans (`clickable`, `long_clickable`, `enabled`, `focused`, `selected`, `scrollable`,
`checked`, `editable`, `password`, `displayed`). `clickable` and `enabled` are always serialized
(lines 76-83) because agents use them to decide reachability; false-valued optional flags are
omitted (`is_false`, line 100). `from_node` (lines 138-177) derives a `role` via `role_for`
(lines 108-129), detects Compose test tags as resource ids without `:id/` (lines 142-147), and
**replaces password text with the literal `[password]`** while setting `password: true`
(lines 154-156). `label()` (lines 197-212) establishes receipt-label precedence
text → content-desc → hint → resource-id; `label_for_receipt` (lines 214-217) only exposes the
already-masked value.

Diff payloads use `DiffNode` (lines 314-361), `NodeModification`/`FieldChange` (lines 393-404) and
`ObservationChanges` (lines 363-391), which carries added/removed/modified lists, their exact
totals, `truncated`, focus before/after, foreground package/activity before/after and the two
change booleans.

## 2. Capture, storage, retention and freshness

`collect_observation_scoped` (`commands/observation.rs:1111-1239`) is the single capture path.
One `ui.dump()` supplies the hierarchy; `adb.current_focus()`, `adb.display_size()` and a bounded
`cat /proc/sys/kernel/random/boot_id` supply focus, size and reboot identity (lines 1120-1126,
539-553). A `StateLock` serializes token allocation, writes and retention across independent CLI
processes (line 1129). The token is `obs-<short_id>` and allocation is collision-checked against
existing files (`allocate_token`, lines 440-447; `tests` confirm 16-char tokens at line 2253).

`compact_nodes` (lines 908-1014) keeps visible (or focused) nodes, drops meaningless disabled
nodes, separates interactive targets from context text, marks context inside a clickable row with
`actionable_via: "ancestor"` (lines 989-996), and sorts deterministically by rank/depth/top/left
(lines 999-1012). `semantics_nodes` (lines 1016-1055) provides the additive `ui observe --semantics`
view from the *complete* hierarchy: it deduplicates by path, keeps nodes with a resource id or a
role more specific than `other`, and caps at `SEMANTICS_LIMIT = 64` (line 1017). `visible_text` is
sorted, deduplicated and capped at 32 entries (lines 1146-1153); compact actionable/context lists
are capped at 24/16 unless `--full`/receipt capture requests all nodes (lines 1154-1163,
1057-1109).

Files live under `<state>/observations/<sanitized-session>/<sanitized-token>.json`, with the raw XML
as `.xml` in the same directory (`observations_dir`/`observation_path`/`xml_path`, lines 416-451;
`sanitize_component` maps every non-alphanumeric/-/_ character to `_`, lines 423-434). Writes use
`write_atomic`/`write_json_atomic` (lines 1175-1176, 1236). Retention (`prune_observations`,
lines 453-537) sorts by stored `observed_at`, then file mtime, then filename — never by random token
order — and is invoked **before** the write with `target = retention - 1` and `keep_token = None`
(line 1174) and **after** the write with `target = retention` and `keep_token = Some(&token)`
(line 1237). That two-pass design plus the `keep_file` filter (lines 482-491) is the invariant that
a newly written token can never be evicted by its own retention pass. The default retention is 20
(`androidforge-core/src/config.rs:255-268`).

Loads validate session scope twice (`load_observation`, lines 1241-1282) and, when a token exists
under another session, return `E_OBSERVATION_SESSION_MISMATCH` with the owning session
(`observation_owner`, lines 1284-1301). `ObservationRecordView::observation` recomputes `age_ms`
and marks `stale` above 24 hours (lines 1308-1325); `verify_boot_id` rejects expired tokens
(lines 1332-1350) and tokens captured before a device reboot (lines 1351-1367). `latest_observation`
(lines 1370-1405) is the 5-second-freshness source used by `context`.

## 3. Element refs and bound actions

Refs are `el-` + lowercase hex, normally 12 characters (`el-[0-9a-f]{12,64}` per
`schema/observation.schema.json:88`). The canonical material is defined once in
`ui/src/selector.rs:413-435`: `v2|path|class|package|resource_id|masked-text|content_desc|bounds|semantic_role`
hashed with SHA-256; bounds are `left,top,right,bottom`; password text is masked as `[password]`
before hashing (lines 414-418). `observation_ref_with_length` truncates to `length` hex chars.

The CLI reconstructs an equivalent `UiNode` (`ui_node_for_reference`, observation.rs:564-602) —
deliberately **without** the observation token — and calls the shared helper via `reference_for`
(lines 604-606). `assign_references` (lines 608-682) walks all node collections in a fixed order,
deduplicates by `path`, lengthens the hash in +4 steps up to 32 and finally 64 chars on collision
(lines 635-645), and copies the same ref and `actionable_via` marker to every representation of a
path, including `--full` copies. Consequence: unchanged nodes keep the same ref across observations,
while a changed identity gets a new ref (tests at lines 2151-2170).

`find_reference` (lines 684-698) and `resolve_element_reference` (lines 742-906) gate every
ref-based action: validate the `el-` prefix, load and freshness/boot-check the token, verify device
serial, find the ref, fail closed on non-actionable context unless a clickable ancestor was
observed (`actionable_via == "ancestor"` and `ui.tap_clickable_ancestor` enabled, lines 792-814),
then enforce editable/scrollable/enabled requirements per `ReferenceUse` (lines 706-740,
845-901). The resulting `NodeExpectation` (lines 867-891) reuses the masked text (`None` for
password) so the UI manager can perform one final identity check at dispatch; there is no
coordinate fallback.

## 4. Diffing and bounds stability

`semantic_key` (lines 1407-1422) pairs nodes by `id:<resource-id>|<package>|<class>` when a resource
id exists, otherwise `path:<path>|<class>|<package>`. `group_nodes` (lines 1424-1437) buckets
actionable+context nodes; `diff_observations` (lines 1538-1602) consumes groups in order so
duplicate ids are paired in insertion order, emits added/modified/removed, sets exact totals, then
caps each list at 12 (or 100 with `--full`, line 1565) while setting `truncated`.

`compare_nodes` (lines 1469-1536) compares text, content-desc, resource-id, enabled, clickable,
focused, selected, scrollable, checked and — conditionally — bounds. `bounds_change_relevant`
(lines 1447-1467) is the bounds-stability filter: a bounds change is reported when either area is
zero, area changes by more than 25%, or the top-left moves more than 5% of display width/height
(defaults 1080x2400). Pure layout jitter is therefore treated as noise, not as a semantic change;
meaningful resize is reported as a `bounds` `FieldChange` formatted `[l,t][r,b]`.

`observe_command` (lines 1604-1691) supports `--since`, returning `{observation, changes}`; it is
read-only with bounded retries. `diff_command` (lines 1693-1778) compares two stored tokens or
captures a fresh target; stored-vs-stored comparisons explicitly report a no-op retry report
(lines 1762-1773).

## 5. Action receipts

`receipt.rs:131-168` defines `ActionReceipt`: identity (`receipt_id` `rcpt-<short>`, action,
selector), session/device, timing, `target_resolved`, `dispatched`, `dispatch_state`, an optional
element `reference` (lines 65-73), before/after `ReceiptObservationRef` (lines 75-100), `effect`,
`effect_evidence`, `changes`, `completeness`, warnings, postcondition and dispatch error. The
builder's `finish` (lines 212-324) recomputes the diff via `diff_observations`, classifies the
effect, downgrades completeness on missing observations, dispatch error, postcondition timeout or
`not_evaluated`, and adds a truncation warning while preserving exact totals (lines 290-297).

`classify` (lines 327-393) is a fixed precedence: unknown/inconsistent (different session/device,
or same before/after token, lines 344-357) → `package_changed` → dialog appeared/disappeared →
`navigated` → `element_disappeared` (removals only) → `content_changed` → focus-only change →
`no_visible_change`. Dialog evidence is a dialog-like class or at least two clickable action labels
from a fixed list (`dialog_evidence`, lines 395-429). Effects are classified only from observations
and diffs — never from coordinates, and never by retrying a state-changing action.

## 6. Accessibility rules and WCAG contrast

`ui/a11y.rs:50-64` defines the thresholds: 48 dp minimum touch target (WCAG 2.5.5 AAA; 24 dp AA
can be configured), density 1.0 px/dp, 4.5:1 normal and 3.0:1 large text, 24 sp large-text floor,
200 findings and 5000 nodes. `A11yOptions` (lines 171-261) is fully public; `sanitized()`
(lines 216-239) clamps non-finite and nonsensical values to finite ranges before use, and
`min_touch_target_px`, `contrast_threshold`, `contrast_threshold_for_sp` (lines 241-260) expose the
effective policy. The large-text exception is **opt-in** because UIAutomator exposes neither font
size nor weight (module docs lines 22-34).

`audit_hierarchy` (lines 372-492) examines at most `max_nodes` visible nodes and applies, in fixed
order per node: `MissingContentDescription` (error for actionable, warning for image; visible text
or a labelled clickable ancestor satisfies it, lines 413-446), `TinyTouchTarget` (lines 448-467),
`DuplicateLabel` (whitespace/case-normalised, lines 469-488). Findings are emitted in hierarchy
order with a `node_path`, structured `A11yMeasurement` (lines 119-154) and actionable message;
`truncated` is set when either cap truncates (lines 388-389, 405-407).

Contrast helpers are explicit and separate from tolerance comparison: `color::relative_luminance`
and `color::contrast_ratio` implement the WCAG 2.x sRGB formula (`ui/color.rs:326-351`);
`check_contrast` applies an inclusive `ratio >= threshold` test and returns hex colours
(a11y.rs:494-519); `audit_region_contrast` samples the **majority** colour of a region so
antialiased glyph pixels do not dominate (lines 521-535); `region_from_bounds` clips hierarchy
bounds to the image and returns `None` for no positive intersection (lines 537-558);
`contrast_finding` converts a failed check into an `Error` finding and records the applied
large-text exception in the message (lines 560-593).

CLI wiring (`commands/ui.rs:1163-1290`) dumps the hierarchy once, optionally captures one fresh
`screencap -p` (bounded to 64 MiB, lines 1206-1225), decodes it with the shared library decoder,
samples visible text nodes and merges contrast findings into the same bounded report, then emits
`{schema_version, report, findings, counts, contrast, serial}` (lines 1265-1290). It never injects
input or mutates the device.

## 7. Colour, PNG decoding and screenshot diff

`ui/color.rs` is pure standard-library code (lines 1-27). `Rgb`/`Rgba` (lines 36-105), strict
`#RGB`/`#RRGGBB` parsing that rejects alpha (lines 107-150), positive `Region` (lines 152-196),
`sample_pixel`/`sample_rgb` with explicit out-of-bounds errors (lines 198-221), deterministic
`majority_color` tie-breaking and half-up `average_color` (lines 223-273), and the **maximum
absolute per-channel delta** tolerance metric (lines 275-324) are all documented as non-perceptual.
Alpha is ignored during comparison because device screenshots are opaque (lines 15-17).

`ui/visual.rs:15-51` defines row-major RGBA `Image`; `decode_reader` (lines 72-128) is the library
decoder: `EXPAND | STRIP_16` transforms, checked pixel/size arithmetic (lines 78-92), explicit
rejection of palette-indexed output and of wrong final buffer length. `decode` (lines 53-65) wraps
file opening as `E_FILE_NOT_FOUND`.

`commands/visual.rs` implements screenshot comparison. `parse_region` (lines 51-76) parses
`x1,y1,x2,y2` device pixels (requiring `x2>x1`, `y2>y1`) into a positive region; `compare_png`
(lines 78-196) decodes both PNGs, rejects size mismatch with both dimensions in context
(lines 88-107) and a region outside the image (lines 114-120), then per pixel computes RGB deltas,
counts a pixel changed when any channel exceeds `diff_threshold`, tracks min/max changed bounds,
accumulates the mean delta, and emits `VisualDiff` with `passed = changed_ratio <= max_diff_ratio`
(lines 174-195). `changed_bounds` is `None` when nothing changed. `write_diff_image`
(lines 272-298) writes a red/dimmed RGB diff PNG atomically via `ensure_dir` + `File::create`.
CLI wiring: `commands/diagnostics.rs:85-110` registers the diff as a `visual_diff` artifact for
`capture screenshot --compare`.

## 8. Named baseline store

`commands/visual_baseline.rs` keeps `compare_png` as the only pixel engine (line 19, 472-499).
Constants at lines 21-27 bound names to 64 chars, PNGs to 32 MiB and 16 M pixels, manifests to 256
entries and 2 MiB. `validate_name` (lines 93-155) accepts 1-64 ASCII letters/digits/`.`/`_`/`-`,
requires a leading alphanumeric and non-`.` ending, rejects multiple path components and Windows
device names. `BaselineStore` (lines 157-204) roots at `<artifacts>/visual-baselines`, stores each
PNG as `<name>.png` next to `manifest.json` and never uses `source_path` to locate a stored PNG.

`manifest()` (lines 206-281) treats a missing manifest as an empty store, enforces the byte/size/
version/entry-count caps and re-validates every stored name and `<name>.png` path so a hand-edited
manifest cannot plant an unsafe path. `save`/`update` (lines 292-396) validate the source file,
size and PNG dimensions before reading, refuse duplicate names unless updating, write the PNG
atomically and the sorted manifest last. `load()` (lines 398-470) re-verifies existence, size,
SHA-256 and declared dimensions before comparison. `compare()` (lines 472-499) returns metadata
plus the structured `VisualDiff`. CLI wiring in `commands/diagnostics.rs:1351-1513,1515-1662`
provides `capture baseline save/update/list/compare`; a failed comparison is an
`E_UI_ASSERTION_FAILED` carrying the comparison and diff in context (lines 1617-1643).

## 9. Public contracts

* **Observation token/ref:** `obs-<short-id>` (16 chars in the current scheme; older long forms
  remain readable, `observation.rs:2246-2262`); ref `el-<hex>` with 12-64 chars. Tokens are
  session-scoped and expire after 24 h; refs are valid only with the token that contains them.
* **Schemas:** `schema/observation.schema.json:6-16,53-69,84-123` (required fields; optional
  `semantics*` and `nodes`; node `ref` pattern and bounds); `schema/ui-diff.schema.json:6-69`
  (from/to, totals, focus/foreground flags); `schema/action-receipt.schema.json:6-96` (dispatch,
  effect enum, completeness enum, postcondition, observation refs); `schema/a11y.schema.json:103-156`
  (report, counts, contrast, serial); `schema/visual-diff.schema.json:6-58`;
  `schema/visual-baseline.schema.json:7-67` (record `oneOf` manifest); `schema/ui-wait.schema.json:6-20`
  (`attempts`/`duration_ms` required, other fields permissive). All seven are registered in the
  schema registry (`commands/doctor.rs:1668-1779`).
* **Bounds/colour result fields:** `ObservationBounds` is `{left,top,right,bottom}` as i32
  (`observation.rs:25-42`); `VisualRegion`/`VisualBoundingBox` are `{x,y,width,height}` u32
  (`visual.rs:8-43`); `VisualDiff` exposes counts, ratios, thresholds, max/mean delta, `passed`,
  optional bounds and optional diff image (`visual.rs:24-43`); `ColorComparison` exposes
  `expected`, `actual`, `tolerance`, `max_channel_delta`, `passed` (`color.rs:284-292`);
  `ContrastCheck` exposes foreground/background hex, ratio, threshold, passed (`a11y.rs:494-504`).
* **Baseline manifest:** `{schema_version, project, run_id, updated_at, baselines[]}` with each
  entry `{name, sha256, width, height, created_at, source_path, path, size_bytes}`
  (`visual_baseline.rs:31-56`, `schema/visual-baseline.schema.json:7-67`).

## 10. Invariants and safety

1. **Retention never evicts the new token** — pre-write `retention-1` pass plus post-write
   `keep_token` pass (`observation.rs:1174,1237,453-537`); regression test at lines 2173-2221.
2. **Password masking is end-to-end** — compact text is `[password]` (`observation.rs:154-156`),
   the same masked value feeds ref hashing (`selector.rs:414-418`, test `observation.rs:2042-2108`),
   receipt labels use masked nodes only (`receipt.rs:87-99`), and expectation text is `None` for
   passwords (`observation.rs:872-876`). Raw XML remains in the state directory and is subject to
   the normal artifact/redaction policy, not to this projection.
3. **Read-only operations stay read-only** — `ui observe`/`ui diff`/`ui audit a11y` are read-only
   with bounded retries (`observation.rs:1632-1643,1730-1737`; `ui.rs:1163-1290`); baseline store
   writes are host-side only (`cli.rs:1765-1766`); refs never fall back to coordinates
   (`observation.rs:797-814`); receipts never retry the dispatched action (`receipt.rs:1-6`).
4. **Bounded output everywhere** — compact caps 24/16/32, semantics 64, diff lists 12/100,
   a11y 200 findings/5000 nodes, visible text 32, baselines 256, PNGs 32 MiB/16 M pixels,
   manifests 2 MiB; every truncation is reported with exact totals.
5. **No pixel claims beyond evidence** — the diff metric is a raw per-channel delta, contrast is
   an explicitly labelled WCAG calculation, alpha is ignored, and the large-text exception is
   applied only when the caller supplies it. No perceptual/structural-similarity claim is made.

## 11. Tests covering this area

* Observation store, refs, diff, bounds, masking: `observation.rs:1884-2423` (semantic diff without
  pixel noise 1884-1898; pure layout movement 1900-1914; meaningful size change 1916-1934;
  duplicate-id pairing 1936-1956; caps/totals 1958-1980; actionable vs context 1982-2000;
  password never serialized in clear 2002-2039; ref parity with UI helper 2041-2108; session
  scoping 2110-2129; ref uniqueness/reuse 2131-2171; retention 2173-2221; ancestor metadata
  2223-2289; semantics view 2340-2413; omitted semantics fields 2415-2422).
* Receipts: `receipt.rs:573-738` (classification precedence, dialogs, token reuse).
* Visual diff: `visual.rs:317-416` (identical images, region changes, threshold, schema conformance,
  region bounds).
* Baselines: `visual_baseline.rs:555-862` (save/load/list, duplicate/update, unsafe names, corrupt
  PNG/manifest, limits, structured compare, size mismatch).
* Accessibility primitives: `a11y.rs:654-975` (rules, caps, sanitisation, WCAG thresholds,
  region contrast, bounds clipping) and public-API smoke tests `crates/androidforge-ui/tests/a11y.rs:27-107`.
* Colour/PNG: `color.rs:393-590` and `ui/visual.rs:160-192`.
* Schema conformance: `crates/androidforge-cli/tests/schema_validation.rs:83-92,440-447,846-924`
  and end-to-end CLI tests `tests/cli.rs:2931,4986,5132,5178,5226`.

## 12. Bugs / risks

**Documentation defect (confirmed).** `ARCHITECTURE.md:112-120` states that ref material includes the
observation token and that refs are "not reused across observations". The code says the opposite:
`observation.rs:564-570` explicitly excludes the token so unchanged nodes keep the same ref, and
test `observation.rs:2151-2158` asserts cross-observation reuse. Severity **Medium** (contract
misdescription in the authoritative overview); this document follows the code.

**Risks (no additional confirmed functional bugs):**

1. **Two PNG decoders** — `ui/visual.rs:1-6` claims to be "the single PNG decoder", but
   `commands/visual.rs:198-270` contains an independent copy. Severity **Low** (maintenance/
   drift risk); both currently apply the same transformations, but future format changes must be
   made twice.
2. **Unbounded programmatic region arithmetic** — `commands/visual.rs:114` computes
   `region.x + region.width` in u32; CLI `parse_region` guarantees no overflow (lines 64-75), but a
   direct `VisualRegion` caller could overflow. Related unchecked capacity arithmetic at line 128.
   Severity **Low**.
3. **Settings bounds arithmetic** — `bounds_change_relevant` subtracts i32 coordinates
   (`observation.rs:1452-1455`) without guarding malformed `right < left` input. Severity **Low**.
4. **Inconsistent `--region` grammar** — screenshot comparison uses `x1,y1,x2,y2`
   (`visual.rs:51-76`) while contrast/assert-color use `x,y,w,h`
   (`diagnostics.rs:1183-1198`) under the same flag name. Severity **Low** (operator confusion).
5. **Cap-derived counts are lower bounds** — duplicate-label counts and contrast sampling use only
   the first `max_nodes` visible nodes (`a11y.rs:391-401`, `ui.rs:1228-1233`); reports set
   `truncated`, but consumers must honour it. Severity **Low**.
6. **Contrast sampling uses the node's own bounds**, so dense glyph coverage can make the text
   colour the "background" majority (`a11y.rs:521-526`). Severity **Low**; findings are evidence,
   not a certified audit.

## 13. Cross-references

* `ARCHITECTURE.md:54-62,74-83,112-120` — overview of observations, receipts and refs (the ref
  claim there is stale; see §12).
* `docs/architecture/01-workspace-build-release.md` — schema registry inventory and version/gate
  policy that hosts the seven schemas cited here.
* `docs/architecture/03-core-state-runs.md` — `StateLock`, atomic writes, retention configuration,
  run artifacts and redaction used by observation/baseline storage.
* `docs/architecture/06-app-apk.md` — sibling example of verifying overview claims against code.
* Sibling volumes covering UI automation, diagnostics and desktop surfaces are developed in the same
  `docs/architecture/` series; consult the directory index for their exact filenames.

## 14. How to extend safely

1. **New observation field:** add to `ObservationNode`/`Observation`, update
   `schema/observation.schema.json`, `schema_validation.rs` fixtures, and keep `from_node`,
   `ui_node_for_reference` and `selector.rs::observation_ref_with_length` material in sync so ref
   parity tests (`observation.rs:2041-2108`) still pass. Never add secrets or raw password text.
2. **New diff field:** extend `DiffNode`/`compare_nodes` and `schema/ui-diff.schema.json`; preserve
   pairing via `semantic_key`, exact totals and the 12/100 caps, and keep receipts' precedence
   (`receipt.rs:327-393`) intact.
3. **New a11y rule:** add an `A11yRule` variant, a deterministic measurement kind in
   `A11yMeasurement`, a fixed per-node order position, `schema/a11y.schema.json` and bounded
   findings. Keep the rule pure and device-free.
4. **New baseline feature:** keep `compare_png` the only pixel engine, re-run `validate_name` on
   load, keep byte/pixel/count caps and atomic writes, and update `schema/visual-baseline.schema.json`.
5. **Anything touching refs:** preserve the shared formula in `selector.rs`, the token/device/session
   checks in `resolve_element_reference`, and the absence of coordinate fallbacks. Add a test for
   both compact and `--full` representations.
