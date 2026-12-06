---------------- MODULE TenantBudget ----------------
\* Concurrent tenant list requests against a daily row budget plus the
\* sequential-page detector. Mirrors:
\*   RuntimeDb::add_tenant_rows  (guarded atomic upsert)
\*   RuntimeDb::record_tenant_scan (windowed sequential counter + cooldown)
\*   list_accounts_handler's tenant branch.
\*
\* Pages are modelled as (offset, size, rows) triples; rows is the number of
\* listings the handler would return and charge to the budget.

EXTENDS Naturals, FiniteSets

CONSTANTS
    Tenants,
    MaxRows,
    MaxOffset,
    MaxPageSize,
    SequentialLimit,
    MaxTime

VARIABLES
    now,
    usage,
    lastEnd,
    sequential,
    cooldown,
    flagged

vars == <<now, usage, lastEnd, sequential, cooldown, flagged>>

TypeOK ==
    /\ now \in 0..MaxTime
    /\ usage \in [Tenants -> 0..MaxRows]
    /\ lastEnd \in [Tenants -> 0..MaxOffset + MaxPageSize]
    /\ sequential \in [Tenants -> 0..SequentialLimit]
    /\ cooldown \in [Tenants -> BOOLEAN]
    /\ flagged \in [Tenants -> BOOLEAN]

Init ==
    /\ now = 0
    /\ usage = [t \in Tenants |-> 0]
    /\ lastEnd = [t \in Tenants |-> 0]
    /\ sequential = [t \in Tenants |-> 0]
    /\ cooldown = [t \in Tenants |-> FALSE]
    /\ flagged = [t \in Tenants |-> FALSE]

\* First request of a window starts at 1; a page starting exactly where the
\* previous one ended extends the run; anything else resets it.
NextSequential(t, offset) ==
    IF lastEnd[t] = 0 THEN 1
    ELSE IF offset = lastEnd[t] THEN
        IF sequential[t] < SequentialLimit THEN sequential[t] + 1 ELSE SequentialLimit
    ELSE 1

Page(t, offset, size, rows) ==
    /\ t \in Tenants
    /\ ~cooldown[t]
    /\ offset \in 0..MaxOffset
    /\ size \in 1..MaxPageSize
    /\ offset + size <= MaxOffset + MaxPageSize
    /\ rows \in 0..MaxRows
    /\ usage[t] + rows <= MaxRows
    /\ usage' = [usage EXCEPT ![t] = @ + rows]
    /\ lastEnd' = [lastEnd EXCEPT ![t] = offset + size]
    /\ sequential' = [sequential EXCEPT ![t] = NextSequential(t, offset)]
    /\ flagged' = [flagged EXCEPT ![t] = flagged[t] \/ NextSequential(t, offset) >= SequentialLimit]
    /\ cooldown' = [cooldown EXCEPT ![t] = cooldown[t] \/ NextSequential(t, offset) >= SequentialLimit]
    /\ UNCHANGED <<now>>

ExpireCooldown(t) ==
    /\ t \in Tenants
    /\ cooldown[t]
    /\ cooldown' = [cooldown EXCEPT ![t] = FALSE]
    /\ UNCHANGED <<now, usage, lastEnd, sequential, flagged>>

Tick ==
    /\ now < MaxTime
    /\ now' = now + 1
    /\ UNCHANGED <<usage, lastEnd, sequential, cooldown, flagged>>

Next ==
    \/ \E t \in Tenants, offset \in 0..MaxOffset, size \in 1..MaxPageSize,
             rows \in 0..MaxRows : Page(t, offset, size, rows)
    \/ \E t \in Tenants : ExpireCooldown(t)
    \/ Tick

Spec == Init /\ [][Next]_vars

\* The guarded upsert must never let a tenant exceed the daily row budget.
UsageWithinBudget ==
    \A t \in Tenants : usage[t] <= MaxRows

\* A cooldown can only start after the sequential-page detector fired.
CooldownImpliesFlagged ==
    \A t \in Tenants : cooldown[t] => flagged[t]

CooldownImpliesSequentialLimit ==
    \A t \in Tenants : cooldown[t] => sequential[t] >= SequentialLimit

=============================================================================
