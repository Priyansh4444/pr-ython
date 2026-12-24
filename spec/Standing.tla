------------------------------ MODULE Standing ------------------------------
(***************************************************************************)
(* How compiled code and the interpreter take turns in a loop, as          *)
(* `run_loop`, `standing.rs` and `Interp::block_from` have it.              *)
(*                                                                         *)
(*     for x in outer:      # head                                          *)
(*         a                                                                *)
(*         for y in ...:    # inner, whose items next takes                 *)
(*             b                                                            *)
(*             c                                                            *)
(*         d                                                                *)
(*                                                                         *)
(* The interpreter runs a statement in one step, and may enter compiled    *)
(* code before any item of either loop, which is then the region's root.   *)
(* Compiled code can fail at any time: before a statement has had its       *)
(* effect, right after it, or when it takes an item. It leaves the address *)
(* of a statement, how to go on there, and the positions of the loops      *)
(* around it. From nothing else the interpreter has to find its place.     *)
(***************************************************************************)
EXTENDS Integers, Sequences

CONSTANTS
    Outer, Inner,   \* The number of items of each loop.
    Nested          \* Whether regions leave the positions of nested loops. Up to 0.3.0 they did
                    \* not, so what failed in a nested loop had to be redone or was the end.

VARIABLES
    tier,     \* "slow": the interpreter runs; "fast": compiled code does; "stuck": nothing can.
    root,     \* The loop that compiled code was entered for.
    pc,       \* The next statement, or the loop that takes its next item.
    i, j,     \* How many items each loop has taken.
    acted,    \* Whether the statement at pc has had its effect, in compiled code.
    log       \* The effects so far.

vars == <<tier, root, pc, i, j, acted, log>>

Statements == {"a", "b", "c", "d"}
Within == {"next", "b", "c"}   \* What belongs to the inner loop.

(* What follows a statement, and what taking an item leads to. *)
After(at) == CASE at = "a" -> "inner" [] at = "b" -> "c" [] at = "c" -> "next" [] at = "d" -> "head"

----------------------------------------------------------------------------
(* The effects of the program, from the only reading of it that matters. *)
RECURSIVE Rounds(_), Turns(_, _)
Turns(x, y) == IF y > Inner THEN <<>> ELSE <<<<"b", x, y>>, <<"c", x, y>>>> \o Turns(x, y + 1)
Rounds(x) == IF x > Outer THEN <<>> ELSE <<<<"a", x, 0>>>> \o Turns(x, 1) \o <<<<"d", x, 0>>>> \o Rounds(x + 1)
Program == Rounds(1)

Effect == <<pc, i, IF pc \in Within THEN j ELSE 0>>
IsPrefix(s, t) == Len(s) <= Len(t) /\ s = SubSeq(t, 1, Len(s))

----------------------------------------------------------------------------
Init ==
    /\ tier = "slow" /\ root = "none" /\ pc = "head"
    /\ i = 0 /\ j = 0 /\ acted = FALSE /\ log = <<>>

(* Taking an item, or the end of a loop. Compiled code ends with its root. *)
Advance ==
    /\ tier \in {"slow", "fast"}
    /\ \/ /\ pc = "head" /\ i < Outer
          /\ i' = i + 1 /\ pc' = "a" /\ UNCHANGED <<tier, root, j>>
       \/ /\ pc = "head" /\ i = Outer
          /\ pc' = "end" /\ tier' = "slow" /\ root' = "none" /\ UNCHANGED <<i, j>>
       \/ /\ pc = "inner"
          /\ j' = 0 /\ pc' = "next" /\ UNCHANGED <<tier, root, i>>
       \/ /\ pc = "next" /\ j < Inner
          /\ j' = j + 1 /\ pc' = "b" /\ UNCHANGED <<tier, root, i>>
       \/ /\ pc = "next" /\ j = Inner
          /\ pc' = "d" /\ UNCHANGED <<i, j>>
          /\ IF root = "inner" THEN tier' = "slow" /\ root' = "none" ELSE UNCHANGED <<tier, root>>
    /\ UNCHANGED <<acted, log>>

Interpret ==
    /\ tier = "slow" /\ pc \in Statements
    /\ log' = Append(log, Effect) /\ pc' = After(pc)
    /\ UNCHANGED <<tier, root, i, j, acted>>

Enter ==
    /\ tier = "slow" /\ pc \in {"head", "next"}
    /\ tier' = "fast" /\ root' = (IF pc = "head" THEN "outer" ELSE "inner")
    /\ UNCHANGED <<pc, i, j, acted, log>>

Act ==
    /\ tier = "fast" /\ pc \in Statements /\ ~acted
    /\ log' = Append(log, Effect) /\ acted' = TRUE
    /\ UNCHANGED <<tier, root, pc, i, j>>

Finish ==
    /\ tier = "fast" /\ acted
    /\ pc' = After(pc) /\ acted' = FALSE
    /\ UNCHANGED <<tier, root, i, j, log>>

----------------------------------------------------------------------------
(* What a region leaves, in the terms of `standing.rs`: the statement `at`, *)
(* the mark on its address, and the words of the loops around it. A loop    *)
(* that takes its next item is marked NEXT; the root needs no mark.         *)
Left ==
    [at |-> IF pc = "next" THEN "inner" ELSE pc,
     mark |-> IF acted THEN "AFTER" ELSE IF pc = "next" THEN "NEXT" ELSE "none",
     outer |-> i,
     inner |-> IF pc \in Within THEN j ELSE -1]

(* `block_from`: where the interpreter goes on. *)
Place(left) ==
    CASE left.mark = "AFTER" -> After(left.at)
      [] left.mark = "NEXT" -> "next"
      [] OTHER -> left.at

Fail ==
    /\ tier = "fast"
    /\ IF Nested \/ root = "inner" \/ pc \notin Within
       THEN /\ tier' = "slow" /\ root' = "none"
            /\ pc' = Place(Left) /\ i' = Left.outer /\ j' = Left.inner
       ELSE tier' = "stuck" /\ UNCHANGED <<root, pc, i, j>>
    /\ acted' = FALSE /\ UNCHANGED log

Done == pc = "end" /\ UNCHANGED vars

Step == Advance \/ Interpret \/ Act \/ Finish
Next == Step \/ Enter \/ Fail \/ Done

(* Compiled code does not fail forever: a region that does wears out. *)
Spec == Init /\ [][Next]_vars /\ WF_vars(Step) /\ SF_vars(Interpret) /\ SF_vars(Advance)

----------------------------------------------------------------------------
TypeOK ==
    /\ tier \in {"slow", "fast", "stuck"} /\ root \in {"none", "outer", "inner"}
    /\ pc \in Statements \cup {"head", "inner", "next", "end"}
    /\ i \in 0..Outer /\ j \in -1..Inner /\ acted \in BOOLEAN

(* Every effect happens once, in order, whoever has it. *)
Faithful == IsPrefix(log, Program) /\ (pc = "end" => log = Program)

(* The interpreter can always go on. *)
NeverStuck == tier # "stuck"

Ends == <>(pc = "end")
=============================================================================
