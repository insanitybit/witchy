import Tailrec

open Tailrec

private def sumFn : Func :=
  { name := "sum"
    params := [0, 1]
    isTailrec := true
    body :=
      .ite (.eq (.var 0) (.litU64 0))
        (.ret (.var 1))
        (.tailCall 0 [.sub (.var 0) (.litU64 1), .add (.var 1) (.var 0)]) }

private def nonTermFn : Func :=
  { name := "spin"
    params := [0]
    isTailrec := true
    body := .tailCall 0 [.var 0] }

private def dropBeforeTailFn : Func :=
  { name := "drop_before"
    params := [0]
    isTailrec := true
    body :=
      .ite (.eq (.var 0) (.litU64 0))
        (.ret (.litU64 0))
        (.letBind 1 (.litOwn 42)
          (.drop 1 (.tailCall 0 [.sub (.var 0) (.litU64 1)]))) }

private def isEvenFn : Func :=
  { name := "is_even"
    params := [0]
    isTailrec := true
    body :=
      .ite (.eq (.var 0) (.litU64 0))
        (.ret (.litBool true))
        (.tailCall 1 [.sub (.var 0) (.litU64 1)]) }

private def isOddFn : Func :=
  { name := "is_odd"
    params := [0]
    isTailrec := true
    body :=
      .ite (.eq (.var 0) (.litU64 0))
        (.ret (.litBool false))
        (.tailCall 0 [.sub (.var 0) (.litU64 1)]) }

private def nonTailFn : Func :=
  { name := "bad_sum"
    params := [0]
    isTailrec := true
    body :=
      .ite (.eq (.var 0) (.litU64 0))
        (.ret (.litU64 0))
        (.nonTailAdd (.var 0) 0 [.sub (.var 0) (.litU64 1)]) }

private def assertEq {α : Type} [DecidableEq α] [Repr α] (label : String) (a b : α) : IO Bool := do
  if a == b then
    IO.println s!"ok   {label}"
    pure true
  else
    IO.eprintln s!"FAIL {label}: {repr a} != {repr b}"
    pure false

def main : IO UInt32 := do
  let ext : ExtStore := fun _ => some (.u64 7)
  let mut ok := true

  -- 1. Self-tailrec `sum(10, 0) == 55` agrees with stack depth <= 1
  ok := ok && (← assertEq "checkSelfTailrec sum" (checkSelfTailrec [sumFn] 0) true)
  let r1 := evalRec [sumFn] ext 20 0 [.u64 10, .u64 0]
  let l1 := runSelfLoop sumFn 0 ext 20 [.u64 10, .u64 0]
  ok := ok && (← assertEq "sum equiv" r1.observe l1.observe)
  ok := ok && (← assertEq "sum value" l1.observe (.ok (.u64 55) []))
  ok := ok && (← assertEq "sum stack=1" l1.maxStack 1)

  -- 2. Non-terminating `spin(0)` diverges identically without needing a termination proof
  ok := ok && (← assertEq "checkSelfTailrec spin" (checkSelfTailrec [nonTermFn] 0) true)
  let r2 := evalRec [nonTermFn] ext 10 0 [.u64 0]
  let l2 := runSelfLoop nonTermFn 0 ext 10 [.u64 0]
  ok := ok && (← assertEq "spin diverge equiv" r2.observe l2.observe)

  -- 3. Drop before tail call preserves exact drop trace
  ok := ok && (← assertEq "checkSelfTailrec drop_before" (checkSelfTailrec [dropBeforeTailFn] 0) true)
  let r3 := evalRec [dropBeforeTailFn] ext 10 0 [.u64 3]
  let l3 := runSelfLoop dropBeforeTailFn 0 ext 10 [.u64 3]
  ok := ok && (← assertEq "drop_before trace equiv" r3.observe l3.observe)
  ok := ok && (← assertEq "drop_before trace" l3.observe (.ok (.u64 0) [42, 42, 42]))

  -- 4. Arithmetic overflow traps identically in call-stack and lowered loop
  let r4 := evalRec [sumFn] ext 10 0 [.u64 2, .u64 U64_MAX]
  let l4 := runSelfLoop sumFn 0 ext 10 [.u64 2, .u64 U64_MAX]
  ok := ok && (← assertEq "overflow trap equiv" r4.observe l4.observe)
  ok := ok && (← assertEq "overflow trap kind" l4.observe (.trap .overflow []))

  -- 5. Mutual-tailrec SCC (`is_even` / `is_odd`) agrees with stack depth <= 2
  let mutProg := [isEvenFn, isOddFn]
  ok := ok && (← assertEq "checkMutualSCC parity" (checkMutualSCC mutProg [0, 1]) true)
  let r5 := evalRec mutProg ext 30 0 [.u64 20]
  let l5 := runMutualLoop mutProg [0, 1] ext 30 0 [.u64 20]
  ok := ok && (← assertEq "mutual parity equiv" r5.observe l5.observe)
  ok := ok && (← assertEq "mutual parity value" l5.observe (.ok (.bool true) []))
  ok := ok && (← assertEq "mutual stack<=2" (decide (l5.maxStack ≤ 2)) true)

  -- 6. Rejection cases match compiler rules
  ok := ok && (← assertEq "reject non-tail" (checkSelfTailrec [nonTailFn] 0) false)
  ok := ok && (← assertEq "reject frame-borrow" (checkSelfTailrec [badFrameBorrowFn] 0) false)
  ok := ok && (← assertEq "reject pending-drop" (checkSelfTailrec [pendingDropFn] 0) false)

  pure (if ok then 0 else 1)
