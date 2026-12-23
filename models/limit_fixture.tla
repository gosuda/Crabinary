----------------------------- MODULE limit_fixture -----------------------------
(* Exactly Bound distinct states, for the state limit of row models. It has no
   configuration ID and is not in the schedule. *)
EXTENDS Naturals

CONSTANT Bound

VARIABLES a, b

Init ==
    /\ a \in 0..1000
    /\ b \in 0..999
    /\ a * 1000 + b < Bound

Next == UNCHANGED <<a, b>>

===============================================================================
