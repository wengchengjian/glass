---------------- MODULE TaskLeaseAffinity ----------------
\* Abstract protocol model for glass-master / glass-core task leasing,
\* worker credential affinity, block cooldown escalation, egress isolation,
\* paused-source filtering, catalog-before-complete ordering, and worker
\* offline lease release.
\*
\* Mirrors:
\*   crates/glass-core/src/db/runtime/tasks.rs (enqueue_task, lease_next_task,
\*     complete_task, fail_or_requeue_task_with_context,
\*     requeue_blocked_task_with_context, release_lease,
\*     reclaim_expired_leases, release_worker_leases,
\*     record_block_cooldown, record_egress_block, clear_block_cooldown)
\*   crates/glass-master/src/ws.rs (handle_claim_task, apply_task_result,
\*     WorkerStopped)
\*
\* Counterexamples covered:
\*   CE-1: CooldownMonotonic (atomic max(cooldown_until, ...) update)
\*   CE-2: EgressPreservesEscalation (egress block preserves active escalation)
\*   CE-3: NoPausedSourceLeased (fail-closed source filtering)
\*   CE-4: CompletedImpliesCatalogPersisted (catalog.db persisted before complete)
\*   CE-7: WorkerOffline releases leased tasks owned by the stopped worker

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    Tasks,
    Workers,
    Sources,
    PausedSources,
    Credentials,
    NONE,
    MaxAttempts,
    MaxBlocks,
    MaxTime,
    LeaseTTL

ASSUME MaxAttempts >= 1 /\ MaxBlocks >= 1 /\ MaxTime >= 1 /\ LeaseTTL >= 1

VARIABLES
    now,
    taskStatus,
    taskSource,
    taskCred,
    taskOwner,
    attempts,
    leaseExpires,
    notBefore,
    catalogPersisted,
    workerOnline,
    credOwner,
    cooldownUntil,
    consecutiveBlocks,
    sourceEscalated,
    cooldownFloor

vars == <<
    now,
    taskStatus,
    taskSource,
    taskCred,
    taskOwner,
    attempts,
    leaseExpires,
    notBefore,
    catalogPersisted,
    workerOnline,
    credOwner,
    cooldownUntil,
    consecutiveBlocks,
    sourceEscalated,
    cooldownFloor
>>

Max(a, b) == IF a >= b THEN a ELSE b
ClampTime(x) == IF x > MaxTime THEN MaxTime + 1 ELSE x

TypeOK ==
    /\ now \in 0..MaxTime
    /\ taskStatus \in [Tasks -> {"unused", "pending", "leased", "completed", "failed"}]
    /\ taskSource \in [Tasks -> Sources]
    /\ taskCred \in [Tasks -> Credentials \cup {NONE}]
    /\ taskOwner \in [Tasks -> Workers \cup {NONE}]
    /\ attempts \in [Tasks -> 0..MaxAttempts]
    /\ leaseExpires \in [Tasks -> 0..MaxTime + 1]
    /\ notBefore \in [Tasks -> 0..MaxTime + 1]
    /\ catalogPersisted \in [Tasks -> BOOLEAN]
    /\ workerOnline \in [Workers -> BOOLEAN]
    /\ credOwner \in [Credentials -> Workers \cup {NONE}]
    /\ cooldownUntil \in [Sources -> 0..MaxTime + 1]
    /\ consecutiveBlocks \in [Sources -> 0..MaxBlocks]
    /\ sourceEscalated \in [Sources -> BOOLEAN]
    /\ cooldownFloor \in [Sources -> 0..MaxTime + 1]

Init ==
    /\ now = 0
    /\ taskStatus = [t \in Tasks |-> "unused"]
    /\ taskSource = [t \in Tasks |-> CHOOSE s \in Sources : TRUE]
    /\ taskCred = [t \in Tasks |-> NONE]
    /\ taskOwner = [t \in Tasks |-> NONE]
    /\ attempts = [t \in Tasks |-> 0]
    /\ leaseExpires = [t \in Tasks |-> 0]
    /\ notBefore = [t \in Tasks |-> 0]
    /\ catalogPersisted = [t \in Tasks |-> FALSE]
    /\ workerOnline = [w \in Workers |-> TRUE]
    /\ credOwner = [c \in Credentials |-> NONE]
    /\ cooldownUntil = [s \in Sources |-> 0]
    /\ consecutiveBlocks = [s \in Sources |-> 0]
    /\ sourceEscalated = [s \in Sources |-> FALSE]
    /\ cooldownFloor = [s \in Sources |-> 0]

Enqueue(t, s, c) ==
    /\ taskStatus[t] = "unused"
    /\ taskStatus' = [taskStatus EXCEPT ![t] = "pending"]
    /\ taskSource' = [taskSource EXCEPT ![t] = s]
    /\ taskCred' = [taskCred EXCEPT ![t] = c]
    /\ attempts' = [attempts EXCEPT ![t] = 0]
    /\ notBefore' = [notBefore EXCEPT ![t] = 0]
    /\ catalogPersisted' = [catalogPersisted EXCEPT ![t] = FALSE]
    /\ UNCHANGED <<now, taskOwner, leaseExpires, workerOnline, credOwner,
                   cooldownUntil, consecutiveBlocks, sourceEscalated, cooldownFloor>>

\* CE-3: PausedSources are excluded (fail-closed when source config unavailable).
\* Sticky credential affinity allows claiming iff cred is NONE, unbound, already
\* bound to w, or the bound worker is offline.
Lease(t, w) ==
    /\ workerOnline[w]
    /\ taskStatus[t] = "pending"
    /\ taskSource[t] \notin PausedSources
    /\ now >= notBefore[t]
    /\ now >= cooldownUntil[taskSource[t]]
    /\ attempts[t] < MaxAttempts
    /\ (IF taskCred[t] = NONE THEN TRUE
        ELSE LET owner == credOwner[taskCred[t]] IN
             IF owner = NONE \/ owner = w THEN TRUE
             ELSE ~workerOnline[owner])
    /\ taskStatus' = [taskStatus EXCEPT ![t] = "leased"]
    /\ taskOwner' = [taskOwner EXCEPT ![t] = w]
    /\ leaseExpires' = [leaseExpires EXCEPT ![t] = ClampTime(now + LeaseTTL)]
    /\ attempts' = [attempts EXCEPT ![t] = @ + 1]
    /\ notBefore' = [notBefore EXCEPT ![t] = 0]
    /\ credOwner' = IF taskCred[t] = NONE
                    THEN credOwner
                    ELSE [credOwner EXCEPT ![taskCred[t]] = w]
    /\ UNCHANGED <<now, taskSource, taskCred, catalogPersisted, workerOnline,
                   cooldownUntil, consecutiveBlocks, sourceEscalated, cooldownFloor>>

\* CE-4: catalog.db writes must persist before marking the task completed.
PersistCatalog(t, w) ==
    /\ taskStatus[t] = "leased"
    /\ taskOwner[t] = w
    /\ ~catalogPersisted[t]
    /\ catalogPersisted' = [catalogPersisted EXCEPT ![t] = TRUE]
    /\ UNCHANGED <<now, taskStatus, taskSource, taskCred, taskOwner, attempts,
                   leaseExpires, notBefore, workerOnline, credOwner,
                   cooldownUntil, consecutiveBlocks, sourceEscalated, cooldownFloor>>

Complete(t, w) ==
    /\ taskStatus[t] = "leased"
    /\ taskOwner[t] = w
    /\ catalogPersisted[t]
    /\ LET s == taskSource[t] IN
       /\ taskStatus' = [taskStatus EXCEPT ![t] = "completed"]
       /\ taskOwner' = [taskOwner EXCEPT ![t] = NONE]
       /\ leaseExpires' = [leaseExpires EXCEPT ![t] = 0]
       /\ notBefore' = [notBefore EXCEPT ![t] = 0]
       /\ cooldownUntil' = [cooldownUntil EXCEPT ![s] = 0]
       /\ consecutiveBlocks' = [consecutiveBlocks EXCEPT ![s] = 0]
       /\ sourceEscalated' = [sourceEscalated EXCEPT ![s] = FALSE]
       /\ cooldownFloor' = [cooldownFloor EXCEPT ![s] = 0]
       /\ UNCHANGED <<now, taskSource, taskCred, attempts,
                      catalogPersisted, workerOnline, credOwner>>

Fail(t, w) ==
    /\ taskStatus[t] = "leased"
    /\ taskOwner[t] = w
    /\ IF attempts[t] < MaxAttempts
       THEN /\ taskStatus' = [taskStatus EXCEPT ![t] = "pending"]
            /\ notBefore' = [notBefore EXCEPT ![t] = ClampTime(now + 1)]
       ELSE /\ taskStatus' = [taskStatus EXCEPT ![t] = "failed"]
            /\ notBefore' = [notBefore EXCEPT ![t] = 0]
    /\ taskOwner' = [taskOwner EXCEPT ![t] = NONE]
    /\ leaseExpires' = [leaseExpires EXCEPT ![t] = 0]
    /\ UNCHANGED <<now, taskSource, taskCred, attempts, catalogPersisted,
                   workerOnline, credOwner, cooldownUntil, consecutiveBlocks,
                   sourceEscalated, cooldownFloor>>

RequeueBlocked(t, w) ==
    /\ taskStatus[t] = "leased"
    /\ taskOwner[t] = w
    /\ taskStatus' = [taskStatus EXCEPT ![t] = "pending"]
    /\ taskOwner' = [taskOwner EXCEPT ![t] = NONE]
    /\ leaseExpires' = [leaseExpires EXCEPT ![t] = 0]
    /\ notBefore' = [notBefore EXCEPT ![t] = ClampTime(now + 1)]
    /\ attempts' = [attempts EXCEPT ![t] = IF @ > 0 THEN @ - 1 ELSE 0]
    /\ UNCHANGED <<now, taskSource, taskCred, catalogPersisted, workerOnline,
                   credOwner, cooldownUntil, consecutiveBlocks, sourceEscalated,
                   cooldownFloor>>

ReleaseLease(t, w) ==
    /\ taskStatus[t] = "leased"
    /\ taskOwner[t] = w
    /\ taskStatus' = [taskStatus EXCEPT ![t] = "pending"]
    /\ taskOwner' = [taskOwner EXCEPT ![t] = NONE]
    /\ leaseExpires' = [leaseExpires EXCEPT ![t] = 0]
    /\ attempts' = [attempts EXCEPT ![t] = IF @ > 0 THEN @ - 1 ELSE 0]
    /\ credOwner' =
         IF taskCred[t] = NONE THEN credOwner
         ELSE IF /\ credOwner[taskCred[t]] = w
                 /\ ~\E t2 \in Tasks \ {t} :
                        /\ taskStatus[t2] = "leased"
                        /\ taskOwner[t2] = w
                        /\ taskCred[t2] = taskCred[t]
              THEN [credOwner EXCEPT ![taskCred[t]] = NONE]
              ELSE credOwner
    /\ UNCHANGED <<now, taskSource, taskCred, notBefore, catalogPersisted,
                   workerOnline, cooldownUntil, consecutiveBlocks,
                   sourceEscalated, cooldownFloor>>

ReclaimExpired(t) ==
    /\ taskStatus[t] = "leased"
    /\ leaseExpires[t] <= now
    /\ taskStatus' = [taskStatus EXCEPT ![t] =
                        IF attempts[t] < MaxAttempts THEN "pending" ELSE "failed"]
    /\ taskOwner' = [taskOwner EXCEPT ![t] = NONE]
    /\ leaseExpires' = [leaseExpires EXCEPT ![t] = 0]
    /\ UNCHANGED <<now, taskSource, taskCred, attempts, notBefore,
                   catalogPersisted, workerOnline, credOwner, cooldownUntil,
                   consecutiveBlocks, sourceEscalated, cooldownFloor>>

\* CE-7: Stopping / offline worker releases its active leases immediately.
WorkerOffline(w) ==
    /\ workerOnline[w]
    /\ workerOnline' = [workerOnline EXCEPT ![w] = FALSE]
    /\ taskStatus' = [t \in Tasks |->
                        IF taskStatus[t] = "leased" /\ taskOwner[t] = w
                        THEN (IF attempts[t] < MaxAttempts THEN "pending" ELSE "failed")
                        ELSE taskStatus[t]]
    /\ taskOwner' = [t \in Tasks |->
                       IF taskStatus[t] = "leased" /\ taskOwner[t] = w
                       THEN NONE
                       ELSE taskOwner[t]]
    /\ leaseExpires' = [t \in Tasks |->
                          IF taskStatus[t] = "leased" /\ taskOwner[t] = w
                          THEN 0
                          ELSE leaseExpires[t]]
    /\ UNCHANGED <<now, taskSource, taskCred, attempts, notBefore,
                   catalogPersisted, credOwner, cooldownUntil,
                   consecutiveBlocks, sourceEscalated, cooldownFloor>>

\* CE-1: Cooldown update is atomic and monotonic (max with existing cooldownUntil).
BlockCooldown(s, hint) ==
    /\ s \in Sources \ PausedSources
    /\ consecutiveBlocks[s] < MaxBlocks
    /\ hint \in {1, 2, 3}
    /\ LET nextBlocks == consecutiveBlocks[s] + 1
           dur == Max(nextBlocks, hint)
           newUntil == Max(cooldownUntil[s], ClampTime(now + dur))
       IN
       /\ consecutiveBlocks' = [consecutiveBlocks EXCEPT ![s] = nextBlocks]
       /\ cooldownUntil' = [cooldownUntil EXCEPT ![s] = newUntil]
       /\ sourceEscalated' = [sourceEscalated EXCEPT ![s] = TRUE]
       /\ cooldownFloor' = [cooldownFloor EXCEPT ![s] = Max(cooldownFloor[s], newUntil)]
       /\ UNCHANGED <<now, taskStatus, taskSource, taskCred, taskOwner, attempts,
                      leaseExpires, notBefore, catalogPersisted, workerOnline, credOwner>>

\* CE-2: Egress block preserves consecutive_blocks while a source cooldown is active.
EgressBlock(s) ==
    /\ s \in Sources \ PausedSources
    /\ LET active == cooldownUntil[s] > now
           newUntil == Max(cooldownUntil[s], ClampTime(now + 1))
       IN
       /\ cooldownUntil' = [cooldownUntil EXCEPT ![s] = newUntil]
       /\ consecutiveBlocks' = [consecutiveBlocks EXCEPT ![s] =
                                  IF active THEN consecutiveBlocks[s] ELSE 0]
       /\ sourceEscalated' = [sourceEscalated EXCEPT ![s] =
                                IF active THEN sourceEscalated[s] ELSE FALSE]
       /\ cooldownFloor' = [cooldownFloor EXCEPT ![s] = Max(cooldownFloor[s], newUntil)]
       /\ UNCHANGED <<now, taskStatus, taskSource, taskCred, taskOwner, attempts,
                      leaseExpires, notBefore, catalogPersisted, workerOnline, credOwner>>

Tick ==
    /\ now < MaxTime
    /\ now' = now + 1
    /\ UNCHANGED <<taskStatus, taskSource, taskCred, taskOwner, attempts,
                   leaseExpires, notBefore, catalogPersisted, workerOnline,
                   credOwner, cooldownUntil, consecutiveBlocks,
                   sourceEscalated, cooldownFloor>>

Next ==
    \/ \E t \in Tasks, s \in Sources, c \in Credentials \cup {NONE} : Enqueue(t, s, c)
    \/ \E t \in Tasks, w \in Workers : Lease(t, w)
    \/ \E t \in Tasks, w \in Workers : PersistCatalog(t, w)
    \/ \E t \in Tasks, w \in Workers : Complete(t, w)
    \/ \E t \in Tasks, w \in Workers : Fail(t, w)
    \/ \E t \in Tasks, w \in Workers : RequeueBlocked(t, w)
    \/ \E t \in Tasks, w \in Workers : ReleaseLease(t, w)
    \/ \E t \in Tasks : ReclaimExpired(t)
    \/ \E w \in Workers : WorkerOffline(w)
    \/ \E s \in Sources, hint \in {1, 2, 3} : BlockCooldown(s, hint)
    \/ \E s \in Sources : EgressBlock(s)
    \/ Tick

Spec == Init /\ [][Next]_vars

Symmetry == Permutations(Tasks) \cup Permutations(Workers)

SingleLeaseOwner ==
    \A t \in Tasks :
        /\ (taskStatus[t] = "leased" => taskOwner[t] \in Workers /\ workerOnline[taskOwner[t]] /\ leaseExpires[t] > 0)
        /\ (taskStatus[t] # "leased" => taskOwner[t] = NONE)

AttemptConservation ==
    \A t \in Tasks :
        /\ attempts[t] \in 0..MaxAttempts
        /\ (taskStatus[t] = "unused" => attempts[t] = 0)
        /\ (taskStatus[t] = "pending" => attempts[t] < MaxAttempts)
        /\ (taskStatus[t] = "leased" => attempts[t] >= 1)
        /\ (taskStatus[t] = "completed" => attempts[t] >= 1)
        /\ (taskStatus[t] = "failed" => attempts[t] = MaxAttempts)

CooldownMonotonic ==
    \A s \in Sources : cooldownUntil[s] >= cooldownFloor[s]

EgressPreservesEscalation ==
    \A s \in Sources :
        (cooldownUntil[s] > now /\ sourceEscalated[s]) => consecutiveBlocks[s] > 0

StickyCredentialWhileOnline ==
    \A t \in Tasks :
        IF taskStatus[t] = "leased" /\ taskCred[t] # NONE
        THEN LET owner == credOwner[taskCred[t]] IN
             IF owner = NONE THEN TRUE
             ELSE workerOnline[owner] => taskOwner[t] = owner
        ELSE TRUE

NoPausedSourceLeased ==
    \A t \in Tasks :
        taskStatus[t] = "leased" => taskSource[t] \notin PausedSources

CompletedImpliesCatalogPersisted ==
    \A t \in Tasks :
        taskStatus[t] = "completed" => catalogPersisted[t]

=============================================================================
