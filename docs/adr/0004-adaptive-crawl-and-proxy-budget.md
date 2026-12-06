# ADR 0004: Proxy budget, leases, and adaptive pacing

## Context

A crawler fleet can burn a large amount of proxy traffic in a short time.
When an upstream starts blocking, the correct reaction is to slow down or
rotate an egress, not to hammer the endpoint from many machines.

## Decision

- The master brokers egress leases. A host requests a lease for a source and
  receives an egress plus a TTL that covers the batch it is about to run.
- A global daily budget (Asia/Shanghai calendar day) caps provider extractions.
  Budget is counted at extraction time; cache hits are free. Two gates apply:
  a claim-time gate on the master and a broker-side gate when a new egress is
  actually fetched.
- Adaptive pacing is a per-source controller with `off`, `observe`, and
  `auto` modes. `observe` records a suggested interval without applying it;
  `auto` applies it. A block-rate target, a minimum sample count, and a
  ceiling bound the controller's behavior.
- Blocked sources isolate the responsible egress. A block does not
  automatically cool down the whole source unless the policy says the signal
  is source-scoped.

## Consequences

- Proxy spend is bounded and attributable by source, task type, and worker.
- Slow upstreams reduce throughput instead of increasing IP consumption.
- Operators can inspect state with `glass-master diag` and the dashboard
  diagnostics endpoint without relying on the live process.
