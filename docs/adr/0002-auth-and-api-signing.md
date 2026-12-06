# ADR 0002: Human auth, device approval, and request signing

## Context

The dashboard is reachable from browsers, while hosts authenticate as machines.
A stolen cookie or shared cluster token must not be enough to operate the fleet.

## Decision

- Human sessions use an opaque cookie (`glass_session`) backed by a hashed
  token in `runtime.db`. Sessions have an absolute TTL and an optional idle
  timeout.
- Admins enroll TOTP. `require_totp_for_admin` blocks admin APIs until setup is
  confirmed.
- New devices are approved out of band. Device approval, credential changes,
  exports, backups, and OTA pushes require a short-lived re-auth grant
  (`X-Reauth`) scoped to the operation. Downloads can exchange a grant for a
  single-use ticket.
- Machine callers use per-host bearer tokens with scopes. The shared cluster
  token is accepted only while `accept_shared_cluster_token` is true, so a
  fleet can be migrated to per-host tokens and then close the shared door.
- Optional per-request signing (`require_signature`) binds method, path, body
  hash, timestamp, and nonce to a registered device key, with clock-skew and
  replay checks.

## Consequences

- Browser and machine credentials cannot cross the plane boundary.
- Several admin actions require an interactive step; automation must use the
  documented challenge/ticket flow rather than long-lived admin cookies.
- Signing is optional during initial setup and should be enabled after the
  frontend wrapper is deployed.
