# Contributing

## Boundary first

The `mncs-language` / `mncs-doctor` split is the project's core invariant:
language knowledge (syntax, parsing, semantics, diagnostics, fixes,
canonicalization, transitions, version metadata) belongs upstream. If a
feature needs it and upstream lacks it:

1. file a pressure entry (`pressure/DOC-P-XXX.md`, see `pressure/README.md`),
2. implement the narrowest stopgap inside the existing seam
   (`LanguageBackend`, `MigrationRegistry`, mirrored tables),
3. document the removal condition in the module docs.

Never duplicate the parser, resolver, or transition rules here.

## Workflow

- **Pure MNCS (Gen-10)**: All maintained implementation and tests live in `.mncs` under `src/doctor/`, `mncs/doctor/`, `applications/`, and `tests/native/`. CI rejects tracked host-language source files (`.rs`, `.py`, `.sh`).
- Run the native test suites via `bin/mncs-doctor` (with `mncs-gen10` on `PATH` and sibling repositories beside this checkout):
  - `bin/mncs-doctor orchestrator-repair-tests --step-budget 100000000 --format text`
  - `bin/mncs-doctor lifecycle-projection-tests --step-budget 100000000 --format text`
  - `bin/mncs-doctor projection-cli-tests --step-budget 100000000 --format text`
- For ecosystem orientation and cross-repository relationships, run `mncs-atlas context mncs-doctor`.
- Keep generated projections (the `MNCS:generated` block in `README.md` and `.mncs/project-view.json`) in sync through `.mncs/projections.json` rather than hand-editing.
- One logical commit per change; branch from `main`; merge to `main` after green checks.

## Safety-critical code

`src/doctor/lifecycle.mncs`, `src/doctor/projection_health.mncs`, `src/doctor/orchestrator.mncs`:
changes need native tests covering stale bases, conflicts, blocker/pressure precedence,
idempotence, and unauthorized repair refusal. When in doubt, refuse.
