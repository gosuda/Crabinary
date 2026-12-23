--------------------------------- MODULE revoke ---------------------------------
(* Property 2 (D6, D20): counterexample ~> revoke, then no commit or deliver
   uses that grant.

   Composition: grant_lane (two Grant machines, one Lane) plus the flag
   counterexample: the present identity of grant Target has a counterexample.
   Stated product: 72 * 72 * 96 * 2 = 995,328.

   The append of a counterexample revocation is fair. A queued revocation takes
   effect at once in this coordinator. No coordinator crash between the
   counterexample and the append. A rebind or a withdrawal retires the
   identity, so the next identity has no counterexample; neither happens while
   the append is pending.

   Faults: "none", "commit_ignores_ledger". *)
EXTENDS grant_lane

CONSTANT Target

VARIABLE counterexample

rvars == <<grant, lane, counterexample>>

Pending == counterexample /\ grant[Target].state = "Granted"

RInit == Init /\ counterexample = FALSE

\* A product run or a later gate run finds a difference.
Found ==
    /\ ~counterexample
    /\ grant[Target].state = "Granted"
    /\ counterexample' = TRUE
    /\ UNCHANGED vars

Append ==
    /\ Pending
    /\ Revoke(Target)
    /\ UNCHANGED counterexample

Retire(g) ==
    /\ ~(g = Target /\ Pending)
    /\ Rebind(g) \/ Withdraw(g)
    /\ counterexample' = IF g = Target THEN FALSE ELSE counterexample

\* The queued identity is in no new launch, commit or delivery.
UsesQueued ==
    /\ Pending
    /\ lane'.state \in {"Running", "Committed", "Delivered"}
    /\ lane'.state # lane.state
    /\ Target \in Used(lane')

\* The fault reads the table row and not the ledger.
FaultyCommit ==
    /\ Fault = "commit_ignores_ledger"
    /\ lane.state = "Running"
    /\ \A g \in Used(lane) : grant[g].state \in {"Granted", "Revoked"}
    /\ lane' = [lane EXCEPT !.state = "Committed"]
    /\ UNCHANGED grant

RNext ==
    \/ (LaneStep \/ FaultyCommit) /\ ~UsesQueued /\ UNCHANGED counterexample
    \/ ~Pending /\ Crash /\ UNCHANGED counterexample
    \/ Found
    \/ Append
    \/ \E g \in Grants :
        \/ (Shadow(g) \/ Agree(g) \/ Differ(g) \/ Promote(g) \/ Revalidate(g))
               /\ UNCHANGED counterexample
        \/ Retire(g)
    \/ Done /\ UNCHANGED counterexample

RSpec == RInit /\ [][RNext]_rvars /\ WF_rvars(Append)

-------------------------------------------------------------------------------

\* A running or committed lane with a revoked used grant can fall back.
RevokedLaneFallsBack ==
    (lane.state \in {"Running", "Committed"} /\ ~Held(lane)) => ENABLED FallBack

CounterexampleRevoked == Pending ~> grant[Target].state = "Revoked"

NoUseAfterCounterexample ==
    [][(counterexample' /\ lane'.state # lane.state
            /\ lane'.state \in {"Committed", "Delivered"})
           => Target \notin Used(lane')]_rvars

===============================================================================
