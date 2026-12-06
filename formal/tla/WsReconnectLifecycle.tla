---------------- MODULE WsReconnectLifecycle ----------------
\* Abstract protocol model for glass-master WebSocket host/worker reconnect
\* lifecycle interleaved with asynchronous spawn_blocking DB offline writes
\* and sticky credential affinity.
\*
\* Mirrors:
\*   crates/glass-master/src/ws.rs (handle_host_socket, RegisterHost,
\*     RegisterWorker, WorkerStopped, disconnect cleanup)
\*   crates/glass-core/src/db/runtime/cluster.rs (upsert_host, upsert_worker,
\*     set_host_status, set_worker_status)
\*   crates/glass-core/src/db/runtime/tasks.rs (lease_next_task credential
\*     affinity check against workers.status)
\*
\* Reproducing CE-5 (stale disconnect DB clobbering):
\*   Override `GuardEpoch = FALSE` in a scratch .cfg and run TLC.
\*   Observed shortest TLC counterexample trace (depth 7, 423 states generated,
\*   230 distinct states):
\*     1. Init (dbHostStatus[h1]="offline", memHostConn[h1]=none)
\*     2. OpenConn -> conn 1 "open"
\*     3. OpenConn -> conn 2 "open"
\*     4. RegisterHost(1, h1) -> memHostConn[h1]=1, dbHostStatus[h1]="online"
\*     5. DisconnectCleanupMem(1) -> memHostConn[h1]=none,
\*        pendingHostOffline={[host |-> h1, epoch |-> 1]}
\*     6. RegisterHost(2, h1) -> memHostConn[h1]=2, dbHostStatus[h1]="online"
\*     7. FlushHostOfflineDb([host |-> h1, epoch |-> 1]) -> dbHostStatus[h1]="offline"
\*        while memHostConn[h1]=2 (violates `OnlineConnNeverMarkedOffline`).
\*   The worker path likewise violates `OnlineConnNeverMarkedOffline` and enables
\*   `ClaimCredential(w2, c1)` to violate `NoCredentialTheftWhileOnline`.
\*   With `GuardEpoch = TRUE` (the default .cfg), TLC proves both invariants hold.

EXTENDS Naturals, FiniteSets

CONSTANTS
    Hosts,
    ReconnWorkers,
    PeerWorkers,
    Creds,
    MaxConn,
    NONE,
    GuardEpoch

ASSUME GuardEpoch \in BOOLEAN

Workers == ReconnWorkers \cup PeerWorkers
ConnIds == 1..MaxConn

VARIABLES
    nextConn,
    connState,
    connHost,
    connWorkers,
    memHostConn,
    memWorkerConn,
    dbHostStatus,
    dbHostEpoch,
    dbWorkerStatus,
    dbWorkerEpoch,
    pendingHostOffline,
    pendingWorkerOffline,
    credOwner,
    stolenWhileOnline

vars == <<
    nextConn,
    connState,
    connHost,
    connWorkers,
    memHostConn,
    memWorkerConn,
    dbHostStatus,
    dbHostEpoch,
    dbWorkerStatus,
    dbWorkerEpoch,
    pendingHostOffline,
    pendingWorkerOffline,
    credOwner,
    stolenWhileOnline
>>

IsWorkerMemOnline(w) ==
    IF w \in ReconnWorkers THEN memWorkerConn[w] # NONE ELSE TRUE

TypeOK ==
    /\ nextConn \in 1..(MaxConn + 1)
    /\ connState \in [ConnIds -> {"idle", "open", "closed"}]
    /\ connHost \in [ConnIds -> Hosts \cup {NONE}]
    /\ connWorkers \in [ConnIds -> SUBSET ReconnWorkers]
    /\ memHostConn \in [Hosts -> ConnIds \cup {NONE}]
    /\ memWorkerConn \in [ReconnWorkers -> ConnIds \cup {NONE}]
    /\ dbHostStatus \in [Hosts -> {"offline", "online"}]
    /\ dbHostEpoch \in [Hosts -> 0..MaxConn]
    /\ dbWorkerStatus \in [Workers -> {"offline", "online"}]
    /\ dbWorkerEpoch \in [Workers -> 0..MaxConn]
    /\ pendingHostOffline \subseteq [host : Hosts, epoch : ConnIds]
    /\ pendingWorkerOffline \subseteq [worker : ReconnWorkers, epoch : ConnIds]
    /\ credOwner \in [Creds -> Workers \cup {NONE}]
    /\ stolenWhileOnline \in BOOLEAN

Init ==
    /\ nextConn = 1
    /\ connState = [c \in ConnIds |-> "idle"]
    /\ connHost = [c \in ConnIds |-> NONE]
    /\ connWorkers = [c \in ConnIds |-> {}]
    /\ memHostConn = [h \in Hosts |-> NONE]
    /\ memWorkerConn = [w \in ReconnWorkers |-> NONE]
    /\ dbHostStatus = [h \in Hosts |-> "offline"]
    /\ dbHostEpoch = [h \in Hosts |-> 0]
    /\ dbWorkerStatus = [w \in Workers |-> IF w \in PeerWorkers THEN "online" ELSE "offline"]
    /\ dbWorkerEpoch = [w \in Workers |-> 0]
    /\ pendingHostOffline = {}
    /\ pendingWorkerOffline = {}
    /\ credOwner = [cr \in Creds |-> NONE]
    /\ stolenWhileOnline = FALSE

OpenConn ==
    /\ nextConn <= MaxConn
    /\ LET c == nextConn IN
       /\ connState' = [connState EXCEPT ![c] = "open"]
       /\ nextConn' = nextConn + 1
       /\ UNCHANGED <<connHost, connWorkers, memHostConn, memWorkerConn,
                      dbHostStatus, dbHostEpoch, dbWorkerStatus, dbWorkerEpoch,
                      pendingHostOffline, pendingWorkerOffline, credOwner,
                      stolenWhileOnline>>

RegisterHost(c, h) ==
    /\ connState[c] = "open"
    /\ connHost[c] = NONE
    /\ connHost' = [connHost EXCEPT ![c] = h]
    /\ memHostConn' = [memHostConn EXCEPT ![h] = c]
    /\ dbHostStatus' = [dbHostStatus EXCEPT ![h] = "online"]
    /\ dbHostEpoch' = [dbHostEpoch EXCEPT ![h] = c]
    /\ UNCHANGED <<nextConn, connState, connWorkers, memWorkerConn,
                   dbWorkerStatus, dbWorkerEpoch, pendingHostOffline,
                   pendingWorkerOffline, credOwner, stolenWhileOnline>>

RegisterWorker(c, w) ==
    /\ connState[c] = "open"
    /\ connHost[c] # NONE
    /\ w \notin connWorkers[c]
    /\ [worker |-> w, epoch |-> c] \notin pendingWorkerOffline
    /\ connWorkers' = [connWorkers EXCEPT ![c] = @ \cup {w}]
    /\ memWorkerConn' = [memWorkerConn EXCEPT ![w] = c]
    /\ dbWorkerStatus' = [dbWorkerStatus EXCEPT ![w] = "online"]
    /\ dbWorkerEpoch' = [dbWorkerEpoch EXCEPT ![w] = c]
    /\ UNCHANGED <<nextConn, connState, connHost, memHostConn,
                   dbHostStatus, dbHostEpoch, pendingHostOffline,
                   pendingWorkerOffline, credOwner, stolenWhileOnline>>

WorkerStoppedMem(c, w) ==
    /\ connState[c] = "open"
    /\ w \in connWorkers[c]
    /\ connWorkers' = [connWorkers EXCEPT ![c] = @ \ {w}]
    /\ memWorkerConn' = IF memWorkerConn[w] = c
                        THEN [memWorkerConn EXCEPT ![w] = NONE]
                        ELSE memWorkerConn
    /\ pendingWorkerOffline' = pendingWorkerOffline \cup {[worker |-> w, epoch |-> c]}
    /\ UNCHANGED <<nextConn, connState, connHost, memHostConn,
                   dbHostStatus, dbHostEpoch, dbWorkerStatus, dbWorkerEpoch,
                   pendingHostOffline, credOwner, stolenWhileOnline>>

DisconnectCleanupMem(c) ==
    /\ connState[c] = "open"
    /\ connState' = [connState EXCEPT ![c] = "closed"]
    /\ LET h == connHost[c]
           hostMatches == IF h = NONE THEN FALSE ELSE memHostConn[h] = c
           workersToDrop == {w \in connWorkers[c] : memWorkerConn[w] = c}
       IN
       /\ memHostConn' = IF hostMatches
                         THEN [memHostConn EXCEPT ![h] = NONE]
                         ELSE memHostConn
       /\ memWorkerConn' = [w \in ReconnWorkers |->
                              IF w \in workersToDrop THEN NONE ELSE memWorkerConn[w]]
       /\ pendingHostOffline' = IF hostMatches
                                THEN pendingHostOffline \cup {[host |-> h, epoch |-> c]}
                                ELSE pendingHostOffline
       /\ pendingWorkerOffline' = pendingWorkerOffline \cup
                                  {[worker |-> w, epoch |-> c] : w \in workersToDrop}
       /\ UNCHANGED <<nextConn, connHost, connWorkers, dbHostStatus, dbHostEpoch,
                      dbWorkerStatus, dbWorkerEpoch, credOwner, stolenWhileOnline>>

FlushHostOfflineDb(req) ==
    /\ req \in pendingHostOffline
    /\ pendingHostOffline' = pendingHostOffline \ {req}
    /\ IF ~GuardEpoch \/ dbHostEpoch[req.host] = req.epoch
       THEN dbHostStatus' = [dbHostStatus EXCEPT ![req.host] = "offline"]
       ELSE UNCHANGED dbHostStatus
    /\ UNCHANGED <<nextConn, connState, connHost, connWorkers, memHostConn,
                   memWorkerConn, dbHostEpoch, dbWorkerStatus, dbWorkerEpoch,
                   pendingWorkerOffline, credOwner, stolenWhileOnline>>

FlushWorkerOfflineDb(req) ==
    /\ req \in pendingWorkerOffline
    /\ pendingWorkerOffline' = pendingWorkerOffline \ {req}
    /\ IF ~GuardEpoch \/ dbWorkerEpoch[req.worker] = req.epoch
       THEN dbWorkerStatus' = [dbWorkerStatus EXCEPT ![req.worker] = "offline"]
       ELSE UNCHANGED dbWorkerStatus
    /\ UNCHANGED <<nextConn, connState, connHost, connWorkers, memHostConn,
                   memWorkerConn, dbHostStatus, dbHostEpoch, dbWorkerEpoch,
                   pendingHostOffline, credOwner, stolenWhileOnline>>

ClaimCredential(w, cr) ==
    /\ IsWorkerMemOnline(w)
    /\ dbWorkerStatus[w] = "online"
    /\ LET prev == credOwner[cr] IN
       /\ (IF prev = NONE \/ prev = w THEN TRUE ELSE dbWorkerStatus[prev] = "offline")
       /\ stolenWhileOnline' =
            IF prev = NONE \/ prev = w THEN stolenWhileOnline
            ELSE IF IsWorkerMemOnline(prev) THEN TRUE ELSE stolenWhileOnline
    /\ credOwner' = [credOwner EXCEPT ![cr] = w]
    /\ UNCHANGED <<nextConn, connState, connHost, connWorkers, memHostConn,
                   memWorkerConn, dbHostStatus, dbHostEpoch, dbWorkerStatus,
                   dbWorkerEpoch, pendingHostOffline, pendingWorkerOffline>>

Next ==
    \/ OpenConn
    \/ \E c \in ConnIds, h \in Hosts : RegisterHost(c, h)
    \/ \E c \in ConnIds, w \in ReconnWorkers : RegisterWorker(c, w)
    \/ \E c \in ConnIds, w \in ReconnWorkers : WorkerStoppedMem(c, w)
    \/ \E c \in ConnIds : DisconnectCleanupMem(c)
    \/ \E req \in pendingHostOffline : FlushHostOfflineDb(req)
    \/ \E req \in pendingWorkerOffline : FlushWorkerOfflineDb(req)
    \/ \E w \in Workers, cr \in Creds : ClaimCredential(w, cr)

Spec == Init /\ [][Next]_vars

OnlineConnNeverMarkedOffline ==
    /\ \A h \in Hosts : memHostConn[h] # NONE => dbHostStatus[h] = "online"
    /\ \A w \in ReconnWorkers : memWorkerConn[w] # NONE => dbWorkerStatus[w] = "online"

NoCredentialTheftWhileOnline ==
    ~stolenWhileOnline

=============================================================================
