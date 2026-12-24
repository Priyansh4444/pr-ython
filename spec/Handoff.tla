------------------------------ MODULE Handoff ------------------------------
(* When may a run still go to CPython?                                     *)
(*                                                                         *)
(* pr-ython runs a program and can give it up: CPython then runs it from   *)
(* the start. That is only right while nothing of the run can be seen from *)
(* outside. So output waits in a log, and the first effect commits the run: *)
(* the log is written and there is no way back. This models `Output` and   *)
(* `Interp::{commit, commit_after}` of src/py/interp.rs, and what          *)
(* src/py/mod.rs does at the end, for every program of up to MaxOps        *)
(* operations and a standard output that may refuse everything.            *)
(*                                                                         *)
(* An effect comes before the log is written, because one that fails must  *)
(* leave the way to CPython open, whose traceback shows more. With Careful  *)
(* the run asks the stream first whether it refuses, and never goes back   *)
(* once the effect is there. Without, which is how 0.3.0 works, TLC finds  *)
(* the program that runs an effect twice in three steps.                   *)
EXTENDS Naturals, Sequences

CONSTANTS MaxOps, Careful

(* print:  more output than CPython buffers, so that it is written at once *)
(* make:   an effect that fails where it was done before, such as mkdir    *)
(* wrong:  one that fails and changes nothing                              *)
(* alien:  something that only CPython can run                             *)
Kinds == {"print", "make", "wrong", "alien"}
(* What the program does about an error: go on, or end.                    *)
Ops == [kind : Kinds, caught : BOOLEAN]
Programs == UNION {[1..n -> Ops] : n \in 0..MaxOps}

(* What stdout does: it works, it refuses and says so when asked, as a     *)
(* pipe without a reader does, or it only refuses the write, as a full     *)
(* disk does.                                                              *)
Streams == {"works", "refuses", "surprises"}

(* The run: which program, how far, what waits in the log, whether there   *)
(* is a way back, what was done, what was written, and how it ended.       *)
VARIABLES program, stream, at, log, committed, made, shown, state, end

vars == <<program, stream, at, log, committed, made, shown, state, end>>

Full == stream # "works"
-----------------------------------------------------------------------------
(* CPython's run from operation i on, with `disk` and `out` as it finds    *)
(* them: what is left there, and the end.                                  *)
RECURSIVE Reference(_, _, _)
Reference(i, disk, out) ==
  IF i > Len(program) THEN [disk |-> disk, out |-> out, end |-> "done"]
  ELSE LET op == program[i]
           fails == \/ op.kind = "wrong"
                    \/ op.kind = "print" /\ Full
                    \/ op.kind = "make" /\ i \in disk
           disk2 == IF op.kind = "make" THEN disk \cup {i} ELSE disk
           out2 == IF op.kind = "print" /\ ~Full THEN Append(out, i) ELSE out
       IN IF fails /\ ~op.caught THEN [disk |-> disk, out |-> out, end |-> "error"]
          ELSE Reference(i + 1, disk2, out2)

Expected == Reference(1, {}, <<>>)
-----------------------------------------------------------------------------
Init == /\ program \in Programs
        /\ stream \in Streams
        /\ at = 1 /\ log = <<>> /\ committed = FALSE
        /\ made = {} /\ shown = <<>> /\ state = "running" /\ end = "none"

Op == program[at]
Running(kind) == state = "running" /\ at <= Len(program) /\ Op.kind = kind

(* Leaves the program to CPython, or stops where that is too late.         *)
GiveUp == state' = IF committed THEN "stuck" ELSE "given"

(* The program goes on, or an error is raised, which it may catch.         *)
Continue == at' = at + 1 /\ UNCHANGED state
Raise == IF Op.caught THEN Continue ELSE state' = "raised" /\ UNCHANGED at

(* `Output::commit`: with the log written there is no way back.            *)
Commit == /\ committed' = TRUE /\ log' = <<>>
          /\ shown' = IF Full THEN shown ELSE shown \o log
(* Not one byte of the log can be written, so there still is one.          *)
Refused == log # <<>> /\ Full

Print ==
  /\ Running("print")
  /\ UNCHANGED <<program, stream, committed, made, end>>
  /\ IF ~committed THEN log' = Append(log, at) /\ Continue /\ UNCHANGED shown
     ELSE /\ UNCHANGED log
          /\ IF Full THEN Raise /\ UNCHANGED shown
             ELSE shown' = Append(shown, at) /\ Continue

(* `Interp::commit_after`.                                                 *)
Make ==
  /\ Running("make")
  /\ UNCHANGED <<program, stream, end>>
  /\ IF Careful /\ log # <<>> /\ stream = "refuses"
     THEN GiveUp /\ UNCHANGED <<at, log, committed, made, shown>>
     ELSE /\ made' = made \cup {at}
          /\ IF ~Refused THEN Commit /\ Continue
             ELSE IF Careful THEN Commit /\ Raise
             ELSE GiveUp /\ UNCHANGED <<at, log, committed, shown>>

(* Nothing has happened, so the run need not commit for it.                *)
Wrong ==
  /\ Running("wrong")
  /\ Raise
  /\ UNCHANGED <<program, stream, log, committed, made, shown, end>>

Alien ==
  /\ Running("alien")
  /\ GiveUp
  /\ UNCHANGED <<program, stream, at, log, committed, made, shown, end>>

(* The end of the program, or an error nobody caught: what is logged goes  *)
(* out, and CPython runs the program if none of it can.                    *)
End ==
  /\ state = "raised" \/ (state = "running" /\ at > Len(program))
  /\ UNCHANGED <<program, stream, at, made>>
  /\ IF Refused THEN GiveUp /\ UNCHANGED <<log, committed, shown, end>>
     ELSE /\ Commit /\ state' = "over"
          /\ end' = IF state = "raised" THEN "error" ELSE "done"

CPython ==
  /\ state = "given"
  /\ LET run == Reference(1, made, shown)
     IN made' = run.disk /\ shown' = run.out /\ end' = run.end
  /\ state' = "over"
  /\ UNCHANGED <<program, stream, at, log, committed>>

Next == Print \/ Make \/ Wrong \/ Alien \/ End \/ CPython
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)
-----------------------------------------------------------------------------
TypeOK == /\ made \subseteq 1..MaxOps
          /\ state \in {"running", "raised", "given", "over", "stuck"}
          /\ end \in {"none", "done", "error"}

(* CPython starts afresh: nothing happens twice, whatever the stream does. *)
Once == state = "given" => made = {} /\ shown = <<>>

(* A run that ends leaves what CPython's leaves. A disk that fills up      *)
(* between the question and the write is where the run may differ: the     *)
(* effect is there although CPython would have stopped before it.          *)
Faithful == state = "over" /\ stream # "surprises"
              => made = Expected.disk /\ shown = Expected.out /\ end = Expected.end

(* Only something alien after an effect stops a run.                       *)
StuckOnlyWhenAlien == state = "stuck" => committed /\ Op.kind = "alien"

Ends == <>(state \in {"over", "stuck"})
=============================================================================
