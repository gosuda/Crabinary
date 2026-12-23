------------------------------- MODULE lane_units -------------------------------
(* Property 4 (D5, D8, D21): generation changes only in a restart or fall_back
   step that leaves Running; delivered OwnFront units are closed under
   dependents; each delivered attempt releases exactly one diagnostic stream
   and a discarded attempt releases none.

   Composition: two Lanes (a dependency and its dependent) without view, each
   with a diagnostic flag, plus the grant flag and the miss record.
   Lane: state 6 * front 2 * generation 2 * restarts 2 = 48, times 2 for the
   flag. Stated product: 96^2 * 2 * 2 = 36,864.

   - grantLive is the live view after the ledger and the queue checks. It only
     clears. Without view, the guards of start and fall_back are free choices.
   - dirty[l]: a diagnostic of a discarded attempt of l is still releasable.
     It is an observation of this model, not a Lane variable.
   - MetadataOnly units run no generation: only an OwnFront one uses a grant,
     so it restarts only for an own front capability (D22).
   - The D5 reclose is here. The S9 invalidated-read reclose is not.

   Faults: "none", "restart_keeps_diagnostic", "revoke_between_deliveries". *)
EXTENDS Naturals, TLC

CONSTANTS MetadataOnly, Fault

Lanes == {"dependency", "dependent"}
Active == {"Assigned", "Running", "Committed"}
Terminal == {"Delivered", "Failed"}

\* Diagnostic streams that each ending step releases.
DeliverReleases == 1
CompileFailReleases == 1
FailReleases == 0

VARIABLES state, front, generation, restarts, dirty, grantLive, miss

vars == <<state, front, generation, restarts, dirty, grantLive, miss>>

TypeOK ==
    /\ state \in [Lanes -> Active \cup Terminal \cup {"Undecided"}]
    /\ front \in [Lanes -> {"ReferenceFront", "OwnFront"}]
    /\ generation \in [Lanes -> {"ProductCode", "ReferenceCode"}]
    /\ restarts \in [Lanes -> 0..1]
    /\ dirty \in [Lanes -> BOOLEAN]
    /\ grantLive \in BOOLEAN
    /\ miss \in BOOLEAN

Init ==
    /\ TLCSet(1, FALSE)
    /\ state = [l \in Lanes |-> "Undecided"]
    /\ front = [l \in Lanes |-> "ReferenceFront"]
    /\ generation = [l \in Lanes |-> "ReferenceCode"]
    /\ restarts = [l \in Lanes |-> 0]
    /\ dirty = [l \in Lanes |-> FALSE]
    /\ grantLive = TRUE
    /\ miss = FALSE

Uses(l) ==
    \/ front[l] = "OwnFront"
    \/ ~MetadataOnly /\ state[l] # "Assigned" /\ generation[l] = "ProductCode"

UsesLive(l) == Uses(l) => grantLive

\* The D20 serialized delivery sequence of connected OwnFront units.
Serialized ==
    /\ front["dependency"] = "OwnFront"
    /\ front["dependent"] = "OwnFront"
    /\ state["dependency"] = "Delivered"
    /\ state["dependent"] = "Committed"

\* assign: one D5 closure over both units, on the view.
Assign ==
    /\ \A l \in Lanes : state[l] = "Undecided"
    /\ \E f \in [Lanes -> {"ReferenceFront", "OwnFront"}] :
        /\ f["dependency"] = "OwnFront" => f["dependent"] = "OwnFront"
        /\ (\E l \in Lanes : f[l] = "OwnFront") => grantLive
        /\ front' = f
    /\ state' = [l \in Lanes |-> "Assigned"]
    /\ UNCHANGED <<generation, restarts, dirty, grantLive, miss>>

Start(l) ==
    /\ state[l] = "Assigned"
    /\ \E gen \in IF restarts[l] = 1 THEN {"ReferenceCode"}
                  ELSE {"ProductCode", "ReferenceCode"} :
        /\ generation' = [generation EXCEPT ![l] = gen]
        /\ front' = [front EXCEPT ![l] = IF gen = "ReferenceCode"
                                           THEN "ReferenceFront" ELSE @]
    /\ state' = [state EXCEPT ![l] = "Running"]
    /\ UNCHANGED <<restarts, dirty, grantLive, miss>>

\* Discards outputs and held diagnostics of the attempt.
BackToAssigned(l) ==
    /\ state' = [state EXCEPT ![l] = "Assigned"]
    /\ front' = [front EXCEPT ![l] = "ReferenceFront"]

Restart(l) ==
    /\ state[l] = "Running"
    /\ restarts[l] = 0
    /\ Uses(l)
    /\ BackToAssigned(l)
    /\ generation' = [generation EXCEPT ![l] = "ReferenceCode"]
    /\ restarts' = [restarts EXCEPT ![l] = 1]
    /\ dirty' = [dirty EXCEPT ![l] = (Fault = "restart_keeps_diagnostic")]
    \* A failed update of the restart record does not stop the restart.
    /\ miss' \in {miss, TRUE}
    /\ UNCHANGED grantLive

\* Before delivery the free choice covers D47; during a committed batch a
\* cleared grant flag is the only cause.
FallBack(l) ==
    /\ \/ state[l] \in {"Assigned", "Running"}
       \/ state[l] = "Committed" /\ (~Serialized \/ (~grantLive /\ Uses(l)))
    /\ BackToAssigned(l)
    /\ dirty' = [dirty EXCEPT ![l] = FALSE]
    /\ UNCHANGED <<generation, restarts, grantLive, miss>>

Commit(l) ==
    /\ state[l] = "Running"
    /\ UsesLive(l)
    /\ state' = [state EXCEPT ![l] = "Committed"]
    /\ UNCHANGED <<front, generation, restarts, dirty, grantLive, miss>>

\* Connected lanes form one batch: predecessor order, after both attempts end.
Deliver(l) ==
    /\ state[l] = "Committed"
    /\ UsesLive(l)
    /\ l = "dependency" =>
           /\ state["dependent"] \in {"Committed", "Failed"}
           /\ front[l] = "OwnFront" => front["dependent"] = "OwnFront"
    /\ l = "dependent" => state["dependency"] = "Delivered"
    /\ state' = [state EXCEPT ![l] = "Delivered"]
    /\ UNCHANGED <<front, generation, restarts, dirty, grantLive, miss>>

\* D5 excludes the unit after its dependent left OwnFront.
Reclose(l) ==
    /\ l = "dependency"
    /\ state[l] = "Committed"
    /\ front[l] = "OwnFront"
    /\ front["dependent"] # "OwnFront"
    /\ BackToAssigned(l)
    /\ dirty' = [dirty EXCEPT ![l] = FALSE]
    /\ UNCHANGED <<generation, restarts, grantLive, miss>>

\* The final compile failure releases its diagnostics after the checks.
CompileFail(l) ==
    /\ state[l] = "Running"
    /\ UsesLive(l)
    /\ l = "dependent" => state["dependency"] \in {"Committed", "Delivered"}
    /\ state' = [state EXCEPT ![l] = "Failed"]
    /\ UNCHANGED <<front, generation, restarts, dirty, grantLive, miss>>

Fail(l) ==
    /\ state[l] \in Active
    /\ state' = [state EXCEPT ![l] = "Failed"]
    /\ dirty' = [dirty EXCEPT ![l] = FALSE]
    /\ UNCHANGED <<front, generation, restarts, grantLive, miss>>

\* Coordinator death: every active lane fails, nothing is released.
Crash ==
    /\ \E l \in Lanes : state[l] \in Active
    /\ state' = [l \in Lanes |-> IF state[l] \in Active THEN "Failed" ELSE state[l]]
    /\ dirty' = [l \in Lanes |-> IF state[l] \in Active THEN FALSE ELSE dirty[l]]
    /\ UNCHANGED <<front, generation, restarts, grantLive, miss>>

\* A local counterexample or an external revoke after the batch lock.
Revoke ==
    /\ grantLive
    /\ Fault = "revoke_between_deliveries" \/ ~Serialized
    /\ grantLive' = FALSE
    /\ UNCHANGED <<state, front, generation, restarts, dirty, miss>>

Done ==
    /\ \A l \in Lanes : state[l] \in Terminal
    /\ UNCHANGED vars

Next ==
    \/ Assign
    \/ \E l \in Lanes :
        \/ Start(l) \/ Restart(l) \/ FallBack(l) \/ Commit(l)
        \/ Deliver(l) \/ Reclose(l) \/ CompileFail(l) \/ Fail(l)
    \/ Crash
    \/ Revoke
    \/ Done

Spec == Init /\ [][Next]_vars

-------------------------------------------------------------------------------

Clean == \A l \in Lanes : ~dirty[l]

GenerationStable ==
    [][\A l \in Lanes :
           state[l] = "Running" /\ generation'[l] # generation[l]
               => (Restart(l) \/ FallBack(l)) /\ state'[l] # "Running"]_vars

RestartedOnReference ==
    \A l \in Lanes :
        restarts[l] = 1
            => front[l] = "ReferenceFront" /\ generation[l] = "ReferenceCode"

MetadataRestartFromOwnFront ==
    [][\A l \in Lanes :
           MetadataOnly /\ restarts'[l] # restarts[l] => front[l] = "OwnFront"]_vars

\* Only a restart writes the miss record: reclose and fall_back add none.
MissOnlyOnRestart == [][miss' # miss => restarts' # restarts]_vars

ClosedUnderDependents ==
    state["dependency"] = "Delivered" /\ front["dependency"] = "OwnFront"
        => front["dependent"] = "OwnFront"

\* Delivered and Failed absorb, so each lane ends once; the ending step
\* releases its constant count.
EndingReleases ==
    [][\A l \in Lanes :
           /\ state[l] \in Terminal => state'[l] = state[l]
           /\ state[l] \notin Terminal /\ state'[l] = "Delivered"
                  => Deliver(l) /\ DeliverReleases = 1
           /\ state[l] \notin Terminal /\ state'[l] = "Failed"
                  => \/ CompileFail(l) /\ CompileFailReleases = 1
                     \/ (Fail(l) \/ Crash) /\ FailReleases = 0]_vars

\* Both OwnFront units can be delivered: the closure checks are not vacuous.
RecordOwnDelivered ==
    (\A l \in Lanes : state[l] = "Delivered" /\ front[l] = "OwnFront")
        => TLCSet(1, TRUE)

OwnDeliveredReached == TLCGet(1)

===============================================================================
