# Gen-10 Native MNCS Doctor Bootstrap, Diagnosis, and Repair

`mncs-doctor` is implemented in pure MNCS (`src/doctor/*.mncs`, `tests/native/*.mncs`, `mncs/doctor/*.mncs`, `mncs/doctor_family.mncs`, and `fixtures/**/*.mncs`) with zero maintained host-language source files.

## Native Modules

- `src/doctor/lifecycle.mncs` (`mncs.doctor.lifecycle.v1`) — authoritative diagnostic & repair lifecycle separating symptom, confirmed failure, suspected cause, verified root cause, compiler pressure, environmental blocker, proposed/authorized/applied/verified correction. Enforces that read-only diagnosis never implies mutation authority and that applied repairs are never reported verified until post-repair re-verification passes.
- `src/doctor/projection_health.mncs` (`mncs.doctor.projection_health.v1`) — MNCDS projection health diagnosis and deterministic authorized repair, resolving historical `structure-verdict-provider-unbound` (`ProviderUnbound(2)` → `Healthy(0)`), stale epochs, digest mismatches, and missing projections.
- `src/doctor/orchestrator.mncs` (`mncs.doctor.orchestrator.v1`) — end-to-end native self-diagnosis, authorized repair, and verification orchestrator integrating `mncs-doctor`, `mncs-debug`, `mncs-vm`, `mncs-environment`, and `mncs-stdlib`, plus native CLI command parsing (`check`, `diagnose`, `repair`, `projections`, `verify`, `pressures`, `recover`, `status`) and standalone `doctor_diagnose_and_repair` entry point.

## Standalone Bootstrap & Measurements

- **VM artifact**: `sha256:e89f43a4701c1db87b63cce49872d95c46e2d4d2d79a0a70e1844f4e359c5aea` (11.674 s MNCS → VM artifact).
- **Transitional standalone ELF** (`mncs.doctor.orchestrator.v1::doctor_diagnose_and_repair` via Gen-10 → transitional C11 → `gcc -O2 -lm`, 51.922 s):
  - Footprint: **709,136 bytes** (~692.5 KiB, vs **22,729,920 bytes** / 21.7 MiB previous Rust binary — **32.1× smaller**)
  - Peak RSS: **4,388 KiB** (~4.3 MiB)
  - Local diagnose + authorized repair + live `MNCSVM01` bytecode debug + post-repair verification latency (under `env -i PATH=/nonexistent`): **1.40 ms/call** (**715.9 calls/s**)
