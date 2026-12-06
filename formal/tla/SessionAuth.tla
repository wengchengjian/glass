---------------- MODULE SessionAuth ----------------
\* Abstract protocol model for glass-master's human-plane session lifecycle:
\* login -> optional TOTP -> challenge/redeem -> per-request HMAC signing.
\*
\* One session has at most one outstanding challenge in this abstraction; the
\* production store allows several, but the invariants below are unaffected.
\* Invariant names match crates/glass-master/tests/dst_protocol.rs.

EXTENDS Naturals, FiniteSets

CONSTANTS
    Sessions,
    Nonces,
    Fingerprints,
    NONE,
    MaxTime

VARIABLES
    now,
    active,
    totp,
    challengeExpiry,
    keys,
    fingerprint,
    signed

vars == <<now, active, totp, challengeExpiry, keys, fingerprint, signed>>

TypeOK ==
    /\ now \in 0..MaxTime
    /\ active \subseteq Sessions
    /\ totp \subseteq Sessions
    /\ challengeExpiry \in [Sessions -> 0..MaxTime + 1]
    /\ keys \subseteq Sessions
    /\ fingerprint \in [Sessions -> Fingerprints \cup {NONE}]
    /\ signed \subseteq [session : Sessions, nonce : Nonces]

Init ==
    /\ now = 0
    /\ active = {}
    /\ totp = {}
    /\ challengeExpiry = [s \in Sessions |-> 0]
    /\ keys = {}
    /\ fingerprint = [s \in Sessions |-> NONE]
    /\ signed = {}

ChallengeExpiryValue ==
    IF now + 30 > MaxTime THEN MaxTime + 1 ELSE now + 30

Login(s) ==
    /\ s \notin active
    /\ active' = active \cup {s}
    /\ UNCHANGED <<now, totp, challengeExpiry, keys, fingerprint, signed>>

TotpConfirm(s) ==
    /\ s \in active
    /\ totp' = totp \cup {s}
    /\ UNCHANGED <<now, active, challengeExpiry, keys, fingerprint, signed>>

BindFingerprint(s, f) ==
    /\ s \in active
    /\ fingerprint[s] = NONE
    /\ fingerprint' = [fingerprint EXCEPT ![s] = f]
    /\ UNCHANGED <<now, active, totp, challengeExpiry, keys, signed>>

ReauthFingerprint(s, f) ==
    /\ s \in active
    /\ fingerprint[s] # NONE
    /\ fingerprint' = [fingerprint EXCEPT ![s] = f]
    /\ UNCHANGED <<now, active, totp, challengeExpiry, keys, signed>>

ChallengeInit(s) ==
    /\ s \in active
    /\ challengeExpiry' = [challengeExpiry EXCEPT ![s] = ChallengeExpiryValue]
    /\ UNCHANGED <<now, active, totp, keys, fingerprint, signed>>

Redeem(s) ==
    /\ s \in active
    /\ challengeExpiry[s] > now
    /\ challengeExpiry' = [challengeExpiry EXCEPT ![s] = 0]
    /\ keys' = keys \cup {s}
    /\ UNCHANGED <<now, active, totp, fingerprint, signed>>

Sign(s, n) ==
    /\ s \in active
    /\ s \in totp
    /\ s \in keys
    /\ fingerprint[s] # NONE
    /\ [session |-> s, nonce |-> n] \notin signed
    /\ signed' = signed \cup {[session |-> s, nonce |-> n]}
    /\ UNCHANGED <<now, active, totp, challengeExpiry, keys, fingerprint>>

Kick(s) ==
    /\ s \in active
    /\ active' = active \ {s}
    /\ totp' = totp \ {s}
    /\ keys' = keys \ {s}
    /\ challengeExpiry' = [challengeExpiry EXCEPT ![s] = 0]
    /\ fingerprint' = [fingerprint EXCEPT ![s] = NONE]
    /\ signed' = {record \in signed : record.session # s}
    /\ UNCHANGED <<now>>

Tick ==
    /\ now < MaxTime
    /\ now' = now + 1
    /\ UNCHANGED <<active, totp, challengeExpiry, keys, fingerprint, signed>>

Next ==
    \/ \E s \in Sessions : Login(s)
    \/ \E s \in Sessions : TotpConfirm(s)
    \/ \E s \in Sessions, f \in Fingerprints : BindFingerprint(s, f)
    \/ \E s \in Sessions, f \in Fingerprints : ReauthFingerprint(s, f)
    \/ \E s \in Sessions : ChallengeInit(s)
    \/ \E s \in Sessions : Redeem(s)
    \/ \E s \in Sessions, n \in Nonces : Sign(s, n)
    \/ \E s \in Sessions : Kick(s)
    \/ Tick

Spec == Init /\ [][Next]_vars

NoSignWithoutActiveSession ==
    \A record \in signed : record.session \in active

NoSignWithoutTotp ==
    \A record \in signed : record.session \in totp

DeviceKeyOwnedByActiveSession ==
    keys \subseteq active

NoSignBeforeFingerprintBind ==
    \A record \in signed : fingerprint[record.session] # NONE

NonceUnique ==
    \A a, b \in signed :
        (a.session = b.session /\ a.nonce = b.nonce) => a = b

=============================================================================
