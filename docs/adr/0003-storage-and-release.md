# ADR 0003: Dual SQLite storage and signed releases

## Context

Catalog writes are comparatively rare and must survive restarts. Queue, lease,
session, and event writes are high-churn and can be rebuilt. The deployment
target is a single small control-plane node, not a managed database cluster.

## Decision

- Use two SQLite files by default: `catalog.db` for durable listings/details
  and `runtime.db` for hosts, tasks, leases, sessions, and audit events.
- Access both through SeaORM so PostgreSQL is available by changing the
  connection URL. Migrations live in `glass-db-migration` and run at startup.
- Take regular catalog snapshots. The files are regular SQLite databases and
  can be copied with the backup API; no custom storage engine is required.
- Release bundles are shipped from the control plane. Hosts verify a SHA-256
  digest and a signature before replacing themselves. Both Ed25519 and
  ML-DSA-65 verification keys can be configured; when the post-quantum key is
  present, both signatures are required.

## Consequences

- Backups are simple file copies; restore is a file swap with the service
  stopped.
- PostgreSQL deployments need the same migration path and lose the
  zero-configuration single-file benefit.
- Release automation must sign artifacts on a trusted machine. A public
  repository can build locally; there is no CI dependency.
