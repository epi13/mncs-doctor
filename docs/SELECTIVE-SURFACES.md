# Selective Doctor surfaces

Doctor separates discovery from the amount of source work requested. Discovery
builds the authoritative inventory once; `--changed-path` then selects a
validated subset for diagnostics, safe fixes, migration planning/application,
and verification reports.

```text
repository inventory -> explicit changed paths -> bounded Doctor operation
                                      \-> scope note + selected/available counts
```

Examples:

```sh
mncs-doctor doctor --root . --changed-path src/module.mncs --json
mncs-doctor fix --root . --changed-path src/module.mncs --dry-run --json
mncs-doctor migrate --root . --to latest --plan \
  --changed-path src/module.mncs --json
```

The default is repository scope. A path must resolve inside the discovered
workspace and match an inventoried MNCS source; Doctor fails closed instead of
silently widening or narrowing an invalid request. Broad repository or family
audits remain appropriate for explicit migration campaigns, profile upgrades,
releases, and canonical merge verification.

Doctor is not the semantic impact authority. Ravel obtains the compiler's
`mncs.semantic-impact/1` projection and produces a verification plan for
mncs-test. Doctor's scope is a deterministic migration/health boundary and its
report is evidence that downstream orchestration can reference.

## Incremental inventory evidence

Doctor persists a digest-bound inventory at `.mncs/doctor/inventory.json`.
The cache binds the canonical workspace root, discovery options, static MNCS
policy provenance, inventory identity, and per-source size/mtime signatures. A
valid `--changed-path` request re-reads every selected source. Doctor compares
the entry names, entry types, and symlink target identities of every visited
directory. A matching topology, policy, and options identity permits reuse of
the native classification. A changed listing triggers native rediscovery, and
changed metadata triggers a rescan of the affected sources. An invalid cache
triggers full discovery. The JSON and human reports expose `files_rescanned`,
`files_reused`, `cache_identity`, and `invalidation_reason`.

Each CLI publishes its inventory through a unique temporary file and atomic
rename. On multicore hosts, two workers can share the verified native session
for source diagnostics. Doctor merges their executed entrypoints in sorted
source order and evaluates the health and report policies on each invocation.
