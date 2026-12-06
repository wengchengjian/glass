# ADR 0001: Master / Host split

## Context

Crawling needs many concurrent workers, but only one process should own the
catalog and make scheduling decisions. Workers run on unreliable machines and
must be replaceable without touching the database.

## Decision

- `glass-master` is the control plane. It owns `catalog.db`, `runtime.db`, the
  task queue, proxy broker, auth, and the dashboard API. It never fetches
  upstream pages itself.
- `glass-host` is the execution plane. It connects over WebSocket, registers a
  host identity, runs one or more logical workers, and pulls work via
  leases. Results are sent back over the same connection; large result bodies
  can be chunked over HTTP where configured.
- Tasks are persisted in `runtime.db` with a lease owner and expiry. A worker
  must present its lease to complete a task; expired leases are reclaimed.
- The master exposes two planes: a human plane (dashboard/API, normally behind
  a tunnel) and a machine plane (host WebSocket, proxy broker, release
  downloads, metrics). Machine credentials are stripped from human-plane
  requests so a host token can never authenticate a browser session.

## Consequences

- Hosts are stateless and can be scaled or restarted independently.
- The master is a single writer; storage growth and backup procedures belong
  there.
- Protocol changes require coordinated master/host releases. The wire types
  live in `glass-proto` and are versioned with the release bundle.
