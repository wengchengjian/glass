---------------- MODULE OtaRollout ----------------
\* Abstract protocol model for glass-host OTA self-update verification,
\* version monotonicity, atomic binary replacement, and .version sidecar
\* consistency across restarts.
\*
\* Mirrors:
\*   crates/glass-core/src/crypto.rs (verify_release_bundle)
\*   crates/glass-host/src/updater.rs (SelfUpdater::effective_version_for_exe,
\*     download_and_apply, verify_and_apply_bytes)
\*   crates/glass-host/src/main.rs (running_version resolution & exit 42)
\*   crates/glass-host/src/daemon.rs (restart signaling)
\*
\* Falsification / counterexample checks (override in a scratch .cfg):
\*   1) Untrusted binary bypass (`VerifySigDigest = FALSE`,
\*      `EnforceMonotonicAndAtomicSidecar = TRUE`):
\*        Init -> ReceiveBundle(2, FALSE, FALSE) -> VerifyAndSwapBinary
\*        swaps an unverified binary onto disk (`diskTrusted = FALSE`),
\*        violating `UntrustedBinaryNeverApplied`.
\*   2) CE-6 sidecar write failure (`VerifySigDigest = TRUE`,
\*      `EnforceMonotonicAndAtomicSidecar = FALSE`):
\*        Init -> ReceiveBundle(2, TRUE, TRUE) -> VerifyAndSwapBinary ->
\*        CommitSidecarFail
\*        leaves diskBinVer = 2 while sidecarVer = 0 (NONE) and otaApplied = TRUE,
\*        violating `BinaryVersionConsistent` (and after HostRestart,
\*        `RestartVersionAccurate`).
\*   3) CE-6 downgrade (`VerifySigDigest = TRUE`,
\*      `EnforceMonotonicAndAtomicSidecar = FALSE`, checking NoDowngrade):
\*        Upgrade 1 -> 2, HostRestart, then downgrade 2 -> 1 leaves
\*        diskBinVer = 1 < highWaterVer = 2, violating `NoDowngrade`.
\*   With `VerifySigDigest = TRUE` and `EnforceMonotonicAndAtomicSidecar = TRUE`
\*   (the default .cfg), TLC proves all invariants hold.

EXTENDS Naturals, FiniteSets

CONSTANTS
    Versions,
    InitVer,
    NONE,
    VerifySigDigest,
    EnforceMonotonicAndAtomicSidecar

ASSUME VerifySigDigest \in BOOLEAN
ASSUME EnforceMonotonicAndAtomicSidecar \in BOOLEAN

VARIABLES
    runningVer,
    diskBinVer,
    sidecarVer,
    backupVer,
    stagedVer,
    stagedSigOk,
    stagedDigestOk,
    highWaterVer,
    phase,
    otaApplied,
    pendingRestart,
    diskTrusted,
    backupTrusted,
    runningTrusted,
    lastOutcome

vars == <<
    runningVer,
    diskBinVer,
    sidecarVer,
    backupVer,
    stagedVer,
    stagedSigOk,
    stagedDigestOk,
    highWaterVer,
    phase,
    otaApplied,
    pendingRestart,
    diskTrusted,
    backupTrusted,
    runningTrusted,
    lastOutcome
>>

TypeOK ==
    /\ runningVer \in Versions
    /\ diskBinVer \in Versions
    /\ sidecarVer \in Versions \cup {NONE}
    /\ backupVer \in Versions
    /\ stagedVer \in Versions \cup {NONE}
    /\ stagedSigOk \in BOOLEAN
    /\ stagedDigestOk \in BOOLEAN
    /\ highWaterVer \in Versions
    /\ phase \in {"idle", "downloaded", "swapped"}
    /\ otaApplied \in BOOLEAN
    /\ pendingRestart \in BOOLEAN
    /\ diskTrusted \in BOOLEAN
    /\ backupTrusted \in BOOLEAN
    /\ runningTrusted \in BOOLEAN
    /\ lastOutcome \in {
           "init", "downloaded", "rejected_version", "rejected_crypto",
           "swapped", "committed", "rolled_back", "sidecar_failed", "restarted"
       }

Init ==
    /\ runningVer = InitVer
    /\ diskBinVer = InitVer
    /\ sidecarVer = NONE
    /\ backupVer = InitVer
    /\ stagedVer = NONE
    /\ stagedSigOk = FALSE
    /\ stagedDigestOk = FALSE
    /\ highWaterVer = InitVer
    /\ phase = "idle"
    /\ otaApplied = FALSE
    /\ pendingRestart = FALSE
    /\ diskTrusted = TRUE
    /\ backupTrusted = TRUE
    /\ runningTrusted = TRUE
    /\ lastOutcome = "init"

\* ReleaseNotice + payload bytes arrive in memory prior to verification.
ReceiveBundle(v, sigOk, digestOk) ==
    /\ phase = "idle"
    /\ ~pendingRestart
    /\ v \in Versions
    /\ sigOk \in BOOLEAN
    /\ digestOk \in BOOLEAN
    /\ stagedVer' = v
    /\ stagedSigOk' = sigOk
    /\ stagedDigestOk' = digestOk
    /\ phase' = "downloaded"
    /\ lastOutcome' = "downloaded"
    /\ UNCHANGED <<runningVer, diskBinVer, sidecarVer, backupVer, highWaterVer,
                   otaApplied, pendingRestart, diskTrusted, backupTrusted,
                   runningTrusted>>

\* SelfUpdater::check_version_progression skips same version and (when enforced)
\* rejects downgrades before touching disk.
RejectVersion ==
    /\ phase = "downloaded"
    /\ IF EnforceMonotonicAndAtomicSidecar
       THEN stagedVer <= runningVer
       ELSE stagedVer = runningVer
    /\ phase' = "idle"
    /\ stagedVer' = NONE
    /\ stagedSigOk' = FALSE
    /\ stagedDigestOk' = FALSE
    /\ lastOutcome' = "rejected_version"
    /\ UNCHANGED <<runningVer, diskBinVer, sidecarVer, backupVer, highWaterVer,
                   otaApplied, pendingRestart, diskTrusted, backupTrusted,
                   runningTrusted>>

\* verify_release_bundle rejects payloads with invalid SHA-256 or Ed25519 sig.
RejectInvalidCrypto ==
    /\ phase = "downloaded"
    /\ IF EnforceMonotonicAndAtomicSidecar
       THEN stagedVer > runningVer
       ELSE stagedVer # runningVer
    /\ VerifySigDigest
    /\ (~stagedSigOk \/ ~stagedDigestOk)
    /\ phase' = "idle"
    /\ stagedVer' = NONE
    /\ stagedSigOk' = FALSE
    /\ stagedDigestOk' = FALSE
    /\ lastOutcome' = "rejected_crypto"
    /\ UNCHANGED <<runningVer, diskBinVer, sidecarVer, backupVer, highWaterVer,
                   otaApplied, pendingRestart, diskTrusted, backupTrusted,
                   runningTrusted>>

\* Verify bundle (when VerifySigDigest holds), back up current binary, and swap.
VerifyAndSwapBinary ==
    /\ phase = "downloaded"
    /\ IF EnforceMonotonicAndAtomicSidecar
       THEN stagedVer > runningVer
       ELSE stagedVer # runningVer
    /\ IF VerifySigDigest
       THEN stagedSigOk /\ stagedDigestOk
       ELSE TRUE
    /\ backupVer' = diskBinVer
    /\ backupTrusted' = diskTrusted
    /\ diskBinVer' = stagedVer
    /\ diskTrusted' = (stagedSigOk /\ stagedDigestOk)
    /\ phase' = "swapped"
    /\ lastOutcome' = "swapped"
    /\ UNCHANGED <<runningVer, sidecarVer, stagedVer, stagedSigOk,
                   stagedDigestOk, highWaterVer, otaApplied, pendingRestart,
                   runningTrusted>>

CommitSidecarSuccess ==
    /\ phase = "swapped"
    /\ sidecarVer' = stagedVer
    /\ otaApplied' = TRUE
    /\ pendingRestart' = TRUE
    /\ phase' = "idle"
    /\ highWaterVer' = IF stagedVer > highWaterVer THEN stagedVer ELSE highWaterVer
    /\ stagedVer' = NONE
    /\ stagedSigOk' = FALSE
    /\ stagedDigestOk' = FALSE
    /\ lastOutcome' = "committed"
    /\ UNCHANGED <<runningVer, diskBinVer, backupVer, diskTrusted,
                   backupTrusted, runningTrusted>>

CommitSidecarFail ==
    /\ phase = "swapped"
    /\ IF EnforceMonotonicAndAtomicSidecar
       THEN /\ diskBinVer' = backupVer
            /\ diskTrusted' = backupTrusted
            /\ phase' = "idle"
            /\ pendingRestart' = FALSE
            /\ stagedVer' = NONE
            /\ stagedSigOk' = FALSE
            /\ stagedDigestOk' = FALSE
            /\ lastOutcome' = "rolled_back"
            /\ UNCHANGED <<runningVer, sidecarVer, backupVer, backupTrusted,
                           highWaterVer, otaApplied, runningTrusted>>
       ELSE /\ otaApplied' = TRUE
            /\ pendingRestart' = TRUE
            /\ phase' = "idle"
            /\ highWaterVer' = IF stagedVer > highWaterVer THEN stagedVer ELSE highWaterVer
            /\ stagedVer' = NONE
            /\ stagedSigOk' = FALSE
            /\ stagedDigestOk' = FALSE
            /\ lastOutcome' = "sidecar_failed"
            /\ UNCHANGED <<runningVer, diskBinVer, sidecarVer, backupVer,
                           diskTrusted, backupTrusted, runningTrusted>>

HostRestart ==
    /\ phase = "idle"
    /\ pendingRestart
    /\ runningVer' = IF sidecarVer # NONE THEN sidecarVer ELSE diskBinVer
    /\ runningTrusted' = diskTrusted
    /\ pendingRestart' = FALSE
    /\ lastOutcome' = "restarted"
    /\ UNCHANGED <<diskBinVer, sidecarVer, backupVer, stagedVer, stagedSigOk,
                   stagedDigestOk, highWaterVer, phase, otaApplied,
                   diskTrusted, backupTrusted>>

Next ==
    \/ \E v \in Versions, sigOk \in BOOLEAN, digestOk \in BOOLEAN :
         ReceiveBundle(v, sigOk, digestOk)
    \/ RejectVersion
    \/ RejectInvalidCrypto
    \/ VerifyAndSwapBinary
    \/ CommitSidecarSuccess
    \/ CommitSidecarFail
    \/ HostRestart

Spec == Init /\ [][Next]_vars

UntrustedBinaryNeverApplied ==
    diskTrusted /\ runningTrusted

NoDowngrade ==
    (phase = "idle") => (diskBinVer >= highWaterVer /\ runningVer <= diskBinVer)

BinaryVersionConsistent ==
    (phase = "idle") =>
        ( /\ (sidecarVer # NONE => sidecarVer = diskBinVer)
          /\ (otaApplied => sidecarVer = diskBinVer) )

RestartVersionAccurate ==
    (phase = "idle" /\ ~pendingRestart) => (runningVer = diskBinVer)

=============================================================================
