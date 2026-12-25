# Health Epochs (Retired in Rights & Provenance Phase IV-C)

## Status: Retired

The `mncs.doctor.health-epoch/1` (`.mncs/doctor/health-epoch.json`) cache and
`src/health_epoch.rs` (1,105 LOC) have been **retired** in Rights & Provenance
Phase IV-C.

## Why It Existed

`health_epoch.rs` was a startup-cost workaround introduced when Doctor embedded
all 13 policy modules—including the single effectful `verify_process.mncs`
module (`effect process_run`)—into a single 56.94 MiB `mncs-research-bytecode`
frozen artifact (`mncs/doctor/family.backend.json`). Opening that monolithic
artifact took ~2.1 s in release builds (~6.0 s in debug builds) before any
check ran, and `probe_toolchain_at` added ~0.7 s of repeated `--version`
subprocess calls on every invocation.

## What Replaced It

Instead of skipping live policy execution behind a monolithic verdict cache:

1. **Compact portable WASM policy artifact**: The 12 pure policy modules are
   compiled onto `mncs-portable-wasm-mvp` (`mncs/doctor/family.backend.json`,
   shrinking from 56.94 MiB to 2.36 MiB, −95.9%). The release binary shrinks
   from 73.3 MiB to 22.7 MiB (−69%).
2. **Lazy effectful policy loading**: `doctor.verify_process.v1` is frozen
   separately (`mncs/doctor/verify-process.backend.json`, 1.48 MiB) and loaded
   lazily via `OnceLock` only when `--verify-cmd` is used.
3. **Stat-keyed toolchain binary probe cache**: `src/toolchain.rs` caches only
   slow-changing binary `--version` / debugger capability outputs in
   `$XDG_CACHE_HOME/mncs-doctor/toolchain-binary-probe-v1.json`, keyed by the
   SHA-256 of resolved paths and `(len, mtime, dev, ino, ctime)` stat metadata.
   File-based knowledge probes (`language_knowledge`, `architecture_knowledge`,
   `stdlib`) and all workspace checks always execute live.
4. **Incremental inventory cache retained**: `.mncs/doctor/inventory.json`
   continues to skip re-reading unchanged source bytes while always running
   live MNCS discovery, diagnosis, health, and exit policies.

## Compatibility

- `InventorySummary.epoch_reused` (`false`) and `InventorySummary.epoch_digest`
  (`None`, omitted when serialized) are preserved on the report schema for wire
  compatibility with downstream consumers.
- Every `doctor`, `fix`, and `remediate` invocation now runs live MNCS policy
  evaluation with non-empty `policy.entrypoints` and zero stale-verdict risk.
