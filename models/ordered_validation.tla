---- MODULE ordered_validation ----
EXTENDS Naturals, Sequences

CONSTANTS MaxReads

VARIABLES
    state,
    reads,
    step_idx,
    candidate,
    publication,
    changed_at

vars == <<state, reads, step_idx, candidate, publication, changed_at>>

States == {"CandidateLookup", "ReadingDeps", "EarlyCutoffEqual", "Recomputing", "Failed", "DependentPublished"}
Outcomes == {"Match", "Changed", "Unverifiable"}
Admissible == {"Original", "Successor"}
candidate_found == candidate /= "None"

FirstChanged(seq) ==
    IF \E i \in 1..Len(seq) : seq[i] /= "Match"
    THEN CHOOSE i \in 1..Len(seq) :
            seq[i] /= "Match" /\ \A j \in 1..(i - 1) : seq[j] = "Match"
    ELSE 0

TypeInvariant ==
    /\ state \in States
    /\ Len(reads) \in 1..MaxReads
    /\ \A i \in 1..Len(reads) : reads[i] \in Outcomes
    /\ step_idx \in 0..Len(reads)
    /\ candidate \in Admissible \cup {"None"}
    /\ publication \in Admissible \cup {"Sealed", "Retired", "Damaged"}
    /\ changed_at = FirstChanged(reads)

OrderInvariant ==
    /\ \A i \in 1..Len(reads) : changed_at = i => step_idx <= i
    /\ (state \in {"EarlyCutoffEqual", "DependentPublished"} => (candidate_found /\ changed_at = 0 /\ step_idx = Len(reads)))
    /\ (state = "Recomputing" /\ candidate_found => (changed_at /= 0 /\ step_idx = changed_at))
    /\ (state = "ReadingDeps" => (candidate_found /\ step_idx < Len(reads) /\ \A i \in 1..step_idx : reads[i] = "Match"))
    /\ (~candidate_found => step_idx = 0)

Init ==
    /\ state = "CandidateLookup"
    /\ reads \in UNION {[1..n -> Outcomes] : n \in 1..MaxReads}
    /\ step_idx = 0
    /\ candidate = "None"
    /\ publication = "Original"
    /\ changed_at = FirstChanged(reads)

LookupMiss ==
    /\ state = "CandidateLookup"
    /\ state' = "Recomputing"
    /\ UNCHANGED <<reads, step_idx, candidate, publication, changed_at>>

LookupCorrupt ==
    /\ state = "CandidateLookup"
    /\ state' = "Failed"
    /\ UNCHANGED <<reads, step_idx, candidate, publication, changed_at>>

LookupHit ==
    /\ state = "CandidateLookup"
    /\ publication \in Admissible
    /\ state' = "ReadingDeps"
    /\ candidate' = publication
    /\ UNCHANGED <<reads, step_idx, publication, changed_at>>

ValidateNextStep ==
    /\ state = "ReadingDeps"
    /\ step_idx < Len(reads)
    /\ LET next_idx == step_idx + 1
       IN IF reads[next_idx] = "Match" THEN
              /\ step_idx' = next_idx
              /\ state' = CASE next_idx < Len(reads) -> "ReadingDeps"
                             [] next_idx = Len(reads) /\ candidate = publication -> "EarlyCutoffEqual"
                             [] OTHER -> "Failed"
          ELSE
              /\ step_idx' = next_idx
              /\ state' = "Recomputing"
    /\ UNCHANGED <<reads, candidate, publication, changed_at>>

ChangePublication ==
    /\ publication' \in CASE publication = "Original" -> {"Sealed", "Damaged"}
                          [] publication = "Sealed" -> {"Retired"}
                          [] publication \in {"Retired", "Damaged"} -> {"Successor"}
                          [] OTHER -> {}
    /\ UNCHANGED <<state, reads, step_idx, candidate, changed_at>>

CommitDependent ==
    /\ state = "EarlyCutoffEqual"
    /\ candidate = publication
    /\ state' = "DependentPublished"
    /\ UNCHANGED <<reads, step_idx, candidate, publication, changed_at>>

TerminalStutter ==
    /\ state \in {"EarlyCutoffEqual", "Recomputing", "Failed", "DependentPublished"}
    /\ UNCHANGED vars

Next ==
    \/ LookupMiss
    \/ LookupCorrupt
    \/ LookupHit
    \/ ValidateNextStep
    \/ ChangePublication
    \/ CommitDependent
    \/ TerminalStutter

OneReadAtATime == [][(step_idx' /= step_idx) => (state = "ReadingDeps" /\ step_idx' = step_idx + 1)]_vars
AdmissionRequiresLivePublication ==
    [][(~candidate_found /\ candidate_found') =>
        (publication \in {"Original", "Successor"} /\ candidate' = publication)]_vars
ValidationRequiresCurrentLease ==
    [][(state = "ReadingDeps" /\ state' = "EarlyCutoffEqual") =>
        (candidate = publication /\ publication \in {"Original", "Successor"})]_vars
NoRetiredParentCommit ==
    [][(state /= "DependentPublished" /\ state' = "DependentPublished") =>
        (candidate = publication /\ publication \in {"Original", "Successor"})]_vars
SuccessorAdmissible ==
    /\ (state = "CandidateLookup" /\ publication = "Successor" => ENABLED LookupHit)
    /\ (state = "EarlyCutoffEqual" /\ candidate = "Successor" => ENABLED CommitDependent)

Spec == Init /\ [][Next]_vars
====
