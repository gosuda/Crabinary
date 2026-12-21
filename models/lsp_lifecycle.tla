-------------------------- MODULE lsp_lifecycle --------------------------
EXTENDS Naturals, Sequences, TLC
CONSTANTS Requests, TraceEdges
VARIABLES phase, ticket, replies, failures
vars == <<phase, ticket, replies, failures>>
Phases == {"Pending", "Running", "CanceledRace", "RetryingRead", "Committed", "CircuitIsolated"}
Terminal == phase \in {"Committed", "CircuitIsolated"}
Init == /\ phase = "Pending"
        /\ ticket \in {[seq |-> 1, retries |-> 0, effect |-> b] : b \in BOOLEAN}
        /\ replies = <<>>
        /\ failures \in {<<>>, <<0>>, <<0,0>>}

Dispatch == /\ phase \in {"Pending", "RetryingRead"}
            /\ phase' = "Running"
            /\ UNCHANGED <<ticket, replies, failures>>
Cancel == /\ phase \in {"Pending", "Running", "RetryingRead"}
          /\ phase' = "CanceledRace"
          /\ UNCHANGED <<ticket, replies, failures>>
Respond(n) == /\ replies' = Append(replies, n)
              /\ phase' = "Committed"
              /\ UNCHANGED ticket
Deliver(workerSeq, generation) ==
    IF phase = "Running" /\ workerSeq = ticket.seq /\ generation = ticket.retries
    THEN /\ Respond(workerSeq)
         /\ UNCHANGED failures
    ELSE UNCHANGED vars
Complete == \E workerSeq \in 1..ticket.seq, generation \in 0..1 :
                Deliver(workerSeq, generation)
CancelCommit == /\ phase = "CanceledRace"
                /\ Respond(ticket.seq)
                /\ UNCHANGED failures
Retryable == ~ticket.effect /\ ticket.retries = 0
RetryRead == /\ phase = "Running" /\ Len(failures) < 2 /\ Retryable
             /\ failures' = Append(failures, 0)
             /\ ticket' = [ticket EXCEPT !.retries = @ + 1]
             /\ phase' = "RetryingRead"
             /\ UNCHANGED replies
Fail == /\ phase = "Running" /\ Len(failures) < 2 /\ ~Retryable
        /\ failures' = Append(failures, 0)
        /\ Respond(ticket.seq)
Isolate == /\ phase = "Running" /\ Len(failures) = 2
           /\ failures' = Append(failures, 0)
           /\ replies' = Append(replies, ticket.seq)
           /\ phase' = "CircuitIsolated"
           /\ UNCHANGED ticket
Reuse == /\ Terminal /\ ticket.seq < Requests
         /\ ticket' \in {[seq |-> ticket.seq + 1, retries |-> 0, effect |-> b] : b \in BOOLEAN}
         /\ IF phase = "CircuitIsolated"
               THEN /\ phase' = phase /\ replies' = Append(replies, ticket.seq + 1)
               ELSE /\ phase' = "Pending" /\ UNCHANGED replies
         /\ UNCHANGED failures
Elapse == /\ UNCHANGED <<ticket, phase, replies>>
          /\ IF phase = "CircuitIsolated" THEN failures' = failures
             ELSE \E dt \in {30, 59, 60} :
                    LET live == SelectSeq(failures, LAMBDA age : age + dt < 60)
                    IN failures' = [i \in 1..Len(live) |-> live[i] + dt]
Observation == <<ticket.seq, ticket.retries, ticket.effect, phase, Len(replies), failures>>
Next == /\ (Dispatch \/ Cancel \/ Complete \/ CancelCommit \/ RetryRead \/ Fail \/ Isolate \/ Reuse \/ Elapse)
        /\ IF TraceEdges THEN PrintT(<<"edge", Observation, Observation'>>) ELSE TRUE
Spec == Init /\ [][Next]_vars /\ WF_vars(Dispatch) /\ WF_vars(Complete) /\ WF_vars(CancelCommit)
TypeOK == /\ phase \in Phases /\ ticket \in [seq: 1..Requests, retries: 0..1, effect: BOOLEAN]
          /\ replies \in Seq(1..Requests) /\ Len(replies) <= Requests
          /\ failures \in Seq({0,30,59}) /\ Len(failures) <= 3
ExactlyOnce == /\ Len(replies) = (IF Terminal THEN ticket.seq ELSE ticket.seq - 1)
               /\ \A i \in 1..Len(replies) : replies[i] = i
NoEffectRetry == ticket.effect => ticket.retries = 0 /\ phase # "RetryingRead"
Isolated == (Len(failures) = 3) <=> (phase = "CircuitIsolated")
NoStaleGeneration == phase = "Running" =>
                     ~(ENABLED <<Deliver(ticket.seq, 1 - ticket.retries)>>_vars)
EventuallyRespond == \A i \in 1..Requests : (ticket.seq = i) ~> (Len(replies) >= i)
=============================================================================
