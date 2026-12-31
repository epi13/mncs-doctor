# mncs-doctor

> **Gen-10 Native Convergence**: `mncs-doctor` is implemented in pure MNCS (`src/doctor/*.mncs`, `tests/native/*.mncs`, `mncs/doctor/*.mncs`, and `mncs/doctor_family.mncs`) with zero maintained host-language source files. See [`docs/native-bootstrap.md`](docs/native-bootstrap.md) and [`evidence/gen10-native-doctor-convergence-20261227.json`](evidence/gen10-native-doctor-convergence-20261227.json).

<!-- MNCS:generated:begin -->
## Project entry

Doctor owns repository discovery, health, drift, migration, and validation; it validates sibling facts without becoming their semantic authority.

```bash
bin/mncs-doctor orchestrator-repair-tests --step-budget 100000000 --format json
```

```bash
bin/mncs-doctor lifecycle-projection-tests --step-budget 100000000 --format json
```

```bash
bin/mncs-doctor projection-cli-tests --step-budget 100000000 --format json
```

Declared capabilities (declarations do not establish execution health):

- `family-remediation-plan/1` — native-family-remediation-plan (experimental)
- `mncs-doctor.provider-artifact-remediation/1` — native-targeted-provider-remediation (experimental)
- `projection-health/1` — semantic-projection-health-and-targeted-repair (experimental)
- `repository-diagnostics/1` — projection-diagnosis (experimental)
- `repository-remediation/1` — repair-evidence-verification (experimental)
- `repository-validation/1` — projection-validation (experimental)

Semantic sources and ownership: `.mncs/projections.json`.
<!-- MNCS:generated:end -->

MNCS repository diagnostics, automated repair, and version-aware source
migration tooling.

> `mncs-language` knows how to repair MNCS source.
> `mncs-doctor` knows how to repair an MNCS project.

## Native launcher

The registered Environment tests return the native verdict and selected case
identities in text form so the result fits the invocation capture limit.
For a full diagnostic report, use the JSON commands above or append
`--result report.json` to a text run. CI checks the selected cases against
that report from the same execution.

Install Gen-10 on PATH with sibling Test, Stdlib, Environment, VM and Debug checkouts at the revisions pinned in CI. On Windows prefix the commands above with `mncs-gen10.exe run-launcher`.

Run `bin/mncs-doctor family` for the frozen WASM cases. The `diagnose` and `verify-repair` routes take Gen-10 typed arguments via `--args FILE`. They evaluate supplied projection state and repair evidence without changing files. The retired compiler VM Python providers are unavailable.

## Historical CLI reference

The following sections describe the former host CLI. The Gen-10 test
commands above exercise the current native modules. An existing
`target/release/mncs-doctor` binary may reject valid 0.19 sources.

## What it is

A developer tool that inspects an MNCS workspace and reports health,
applies safe repairs transactionally, and plans version migrations as
composable adjacent transitions — with dry-run everywhere, structured
JSON reports, and fail-closed mutation semantics.

## What it is not

- Not a source parser, typechecker, or migration-rule author: language knowledge
  lives in `mncs-language` (see [Boundary](#boundary)). Doctor orchestrates.
- Not a formatter with opinions beyond normalization; not a VCS.
- Not production-complete for historical migration: transition rules are
  unrecorded upstream, so `migrate --apply` on real profiles refuses until
  they land (see `docs/MIGRATION.md`). Planning works today.

## Maturity: experimental but honest (0.1.0)

Working: discovery, 7 health checks, hygiene diagnostics with spans, safe
fix engine with convergence loop, transactional writes with rollback,
migration planning/registry/provenance, human + JSON reports, and live MNCS
policy execution for all four commands. The complete suite is reported in
`docs/CAMPAIGN-2026-09-PRODUCTION.md`.
Blocked on upstream data: semantic diagnostics, per-code fix providers,
real transition rules. Every gap is a pressure entry, not a mock.

## MNCS core

Doctor policy increasingly lives in MNCS, not just fixtures:
`mncs/doctor/` holds ten executed modules (version, health, migration, edit,
fix, report, verify, transaction, discovery, scanner policy) running on the
research bytecode backend via the production `mncs-embed` runtime. Natural
numeric facts such as version coordinates, byte counts, offsets, and scanner
windows remain numeric. The scanner now owns delimiter matching and comment
or string exclusion; it reports `DOC109` when its bounded nesting capacity is
exhausted. The health module also classifies UTF-8 validity, BOM presence, and
mixed line endings into finding severities; Rust retains the byte/decoder
observations and finding text. Semantic finite values and records cross through the
generated Rust binding `src/generated/doctor_version.rs`; strings render
host-side. The binding is content-addressed and submits the expected MNCS
interface identity on every call, so a stale generated binding fails closed.
Version target tokens use native `doctor.version.v1` parsing in fixed UTF-8
chunks, preserving Rust's accepted `X.Y` syntax without a host parser; the
registry remains host-loaded under DOC-P-007.
`tests/
mncs_parity.rs` proves the MNCS core agrees with the Rust reference on
every probed input, and pins fail-closed transport (length/signedness/
identity mismatches refuse as `invalid_request`). See `mncs/README.md`
and `docs/RUST-BOUNDARY-AUDIT.md` for the boundary: what moved, what
stays host-side, and the exact removal condition per subsystem.

## Commands

```text
mncs-doctor doctor [--check] [--explain] [--json] [--changed-path <file> ...]
mncs-doctor fix [--dry-run] [--safe-only] [--proven] [--changed-path <file> ...]
mncs-doctor remediate [--dry-run] [--budget <n>] [--evidence-path <file>]
                   [--verify-cmd "<cmd>"] [--changed-path <file> ...]
mncs-doctor migrate --to <version|latest> [--plan] [--dry-run] [--apply]
                   [--allow-review] [--registry <file>] [--changed-path <file> ...]
                   [--verify-cmd "<cmd>"]
mncs-doctor verify [--changed-path <file> ...] [--verify-cmd=<cmd>]
```

Global: `--root <dir>`, `--json`, `--explain`, `--quiet`, `--verbose`,
`--with-language-backend` (opt-in Rust CLI semantic probe),
`--changed-path <file>` (repeatable narrow source surface), `--no-color`.
Exit codes in `docs/EXIT-CODES.md`.

## Live health checks

Each `doctor` invocation executes the native health and report policies. A scoped
run reads its selected sources again and revalidates visited directory listings,
symlink targets and unselected source metadata. A changed listing triggers fresh
native discovery. Independent source diagnostics share the admitted policy
session and report their executed entrypoints in source order. See
[selective development surfaces](docs/SELECTIVE-SURFACES.md) for the inventory
contract and [health epochs](docs/HEALTH-EPOCH.md) for the retirement history.

## Selective development scope

Repository discovery remains the authoritative source of file identities, but
ordinary development commands can narrow expensive diagnostics, safe repair,
migration, and verification with one or more `--changed-path` values. The
default remains repository scope; the narrow path refuses unavailable,
out-of-root, or non-MNCS files and records the selected/available counts in the
structured report. Use repository `doctor`, `migrate --plan`, or an explicit
release/canonical audit at synchronization boundaries. Doctor does not infer a
semantic neighborhood or replace Ravel: it consumes the caller's bounded file
surface and reports deterministic migration/health evidence for that surface.

Example:

```text
$ mncs-doctor doctor --explain
MNCS repository health

Source:
  412 files checked
  0 errors
  3 warnings
  29 informational (sealed profiles)

Checks:
  source-parse-health      pass
  version-drift            warning
  ...
```

## Family toolchain discovery

Doctor reports the current MNCS profile (`0.18`) from the shared capability
index when available, and probes the
optional owner-native family components when they are installed or explicitly
bound: `mncs-test` through `MNCS_TEST_BIN`, `mncs-debug` through
`MNCS_DEBUG_BIN`, and the Actions checkout through `MNCS_ACTIONS_ROOT`.
For `mncs-debug` it also checks the structured
`mncs.debug-capabilities/1` response. Missing optional providers remain
informational and never change a test verdict; an incompatible debugger
protocol is a health warning. Doctor diagnoses installation and compatibility
only—it does not implement test or debug semantics and does not invoke Forge.

## Boundary

`mncs-language` owns: syntax, parsing, semantics, diagnostics, structured
fixes, canonicalization, transition knowledge, AST/CST transforms, version
metadata. `mncs-doctor` owns: discovery, inventory, health analysis,
migration planning/orchestration, fix application, dry-run/reporting,
toolchain checks, verification, transactions, rollback, review workflows,
machine-readable reports. Doctor consumes language artifacts through the
`LanguageBackend` trait and `MigrationRegistry` data; where the toolchain
cannot supply them yet, narrow stopgaps are documented in `pressure/` with
removal conditions.

## Relations

- **Language service**: the `Diagnostic` envelope is a proposal for the
  shared contract so LSP code actions and `fix` share providers.
- **Forge**: project build/test via `--verify-cmd`; Forge's structured
  `mncs failure-loop` remains a separate development orchestrator. Doctor
  reports provider availability and compatibility but does not own that loop.
- **Ravel**: migration records carry fingerprints + provenance shaped for
  future equivalence evidence (nothing linked).

## doctor vs fix vs remediate vs migrate

- `doctor`: inspect only, never mutates. Health checks + explanations.
- `fix`: safe repairs within the current version (whitespace, newlines,
  BOM, and language-owned canonical module identities). Dry-run default-off
  flag; convergence + verification. Canonical module rules come from
  `mncs-language/docs/language-migrations.json` when the language checkout is
  available.
- `remediate`: ambient machine-native repair. Safe-only detect → classify →
  repair → validate → record with a terse summary (`repaired/reconciled/
  degraded/blockers`) and a full evidence artifact. Idempotent; a second
  run over repaired state is quiet. See `docs/REMEDIATION.md`. Exposed to
  `mncs-environment` as the `repository-remediation` provider capability.
- `migrate`: cross-version movement. Plan is always safe to run; apply is
  fail-closed across unknown/review edges.

## Safety

Commit precious trees to git first. Doctor validates fingerprints before
and during writes, writes via temp+rename, preserves permissions, refuses
symlinks, and rolls back partial failures. Details: `docs/SAFETY.md`.

## Development

Run the three commands under Project entry from the Doctor checkout with
the sibling repositories in place: `orchestrator-repair-tests` exercises the VM
through Debug (including malformed bytecode, denied repair, and compiler pressure),
`lifecycle-projection-tests` checks lifecycle and projection policy, and
`projection-cli-tests` verifies the projection facts CLI. These tests operate on
in-memory projection records. They do not repair a checkout or certify
the installed diagnostics executable.

## Projection facts provider

Environment invokes the read-only `projection-health/1` contract through
`bin/mncs-doctor projection-health` and `apps/projection-health.json`.
Every invocation evaluates fresh facts. Only compiled bytecode is reusable.
Control supplies a writable runtime cache outside the checkout. For a
read-only checkout outside Control, set `MNCS_NATIVE_APPLICATION_CACHE_DIR`
to a writable runtime cache. Changes to imported policy select a new artifact.
Corrupt entries fail admission without returning a verdict.
The native application accepts exactly `--facts-json` and one bounded JSON
argument. Use `{"structure":[1,0,0]}` for a known profile with no missing or
ambiguous paths. Unknown authority with no reported gaps remains unknown.

Health requests contain the nine binary facts in `doctor.projection.v1`
parameter order and three repair flags for ownership, claim and confinement.
For example, `{"health":[1,1,1,1,1,1,0,1,0],"repair":[1,0,1]}` reports
stale with repair denied. A repair decision authorizes no write on its own.
Environment retains the invocation receipt. The provider emits no synthetic
Forge receipts. Invalid requests exit 2 with no verdict.
