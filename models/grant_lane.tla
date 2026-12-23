------------------------------- MODULE grant_lane -------------------------------
(* Property 1 (D6, D20): [](deliver => used grants in view and live).
   A revocation after deliver does not falsify it.

   Composition: two Grant machines (one per capability) and one Lane.
   Grant: state 4 * pass 3 * binding 3 * remaining 2 = 72 per grant.
   Lane:  state 6 * front 2 * generation 2 * view 2 * restarts 2 = 96.
   Stated product: 72 * 72 * 96 = 497,664.

   Abstractions:
   - "own" stands for the grants of the five own stages, "generate" for one
     generate.* grant. An OwnFront lane uses both, a ReferenceFront
     ProductCode lane uses "generate", a ReferenceCode lane uses none.
   - The binding epoch equals the binding. pass is "none", "bound" (a row at
     the present binding) or "spent" (withdrawn: a regrant needs a rebind).
   - A guard that consults the grant view reads the view in that step (launch,
     process end, publication), so it reads the ledger. view records whether
     the latest read held every grant.
   - The shipped table is compiled into the executable: one request never sees
     a promotion or a rebind, only removals.

   Faults: "none", "deliver_skips_view". revoke.tla extends this module and
   adds "commit_ignores_ledger". *)
EXTENDS Naturals, TLC

CONSTANT Fault

Grants == {"own", "generate"}
Active == {"Assigned", "Running", "Committed"}

VARIABLES grant, lane

vars == <<grant, lane>>

TypeOK ==
    /\ grant \in [Grants -> [state : {"Ungranted", "Shadowed", "Granted", "Revoked"},
                             pass : {"none", "bound", "spent"},
                             binding : 0..2,
                             remaining : {"empty", "nonempty"}]]
    /\ lane \in [state : Active \cup {"Undecided", "Delivered", "Failed"},
                 front : {"ReferenceFront", "OwnFront"},
                 generation : {"ProductCode", "ReferenceCode"},
                 view : BOOLEAN,
                 restarts : 0..1]

Init ==
    /\ TLCSet(1, FALSE)
    /\ grant = [g \in Grants |-> [state |-> "Ungranted", pass |-> "none",
                                  binding |-> 0, remaining |-> "empty"]]
    /\ lane = [state |-> "Undecided", front |-> "ReferenceFront",
               generation |-> "ReferenceCode", view |-> TRUE, restarts |-> 0]

Live(g) == grant[g].state = "Granted"

AllLive == \A g \in Grants : Live(g)

\* Before start fixes the generation, an assigned OwnFront lane uses both.
Used(l) ==
    IF l.front = "OwnFront" THEN Grants
    ELSE IF l.state = "Assigned" \/ l.generation = "ReferenceCode" THEN {}
    ELSE {"generate"}

Held(l) == \A g \in Used(l) : Live(g)

RequestIdle == lane.state \notin Active

-------------------------------------------------------------------------------
\* Grant machine.

Shadow(g) ==
    /\ grant[g].state = "Ungranted"
    /\ grant[g].pass = "none"
    /\ grant' = [grant EXCEPT ![g].state = "Shadowed", ![g].remaining = "nonempty"]
    /\ UNCHANGED lane

Agree(g) ==
    /\ grant[g].state = "Shadowed"
    /\ grant[g].remaining = "nonempty"
    /\ \E r \in {"empty", "nonempty"} : grant' = [grant EXCEPT ![g].remaining = r]
    /\ UNCHANGED lane

Differ(g) ==
    /\ grant[g].state = "Shadowed"
    /\ grant' = [grant EXCEPT ![g].state = "Ungranted", ![g].remaining = "empty"]
    /\ UNCHANGED lane

Promote(g) ==
    /\ RequestIdle
    /\ grant[g].state = "Shadowed"
    /\ grant[g].remaining = "empty"
    /\ grant' = [grant EXCEPT ![g].state = "Granted", ![g].pass = "bound"]
    /\ UNCHANGED lane

Revoke(g) ==
    /\ grant[g].state = "Granted"
    /\ grant' = [grant EXCEPT ![g].state = "Revoked"]
    /\ UNCHANGED lane

Rebind(g) ==
    /\ RequestIdle
    /\ grant[g].state \in {"Granted", "Revoked", "Ungranted"}
    /\ grant[g].binding < 2
    /\ grant' = [grant EXCEPT ![g] = [state |-> "Ungranted", pass |-> "none",
                                      binding |-> @.binding + 1, remaining |-> "empty"]]
    /\ UNCHANGED lane

Withdraw(g) ==
    /\ grant[g].state \in {"Granted", "Revoked"}
    /\ grant' = [grant EXCEPT ![g].state = "Ungranted", ![g].pass = "spent"]
    /\ UNCHANGED lane

Revalidate(g) ==
    /\ grant[g].state = "Granted"
    /\ UNCHANGED vars

-------------------------------------------------------------------------------
\* Lane machine.

Assign ==
    /\ lane.state = "Undecided"
    /\ \E f \in {"ReferenceFront", "OwnFront"} :
        /\ f = "OwnFront" => AllLive
        /\ lane' = [lane EXCEPT !.state = "Assigned", !.front = f, !.view = AllLive]
    /\ UNCHANGED grant

\* launch: ReferenceCode sets ReferenceFront. After a restart, ReferenceCode.
Start ==
    /\ lane.state = "Assigned"
    /\ Held(lane)
    /\ \E gen \in {"ProductCode", "ReferenceCode"} :
        /\ gen = "ProductCode" => lane.restarts = 0 /\ Live("generate")
        /\ lane' = [lane EXCEPT
               !.state = "Running",
               !.generation = gen,
               !.front = IF gen = "ReferenceCode" THEN "ReferenceFront" ELSE @,
               !.view = AllLive]
    /\ UNCHANGED grant

FallBack ==
    /\ lane.state \in Active
    /\ ~Held(lane)
    /\ lane' = [lane EXCEPT !.state = "Assigned", !.front = "ReferenceFront",
                            !.view = AllLive]
    /\ UNCHANGED grant

\* A capability miss: only an attempt that uses a grant can miss.
Restart ==
    /\ lane.state = "Running"
    /\ lane.restarts = 0
    /\ Used(lane) # {}
    /\ lane' = [lane EXCEPT !.state = "Assigned", !.front = "ReferenceFront",
                            !.generation = "ReferenceCode", !.restarts = 1]
    /\ UNCHANGED grant

Commit ==
    /\ lane.state = "Running"
    /\ Held(lane)
    /\ lane' = [lane EXCEPT !.state = "Committed", !.view = AllLive]
    /\ UNCHANGED grant

Deliver ==
    /\ lane.state = "Committed"
    /\ IF Fault = "deliver_skips_view"
         THEN lane' = [lane EXCEPT !.state = "Delivered"]
         ELSE /\ Held(lane)
              /\ lane' = [lane EXCEPT !.state = "Delivered", !.view = AllLive]
    /\ UNCHANGED grant

\* D5 excludes the unit: some dependent is not OwnFront.
Reclose ==
    /\ lane.state = "Committed"
    /\ lane.front = "OwnFront"
    /\ lane' = [lane EXCEPT !.state = "Assigned", !.front = "ReferenceFront"]
    /\ UNCHANGED grant

Fail ==
    /\ lane.state \in Active
    /\ lane' = [lane EXCEPT !.state = "Failed"]
    /\ UNCHANGED grant

\* Coordinator death: no delivery; grants and the ledger persist.
Crash == Fail

Done ==
    /\ lane.state \in {"Delivered", "Failed"}
    /\ UNCHANGED vars

-------------------------------------------------------------------------------

GrantStep(g) ==
    \/ Shadow(g) \/ Agree(g) \/ Differ(g) \/ Promote(g)
    \/ Revoke(g) \/ Rebind(g) \/ Withdraw(g) \/ Revalidate(g)

LaneStep ==
    \/ Assign \/ Start \/ FallBack \/ Restart
    \/ Commit \/ Deliver \/ Reclose \/ Fail

Next ==
    \/ LaneStep
    \/ Crash
    \/ \E g \in Grants : GrantStep(g)
    \/ Done

Spec == Init /\ [][Next]_vars

-------------------------------------------------------------------------------

DeliverUsesLiveGrants ==
    [][lane.state = "Committed" /\ lane'.state = "Delivered"
           => \A g \in Used(lane) : Live(g)]_vars

\* "Delivered is reachable" with a used grant: recorded here, checked by
\* POSTCONDITION. Register 1 is per worker: run TLC with -workers 1.
RecordDelivered ==
    (lane.state = "Delivered" /\ Used(lane) # {}) => TLCSet(1, TRUE)

DeliveredReached == TLCGet(1)

===============================================================================
