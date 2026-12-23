# witchy-borrowck: the loan checker in Lean

This is the reference model of OWNERSHIP-DESIGN §9, stages P3 (an executable checker) and
P4 (a machine-checked soundness proof). It checks the rules of LIFETIMES-DESIGN §4 and
OWNERSHIP-DESIGN §4 (backward liveness, strong update of locals, a loop fixpoint of at
most eight passes) and §5 (permission tokens) on a small core language. It runs that
language in an operational semantics over heap cells. The proof shows that a program the
checker accepts never reaches a bad state of that semantics.

The compiler does not use this project. It is the model that the compiler's checker is
measured against: `witchyc emit-core` writes a program's functions in the core language,
and the `loans` tool (`tools/dev`) checks that both give each one the same verdict ("Comparing
with the compiler" below).

## Layout

| File | Contents |
| --- | --- |
| `Borrowck/Syntax.lean` | The core language and the builtin token operations with their signatures |
| `Borrowck/Types.lean` | Substitution, field and place typing, variance (`adtInv`, `Ty.occ`) |
| `Borrowck/Parse.lean` | The concrete form (s-expressions) and its elaboration |
| `Borrowck/Check.lean` | The checker |
| `Borrowck/Semantics.lean` | The operational semantics |
| `Borrowck/Proof*.lean` | The soundness proof |
| `Main.lean` | The `witchy-borrowck` command |
| `tests/*.core`, `tests/*.expected` | The corpus and the verdicts it should get |
| `run-tests.sh` | Checks the corpus and runs it in the semantics |
| `check-proof.sh` | Fails if the proof uses `sorry` or an axiom beyond Lean's standard three |
| `compare-allowlist.txt` | The justified disagreements of `loans fixtures` |

## The core

A program is a list of type declarations and functions. The core is first order:
generic code arrives monomorphised, and closures arrive as records with a call.

- **Types.** `int`, `raw` (an allocation's address, copyable), the tokens `pt`
  (`PointsTo`, one cell), `range` (`PointsToRange`), `atok` (`AllocationToken`) and
  `alloc` (an allocation in owner mode), references `(& a T)` and `(&mut a T)`, and
  records and sums `(Name a b ...)` with lifetime parameters. A reference points to a
  base type or a record. The core has no reference to a reference. A record field may
  be a reference.
- **Places.** `x`, `(. x f)`, `(* x)`, `(* (. x f))`, `(. (* x) f)`: one field on each side
  of at most one dereference.
- **Statements.** `let`/`:=` (assign a whole local), `<-` (write a field or through a
  reference), `if`, `match` (one arm per variant, binding its fields), `loop`, `break`,
  `continue`, `return`, `end x` (the end of a local's scope), `seq`, `skip`.
- **Right-hand sides.** An operand (`(copy P)`, `(move x)`, a number), `(& P)`,
  `(&mut P)`, `(con Variant ops)`, `(call f ops)`. Calls reach functions with bodies,
  `extern` declarations (signatures only), and the builtins.
- **Builtins** (OWNERSHIP-DESIGN §5). `alloc`, `free`, `into_parts` (owner mode into raw
  address, `AllocationToken` and the whole `PointsToRange`), `from_parts`, `release`,
  `split`, `join`, `cell` (split one `PointsTo` out of a range), `unsplit`, `init`,
  `take`, `borrow` and `borrow_mut`. `borrow<'a>(raw, &'a pt) -> &'a int` lends the
  token: the reference it gives has the token's loan.
- **Counted handles.** `counted` is one handle of an `Rc` of a number, an owner as the
  tokens are. `(call counted n)` makes the first, `counted_share` makes another from a
  loan of one, `counted_get` lends the value with the handle's loan, and `counted_end`
  gives a handle up: the last frees the allocation and gives the value, another gives 0.
- **Nodes.** `node` is one handle of an `Rc` of a cell that is empty or holds another node:
  `Rc<Cell<Option<Node>>>`. It stands for an owner kept in a counted allocation, as channels
  and task exchanges keep theirs, though not for their queues or records. `(call node)` makes an empty one and `node_share` another handle.
  `node_set` and `node_take` change the cell through a shared loan of a handle, and give
  what it held as a `Contents`, which is `Empty` or `Holds` a node. `node_end` gives a
  handle up: the last frees the allocation and gives what the cell holds, another gives
  `Empty`. No operation lends what the cell holds. Nodes may hold each other and are then
  never freed; that is a leak, and the proof says it is no worse.

Each local's type names its own lifetime variables, which stand for its loan sets. A
function's signature names its lifetime parameters and `outlives` bounds.

## The checker

`witchy-borrowck [--run] FILE...` prints, for every function with a body, `name: accepted`
or `name: refused: reason`. With `--run` it also runs each function without parameters in
the semantics and prints the outcome.

A **loan** is a borrow site of the function, or a symbolic loan for one of its lifetime
parameters. Each local holds one loan set per lifetime slot of its type, and an init
state (yes, no, maybe).

1. **Liveness.** A backward pass computes the locals used later at each point. A loop
   head takes the least fixpoint, found by iteration (`liveBefore`, `loopLive`).
2. **Accesses.** A read, write, move, overwrite or borrow of a place is refused when a
   local live after it holds a loan that conflicts with the access (`conflicts`). An
   overwrite of a local or field does not reach through references it holds.
3. **Strong update.** Assigning a whole local replaces its sets and ends the loans taken
   through the reference it held. Writing a field adds to the record's sets.
4. **`&mut` and invariance.** A value written through `&mut` may borrow only loans the
   place already borrows, and at a position invariant in the written place's type it
   borrows exactly those. A borrow is refused when the value at the place borrows a loan
   that the borrow itself conflicts with (the reference would reach it). A call instantiates each lifetime parameter: covariant
   positions take the union of argument sets and of every lifetime that outlives it.
   Invariant positions take the set of the place passed `&mut`, which must contain the
   rest.
5. **Joins and loops.** Sets are united and init states joined at `if`, `match` and loop
   edges. A loop body is walked from its entry state joined with its end state until the
   state is stable, at most eight times.
6. **Returns.** A returned value may carry the function's own loans only where they were
   taken through a reference a local held. Its symbolic loans must be ones the result's
   lifetime allows under the `outlives` bounds. At a position behind `&mut` with lifetime
   `'a` they must be `'a`, or a lifetime equal to it (`'a: 'b` and `'b: 'a`), and nothing
   else (`retInvOK`).
7. **Tokens.** A token type is linear. It is never copied, never overwritten while held,
   and consumed before every return. Moving it or lending it follows the rules above, so
   a token cannot be consumed while a reference it lent is live.

## The semantics

Memory is a heap of allocations. Each has an id, a live or freed flag and cells, and a
cell holds a value or is uninitialized. Each local is a one-cell allocation of its frame,
freed when the function returns. A reference is an address and a loan. The loan table
records each loan's kind, address, the loan it was taken through and whether it is still
active.

An access to an address ends every active loan on an overlapping address that it
conflicts with, except the loans it goes through. A write ends all of them, and a read
ends the unique ones. A loan is valid while it and every loan it was taken through are
active. This is the Stacked/Tree Borrows reading. Tokens are ghost values in a token
table with a kind, allocation, cell range and alive flag. Consuming a token kills it.

The bad states are:

- `freed`: an access to a freed allocation (a reference that outlived its referent).
- `uninit`: a read of an uninitialized cell, including a use after a move.
- `revoked`: a use of a reference whose loan an access ended. This covers a write through
  one reference while another, under a different unique loan, is still used, and two
  unique loans to one cell that are both used.
- `sharedWrite`: a write, or a unique borrow, through a shared reference.
- `deadToken`: a use of a consumed token.
- `doubleFree`: releasing a freed allocation.

A token operation whose `requires` does not hold gives `contract`, not a bad state. In the
compiler, Lean proves those clauses, so they are outside the checker's job.

## The theorem

`Borrowck/Proof.lean`, checked by `lake build`:

```lean
theorem soundness (P : Program) (hcheck : checkProgram P = .ok ()) :
    ∀ fuel f fd stk ext m vs, P.fns[f]? = some fd → CallPre P fd stk ext m vs →
      ∀ b, callFn P fuel f m vs ≠ .bad b

theorem soundness_run (P : Program) (hcheck : checkProgram P = .ok ())
    (main : Nat) (f : FnDecl) (hmain : P.fns[main]? = some f)
    (hparams : ∀ t ∈ f.sig.params, t = tInt) :
    ∀ fuel args b, Sem.runFn P fuel main args ≠ .bad b
```

`checkProgram` is the checker's verdict on the whole program: the records the token operations
build are the first three declarations, and every function passes `checkFn`, which checks
well-formedness (`fnWF`) before the forward pass. No condition is left outside the checker.

`CallPre` (`Borrowck/Proof/Call.lean`) is a well-formed start for a call: a stack of
suspended frames, each keeping the invariant of its own locals, with disjoint storage; a
meaning for each lifetime parameter (`ext`), which must be places of those frames and
respect the outlives bounds (`ExtOutl`: a lifetime that outlives `'a` stands for no more
than `'a` does; a call's `calleeExt` does by `instOK`); and
arguments of the parameter types, whose references are witnessed by those meanings; a
token table that agrees with the frames' storage; and arguments whose tokens no frame
holds. An empty stack and number arguments are such a start, which gives
`soundness_run`.

`#print axioms` gives `[propext, Classical.choice, Quot.sound]` for both. The proof uses no
`sorry`, `native_decide` or `implemented_by`, and `./check-proof.sh` enforces this.

**How it is proved.** A joint induction on fuel: statements and loops of every function
at fuel `n` give calls at fuel `n + 1`, and calls at `n` give statements at `n + 1`. The
loop case uses the fixpoint that `checkLoop` certifies and the liveness post-fixpoint
that `checkStmt` checks. The invariant (`Borrowck/Proof/Inv.lean`) has a part for the
running frame and one for each suspended frame:

- A live, initialized local holds a value of its type. A reference in it has an active
  loan of its kind whose chain is in force for its loan set (`ChainOK`): every element is
  active, covered by a member of the set that witnesses a place containing the element's
  target with a kind no weaker, and pinned wherever its `&mut` parent is held. The top
  loan is witnessed for the reference's own place, or a place it is a field of (`TopWit`):
  by a borrow site of this frame, or a symbolic loan `'i` whose meaning holds the place.
  A token in it is alive.
- Every active loan on a local's place has an initialized target of the place's type.
- The loan table is a forest (`LoanTree`). A loan's parent is older, exists, is `&mut`
  when the child is, and its target holds the child's. Two valid loans (all of their
  chain active) that overlap, with one of them `&mut`, lie on one chain. Deactivation and
  a new loan keep the forest (`LoanTree.deact`, `LoanTree.newLoan`). The invariant no
  longer says that every loan is a root. The facts about targets are stated for root
  loans; a reference's typing speaks of its chain. An access by the owner that spares a
  valid chain's root spares the chain, and an access through a valid loan ends only valid
  loans below it. `Inv.lean` defines a cell
  holding a reference (`RefAt`), a pin (`PinSite`, `PinW`), a chain element in force
  (`ElOK`: active, covered by a witness of no weaker kind, pinned wherever its `&mut`
  parent is held) and the uniqueness of the cell holding a `&mut` loan (`RefInv`).
  `Chain.lean` proves that an access through a valid loan ends a chain element only at an
  edge out of that loan (`revokes_via_edge`) and that a chain held on other storage is
  spared (`KChain`). The end of `Access.lean` proves that an access the checker allows
  spares every chain its loan sets cover: by the owner (`spare_owner`, `spare_holder`), and
  through a reference, where the element it would end is pinned by a reborrow site whose
  holder the access conflicts with (`spare_deref`). The holder's read of the reference
  itself spares every chain of the live holders and of the holder itself
  (`keep_holder_read`): only loans on places of locals can end there, and the access
  check, with the holder's own check (`holderReadOK`), clears those.
- A reborrow (`BorrowDeref.lean`) takes its loan as a child of the holder's loan `l0`. The
  access through `l0` ends every valid loan that conflicts with the new one off `l0`'s
  chain (`revoke_conf`), so the loan table stays a forest (`MemOK.newLoan_child`). The new
  reference's chain is the new loan over `l0`'s chain: `l0`'s chain is in force for the
  holder's set, which the new set contains; the new loan is covered by the holder's top
  witness (`SubAt.deref`) and, when `l0` is `&mut`, pinned by the reborrow site at the
  holder's cell, the only cell holding `l0`.
- Only one cell holds a given `&mut` loan (`RefInv`, part of `Inv`). A value in flight (an
  operand, the arguments of a call, a result) carries `&mut` loans that no cell holds, each
  once, and none of them is the parent of an edge in a chain the value itself, a live
  local or a suspended frame holds (`Unpinned`). A call hands the arguments' facts to the
  callee (`CallPre.unp`), and a return hands the result's back (`CallPost`), so storing
  either leaves every chain element pinned.
- The frames' storage is disjoint, and a symbolic loan stands for a site of a frame below.
- The token table (`TokInv`) is physical: it speaks of the cells of every frame's storage,
  not of the checker's states. It covers the live heap's cells too (`Holds`). A token in a
  cell is in the table, appears once in its cell, and has that cell's allocation as its
  ghost `home`. A live token names an
  allocation that is not frame storage. A live owner or `AllocationToken` names a live
  allocation, and no other live one names it. A value being moved (an argument, a
  result, a value about to be stored) is in flight (`Flight`): its tokens are distinct
  and in no cell, so consuming them leaves every local's tokens alive.
- The live parts (`PointsTo` and `PointsToRange`) have ordered cell intervals, two on one
  allocation are disjoint or one is empty, and a nonempty one lies inside the
  allocation's live `AllocationToken` (`Ivl`). So a live owner leaves no nonempty part
  (`noPart_owner`), `from_parts` and `release` consume the only one (`only_whole_range`),
  one cell has at most one live `PointsTo` (`Ivl.unique_at`), and a nonempty part names a
  live allocation (`part_live`). A live allocation off the frames' storage (the heap)
  holds only numbers, uninitialized cells, and nodes, and a node only in an allocation all
  of whose live tokens are nodes (`HeapCells`). Both are part of `TokInv`
  and hold across every token operation.
- A live handle names the second cell of a live allocation of two cells, the count and
  the value. Every live token of that allocation is a handle of the same kind, and there are no more of
  them than the count (`Counts`). So the handle that finds the count at one is the last,
  and nothing names what it frees. The proof needs only this side: that the count is never
  too large, which would be a leak, is not proved. `Counted.lean` has the operations.
- What a node's cell holds is alive and homed there (`TokInv.held`), so it is in no other
  cell. What a swap replaces, or the last handle frees, is therefore in flight
  (`swap_safe`, `end_safe`), and what goes in was in flight before. No heap edge names a
  node's cell, since each is taken through a `PointsTo` or a counted handle, so a change
  through a shared reference ends no loan and leaves no reference to what was there.
- A token in a frame's cell is alive (`HomeOK`), so `borrow`, `borrow_mut`, `init` and
  `take` find the token their reference names. A loan may have a child on another
  allocation (a heap edge, which `borrow` and `borrow_mut` take through the token's loan)
  when its own chain stays inside its parents (`Pure`), so a chain crosses at most one
  heap edge. A valid heap edge's parent holds a live `PointsTo`, or for a shared
  edge a counted handle (`EdgeTok`), naming the child's cell, which holds a number (`HeapInv`), and the child is on no frame's storage (`HeapAid`).
  A `&mut` loan with a valid heap edge below it has no other valid descendant on its own
  target (`LoanTree.heap`), and a held `&mut` loan has no heap edge below it
  (`RefInv.heap`): `borrow_mut` consumes the reference it takes its edge through.
  `HeapOps.lean` proves that the operations' two accesses through the reference's loan
  `l0` (to the token's cell, then to the heap cell) keep the invariant (`Inv.heapop`): a
  valid loan on the heap cell sits below a heap edge whose parent overlaps `l0`'s target,
  and the loan forest and `LoanTree.heap` put it on `l0`'s chain. `HeapCall.lean` runs the
  four operations: `init` and `take` write a heap cell no valid heap edge names after the
  second access (`heap_cell_free`, `HeapInv.write_off`); `borrow` and `borrow_mut` take a
  heap edge from `l0` (`MemOK.newLoan_heap`, `HeapInv.newLoan_heap`,
  `RefInv.newLoan_heap`), and the result's chain is the new loan, covered by `¬ Pure`,
  over `l0`'s chain, which the argument's set covers and the result's instantiation
  contains.

A callee's `'i` means what the caller's loans in `'i`'s base set (`baseSet`) witness
(`Ext.wit`), and its pins are what those loans pin (`Ext.pin`), on cells outside the
callee's storage. The
checker's `instOK` puts every argument's loans for `'i` in that set, and puts the set into
the result's instantiation for each lifetime the result's lifetime allows (`upClosure`).
A return hands back a value whose references are witnessed only by such symbolic loans
(`retSets`), so freeing the callee's storage leaves them valid.

`CallPre` also carries the suspended frames' `InvW` (each `&mut` a local holds to a local of
a frame is typed, at each pointee lifetime, by sets that witness the same as the target's,
both ways where the target's slot is invariant) and each argument's `ValW` at the callee's
own loans (`initSets`, lifetime `'i` holding the loan `'i`). A `&mut` argument's pointee
lifetime is invariant, so its base set is the argument's set (`instOK` makes the invariant
contributions equal), and the callee's `'i` witnesses exactly what the caller's set does.
`CallPost` and a return hand the same back for the result (`ret_W`, `call_post`). That needs
the return rule of the findings below (an invariant result position borrows its own
lifetime). The callee's loan `'i` witnesses what the caller instantiates `'i` with
(`calleeExt`), so the caller's set for a returned position is the callee's own loan read in
the caller's view, at any position. A returned value at `'a` may also borrow a lifetime that
outlives `'a`; the caller's set for that lifetime is part of `'a`'s, because `upClosure` is
transitive once every outlives bound names a lifetime parameter (`upClosure_trans`).

Two more invariants type what lies behind a reference, so a copy through a reference and a
write through a `&mut` keep every holder's view:

- **(A) Targets** (`TgtOK`, part of `FInv`). Each active reference a live, initialized local
  holds to a record or sum points at a cell holding a value of the pointee type, typed in the
  holder's sets for the pointee's lifetimes (`TgtVal`). A field that holds a token is typed
  only as some token: no copy or write through a reference moves a token (`isCopy`,
  `hasTok`), so the token's kind is never read there, and the token table has no say in
  (A). It holds at every depth (`DeepOK`): from the target, every node reached through
  active shared references (`Below`, `ShrHop`) holds a value of its pointee type, in the
  holder's sets at that node's lifetime arguments, so records that hold themselves through
  references are covered by reachability, not by a bound on depth. Only the first hop may be
  a `&mut`: a write through a `&mut` revokes every shared loan overlapping what it writes,
  and a `&mut` loan's chain holds only `&mut` loans, so a node reached below the first hop
  never changes under a holder. A copy through a reference reads the holder's (A) for the
  place it copies, and the copied value's references, which are shared, reach what the
  holder reaches one hop further down (`TgtOK.of_below`). A join only grows the holder's sets; a borrow of a local takes the local's
  `held`; a reborrow of a whole pointee copies the parent's (A); a call carries each
  argument's (A) into the callee's view (`CallPre.tgt`) and the result's back (`CallPost`).
  No argument's or result's reference target holds a chain taken through an argument's
  `&mut` loan (`CallPre.tedge`), so the call's freezing of those loans keeps it.
- **(B) Ancestors** (`InvB`, the `b` field of `Inv`; `ValB` for a value in flight). For each
  active `&mut` leaf to a record or sum that a live, initialized local of any frame holds,
  and each live, initialized local holding an active `&mut` whose loan is a strict ancestor
  on the leaf's chain: the ancestor's pointee is the same record or sum, and the
  descendant's set at each pointee lifetime is witnessed by the ancestor's set at the same
  position. A value written through the descendant is then typed for the ancestor's (A)
  too (`WriteDeref`). Both sides are invariant slots, which `joinHolderOK` pins at joins. A
  reborrow makes the new loan's chain the parent's chain under it, and copies the parent's
  sets; a write through a `&mut` replaces a holder's value only with leaves of the old value
  or of the value written. At a call, `CallPre` carries the suspended frames' `InvB` and each
  argument's `ValB` at the callee's own loans (`b`, `vb`); two arguments never stand in the
  relation (no argument's chain runs through another argument's `&mut` loan,
  `Unpinned.self`), and neither do a suspended local and an argument below it
  (`Unpinned.outer`). `CallPost` and a return hand back the suspended frames' `InvB` and the
  result's `ValB` (`ret_B`, `call_post`).

**Well-formedness the checker checks** (`fnWF`, `checkProgram`). A lowering always produces
these:

- Every lifetime a type mentions is a variable of its declaration, and every record it names
  is declared (`tyWF`); every outlives bound names lifetime parameters (`sigWF`); the
  parameters are the first locals, with the signature's types (`paramsOK`); every local a
  statement names exists and no two borrows share a site (`stmtOK`, `fnWF`); the first three
  declarations are the records the token operations build (`builtinAdtsOK`).

A value that holds a `&mut` may be written through a `&mut`, as any other: it is moved in, and
its loans are judged against the place's (`checkWrite`; `tests/write-mut.core`). What the proof
needed was that the value brings its own tokens' chains and the place's old ones end with it
(`Proof/WriteDeref.lean`, `Proof/Tokens.lean`). A copy through a reference of a place
holding references to values that hold references is accepted at any depth
(`tests/deep-refs.core`).

**What the theorem covers.** Every program the checker accepts:

- **Types.** Numbers, addresses, permission tokens, references, and records or sums of
  these. A reference may point at any of them, `&Vec<U64>` included: a number, an
  address, any token, or a record holding them. A token can be reborrowed through a
  reference, but copying a token out or writing one through a reference is refused by the
  checker (`isCopy`, `hasTok`). Records may have several lifetime parameters.
- **Statements.** All of them: assignment of an operand, a borrow, a constructor or a
  call; field writes; writes through a reference; `if`; `match`; `loop`; `break`;
  `continue`; `return`; `end`. Borrowing a place behind a reference, or a record holding
  references through a reference, is covered.
- **Calls** reach functions with bodies (recursion included), functions known only by
  their signature, and every token operation: `alloc`, `free`, `into_parts`,
  `from_parts`, `release`, `split`, `join`, `cell`, `unsplit`, `borrow`, `borrow_mut`,
  `init` and `take`. A function's
  parameters are its first locals, with the signature's types. The program's first three
  declarations are the records those operations build (`builtinAdtsOK`).
- **Borrows** name a place of a local or a place behind a reference a local holds (a
  reborrow, `&*r` or `&mut *r.f`).
- **The started function** takes any parameter types, given `CallPre`.

Covered: calls and recursion, lifetime instantiation at covariant positions, the return
check across frames, `'a: 'b`, references passed down several frames and written through
there, loops, branches, matches, records with two lifetimes, `&mut` written and read
through, reborrows through a dereference (`&*r`, `&mut *r`, of the whole target or a
field, kept, overwritten into the holder, or returned), references stored in record
fields, strong update, `end`, and tokens moved
through locals, records, matches, calls and returns into and out of the token
operations, including references to heap cells from `borrow` and `borrow_mut`, read and
written through, and `init` and `take` through a `&mut pt`, and references to a record
holding an address, a `PointsToRange` and an `AllocationToken` (`tests/vec-ref.core`),
shared and `&mut`, read, written and reborrowed through, and passed to calls.

## Corpus

`./run-tests.sh` checks every `tests/*.core` against its `.expected` verdicts. It then
runs every parameterless function in the semantics and fails if an accepted one reaches
a bad state. For refused functions, the runs show the bad state that the refusal prevents.

| File | Cases |
| --- | --- |
| `nll-problem-case-3.core` | NLL problem case #3 (`first_or_fill` accepted; the version that keeps the first borrow refused) |
| `cursor-loop.core` | Walking a list with a reassigned `&mut` cursor (accepted); keeping a reborrow of the first node across the walk (refused) |
| `invariance.core` | Invariance through `&mut`: storing a value of another lifetime, in the callee and at the call; the join case below |
| `grow.core` | Storing a new borrow through `&mut` after the place's lifetime was made short enough (accepted); without that step, with the value written while the place borrows it, and with the place already lent (refused) |
| `pair-lifetimes.core` | `Pair<'a, 'b>`: one field's loans only; returning `'b` as `'a` with and without `'b: 'a`; a dangling return |
| `flatten.core` | Two items of one iterator held at once, flatten over inner items (accepted); the same with a lending `next` (refused) |
| `ghostcell.core` | GhostCell `borrow`, `borrow_mut`, `borrow_mut2`: a long-lived token with a short-lived cell is refused through each; the token cannot be lent twice |
| `arena.core` | Arena claim-and-park: two `&mut` results live at once; consuming the arena while one is live (refused) |
| `tokens.core` | Token round trips at capacity zero and four; double restore at capacity zero (refused); release with a cell missing; consuming a token while its reference is live; copy, overwrite, leak |
| `self-reference.core` | A record holding a loan through its own reference, returned (refused) |
| `return-widen.core` | Returning `&mut Slot<'c>` as `&mut Slot<'b>` with `'c: 'b` (refused); the same caller refused at the call with one lifetime |
| `mutual.core` | Returning `&mut Slot<'c>` as `&mut Slot<'b>` with `'b: 'c` and `'c: 'b` (accepted), used and written through; a write of another loan through the result (refused) |
| `well-formed.core` | A copy through a reference of a reference to a record holding references, and a `&mut` written through a `&mut` (accepted) |
| `write-mut.core` | A `&mut`, and records and sums that hold one, written through a `&mut`: what the place may hold, and no more |
| `moves.core`, `heap-uninit.core`, `match-bind.core`, `write-operand.core`, `self-borrow.core` | The slips the proof found (below) |
| `nodes.core` | Owners in the cell of a counted owner: put in, taken out, given by the last handle, seen through another handle, a cycle made and broken (accepted); a node used after it was put in, put in twice, put in itself, put through an ended handle, or ended twice (refused) |
| `basics.core` | Liveness, disjoint fields, strong update, moves, loops with a loan carried across the back edge |

The checker takes about 10 ms on the whole corpus (`time ./.lake/build/bin/witchy-borrowck
tests/*.core`).

## Findings

Writing the model found two rules in the design text that were unsound as first read, and
one slip in the model's first version. Each is fixed conservatively here, and each has a
corpus case.

1. **A union at a join of `&mut` references to places holding loans.** With
   `r = if flag { &mut sa } else { &mut sb }` where `sa` and `sb` hold references to `a`
   and `b`, a union gives `r`'s pointee the loans of both. Writing `&b` through `r` then
   passes the rule that a value written through `&mut` borrows only what the place
   borrows. But `sa` may receive a borrow of `b` that its own set does not record, and `b`
   can then be written while `sa.item` still reads it. The fix: at a join, a live holder's
   invariant slots must carry equal sets on both paths. A field write into an invariant
   slot, and several arguments at one invariant position, need equal sets too.
   (`invariance.core`, `join_two`.)

   ```
   (if (copy flag) (then (let r (&mut sa))) (else (let r (&mut sb))))
   (<- (. (* r) item) (copy rb0))     ; rb0 = &b
   (let b 5)
   (let w (copy (* (. sa item))))     ; reads b through sa: revoked
   ```

2. **A self-referential record leaving by return.** A value can hold a loan taken through
   a reference it holds itself. The rule that drops such loans at a return then loses
   one that is still in force. In `mk` below, `r.q` is reborrowed from `*r.p`, and the
   returned `Two` carries the caller's loan in both fields. The caller writes through
   `z.q` and `z.p` in turn, and the second write uses a revoked loan. The fix: moving the
   returned operand counts its own locals as live, so the move conflicts with the loan
   the value holds on itself. Rust refuses this too. (`self-reference.core`.)

   ```
   (struct Two (lt a) (p (&mut a int)) (q (&mut a int)))
   (fn mk (lt a) (params (v (&mut a int)) (w (&mut a int))) (result (Two a))
     (locals (r (Two b)) (t (&mut c int)))
     (body (let r (con Two (move v) (move w))) (let t (&mut (* (. r p))))
           (<- (. r q) (move t)) (return (move r))))
   ```

3. **Overwriting a borrowed local (a slip in the model, not the design).** Assigning a whole local is an access to it, and a
   loan on it held by a live local must refuse the assignment. The checker first replaced
   the local's sets without checking its own loans' holders. `left_then_write`
   (`pair-lifetimes.core`) wrote `x` while `l` still borrowed it, and the run reached
   `revoked`.

The proof found eight more slips in the model's first version, each a program accepted
that reached a bad state. Each is now refused or fixed, with a corpus case:

- Moving a local of a `Copy` type, or matching a `Copy` record, left it initialized in the
  checker, but the semantics moves it. This gave a later uninitialized read, and with a
  borrowed field, a revoked loan. Moves and matches now always uninitialize
  (`moves.core`).
- `borrow`, `borrow_mut` and `take` of an uninitialized cell read it. Initialization is
  part of their `requires`, so the semantics now answers `contract` there
  (`heap-uninit.core`).
- A match binder could overwrite a place borrowed by the value being matched
  (`match-bind.core`).
- `(<- (* r) (copy x))` with `r = &mut x`: reading the operand revoked `r`'s loan. The
  written place's local now counts as live while the operand is evaluated
  (`write-operand.core`).
- `(let x (con W (copy (. x f)) 5))`: a local overwritten with a value that borrows
  itself (`self-borrow.core`).
- A `&mut` to a record that holds a loan on one of its own fields. With `s.f = &s.g`
  and `s` not used again, `r = &mut s` was accepted: no live local held the loan on
  `s.g` except `r` itself, whose pointee set records it. A write to `(*r).g` then ends
  that loan, and reading `*(*r).f` uses it (`reach_self`, `self-borrow.core`). A borrow
  now also checks the loans of the pointee's lifetimes in the borrowed place's own sets.
  Rust refuses this too, because the loan's lifetime is in `r`'s type.

  ```
  (<- (. s f) (copy t))              ; t = &s.g
  (let r (&mut s))
  (<- (. (* r) g) 7)                 ; ends the loan s.f holds
  (let y (copy (. (* r) f)))
  (let z (copy (* y)))               ; revoked
  ```

The proof of writes through references to references found one more rule unsound, this
time in the design: a return let a position behind `&mut` in the result carry any lifetime
that outlives the result's. `widen` below returns `&mut (Slot c)` as `&mut (Slot b)` using
`c: b`. A caller passes `&mut s` with `s.item` borrowing `a`, writes a borrow of `b` through
the result, overwrites `b` and reads `*s.item`: revoked, since `s`'s set records only `a`.
Rust refuses `widen` (`&mut T` is invariant in `T`). The fix: at an invariant result
position with lifetime `'a`, the returned set must contain `'a` and nothing else of the
caller's (loans taken through a reference a local held stay allowed). The same caller is
refused at the call when the signature has only `'b` (`return-widen.core`). A lifetime
equal to `'a` (each outlives the other) is `'a`: `mutual` (`mutual.core`) returns
`&mut (Slot c)` as `&mut (Slot b)` with `b: c` and `c: b`, which Rust and the Witchy
compiler accept, and the checker now accepts it too. The proof reads the outlives bounds in
the meanings of the lifetime parameters (`ExtOutl`), which `instOK` gives every call.

```
(fn widen (lt r c b) (outlives (c b)) (params (x (&mut r (Slot c))) (y (& b int)))
  (result (&mut r (Slot b))) (body (return (move x))))
```

Matching a value also lost a filter: after a binder `b` is written, every holder's sets drop
the loans taken through `b`'s old value, and the matched value's remaining fields now do
too. Without it a later field holding `&mut z` kept a loan through `b` that `z`'s own set
had lost. No corpus verdict changed.

A related tightening has no corpus program behind it: a write through `&mut` now needs
equal sets, not a subset, at a position invariant in the written place's type, as a field
write already does (Rust requires the lifetimes to be equal there too). The sets the
checker keeps for an invariant slot are exact (taken whole at a borrow, equal at joins,
field writes and calls), and no program was found that the subset rule accepted and this
rule refuses. The proof of references to references needs the equality: a `&mut` stored
through another one keeps the set the place records, and later writes through it are
checked against that set.

Another has none either: a reborrow `&*s.f` reads `s.f`, and the access check covers only
the locals live afterwards, while the proof needs the read to spare the chains `s` itself
holds. A reborrow now also checks `s`'s own loans on places of locals against a read of
`s.f` (`holderReadOK`). No program was found that this refuses: such a loan, on `s` or
`s.f`, would have to be stored into `s` past the write check. Loans behind the reference
are not checked, so `reborrow_own` (`self-borrow.core`), which stores a reborrow through
`s.f` in `s.h` and reborrows through `s.f` again, stays accepted.

## Comparing with the compiler

`witchyc emit-core FILE` checks the program as a build does and writes, for each function
of the program's own files (not the standard library's), one line with the compiler's
verdict and either the core name of the function or why it is outside the model, then the
core text of every function inside it. `witchyc emit-core --batch FILE...` does the same for
several programs in one process: for each in turn a line `ok N` or `error N`, then the N
bytes the single form writes on standard output or standard error. The comparison tools use
it to avoid starting the compiler once per program:

```
;; function main core=main compiler=refused W0401 this value is lent: ...
;; function put outside=function-type-bound (put) compiler=accepted
(struct Slot (lt d0) (item (& d0 int)))
(extern Vec.close<U64> (params (x0 Vec<U64>)) (result int))
(fn main (params (console int)) (result int) (locals ...) (body ...))
```

The emitter (`src/compiler/check/core_emit.rs`) reads each body as the checker read it (the
checker records it when `emit-core` runs, so a build pays nothing) and lowers it as far as
the core can say it. Where it cannot, it writes nothing for that function and gives a fixed
reason (`a part lent beside another field`, `reference to a reference`, `compiler operation`,
`brand`, ...): never an approximate translation. What it maps:

- numbers, `Bool`, and a value holding no reference that the core does not see into (a
  `Vec<U64>`, a console, an allocator) are `int`; a record or sum whose fields are numbers
  or references is a `struct` or `type`, with one lifetime per declared lifetime and per
  reference slot of each type argument;
- a slice, `Box` or `Allocation` whose elements hold references is a type with their
  lifetimes. Lending, reading or walking an element is an extern that gives the element at
  those lifetimes, whichever element it is; `try_box` and `unbox` move one in and out;
- a method call, an operator, `v[i]`, `&v[i]` and a `for` are lowered from what the checker
  itself rewrote them to (`record_call`, `record_loop`), so the two cannot read them apart;
- `*c.at`, a `&mut` in a field behind a reference, lends the whole record and gives back a loan
  of the field's referent, which is stricter than the compiler, never looser;
- a value's disposal at its scope's end is a call of its `discard`, where the checker put it;
- the bytes of a text literal (`#static_utf8_literal`) are the core's text literal, which borrows
  nothing; `clock.now_ms()`, `random.next_u64()`, `input.next_byte()` and `input.next_run()`
  lend the handle for the call and give a number, as the checker's rule for them says
  (`host-read`); `discard(value)` takes a value that holds no owner and leaves it; the
  allocator a constant's initializer is given (`#static_allocator`) borrows nothing;
  `memory.first_word()` and `memory.in_task()` give a number about the task the code runs in,
  read from nothing the program holds (`task-word`);
- a method with one implementation under a numbered key (a closure's `call_once#0`, called by
  the `start_task` the compiler writes) is the one the checker takes (`method_named`);
- `Task.spawn(&allocator, bytes, work)` and its form with a function and an input lend the
  allocator, whose loan ends before the other arguments are read (the input may take the
  allocator itself), and move the work or the input, which holds no references, into the task
  or give it back (`task-spawn`, an assumed operation with no lifetime in its result);
- a closure's record (`Closure#N`), which the compiler makes and which declares no lifetimes,
  has one lifetime for each reference it captured. The closure's body was checked where the
  references were captured, with what was known there of how their lifetimes compare, and the
  record does not say that; so a closure that holds a `&mut` to references, the one case where
  it matters (what is written through it must live as long as what was there), stays outside
  as `elided lifetime`;
- a generator's record (the one whose `next` is the generator's step) is declared the same way,
  after its type arguments' lifetimes. Its step is an ordinary function where the item borrows
  nothing and the generator holds at most one `&mut`. Otherwise it stays outside as `generator step`: an
  item that borrows does so from what the generator holds, by a rule of the checker's own, and
  a step lends several held `&mut`s on side by side, which the core's loan of
  the whole of `*self` does not allow (`generators/mutable-lends.wy`);
- a bound that is a lifetime alone (`W: 'static`) is read as `T: 'a` is. A function-type bound
  whose arguments and result are type parameters or numbers (`F: fn(&mut T) -> R`,
  `W: once fn() -> R`) is read as `outlives`: what an `F` borrows outlives what a `T` behind a
  `&mut` argument can hold, and what the result `R` can. That says the checker's two rules for
  a function value: its call may write what it holds through a `&mut` argument, and may give it
  back (wasm-references.md). The fixtures written for the first
  (`lifetimes/function-bound-writes-held*.refused.wy`,
  `lifetimes/shared-update-closure-writes-held.refused.wy`) are refused by the model through
  it. A function value given a type that carries no loans (`W: 'static`) has nothing to write
  or give back, so its bound is read whatever its form. Otherwise a function type of another
  form (a reference in its result, a declared type as an argument) stays outside as
  `function type bound`, and any other bound naming a lifetime as
  `bound naming a lifetime`;
- `brand value as name:` (`#open(value)`) is the value: the brand its `Fresh` type parameter
  gets is a type and carries no loans, and a `Brand` or `Fresh` bound ties nothing. What a
  cell and its token lend is in their methods' lifetimes (docs/library-ghost.md). The brand
  the checker gave a call at an opening (`brand GhostToken.new() as token:`) is a type no
  source writes: `emit-core` makes one for each the checker recorded, a record of no fields.
  That two values are of one opening is the type checker's rule, and the model does not see it;
- a trait bound whose type arguments are type parameters or numbers (`U: From<T>`) may tie one
  parameter's loans to another's, either way. The signature says the most that can be: a `U`
  and a `T` carry the same lifetimes. An argument that is a shared reference to a number for
  a named lifetime (`X: FromRef<&'a U64>`) ties an `X` to `'a` the same way. A bound with a
  declared type or another reference among its arguments stays outside, as
  `bound with type arguments` or `bound naming a lifetime`;
- a method called on a value of a type parameter (`value.show_on(console)` with `T: Show`) is a
  call of the trait's own method, as the checker reads it (methods.rs): declared from the
  trait's signature with no body, with the parameter for `Self`. The model checks the call
  against that signature, and each impl's body against its own. That an impl's signature is the
  trait's is the compiler's check and not the model's
  (`traits/bound-method-reference-other.refused.wy` is refused by the trait's signature alone).
  One bound alone must have the method. A
  method that takes `&Self` or `&mut Self`, called on a value held by value, stays outside as
  `method`: lending it would be a reference to what the core already sees as one. `call` and
  `call_once` of a function bound stay where they were;
- a `Text` or `&Text` given where a `&str` is taken is its `as_str()`, the call the checker
  reads it as (`text_as_str`);
- the conversion `?` makes of an error on its way out (the `from` of `impl From<E> for F`),
  where neither type carries a loan, is `convert`: it takes one value and gives another, and
  ties nothing. With a loan in either type the function stays outside as `argument coercion`.
  The `?`'s temporary ends with the statement the `?` was written in, not with a disposal
  written before a `return` that gives it;
- `f(x)` of a local is the call the checker read it as, its function type's `call` or
  `call_once`, lowered as `f.call(x)` written out is;
- a `&Dir` or `&File` with both rights given where one right is taken (`&Dir<Write>`) is the
  same value: a right is no part of the core's type;
- one kind of number given where another is taken (a literal settled as `U64` for a `U8`) is
  the same `int`;
- `memory.exchange(&mut a, &mut b)` is `exchange`: two places of one type that holds no
  reference, each lent `&mut` for the call. `memory.try_allocate` and
  `memory.empty_allocation` are `try-allocate` and `empty-allocation`, storage with no value
  in it that keeps nothing of the allocator; `memory.release_allocation` is
  `release-allocation`, which takes the owner. The other `memory.*` operations stay outside
  as `compiler operation`;
- an operator on a record (`a == b` of two `String`s, `a + b` of a type with `Add`) is the
  call of its trait's method that the checker read it as;
- a type parameter is a lifetime of its own (wasm-references.md, "Lifetimes"): in a generic
  body its value is `(& gI_0 int)`, which the body moves, copies when it is `Copy`, stores
  and passes on; a function with a bound that ties lifetimes (`F: fn(..)`, `U: From<T>`,
  `Peek<Item = Holder<'z>>`, a brand) is outside;
- every callee whose body is not emitted, and every instance of a generic one, is an
  `extern` with the signature the compiler reads, elided lifetimes resolved by the same
  rules; arithmetic, text literals, `print_int` and a slice's `len`, `s[i]`, `cell`, `part`
  and `as_bytes` are externs that take numbers or lend from the slice;
- a signature's `outlives` are the bounds it declares and those its types imply: in `&'a T`,
  what `T` borrows outlives `'a`, and a declared type's fields say the same of its parameters
  (`Shapes::implied`, which the checker reads too). A record or sum given by value says it
  of its own fields too, where its lifetime is left out as it is written (`slice: Slice<T>`
  with a field `items: &'a Vec<T>`: what `T` borrows outlives the lifetime the `Slice` has);
- a record or sum built in a generic body with a type parameter among its arguments
  (`Ok(input)` for a `Result<Pairs<T>, Pairs<T>>`) is built as any other, the parameter's
  lifetime in the place of what a `T` borrows;
- an argument whose type has one of this function's type parameters in it (`&mut
  Allocation<T>`) carries the parameter's lifetime as a `T` itself does: each place the call
  takes `&mut` comes to hold it, as for an argument that is a `T`;
- each value with no name is a local of its own, ended where the checker ends it: at the
  end of its statement, of the `match` it is matched by, or of the `let` a `?` or `let ...
  else` became; `let x = *call(..)` ends its temporaries after the read;
- a `&mut` local passed on is lent on (`(&mut (* r))`), as the compiler reborrows it;
- `n = *r` is a read into a temporary and then a write, the order the compiler evaluates it in:
  the model counts the operands of an assignment as in use while the place is written;
- before a call that may write loans into a local passed `&mut` (`put(&mut s, &x)`, recorded by
  the checker), `(let s (call grow-put (move s) (copy t)))`, where `grow-put` takes the slot
  and the value at the lifetimes `put` writes for them and returns the slot. Rust shortens
  the lifetime in `s`'s type there, and the compiler joins `x`'s loan into `s`. The model keeps
  the set of a place lent `&mut` exact and has no rule for that step, but a value moved through
  a call has it already. `grow-put` is emitted with its body, the model checks it, and a refusal
  of it is an `emit-error`. The step changes nothing the program does: it returns what it was
  given, and `&mut s`, whose evaluation only takes an address, is written after it
  (`Body::grow`, `tests/grow.core`);
- the same for a record or a variant whose type ties its fields (`H(&mut w, &y)` of `type H<'m,
  'a>`): `w` grows by what `y` is lent for, and the value is made by a function of its fields,
  `build-H`, emitted with its body, which tells the fields' lifetimes apart as a call does;
- a write or a call through a held reference (`let m = &mut w`, then `(*m).f = &y`) ends `m`,
  grows `w` and takes `m` again, along the whole chain of reborrows `m` was made by. After a
  branch or on a loop's next round the reference is taken again, so its loans are one set on
  every path (`Body::joined`, `Body::retaken`). Where another reference made through `m` is
  still in use, the core cannot end `m` and the function is outside (`value written through a
  reference in use beside another`), as it is when `m` is in a record;
- a tuple or an unnamed record is a `struct` whose fields each have lifetimes of their own, and a
  variant of several fields is a variant of several fields.

`loans fixtures PATH...` runs `emit-core` on every `.wy` file under the paths, checks
the core with `witchy-borrowck`, and puts each function in one category: `agree-accept`,
`agree-refuse`, `compiler-accepts-model-refuses`, `compiler-refuses-model-accepts`,
`outside: REASON`, `not-checked` (the compiler stopped before the body) or `emit-error` (the
model could not read the core: an emitter bug). A refusal by the compiler that is not about
loans (a type mismatch, a private item, a proof, a sealed type, the disposal rules for a
value with no name) is `outside: compiler refusal not about loans (KIND)`, by its message;
any other refusal counts as a loan refusal, so a new kind shows up as a disagreement.
Disagreements and emit errors fail the run unless `compare-allowlist.txt` lists them with
a reason; an entry that no longer happens fails it too.

On the fixtures (2026-12-11, after the ownership branches and `main` were merged): 3497
programs and 15576 functions of their own (the standard library's, which most import by path,
are left out), of which 6597 are inside the model (42.4%): 6406 agree-accept, 181
agree-refuse, 10 allowed disagreements, no emit errors, and 696 the compiler never reached (it
stopped at an earlier refusal). The largest reasons outside are a record field holding a
record (1944), a method the emitter does not resolve (926, mostly trait methods on a type
parameter), a destructuring `let` of fields the core does not copy (741), brands (374),
callees without a signature (366), compiler operations (`memory.*`, 345), generic callees whose
instance cannot be written (319), function type bounds (312) and arrays with their indexing
(578). A field naming `'self.F` is outside (`field borrowing its own record`), and so is a
function whose result is opaque (`opaque return`: the core has no type whose lifetimes are a
set its hidden type's do not show). A refusal of a `!Move` value's move or disposal, or of a
`pub sealed fn` called from outside its package, is not about loans. On the review probes of
stages B1 to S2 (2281 programs, 15736 functions) 9478 were inside (60.2%).

On 2026-12-18: 3879 programs and 17593 functions, of which 7613 are inside the model (43.3%):
7382 agree-accept, 218 agree-refuse, 13 allowed disagreements, no emit errors, 760 not checked.
Later that day, with the `grow` step and arrays of references: 3941 programs, 17745 functions,
7685 inside (43.3%), 7455 agree-accept, 223 agree-refuse, 7 allowed disagreements.

On 2026-12-19, with sums and containers of `&mut`, and methods, indexes and loops lowered from
the checker's own rewriting: 4095 programs and 18183 functions, 11254 inside (61.9%). 10778
agree-accept, 469 agree-refuse, 7 allowed disagreements, no emit errors.

Later that day, with tuples, variants of several fields, `&'a mut W<'a>` refused and the model's
rule for a value that holds no `&mut`: 4128 programs and 18237 functions, 11419 inside (62.6%).
10938 agree-accept, 477 agree-refuse, 4 allowed disagreements, each the compiler being stricter.

**What is left out.** Of the 6929 functions outside, about 1500 were refused before their bodies
or for something other than loans. The rest, by what the core lacks:

- bounds that tie one parameter's loans to another's (function types, `U: From<T>` over
  declared types, lifetimes in bounds), generic constructors and callees: about 1200. The core
  is first order, and a signature that dropped the tie would be a looser one;
- brands, tokens, generators, `'self` fields and cells changed through `&`: about 600. Each has
  rules of its own that the core does not state;
- `memory.*` operations, whose safety is a proof obligation and not a loan rule: about 440;
- array, slice and number operations and patterns with no lowering yet: about 1300;
- a call that writes a loan into what a `&mut` held by another value points at (`set(&mut v,
  &u)` of a `Vec<&mut W>`): 30. The container's loans and those of what it points at grow
  together, and the core's growth step names one local;
- a parameter written where the caller keeps it (`(*d).q = &mut p.n`) when something else of it is
  used after, or two parts of it are kept. The core lets a value written there borrow only what
  the place already does, so the translation hands the parameter over whole (`hand-over`, a
  function with a body the model checks). Used once, as most are, it is inside.

A place may be given what a lifetime that outlives its own borrows: a parameter's slot for
`'a` starts with every lifetime the signature says outlives `'a` (`initialState`,
`tests/outlives-write.core`). The proof reads the bound as one on what the two stand for
(`ExtOutl`), so this is no assumption of its own.

On 2026-12-20 there are no disagreements on the fixtures, and `compare-allowlist.txt` lists none. The
last two were the compiler being stricter: a `&mut` local lent its view and the view's loans as one,
and a returned sum was held to every variant though built of one. The model accepts every function the
compiler accepts that the translation can write, and the other way round. Three were listed the other way until 2026-12-19:

- `put(s, &(*p).x)` writes a reborrow through a shared reference into a `&mut` place. The core
  gives every borrow a loan on its own site, so the translation makes it by a function it emits
  with a body (`read-field`, `Body::read_past`): the result borrows what `p` borrows, as a field
  read through a shared reference does, and the model checks that body.
- `Err(1)` at `Result<&'p mut Peek<'a>, U64>` was held to borrow exactly `'a`. A value that holds
  no `&mut`, because nothing is lent at any lifetime a `&mut` in it could have, has no place to
  write through, and is now asked nothing (`holdsNoMut` in `Check.lean`, for a returned value and
  for an argument; `holdsNoMut_spec` in `Proof/Call.lean`, `tests/empty-variant.core`). It is the
  set of the `&mut` itself that must be empty: `&'p mut Peek<'static>` borrows nothing inside, and
  is still refused at `&'p mut Peek<'a>`.
- `&'a mut W<'a>` keeps the value lent for good in the model and did not in the compiler. The
  model was right, and the compiler refuses the type now (decisions.md, 2026-12-19).

The probes add one more kind, model stricter: a shared result position is covariant in the
compiler and not checked in the callee (`fn widen<'r, 'b, 'c>(x: &'r Slot1<&'c U64>, y: &'b
U64) -> &'r Slot1<&'b U64>` returning `x`, decisions.md 2026-12-11); the model refuses it as
Rust does. The compiler's callers hold `x`'s loans, and no caller was found that the compiler
accepts and that reads freed memory.

### What the comparison reaches

`loans fixtures --coverage FILE` also says how far the comparison goes. It is a report and never
fails a run: `t/test borrowck` writes it beside its cache, prints the summary, and says what
changed since the report that was there. The numbers below are of 2026-12-20, with the text
literal's bytes, the host's clock and random reads, and closure and generator records and the
`_` arm of an `if let` lowered, and a type parameter's method read as its trait's.

- **Functions inside.** Of the 18675 functions the compiler judged, 14936 are inside the model
  (80.0%); 788 more it never reached. The headline above counts those 788 too.
- **Outside, by kind of reason.** 1591 for reading a callee or a signature (a generic
  constructor or callee, a bound that ties lifetimes, a `memory.*` operation), 1628 for a
  place or where a value is kept (an index, a pattern), 257 for another lowering, 263 for something that is not about loans. A reason the tool does not know is
  counted as another lowering, so a new one needs no change here.
- **Refused fixtures the model confirms.** A fixture named `.refused.` pins a refusal, often a
  hole a review found. The model confirms the refusal in 650 of 2455 (26.5%). In 574 the function
  that is refused for loans is outside the model, so only the compiler says it is refused; the
  rest are refused for something else, before any body, or outside a function. The written
  report lists these by fixture directory, and each outside reason with the refused functions
  it holds.
- **Inside by an assumption.** 3391 of the functions inside (22.7%) call an operation that
  `emit-core` declared with a signature and no body, and that gives a value made from what it
  was given: `store` and `take` (a record or sum in a field), `part` and `payload` (a part of
  one lent), the slice and element operations, `try-box` and `unbox`, `lend-element`,
  `lend-field` and `reborrow-slot`. The model checks every use against the signature. That the
  signature is what the language does there is the comparison's own assumption: the semantics
  stops at a call of a function with no body (`callFn`), so the theorem says nothing of a run
  past one. A helper written with a body (`grow-*`, `pack-*`, `build-*`,
  `read-field`) is checked by the model and is not
  counted, and neither is a callee the program declares, whose signature is the one the compiler
  reads. A trait's method called on a type parameter is such a callee.
- **Functions that take loans.** The checker counts the loans it takes (`Checker::loan`) and the
  references it judges written through a place (`write_into`) in each function, and `emit-core`
  writes them as the first three numbers of `;; loans NAME SHARED UNIQUE WRITES MOVES DISPOSALS`. A call's arguments and a method's
  receiver are loans too, so this is every function that lends anything. Of the 10982 that do,
  8434 are inside the model (76.8%): less than of all functions, as the functions outside are
  the ones that borrow more. The written report gives the count for each outside reason. A
  compiler that writes no such line is reported as missing, not as none.
- **Functions that move or dispose of an owner.** A use after a move and a container closed
  under a reference are refusals too, and a function may risk them without lending anything.
  The checker counts the owners it moves away (where it marks one consumed) and those it
  disposes of at a scope's end, the last two numbers of the line. Of the 5139 functions that do
  either, 4044 are inside the model (78.7%).

**The assumed operations, each with what it is assumed to do and a refusal that leans on it.**
The fixture named is a refused one where the model confirms the refusal in a function that
calls the operation and, unless said, no other assumed one: were the signature too loose
there, the model would accept what the compiler refuses and the run would fail. It is the
smallest such fixture, not a proof that the signature is right. The count is of such functions.
`S`, `F` and `E` stand for the record, field and element types of the place.

- `store`: `(x S) -> & static S`, a value put in a field, with its lifetimes kept. 76;
  `references/sum-mut-escape.refused.wy` (`make`).
- `take`: `(x (& static S)) -> S`, the value read back out of a field. 89;
  `composed-links/release-twice.refused.wy` (`main`).
- `part`: `(x (& s (S d))) -> & s (F d)` with `d` outliving `s`: a part of a value lent, for no
  longer than the loan. 29; `references/part-returned-parameter.refused.wy` (`part`).
- `payload`: `(x (&mut s S)) -> &mut s F`, what a variant holds. 7;
  `match/through-mut-replaced.refused.wy` (`step`).
- `lend-field` and `reborrow-slot`: `(p (&mut s (Slot a))) -> &mut s F` with `a` outliving `s`:
  a reference kept in a field, lent on. 8 and 4;
  `references/container-vec-mut-too-long.refused.wy` (`keep`) and
  `reference-slots/readonly.refused.wy` (`set`).
- `lend-element`: `(p (&mut s (Array a))) (i int) -> &mut s E`. 2;
  `references/array-mut-through-shared.refused.wy` (`set`).
- `array-slice`: `(p (&mut s (Array a))) -> &mut s (Elements a)`. 2;
  `references/container-slice-mut-source.refused.wy` (`main`).
- `slice-lend` and `slice-lend-mut`: `(s (& a int)) (i int) -> & a int`, and the same with
  `&mut`: an element for as long as the slice. 2 and 2;
  `messages/write-through-shared.refused.wy` (`walk`) and, with `element-slice-lend-mut`
  beside it, `references/call-argument-twice.refused.wy` (`main`).
- `element-slice-lend` and `element-slice-lend-mut`: `(s (& a (Elements p))) (i int) ->
  & a (Slot p)` with `p` outliving `a`, and the same with `&mut`. 2 and 2;
  `references/read-out-slot.refused.wy` (`f`) and
  `references/container-loop-mut-kept.refused.wy` (`longest`, with `slice-lend-mut`).
- `try-box` and `unbox`: `(g (& s int)) (x E) -> Result<Box<E>, E>` and `(b (Elements a)) -> E`,
  both keeping `E`'s lifetimes. 1 each, together:
  `references/container-box-mut-source.refused.wy` (`main`).
- `slice-part` and `slice-bytes`: `(s (& a int)) (i int) (j int) -> & a int` and
  `(s (& a int)) -> & a int`: a range of a slice, or a text's bytes, for as long as the slice.
  `slices/part-of-other-lifetime.refused.wy` (`pick`) and
  `slices/bytes-of-other-lifetime.refused.wy` (`bytes`) return one under another's lifetime.
- `slice-part-mut` and `element-slice-part-mut`: the same range through `&mut`, of numbers and
  of references. `slices/mut-parts-both-used.refused.wy` and
  `slices/element-mut-parts-both-used.refused.wy` (`both`) use one part after taking a second.
- `element-slice-read`: `(s (& a (Elements p))) (i int) -> E` with `p`'s lifetimes: a reference
  copied out of a slice. `slices/element-read-outlives.refused.wy` (`first`) returns it under a
  lifetime the elements do not have.
- `task-spawn`: `(n int) (w W) -> Result<Task, W>` where `W` holds no reference, so nothing
  borrowed comes out of it and there is no lifetime to get wrong.
- `convert`: `(x E) -> F`, the `from` that `?` calls on an error, where neither `E` nor `F`
  holds a reference: the same, nothing borrowed goes in or comes out.
- `exchange`: `(p (&mut a T)) (q (&mut b T)) -> int` where `T` holds no reference: the two
  places are lent for the call and nothing is kept. `exchange/same.refused.wy` (one place
  given twice) and `exchange/lent.refused.wy` (a place lent elsewhere).
- `try-allocate`: `(g (& s int)) (n int) -> Result<Allocation<T>, U64>` and `empty-allocation`:
  `() -> Allocation<T>`, whose lifetimes are the caller's to choose, as nothing is in the
  storage yet; `release-allocation`: `(x Allocation<T>) (n int) -> int`, the owner taken.

**Every judged place is read.** The checker records where each place it judges is written
(`place_inner`), and the lowering marks each expression it reads. A function with a judged
place the lowering never read is outside as `unlowered borrow operation`: a borrow, a read or
a write the model would not be shown. No fixture is, today. It is what keeps a new form of
place that the lowering does not know from being passed over in silence. It says the lowering
looked at the place, not that it read it rightly.

### Generated programs

`loans generated` writes small programs from a seed, the same program for a seed on every
machine, and compares them as `loans fixtures` does. From the repository's root:

```
mbx build --release --manifest-path witchyc/tools/dev/Cargo.toml --target-dir witchyc/target
witchyc/target/release/loans print SEED
witchyc/target/release/loans generated --seeds 0:20000 \
    --allow witchyc/borrowck/compare-gen-allowlist.txt \
    [--minimise --save DIR [--execute --host WASMTIME_HOST]]
```

A program stays inside what `emit-core` writes: numbers, `Pair` (two numbers), `Ref1<'a>` (a
reference and a number), `Two<'a, 'b>`, the sums `Opt<'a>` and `Res<'a>` of a reference or a
number, `&`/`&mut` borrows of locals and fields and reborrows through references, field reads
and writes through a reference, assignment of numbers and of `let mut` references (in the
block that declares them and in inner blocks), `if`, `match` and `while` with `break` and
`continue`, a `Vec<U64>` pushed, read by `cell`, `cell_mut` and `len`, and closed. `main` calls
two to five helpers whose signatures have lifetime parameters at shared and invariant
positions and outlives bounds (`pick<'a, 'b: 'a>`, `put<'a>(s: &mut Ref1<'a>, y: &'a U64)`,
`-> &'r mut Ref1<'a>`, ...); one helper's body is written by the same statement generator and
returns a reference (with early `return`s). The generator follows the loans it makes (a
conflicting access makes a reference dead; a block's end makes what borrows its locals dead)
and writes a program it expects both checkers to accept. For three seeds in four it then makes
one change near the boundary: a dead reference used, a conflicting access put before a use, a
lifetime swapped or a bound dropped in a helper's signature (or its body made to return a
local's address), a write through a `&mut` while a reference taken through it is still to be
used, a block's local borrowed into a reference that outlives the block, a `Vec` closed
before a read of its element, or two neighbouring statements swapped.

For every disagreement `--minimise` deletes lines, then whole compound statements, while the
function keeps its category and its reason (names and line numbers aside) and every other
function stays inside the model (and, where the compiler accepts, accepted, so the program
still builds); `--save` writes the program and its minimised form. `--execute` builds each
compiler-accepts-model-refuses case for Wasm and native and runs it, keeping the outputs:
with a `Vec` closed under a reference, a read of the freed cell shows as a value another
`Vec` wrote there.

`compare-gen-allowlist.txt` is empty. What it may hold names classes, not programs: `CATEGORY /REGEX/ # why`, the regex
matched against the model's reason where the compiler accepts and against the compiler's
message where it refuses. A compiler hole, which no class may cover, is listed seed by seed
(`seed N FUNCTION CATEGORY # why`) until it is fixed, and such an entry that no longer
happens among the seeds run fails the run.

From seed 2000 some programs also have a function of one kind each: arrays, sums, vectors, maps,
records that tie a `&mut`, cursors, captures, generators, and values with no name lent `&mut`,
exchanged in place or called through a trait for one reference type (`unnamed`).

On seeds 0 to 19999 (2026-12-20) the compiler and the model agree on every function inside the model:
neither accepts one that the other refuses. The allowlist is empty.

Before the `grow` step, and before a holder's loans ended at its last use inside a statement, on
the same seeds (2026-12-11): 20000 programs and 90072 functions, of which 90066 are
inside the model (6 are outside: a reference to a reference). 76853 agree-accept and 12390
agree-refuse; for `main` alone 8809 agree-accept and 10378 agree-refuse, so the programs sit
near the boundary. The 823 disagreements fall into these classes:

- **Model stricter (310, none now):** a value passed to a `&mut` place at an invariant lifetime
  (`put(&mut s, &x)`) carries a loan the place does not hold yet; the compiler joins it into
  the place, as Rust does, and the model wants it there already. The class the fixtures'
  `invariant-arguments-joined.wy` shows.
- **Compiler stricter (510)**, each read on minimised programs: a holder's loan lasts to the end
  of the last statement of its own block that names it, so a use inside an `if`, `match` or
  `while` body, or in the right side of `n = *r + n`, keeps it for that whole statement (476);
  assigning a reference field of a record local (`s.r = &b`) is checked as a write into what
  the record borrows, refused when a record of several lifetimes borrows the same value (25);
  a reference assigned in an inner block a reference to that block's local is refused at the
  block's end though never used again (7); one assigned in a `match` arm keeps its loan after
  its last use (2, with the message of a call's arguments).
- **Compiler hole (3):** a holder last used in a `match`, read in a later arm and not in an
  earlier one, is released twice: `drop_holder` releases it in the earlier arm
  (`statements/matches.rs`, a name last used in the match that the arm does not read), the
  arms' loan changes are added up, and the last arm's holds, which still have the holder,
  release it again where the `match` ends. A shared count falls to zero while another holder
  still borrows the value. Built and run, the minimised programs print a value written while
  it was borrowed; `Vec`-based, a read of a closed `Vec`'s cell prints what another `Vec` put
  there (on Wasm and native). Fixed since.
- **Emitter mistranslations (fixed):** a reference argument that the compiler checks after the
  others (`items.push_mut(allocator, items.len())`, wasm-borrow-order.md) was lent first in
  the core; and a place read for its value (`f(s.r, &mut s)`) was read after the arguments
  that follow it. Both are written in the compiler's order now, pinned by
  `tests/fixtures/borrow-order/reads-core.wy`.

The run takes about 4 minutes on ten cores, minimising included.

### Generators against plain functions

`emit-core` leaves out a record that borrows its own fields: a core lifetime belongs to a
function's signature, and none is a record's own. A generator that keeps references into its own
values is such a record, so `loans steps` tests its lowering another way. For each seed it
writes one random body twice, as a `gen fn` and as a plain function that prints where the generator
yields, then compiles and runs both, the generator natively and the plain function on Wasm. The run
fails when the generator is accepted and the plain function refused, when they print different
things, and when the generator alone is refused for a reason not listed in `ALONE`
(`tools/dev/src/loans/steps.rs`). This tests the lowering. It proves nothing about it.

```
witchyc/target/release/loans steps --seeds 0:600
```

### Owners given up on some paths

The core has no disposal that a path was given, so where the compiler writes one (the end of a branch,
each way out of a loop) is tested the same way. `loans owners` writes a random program for each
seed that makes, lends, grows, hands on and binds again owned text under `if`, loops, `break`, `continue` and
`return` (`tools/dev/src/loans/owners.rs`). It walks every path itself to say whether one reads text that is
gone, and works out what the program prints. The run fails when a program with such a path is accepted,
when one with no such path is refused, and when one prints something else or fills a heap of three
pages in 480 calls.

```
witchyc/target/release/loans owners --seeds 0:600
```

### When to run it

`t/test borrowck` builds the compiler and this project, runs `run-tests.sh` and
`check-proof.sh`, compares every fixture with the allowlist, and runs `loans generated` on seeds
0 to 19999 with `compare-gen-allowlist.txt` (about a minute once the model's verdicts are
cached), then `loans steps` and `loans owners` on 600 seeds each (about 25 s each). Run it before merging a change to the compiler's checking
(`src/compiler/check`, which holds loan checking and `emit-core`), to this project or to the
comparison tools. A plain `t/test` runs the comparison on seeds 0 to 1999 (about 10 s) when
those files differ from every version that has passed before, and skips it otherwise. A
pass is recorded in the shared development cache (`t/dev-cache-dir`) by the files' content,
and the model's verdicts are kept there too, keyed by the model binary and the core it read.
Lean 4.37.0 comes from `WITCHY_LEAN_BIN` or from the shared development cache, which
`t/bootstrap --proofs` fills (`scripts/bootstrap-lean.sh`, checksums pinned). `t/test`
itself never downloads anything. `lean-toolchain` names the same version for elan users.

## Build and run

```
export PATH=<lean 4.37.0 toolchain>/bin:$PATH
cd witchyc/borrowck
lake build                      # checker, semantics and proof (about 30 s from clean)
./run-tests.sh                  # corpus
./check-proof.sh                # no sorry, only the standard axioms
./.lake/build/bin/witchy-borrowck --run tests/tokens.core
```

The project uses core Lean and Std only, with no Mathlib. It builds with
`-DwarningAsError=true`.

### Addressable reference bindings

The emitter uses a one-field record for a reference whose own binding is
addressed. Each nested descriptor has its own lifetime arguments. A chain
of shared reads becomes a sequence of field copies. A unique inner reference
cannot be copied. For the single-lifetime inner case the emitter uses an
external projection signature with the result tied to the reborrow of the
outer slot. The model checks permission for that reborrow. Its theorem
assumes the external operation honours its signature.

The invariant-call difference for two mutable views applies to a slot as
well. The compiler joins a new target into a caller's local slot at a call.
The model requires its loan to be present already. Compare the two retarget
fixtures and the refusal to store a callee local in the caller's slot.
The generated corpus adds nested shared reads, loops, record wrappers and
assignments during live slot loans to every 64th seed from 2000 onward. To every
eighth it adds `check_holders`, up to 14 steps drawn freely over two holders, references to
them, references read out or lent through those, and a `&mut` in a slot, with conflicting
writes between: 2250 functions, of which both checkers accept about half. To another eighth it
adds `check_arrays`, up to 10 steps over an array of `&mut`: reads, writes and reborrows
through literal and variable indexes, and uses of what it borrows. An array is a `struct`
whose elements share the lifetimes of its one element type. `*a[i]` of an index that is no
literal, or of an array behind a reference, is an extern that takes a loan of the whole array
and gives one of what some element points at. To another it adds `check_sums`: a record whose field
is a sum that holds a `&mut`, matched through `&`, `&mut` and by value, its part lent and kept. To
another, `check_ties`: writes and calls through a `&mut` a local holds, on branches and in loops,
and records, variants and tuples of a `&mut` beside a reference, built, opened, matched and given
to functions, with an empty variant in their place.

A record or sum in a field is kept behind a `&'static` the extern `store` makes and `take` opens
(`Emitter::held`). `h.item` as a place is the extern `part`, from a loan of `h` to a loan of the
field; `a part lent beside another field` counts the functions where that would be less exact
than the compiler's loan of the field alone. `match` of a reference to a sum asks `variant`
which arm it is and names what `payload` lends in it.
