# Formal-methods pilot: TLA+ / DST / Lean4

This directory is a deliberately small pilot for the auth, signing, quota,
tenant-budget, task-lease, WebSocket-reconnect, and OTA-rollout state machines.
It is **not** a proof of the whole master; it tests the invariants that are
expensive to find by hand and cheap to model.

## What each layer does

| Layer | Artifact | What it checks |
|---|---|---|
| TLA+ | `tla/SessionAuth.tla` | login → TOTP → fingerprint bind → challenge/redeem → signed request; kick; nonce uniqueness |
| TLA+ | `tla/TenantBudget.tla` | concurrent page requests, daily row budget, sequential-page flag/cooldown |
| TLA+ | `tla/TaskLeaseAffinity.tla` | lease ownership, credential affinity, block/egress cooldown escalation, catalog-before-complete ordering |
| TLA+ | `tla/WsReconnectLifecycle.tla` | host/worker reconnect vs. stale disconnect writes; connection-generation guard |
| TLA+ | `tla/OtaRollout.tla` | signed-bundle verification, version monotonicity, atomic binary replacement, version sidecar |
| DST | `crates/glass-master/tests/integration/dst_protocol.rs` | the **real** `SignatureState`, `AccountQuota`, `RuntimeDb` budget SQL, and the HTTP router under a manual clock |
| Lean4 | not in this pilot | see “Why no Lean4 yet” below |

The shared invariant names are intentional:

- `NoSignWithoutActiveSession`
- `NoSignWithoutTotp`
- `DeviceKeyOwnedByActiveSession`
- `NoSignBeforeFingerprintBind`
- `NonceUnique`
- `UsageWithinBudget`
- `CooldownImpliesFlagged`

## Run TLC locally

```bash
bash formal/tla/run-tlc.sh
```

The script downloads `tla2tools.jar` (v1.7.4) on first use and keeps TLC state
out of git. No CI is involved; run it before changing any of these machines.

The TLC configs are intentionally tiny (`Sessions = {s1}`, two nonces, bounded
time). Increase constants only after the small model is clean; state explosion
is the main failure mode of this technique.

## Run the deterministic simulation tests

```bash
cargo test -p glass-master --test dst_protocol
```

`ManualClock` implements `Clock` and is installed through
`MasterState::new_with_clock`. It advances both `Instant` (challenge/nonce/key
TTLs) and Unix seconds (signature timestamps, session expiry, tenant day).
Scenarios cover:

- challenge expiry and single use;
- fingerprint first-bind, mutation rejection, and missing-header rejection;
- eight concurrent redeems of one challenge (exactly one winner);
- nonce replay and ±60s signature skew;
- session expiry without sleeping;
- quota escalation 30 → 60 → 120 → 300 and kick after three strikes;
- tenant daily row budget under eight threads;
- master restart (session survives, in-memory device keys do not);
- 32 seeded randomized challenge/nonce/key traces.

## Production mapping

| Model / test | Production code |
|---|---|
| `ChallengeInit`, `Redeem` | `signing::challenge_init`, `signing::challenge_redeem`, `SignatureState::issue_challenge`, `consume_challenge` |
| `Sign` | `signing::verify_signature` (`SIGNATURE_SKEW_SECS`, `record_nonce`) |
| `BindFingerprint` / `ReauthFingerprint` | `AuthUser::from_request_parts`, `auth_fingerprint_confirm` |
| `Kick` | `auth::AuthUser` quota-kick branch (`delete_user_sessions`, `signing.revoke_user`) |
| `UsageWithinBudget` | `RuntimeDb::add_tenant_rows` guarded upsert |
| `CooldownImpliesFlagged` | `RuntimeDb::record_tenant_scan`, `RuntimeDb::tenant_scan_cooldown` |

`resolve_session_at` and `utc_now_from_clock` are the clock seams added for the
pilot; production still calls them with `SystemClock`.

## Why no Lean4 yet

Lean4 is a poor first buy here:

- the valuable invariants live in SQL (`add_tenant_rows`) and async HTTP
  middleware, not in a pure function;
- proving the Rust implementation would need a refinement proof or FFI, and
  both outrun the value of this pilot;
- the candidate pure cores are small: quota escalation arithmetic, TOTP
  window/step math, `challenge_proof`/`sign_request` canonical encoding.

If the TLA+ and DST layers start finding real defects, the next Lean4 target is
the quota escalation function or the TOTP step arithmetic, with a property test
tying the extracted model back to Rust. Do not start there.

## Known limits

- TLA+ models one outstanding challenge per session; production keeps several.
- TLA+ abstracts device keys to “session has a key”; `dst_protocol` exercises
  the real key id/TTL logic.
- DST is in-process: SQLite is real but the network, WebSocket reconnect, and
  OTA leader are not simulated yet. Those are the next scenario families.
- `unsafe-eval` in the CSP and CDN edge controls are deployment controls, not
  protocol state; they are out of scope for these models.
