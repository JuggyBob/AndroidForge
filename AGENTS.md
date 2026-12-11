# Agent instructions

## Testing delegation (HARD REQUIREMENT)

All testing, verification and test-campaign execution MUST be delegated to subagents using exactly:

```text
opencode/muse-ember-1.1-free#max
```

- Always pass `model: "opencode/muse-ember-1.1-free#max"` to the `subagent` tool.
- Never use the `none` variant; `#max` is mandatory.
- Do not run test campaigns in the primary session. The primary agent may plan tests, review evidence, consolidate results and run a minimal read-only confirmation of an ambiguous result.
- Use separate subagents for independent test areas or workstreams.
- If the model is unavailable or fails, stop and report; never fall back to another model or variant silently.
- Re-read this file after any compaction or context loss before spawning a test subagent.
- Record the model used for each test workstream in the final report.

## Test safety

- Treat every physical device as production. Do not pass `--allow-physical-mutation` without explicit user approval for that exact operation.
- Use isolated `ANDROIDFORGE_HOME` values and clean up sessions/emulators started by tests.
- Never steal a device from another session owner.

## Main internal workspace

The main internal development workspace for this repository is:

```text
A:\Projects\Active\AndroidForge
```

Architecture documentation and release work target that tree. If the repository
is moved, update this path and the paths in the architecture docs in the same
change.

## Architecture documentation

- Start with [`docs/FULL_ARCHITECTURE.md`](docs/FULL_ARCHITECTURE.md). It is the
  synthesis and index for the 15 detailed area documents under
  [`docs/architecture/`](docs/architecture/).
- The area documents explain the system; they are **NOT the source of truth**.
  The actual code is authoritative. Documentation can be stale: line numbers,
  counts, command surfaces, schemas, and behavior can drift. If documentation
  and code disagree, **the code is right**; trust the code and update the docs.
- Read the relevant area document as a map, then verify every claim against the
  live source before changing code, schemas, tests, or config.
- **For each new public release, every agent MUST document each file's role,
  per line, extremely detailed, and what it does — ONLY IF THE USER ASKS.** This
  is a user-requested release documentation task, not an automatic gate. Do not
  spend release time on line-by-line documentation unless the user requests it.
- When this documentation work is delegated, use exactly
  `opencode/muse-ember-1.1-free#max`. No other subagent model or variant is
  allowed for architecture documentation work.
- Keep the documentation current when practical: when a code change invalidates
  an area document or `FULL_ARCHITECTURE.md`, update the owning file and the
  synthesis in the same change.

