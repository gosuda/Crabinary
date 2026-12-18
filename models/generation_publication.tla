---- MODULE generation_publication ----
EXTENDS Naturals, FiniteSets

CONSTANT MaxReaders
VARIABLES bundle, writers, readers, blobs, input_mutated, conflict_detected
vars == <<bundle, writers, readers, blobs, input_mutated, conflict_detected>>

Ids == 1..2
Hashes == {1, 2}
WriterStates == [phase : {"Idle", "Staging", "Incomplete", "Aborted"}, hash : {0}]
                \cup [phase : {"Verified", "Promoted", "Committed", "Conflicted"}, hash : Hashes]
BundleStates == [phase : {"Empty", "Published", "Damaged", "Sealed", "Retired", "Isolated", "Deleted"},
                 hash : 0..2, mandatory_ok : BOOLEAN, current : BOOLEAN]
Writer(phase, h) == [phase |-> phase, hash |-> h]
Bundle(phase, h, verified, current) ==
    [phase |-> phase, hash |-> h, mandatory_ok |-> verified, current |-> current]
Published == bundle.phase = "Published"
Linked == bundle.phase \in {"Published", "Sealed"}
Admissible == Linked /\ ~conflict_detected
UntraceableLease == bundle.phase = "Damaged" /\ readers > 0
Promoting == {i \in Ids : writers[i].phase = "Promoted"}
Unlocked == Promoting = {}

TypeInvariant ==
    /\ bundle \in BundleStates
    /\ writers \in [Ids -> WriterStates]
    /\ readers \in 0..MaxReaders
    /\ blobs \in SUBSET Hashes
    /\ input_mutated \in BOOLEAN
    /\ conflict_detected \in BOOLEAN

CompletePublication ==
    /\ Published => (bundle.mandatory_ok /\ bundle.hash \in blobs)
    /\ bundle.current => (Published /\ ~input_mutated)
    /\ Published => (\E i \in Ids : writers[i] = Writer("Committed", bundle.hash))
LeasesProtectPublication == readers > 0 =>
    /\ Published \/ UntraceableLease \/ conflict_detected
    /\ bundle.mandatory_ok /\ bundle.hash \in blobs
NoPromotionGap ==
    /\ Cardinality(Promoting) <= 1
    /\ \A i \in Promoting : writers[i].hash \in blobs
BothWritersIsolated == conflict_detected =>
    /\ bundle.phase \in {"Sealed", "Retired", "Isolated"} /\ ~bundle.current /\ ~Admissible
    /\ writers[1].hash /= writers[2].hash
    /\ \A i \in Ids : writers[i].phase = "Conflicted" /\ writers[i].hash \in blobs
SafetyInvariant ==
    /\ CompletePublication
    /\ LeasesProtectPublication
    /\ NoPromotionGap
    /\ BothWritersIsolated

Init ==
    /\ bundle = Bundle("Empty", 0, FALSE, FALSE)
    /\ writers = [i \in Ids |-> Writer("Idle", 0)]
    /\ readers = 0
    /\ blobs = {}
    /\ input_mutated = FALSE
    /\ conflict_detected = FALSE

Stage(i) ==
    /\ writers[i].phase = "Idle"
    /\ \E status \in {"Staging", "Incomplete"} :
          writers' = [writers EXCEPT ![i] = Writer(status, 0)]
    /\ UNCHANGED <<bundle, readers, blobs, input_mutated, conflict_detected>>

Verify(i) ==
    /\ writers[i].phase = "Staging"
    /\ \E h \in Hashes : writers' = [writers EXCEPT ![i] = Writer("Verified", h)]
    /\ UNCHANGED <<bundle, readers, blobs, input_mutated, conflict_detected>>

Promote(i) ==
    /\ writers[i].phase = "Verified"
    /\ Unlocked
    /\ writers' = [writers EXCEPT ![i].phase = "Promoted"]
    /\ blobs' = blobs \cup {writers[i].hash}
    /\ UNCHANGED <<bundle, readers, input_mutated, conflict_detected>>

Abort(i) ==
    /\ writers[i].phase \in {"Staging", "Incomplete", "Verified", "Promoted"}
    /\ writers' = [writers EXCEPT ![i] = Writer("Aborted", 0)]
    /\ UNCHANGED <<bundle, readers, blobs, input_mutated, conflict_detected>>

Commit(i) ==
    /\ i \in Promoting
    /\ ~input_mutated
    /\ \/ /\ readers = 0 /\ (~Linked \/ (Admissible /\ bundle.hash = writers[i].hash))
          /\ writers' = [writers EXCEPT ![i].phase = "Committed"]
          /\ bundle' = Bundle("Published", writers[i].hash, writers[i].hash \in blobs, TRUE)
          /\ UNCHANGED conflict_detected
       \/ /\ Published /\ bundle.hash /= writers[i].hash
          /\ writers' = [j \in Ids |-> Writer("Conflicted", writers[j].hash)]
          /\ bundle' = [bundle EXCEPT !.phase = "Sealed", !.current = FALSE]
          /\ conflict_detected' = TRUE
    /\ UNCHANGED <<readers, blobs, input_mutated>>

MutateInputMidBuild ==
    /\ ~input_mutated
    /\ input_mutated' = TRUE
    /\ bundle' = [bundle EXCEPT !.current = FALSE]
    /\ UNCHANGED <<writers, readers, blobs, conflict_detected>>

Lease ==
    /\ \/ /\ Unlocked /\ Admissible /\ readers < MaxReaders
          /\ readers' = readers + 1
       \/ /\ readers > 0
          /\ readers' = readers - 1
    /\ UNCHANGED <<bundle, writers, blobs, input_mutated, conflict_detected>>

Maintain ==
    /\ Unlocked
    /\ \/ /\ readers = 0 /\ bundle.phase \in {"Published", "Damaged"}
          /\ bundle' = Bundle("Deleted", 0, FALSE, FALSE)
          /\ blobs' = {}
       \/ /\ readers = 0 /\ bundle.phase \in {"Published", "Damaged"}
          /\ bundle' = Bundle("Isolated", bundle.hash, FALSE, FALSE)
          /\ UNCHANGED blobs
       \/ /\ readers > 0 /\ Published
          /\ bundle' = [bundle EXCEPT !.phase = "Damaged", !.current = FALSE]
          /\ UNCHANGED blobs
       \/ /\ bundle.phase = "Sealed"
          /\ bundle' = [bundle EXCEPT !.phase = "Retired"]
          /\ UNCHANGED blobs
       \/ /\ bundle.phase = "Retired"
          /\ bundle' = [bundle EXCEPT !.phase = "Isolated"]
          /\ UNCHANGED blobs
       \/ /\ blobs' = IF conflict_detected \/ UntraceableLease THEN blobs
                      ELSE IF Published THEN {bundle.hash} ELSE {}
          /\ UNCHANGED bundle
    /\ UNCHANGED <<writers, readers, input_mutated, conflict_detected>>

Next ==
    \/ \E i \in Ids : Stage(i) \/ Verify(i) \/ Promote(i) \/ Abort(i) \/ Commit(i)
    \/ MutateInputMidBuild
    \/ Lease
    \/ Maintain

ComparisonCannotPromote ==
    [][(readers' > readers /\ ~bundle.current)
        => (Published /\ UNCHANGED bundle)]_vars
RejectedWriterPreservesBundle ==
    [][(\E i \in Ids : writers[i].phase /= "Aborted" /\ writers'[i].phase = "Aborted")
        => UNCHANGED bundle]_vars
DifferentResultsConflict ==
    [][(Published /\ (\E i \in Promoting : writers[i].hash /= bundle.hash /\ Commit(i)))
        => conflict_detected']_vars
ConflictCheckEnabled ==
    \A i \in Ids :
        (Published /\ ~input_mutated /\ writers[i].hash /= bundle.hash)
        => /\ ((Unlocked /\ writers[i].phase = "Verified") => ENABLED Promote(i))
           /\ (i \in Promoting => ENABLED Commit(i))
IsolationStopsAdmission ==
    [][conflict_detected => readers' <= readers]_vars
MaintenanceEnabled == Unlocked /\ UntraceableLease => ENABLED Maintain
IncompleteTraceDefersSweep ==
    [][(UntraceableLease /\ Maintain) => UNCHANGED <<bundle, blobs>>]_vars
LeaseKeepsOriginal ==
    [][(readers > 0 /\ readers' > 0) => bundle'.hash = bundle.hash]_vars
Spec == Init /\ [][Next]_vars
====
