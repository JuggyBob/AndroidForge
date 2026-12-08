# 07 — UI core: hierarchy, selectors, stable references and `UiManager`

**Scope.** This document describes the read-only core of `androidforge-ui` and the
device-dispatch layer built on it: `crates/androidforge-ui/src/{lib,hierarchy,selector,reference,manager}.rs`,
plus the adjacent pure-analysis modules exported by `lib.rs`. Three CLI files
(`commands/{observation,receipt,ui}.rs`) were read **for verification only**;
they are consumers, not files owned by this document. Root `ARCHITECTURE.md`
was read but treated as a claim, not as authority.

> **Warning: code is truth; docs can be stale.** Every behavioural statement
> below is anchored to `path:line` in the current tree. Where `ARCHITECTURE.md`
> disagrees with code, this document follows the code and records the drift in
> **BUGS/RISKS**. No device, emulator, build or test run was used to produce it.

## File inventory (in scope)

| Relative path | Lines | Role |
| --- | --- | --- |
| `crates/androidforge-ui/src/lib.rs` | 32 | Crate facade: module declarations and the public re-export surface (`hierarchy`, `selector`, `reference`, `manager`, `a11y`, `color`, `visual`) — `lib.rs:6-32`. |
| `crates/androidforge-ui/src/hierarchy.rs` | 432 | `Rect`, `UiNode`, `UiHierarchy`; `roxmltree` parsing of `uiautomator dump` XML; derived roles and placeholder predicates; clickable-ancestor walk — `hierarchy.rs:4-286`. |
| `crates/androidforge-ui/src/selector.rs` | 1032 | `Selector`, `SelectorContext`, all predicate matching, `find`/`select`, ambiguity/index handling, `UiMatch`, `Selection`, reference hashing, bounded not-found diagnostics — `selector.rs:7-762`. |
| `crates/androidforge-ui/src/reference.rs` | 329 | `NodeExpectation`, two validation modes (`Action`/`Presence`), core vs full identity proofs, fail-closed stale/identity/actionability errors — `reference.rs:1-203`. |
| `crates/androidforge-ui/src/manager.rs` | 2278 | `UiManager`: bounded `uiautomator dump` with recovery, all command flows, result/receipt types, bounds assertions, polling loops, tap/text/scroll/keyboard dispatch, pure helpers and tests — `manager.rs:13-2278`. |
| `crates/androidforge-ui/src/a11y.rs` | 976 | Adjacent, pure read-only accessibility/contrast audit over `UiHierarchy`/`Image`; no device access — `a11y.rs:1-48`. |
| `crates/androidforge-ui/src/color.rs` | 591 | Adjacent, pure colour parsing/sampling/tolerance comparison; single decoder contract — `color.rs:1-34`. |
| `crates/androidforge-ui/src/visual.rs` | 193 | Adjacent, the crate's single PNG decoder to row-major RGBA `Image` — `visual.rs:1-40`. |

Out-of-scope consumers read for verification: `crates/androidforge-cli/src/commands/observation.rs`
(2423 lines; ref assignment, token store, `resolve_element_reference`, postcondition
observations), `crates/androidforge-cli/src/commands/receipt.rs` (748 lines;
`ActionReceipt`, effect classification), `crates/androidforge-cli/src/commands/ui.rs`
(3646 lines; argv validation, dispatch-once flow, postconditions),
`crates/androidforge-core/src/error.rs` (error codes/exit codes),
`crates/androidforge-core/src/output.rs` (envelope emission),
`crates/androidforge-process/src/shell.rs` (`escape_input_text`).

## Architecture

### 1. XML → node model (`hierarchy.rs`)

`UiHierarchy::parse` (`hierarchy.rs:216-265`) calls `roxmltree::Document::parse`
and maps failure to `E_UI_HIERARCHY_INVALID` with a retry suggestion
(`hierarchy.rs:218-226`). It reads `rotation` from the root element, then adds
every direct `<node>` child (`hierarchy.rs:234-241`); if the document root is
itself a node and nothing was found, that root is added (`hierarchy.rs:245-250`).
An XML document with no nodes is rejected (`hierarchy.rs:251-257`). The
synthetic `root` and `package_name` are taken from the **first** top-level node
(`hierarchy.rs:242-244`, `246-250`).

`add_node` (`hierarchy.rs:288-339`) assigns a global sequential `id`, a dotted
`path` derived from the parent's path and that id (`hierarchy.rs:294-298`), and
recurses depth-first, pushing child ids back into the parent (`hierarchy.rs:332-337`).
Attributes are normalised by `non_empty`/`bool_attr`/`bool_attr_default`
(`hierarchy.rs:341-358`): empty strings become `None`, booleans are ASCII
case-insensitive `"true"`, and `enabled` defaults to `true`. `bounds` is parsed
leniently into `Rect` and stored verbatim as `bounds_raw` (`hierarchy.rs:299-315`).
`hint` accepts either `hint` or `hint-text` (`hierarchy.rs:307-311`); `displayed`
is tri-state (`hierarchy.rs:325-327`) and `index` is preserved as a string
(`hierarchy.rs:328`).

`Rect` (`hierarchy.rs:4-69`) holds integer device-pixel edges. `parse` collects
digits and `-` from the string and requires exactly four numbers
(`hierarchy.rs:13-40`); `width`/`height` are clamped at zero (`hierarchy.rs:42-48`),
`center` uses integer division (`hierarchy.rs:54-56`) and `intersects` requires
positive area and overlap (`hierarchy.rs:62-68`).

`UiNode` (`hierarchy.rs:71-108`) carries identity fields (`path`, `class`,
`package`, `resource_id`, `text`, `content_desc`, `hint`), geometry (`bounds`,
`bounds_raw`), seven boolean flags plus `password`, and optional `displayed`/
`index_attr`. Derived behaviour: `visible()` = not explicitly hidden and area
> 0 (`hierarchy.rs:111-113`); `editable_like()` lowercases the class and accepts
`edittext`/`textfield`/`autocompletetextview`/`searchview` (`hierarchy.rs:115-121`);
`semantic_role()` maps to the stable vocabulary `edit_text`, `button`, `toggle`,
`tab`, `scrollable`, `actionable`, `image`, `text`, `other` in that precedence
(`hierarchy.rs:123-145`); `text_is_hint()` and
`text_is_placeholder_after_clear()` distinguish real values from hint/label
text, with the content-description fallback restricted to editable nodes
(`hierarchy.rs:147-173`). `short_label()` is diagnostics-only and explicitly
marks `password=true` without printing the value (`hierarchy.rs:175-203`).

`UiHierarchy::clickable_ancestor` walks parents until it finds a clickable node
with positive area (`hierarchy.rs:275-285`); `focused()` filters the focused flag
(`hierarchy.rs:267-269`). Both are reused by selectors, references and dispatch.

### 2. Selector resolution (`selector.rs`)

`Selector` (`selector.rs:7-51`) has 21 optional fields; all are skipped when
serializing if absent. `has_conditions()` (`selector.rs:160-182`) excludes
`index` (and every other non-predicate field) from satisfying the "at least one
condition" rule; `validate()` enforces that rule and compiles `--text-regex`
and `--region` eagerly (`selector.rs:184-201`). Invalid regex or region is
`E_INVALID_ARGUMENT`, with region requiring four integers and `x2>x1, y2>y1`
(`selector.rs:87-109`).

`SelectorContext::build` (`selector.rs:64-85`) compiles the regex, parses the
region and pre-resolves all five relational references — `within`, `above`,
`below`, `left_of`, `right_of` — into `(node_id, Rect)` pairs. `label_matches`
(`selector.rs:115-119`) tries exact `text`, then `content-desc`, then
`resource-id`; `reference_rects` (`selector.rs:121-158`) falls back to substring
matches on text/content-desc and fails with `E_SELECTOR_NOT_FOUND` and two
suggestions if nothing visible matches. All reference predicates are therefore
resolved against the **same** hierarchy snapshot as the candidate.

`Selector::matches` (`selector.rs:203-350`) is a conjunction of every supplied
predicate: exact/contains text and description, exact resource id/class, role,
regex (text, falling back to content-desc), boolean state flags, region centre
containment, and the five relations. Role aliases normalise
`text_input`/`textfield`/`edit` → `edit_text`, `checkbox`/`switch`/`toggle_button`
→ `toggle`, `image_view` → `image` (`selector.rs:247-258`). `--clickable true`
also accepts a clickable ancestor so that a selector cannot reject a node the
manager would tap via that ancestor; `--clickable false` excludes clickable
nodes (`selector.rs:269-278`). Relational tests are `any()` over reference
rects, exclude the node itself by id, and use touching edges as satisfying
(`<=`/`>=`) — `within` uses centre containment (`selector.rs:304-348`).

`find` (`selector.rs:537-554`) returns all matches, including zero, and never
chooses; `select` (`selector.rs:556-671`) is the ambiguity gate:

1. validate + context build + filter in hierarchy order (`selector.rs:557-565`);
2. zero matches → `selector_not_found` (`selector.rs:566-568`, `673-762`);
3. explicit `index` out of range → `E_INVALID_ARGUMENT` carrying the full
   candidate list and an `0..len-1` suggestion (`selector.rs:569-597`);
4. explicit `index` in range → deterministic `indices[requested]`
   (`selector.rs:598-603`);
5. multiple matches without `index` → `E_SELECTOR_AMBIGUOUS` with selector JSON,
   all candidates, `--index`, `--role`, `--ref` and per-candidate `role`/`ref`
   suggestions (`selector.rs:604-665`);
6. exactly one → selected (`selector.rs:666-670`).

`selector_not_found` (`selector.rs:673-762`) attaches focused nodes (including
the `password` flag), a sorted/de-duplicated visible-label list capped at 40
with exact totals and a truncation flag, plus concrete next commands. The
requested label is sorted first so truncation cannot hide it
(`selector.rs:703-727`).

`UiMatch` (`selector.rs:357-389`) is the public candidate shape: zero-based
`index`, internal `node_id`, `path`, label fields, `role`, observation-style
`ref`, `Rect` bounds, four flags, `parent_clickable` and `source`
(default `"uiautomator"`, `selector.rs:391-393`). `UiMatch::from_node`
(`selector.rs:454-476`) fills all of them, sets `reference` to the 12-hex
observation ref and records ancestor clickability. `UiMatch::ocr`
(`selector.rs:478-498`) is a separate construction with `node_id = 0`,
`path = "ocr:<index>"`, no role/ref and `source = "ocr"`; no `UiManager`
method currently produces OCR matches (`manager.rs:404-412` sets `ocr_used:
false`). `Selection` (`selector.rs:501-535`) owns the hierarchy plus ordered
indices and exposes the chosen node/match and all candidates.

### 3. Stable observation references and identity (`reference.rs`)

`observation_ref` (`selector.rs:395-435`) is the single canonical formula
shared by selectors and observations: SHA-256 over
`v2|path|class|package|resource-id|text|content-desc|role|l,t,r,b`, truncated
to 12 hex chars and prefixed `el-`. Password text is replaced by the literal
`[password]` before hashing (`selector.rs:413-418`), and the hash includes
`semantic_role()` (`selector.rs:431`). `observation_ref_with_length`
(`selector.rs:407-435`) is the general form used by the CLI, which reuses the
helper on a reconstructed `UiNode` (`crates/androidforge-cli/src/commands/observation.rs:564-606`),
assigns 12 hex chars and lengthens by 4 (up to 32, then 64) when two nodes
collide (`observation.rs:608-682`). `find_reference` searches all observation
sections (`observation.rs:684-698`). The CLI enforces token scope separately:
`--ref` requires `--expect-token`, cannot be mixed with selector filters
(`crates/androidforge-cli/src/commands/ui.rs:2934-2958`), and
`resolve_element_reference` checks token load, boot/session identity, device
serial, reference presence, actionability/editability/scrollability and
enabled state before building a `NodeExpectation`
(`observation.rs:742-906`). A ref is a **handle into one observation**, never a
standalone coordinate or text alias (`selector.rs:400-402`, `reference.rs:1-6`).

`NodeExpectation` (`reference.rs:13-37`) stores `path`, six optional identity
strings, `Rect`, five flags, `editable`, `password` and `actionable_hint`.
`from_node` (`reference.rs:39-67`) derives `editable` from `editable_like()` and
a permissive `actionable_hint`; the CLI instead sets it from the observation's
actionable set (`observation.rs:867-891`). `find` uses `ExpectationMode::Action`,
`find_presence` uses `Presence` (for wait/assert context text)
(`reference.rs:69-78`, `196-203`). `find_with` locates **by path** and fails
closed with `E_ELEMENT_REF_STALE` and an explicit "never retried with text,
resource-id or coordinates" suggestion when the path is gone
(`reference.rs:80-106`). `validate` (`reference.rs:108-170`) first checks full
identity (`E_ELEMENT_IDENTITY_CHANGED`, with observed/current context), then,
for `Action` only, requires enabled, visible and actionable semantics
(`E_ELEMENT_NOT_ACTIONABLE`). `matches_core` (`reference.rs:172-182`) ignores
bounds and, for password nodes, text; `matches_identity` (`reference.rs:184-193`)
adds bounds plus clickable/long-clickable/enabled/scrollable.

### 4. `UiManager` command flow (`manager.rs`)

**Configuration.** `UiManager` (`manager.rs:236-263`) owns `AdbClient`,
`default_timeout`, `poll_interval`, `settle_interval`, `tap_clickable_ancestor`
and `text_verify`. All of these are supplied by the CLI composition root, not
read from the device.

**Dump and recovery.** `dump` (`manager.rs:265-402`) writes to a per-call
device temp path (`short_id()`), runs `uiautomator dump` with a 30 s timeout and
2 MiB cap (`manager.rs:270-282`), treats three known stub strings as failures
(`manager.rs:286-289`), `cat`s the XML with a 30 s timeout and 16 MiB cap
(`manager.rs:292-354`), rejects truncated output, requires `<hierarchy>` and a
parsed non-empty hierarchy (`manager.rs:303-348`), removes the temp file on
success (`manager.rs:313-325`). It makes at most three attempts
(`manager.rs:269`), classifies transient errors (`manager.rs:1990-2005`),
optionally runs best-effort `pkill -9 -f uiautomator` as recovery
(`manager.rs:364-371`, `2007-2024`), sleeps 750 ms for transient/450 ms otherwise
(`manager.rs:372`), and finally returns `E_UI_AUTOMATOR_UNAVAILABLE` with
`last_error`, `attempts: 3`, `recovery_attempted` and device
(`manager.rs:384-402`). `UnsupportedOperation` breaks the loop early
(`manager.rs:359-361`). Temp-file cleanup also runs on the failure path
(`manager.rs:375-383`).

**Command map** (all methods are `async` and take `serial` first):

| Entry point | One-line flow | Result / error surface |
| --- | --- | --- |
| `find`, `select` (`manager.rs:404-417`) | dump → free `find`, or dump → `select` | `FindResult { matches, ambiguous, ocr_used }` (`manager.rs:13-19`); selector errors propagate unchanged. |
| `bounds`, `check/assert_bottom_y{,_gt,_lt}` (`manager.rs:419-511`) | one read-only dump → `select` → `Bounds::from(Rect)` → comparison; `assert_*` calls `require_passed()` | `Bounds`, `BoundsComparison`; failure is `E_UI_ASSERTION_FAILED` with structured comparison (`manager.rs:186-224`, `1848-1883`). |
| `tap`, `tap_expected`, `tap_xy` (`manager.rs:513-563`) | `select` or identity-checked `find`, then shared `tap_selection`; raw XY validates non-negative and in-display | `TapResult { matched, tap_x, tap_y, used_clickable_ancestor, ancestor, display_size, rotation }` (`manager.rs:21-32`). |
| `long_press*`, `input_motion`, `swipe` (`manager.rs:565-690`) | same selection path; long press is a zero-distance `input swipe` with `duration_ms.max(1)` | `TapResult`; `input_motion` is raw `input motionevent`. |
| `clear`, `text`, `text_expected`, `clear_expected` (`manager.rs:692-784`) | no-selector `clear` first refuses an unknown focused target; selector/ref paths tap first, sleep 300 ms, then `text_impl` | `TextResult` (`manager.rs:34-49`). |
| `text_impl` (`manager.rs:786-959`) | focus wait → optional expected-path/core identity check → hint normalisation → batched clear → `escape_input_text` → `input text` → re-dump → verification → optional keyboard hide | `verified` is false for password fields with a note (`manager.rs:878-881`); mismatch is `E_TEXT_VERIFICATION_FAILED` with requested/expected/actual context. |
| `wait`, `assert` (`manager.rs:961-1045`) | poll dump + free `find`; `absent` flips success condition; `assert` is an alias | `WaitResult { present, matched, attempts, duration_ms, matched_element, hierarchy_package }` (`manager.rs:51-61`); timeout uses not-found context plus attempt/timeout. |
| `wait_texts_absent` (`manager.rs:1047-1086`) | poll dump + `texts_visible_in` | `TextAbsenceResult` (`manager.rs:63-73`); returns `absent: false` instead of failing. |
| `wait_expected` (`manager.rs:1088-1192`) | poll dump, find by path; a changed node can never prove absence | `E_ELEMENT_IDENTITY_CHANGED` wins over timeout; otherwise `E_UI_ASSERTION_FAILED`. |
| `settle`, `settle_for` (`manager.rs:1193-1264`) | poll dump; byte-identical XML twice, or one hash held for `stable_for` | `SettleResult { stable, attempts, duration_ms, xml_sha256 }` (`manager.rs:75-81`). |
| `wait_for_bounds_stable` (`manager.rs:1266-1323`) | each poll calls `bounds()` (so not-found/ambiguous fail closed), then pure `bounds_stability_step` | `BoundsStabilityResult` (`manager.rs:226-234`). |
| `focused` (`manager.rs:1325-1333`) | dump → focused nodes | `Vec<UiMatch>`. |
| `scroll`, `scroll_expected`, `scroll_to` (`manager.rs:1335-1506`) | pick scrollable node/ancestor or fall back to display, `scroll_points`, `input swipe`; `scroll_to` bounds swipes by count and timeout | `ScrollResult` / `ScrollToResult` (`manager.rs:83-102`); invalid direction and negative coordinates are errors. |
| `back`, `home`, `keyevent`, `hide_keyboard` (`manager.rs:1508-1556`) | `back` checks IME first, hides it only with explicit flag, then sends `KEYCODE_BACK`; others are thin wrappers | `BackResult`, `KeyResult` (`manager.rs:104-114`); visible IME → `E_IME_VISIBLE`. |

Tap dispatch (`manager.rs:1558-1617`) prefers a visible clickable node, then
optionally a visible clickable ancestor when `tap_clickable_ancestor` is enabled,
then any visible node; otherwise `E_SELECTOR_NOT_FOUND`. `tap_selection` and
`long_press_selection` reject disabled targets with `E_UI_ASSERTION_FAILED`
(`manager.rs:1565-1577`, `613-625`), validate the centre point against the
current display (`manager.rs:1619-1650`) and record `display_size`/`rotation` in
the receipt. `display_size` swaps width/height for rotations 1 and 3
(`manager.rs:1619-1626`).

Text details: `wait_for_focused_field` polls up to a hard-coded 5 s / 300 ms and
prefers an editable focused node, accepting a single focused clickable node only
for targeted calls with the keyboard visible (`manager.rs:1652-1714`).
`clear_focused_field` moves to end, deletes in batches of 80 up to 300 keys
(password fields clamp 64..300), then re-dumps and probes with one extra delete
to distinguish a real value from an OEM placeholder
(`manager.rs:1716-1831`). `escape_input_text` rejects NUL, newlines and literal
`%s`, and converts spaces to `%s` (`crates/androidforge-process/src/shell.rs:45-61`).

**Postconditions and receipts (CLI layer).** `ui.rs` validates ref/token
arguments, resolves the observation, builds a `ReceiptBuilder`, captures an
optional before-frame, dispatches exactly once, evaluates postconditions by
polling observations (never repeating the action), and finishes the receipt
(`crates/androidforge-cli/src/commands/ui.rs:176-359`, `2934-3022`,
`3028-3334`, `3400-3527`). Postcondition kinds are `text_visible`,
`text_absent`, `value_contains`, `package_foreground`, `activity_foreground`
(`ui.rs:3197-3240`); `contains_text` deliberately skips password nodes
(`ui.rs:3036-3049`). `ActionReceipt` fields are
`schema_version`, `receipt_id`, `action`, `selector`, `session_id`,
`device_serial`, `started_at`, `ended_at`, `duration_ms`, `target_resolved`,
`dispatched`, `dispatch_state`, `target`, `reference`, `before`, `after`,
`effect`, `effect_evidence`, `changes`, `completeness`, `warnings`,
`postcondition`, `dispatch_error`, `action_result`
(`crates/androidforge-cli/src/commands/receipt.rs:65-168`). Effect precedence is
documented and implemented in `receipt.rs:327-343`; before/after session or
device mismatch and same-token reuse force `Unknown` (`receipt.rs:344-357`).

## Public contracts

- **Selector fields** (`selector.rs:7-51`): `text`, `text_contains`,
  `content_desc`, `content_desc_contains`, `resource_id`, `class`, `index`,
  `clickable`, `enabled`, `focused`, `scrollable`, `checked`, `visible`, `role`,
  `text_regex`, `within`, `above`, `below`, `left_of`, `right_of`, `region`.
  `index` is a zero-based position in the match list, not a node id
  (`selector.rs:357-363`, `598-603`).
- **Ref token semantics**: `el-<hex>`; core helper always emits 12 hex
  (`selector.rs:403-405`), CLI lengthens on collision (`observation.rs:635-645`);
  material is versioned `v2` and excludes the observation token
  (`selector.rs:423-432`, `observation.rs:564-570`), so scoping is enforced by
  `--expect-token` and the observation store, not by the hash. A ref is
  diagnostics-only in `UiMatch` (`selector.rs:400-402`) and authoritative only
  as `(ref, token, session, device)` via `resolve_element_reference`
  (`observation.rs:742-906`).
- **Action results**: `FindResult`, `TapResult`, `TextResult`, `WaitResult`,
  `TextAbsenceResult`, `SettleResult`, `ScrollResult`, `ScrollToResult`,
  `BackResult`, `KeyResult`, `Bounds`, `BoundsComparison`,
  `BoundsStabilityResult` (`manager.rs:13-234`). Optional fields are omitted in
  JSON when empty/absent, e.g. `before_text`, `after_text`, `notes`, `ancestor`,
  `matched_element`.
- **UI errors and exit codes** (`crates/androidforge-core/src/error.rs:47-115`,
  `9-43`): `E_UI_HIERARCHY_INVALID` (6), `E_UI_AUTOMATOR_UNAVAILABLE` (6),
  `E_SELECTOR_NOT_FOUND` (7), `E_SELECTOR_AMBIGUOUS` (7),
  `E_UI_ASSERTION_FAILED` (7), `E_IME_VISIBLE` (7),
  `E_TEXT_VERIFICATION_FAILED` (7), `E_POSTCONDITION_TIMEOUT` (7),
  `E_ELEMENT_REF_UNKNOWN` (4), `E_ELEMENT_REF_STALE` (4),
  `E_ELEMENT_IDENTITY_CHANGED` (4), `E_ELEMENT_NOT_ACTIONABLE` (7),
  `E_ELEMENT_DEVICE_MISMATCH` (4), plus `E_INVALID_ARGUMENT` (2) for bad
  selectors/regions/coordinates. All UI codes above are marked recoverable in
  the error table (`error.rs:47-115`); diagnosis maps them to stable categories
  (`crates/androidforge-core/src/diagnosis.rs:286-297`).

## Invariants and safety

1. **Stale refs fail closed.** A missing path is `E_ELEMENT_REF_STALE`
   (`reference.rs:85-103`); a changed identity is `E_ELEMENT_IDENTITY_CHANGED`
   (`reference.rs:114-135`); a disabled/invisible/non-actionable node is
   `E_ELEMENT_NOT_ACTIONABLE` (`reference.rs:136-168`). Repeated suggestions
   state that no text/resource-id/coordinate fallback exists
   (`reference.rs:97-102`, `129-134`; `manager.rs:518-535`, `743-774`,
   `1407-1425`).
2. **No coordinate fallback for semantic actions.** Selector and ref paths use
   bounds only for the chosen/validated node (`manager.rs:1558-1650`). Raw XY
   is a separate explicit API with negative/out-of-display rejection
   (`manager.rs:538-563`). `--ref` cannot be combined with `--x`/`--y`
   (`ui.rs:178-184`).
3. **No secrets/password text.** Observations mask password text to
   `[password]` (`crates/androidforge-cli/src/commands/observation.rs:138-176`),
   reference hashing masks it (`selector.rs:413-418`), postconditions skip
   password nodes (`ui.rs:3036-3049`), password verification is skipped with a
   note (`manager.rs:878-881`), and `UiNode::short_label` marks `password=true`
   without the value (`hierarchy.rs:175-203`). **Residual gaps are listed as
   RISK-1/RISK-2 below** — this invariant is not fully enforced at every
   output boundary.
4. **Bounded retries and no state-changing retries.** Dump has exactly three
   attempts with bounded sleeps (`manager.rs:269-374`); polls are bounded by
   caller timeouts (`manager.rs:961-1323`, `ui.rs:3128-3283`); receipts never
   repeat dispatch (`receipt.rs:1-6`, `ui.rs:3305-3316`, `3400-3417`); the
   read-only retry allow-list lives in core, not here
   (`crates/androidforge-core/src/retry.rs:114-158`).
5. **Deterministic, device-pixel geometry.** Bounds come from one hierarchy
   read (`manager.rs:419-427`); derived width/height/centre use the shared
   `Rect` helpers (`manager.rs:141-155`); negative scroll coordinates are
   refused (`manager.rs:1384-1392`, `1428-1436`, `1964-1988`).
6. **Fail-closed ambiguity.** `select` never picks arbitrarily
   (`selector.rs:604-665`), and the bounds read-only path reuses `select`
   (`manager.rs:1843-1846`; asserted by
   `crates/androidforge-cli/tests/safety.rs:418-470`).

## Tests covering this area

- Parser/model: `hierarchy.rs:360-432` — hierarchy + ancestor parsing (`372-390`),
  hint/content-desc placeholder rules (`392-411`), robust bounds parsing
  (`413-425`), invalid XML rejection (`427-431`).
- Selector: `selector.rs:764-1032` — exact/contains (`775-793`), regex/role/
  region/relative (`795-830`), within/left/right (`832-863`), role+ref JSON and
  legacy deserialization (`865-911`), password masking in ref hashing
  (`913-927`), ambiguity candidates (`929-958`), index selection (`960-973`),
  not-found context (`975-985`), clickable ancestor (`987-1007`), bounded and
  prioritised label diagnostics (`1009-1031`).
- References: `reference.rs:205-329` — accepted identity (`252-257`), stale path
  (`259-264`), changed identity (`266-273`), disabled node (`275-291`),
  non-actionable text (`293-301`), presence mode (`303-315`), core-vs-full
  identity (`317-328`).
- Manager/geometry: `manager.rs:2026-2278` — transient classification
  (`2030-2048`), scroll points (`2050-2062`), text verification
  (`2064-2074`), bounds snapshot edges/centre (`2081-2098`), ambiguity/
  not-found fail-closed (`2100-2124`), comparison tolerance and error context
  (`2126-2166`), bounds stability success/timeout (`2168-2277`).
- CLI consumers: `observation.rs:1885-2423` (semantic diff, password masking
  `2003-2040`, ref helper parity `2042-2110`, uniqueness/token scope
  `2111-2173`, ancestor metadata `2224-2291`, expectation mapping `2292-2340`);
  `receipt.rs:574-740` (effect classification precedence); `ui.rs:3542-3645`
  (ref/token argument validation and bounds relation parsing);
  `crates/androidforge-cli/tests/safety.rs:418-470` (bounds/wait commands stay
  read-only in catalog and MCP).

## BUGS / RISKS

- **RISK-1 (medium, evidence-backed): password text can leave the UI core
  unredacted.** `UiMatch::from_node` copies `node.text` verbatim into
  `UiMatch.text` (`selector.rs:454-470`), and `find` results are serialised
  straight into `FindResult.matches` (`manager.rs:404-412`). The not-found error
  also attaches focused-node `text` alongside `password`
  (`selector.rs:673-688`). `emit_success`/`emit_error` build envelopes without
  calling the redactor (`crates/androidforge-core/src/output.rs:279-317`,
  `347-387`), unlike run events (`crates/androidforge-core/src/run.rs:737-747`).
  UIAutomator normally masks password text as dots, so this is a latent leak
  that becomes real on an OEM/build that exposes raw text. Contrast the
  explicit masking in `observation.rs:138-176`. No failing test demonstrates the
  leak; this is a code-path finding, not a reproduced incident.
- **RISK-2 (medium, evidence-backed): typed secrets can be echoed in error
  context.** `text_impl` puts the literal requested text into
  `E_TEXT_VERIFICATION_FAILED` context (`manager.rs:866-874`, `907-934`) —
  including the no-focused-field-after-input path, which is reachable for
  password fields because verification is otherwise skipped (`manager.rs:878-881`).
  This is not a hard-coded credential in the repo; it is a runtime output risk
  at the UI/output boundary (`crates/androidforge-core/src/output.rs:347-387`).
- **RISK-3 (medium, safety/permission evidence): a nominally read-only dump
  can kill a device process.** `dump` calls `recover_uiautomator`
  (`manager.rs:364-371`), which runs `pkill -9 -f uiautomator`
  (`manager.rs:2007-2024`). `ui bounds`, `ui assert-bounds` and `ui wait` are
  advertised as read-only with no mutation flags
  (`crates/androidforge-cli/tests/safety.rs:418-470`). The kill is bounded and
  best-effort, but on a shared physical device it can terminate another
  consumer's helper. No `--allow-physical-mutation` gate is present in this
  path.
- **DOC-DRIFT-1 (low, confirmed): observation-token claim is stale.** Root
  `ARCHITECTURE.md:112-120` says ref material includes the observation token so
  refs are not reused across observations. The actual material is `v2|path|…|bounds`
  with no token (`selector.rs:423-432`), and the CLI explicitly says the token
  is deliberately excluded (`observation.rs:564-570`). Token scoping is
  enforced by CLI argument validation and store lookup (`ui.rs:2934-2958`,
  `observation.rs:746-790`), not by hashing.
- **RISK-4 (low): fixed 12-hex refs in selector output can collide.**
  `observation_ref` always uses 12 chars (`selector.rs:403-405`) while the CLI
  lengthens on collision (`observation.rs:635-645`). `UiMatch.ref` is labelled
  diagnostics-only (`selector.rs:400-402`), so this is a suggestion-quality
  issue, not a dispatch hazard.
- **RISK-5 (low): lenient `Rect::parse` can hide malformed bounds.**
  `Rect::parse` only checks a leading `[` and four digit/`-` runs
  (`hierarchy.rs:13-40`); `add_node` silently substitutes `Rect::default()`
  (`hierarchy.rs:315`). Dispatch still fails closed because such a node is not
  `visible()` (`hierarchy.rs:111-113`, `manager.rs:1604-1616`), but
  `--visible false` selectors and diagnostics can be misleading.
- **RISK-6 (low): relational predicates are permissive.** `within`/`above`/
  `below`/`left_of`/`right_of` use `any()` over all reference rectangles and
  inclusive edge comparisons (`selector.rs:309-348`). With multiple reference
  matches (`selector.rs:121-158`), a candidate qualifies if it satisfies the
  relation to **any** one of them.
- **RISK-7 (low): path-based identity is order-sensitive.** Paths encode global
  traversal ids (`hierarchy.rs:294-298`); inserting a node earlier shifts later
  paths, so a semantically unchanged node can be reported stale. This is
  fail-closed by design but may cause spurious re-observation.
- **RISK-8 (low): password identity ignores text.** `matches_core` accepts any
  text when `self.password` is true (`reference.rs:172-182`), so identity
  validation cannot detect a changed password-field value. This is intentional
  for focus/input flows but weakens the identity guarantee for those nodes.
- **RISK-9 (low): selector-path `ui scroll` has non-local fallbacks.** If a
  selected node is not scrollable, `scroll` walks to a clickable/scrollable
  ancestor, then the largest visible scrollable node, then the whole display
  with a hard-coded `(1080, 2400)` fallback when `display_size` is unavailable
  (`manager.rs:1341-1383`). `scroll_expected` deliberately has no such fallback
  (`manager.rs:1407-1425`), so the two paths are not semantically equivalent.
- **No functional bug with a failing test was found** in the five in-scope
  files: the cited unit tests pass as written and cover the main invariants.
  All findings above are latent risks, safety-boundary concerns or doc drift.

## Cross-references

- Root crate map and UI automation overview: `ARCHITECTURE.md` (crate table
  `ARCHITECTURE.md:5-21`, UI automation `267-278`, stable refs `112-120`,
  read-only retries `142-147`).
- Companion documents in this directory: `01-overview.md` (workspace/dependency
  direction), `02-cli.md` (command tree, `execute_in_run!`, output envelope),
  `03-core.md` (error codes, redaction, retry allow-list), `04-adb-process.md`
  (`AdbClient` shell/capture bounds and argv quoting), `05-agent-observations.md`
  (observation store, semantic diff, receipts, diagnosis), `06-desktop.md`
  (CLI invocation by the sidecar). Names follow the set's numbering; if a
  companion file is renamed, use the directory index.

## How to extend safely

1. Keep `lib.rs:23-32` as the only public surface change point; add new node
   fields with `#[serde(default, skip_serializing_if = ...)]` so stored payloads
   still deserialize (`hierarchy.rs:74-107`, compatibility test
   `selector.rs:890-904`).
2. Add selector predicates to all four places together: `Selector`,
   `has_conditions`, `SelectorContext`/`build`, `matches`, and `find`/`select`
   tests (`selector.rs:7-51`, `160-182`, `53-85`, `203-350`, `764-1032`). Never
   add an implicit coordinate fallback.
3. If reference material changes, change only
   `observation_ref_with_length` (`selector.rs:413-435`) and keep the CLI
   reconstruction/lengthening in lockstep (`observation.rs:564-682`); bump the
   `v2` prefix for a breaking change and update the locked hash assertion
   (`selector.rs:876`, `observation.rs:2042-2110`).
4. New `UiManager` actions must: validate once against a fresh hierarchy, map
   failures to existing stable error codes, emit a typed result struct in
   `manager.rs:13-234`, attach the device to errors, add dispatcher test
   coverage and, if state-changing, a CLI dispatch-once + postcondition + receipt
   flow (`ui.rs:3400-3527`). Do not add state-changing retries.
5. Extend password handling at the **output boundary** as well as inside the
   UI crate: mask in `UiMatch`, error contexts and `emit_success`/`emit_error`
   before adding any new field that can carry user text.
6. Preserve the read-only classification of `dump`, `bounds`, `wait` and
   `assert-bounds`; any new device mutation must be behind explicit confirmation
   and never hidden inside a read path (`tests/safety.rs:418-470`).
7. Run the UI crate unit tests, CLI safety/schema tests and `cargo fmt`/clippy
   in a delegated test workstream; this document was produced without builds or
   device access.
