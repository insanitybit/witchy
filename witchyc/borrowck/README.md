# witchy-borrowck: the loan checker in Lean

This is the reference model of OWNERSHIP-DESIGN §9, stages P3 (an executable checker) and
P4 (a machine-checked soundness proof). It checks the rules of LIFETIMES-DESIGN §4 and
OWNERSHIP-DESIGN §4 (backward liveness, strong update of locals, a loop fixpoint of at
most eight passes) and §5 (permission tokens) on a small core language. It runs that
language in an operational semantics over heap cells. The proof shows that a program the
checker accepts never reaches a bad state of that semantics.

The compiler does not use this project. It is the model that the compiler's checker is
measured against.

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
   place already borrows. A call instantiates each lifetime parameter: covariant
   positions take the union of argument sets and of every lifetime that outlives it.
   Invariant positions take the set of the place passed `&mut`, which must contain the
   rest.
5. **Joins and loops.** Sets are united and init states joined at `if`, `match` and loop
   edges. A loop body is walked from its entry state joined with its end state until the
   state is stable, at most eight times.
6. **Returns.** A returned value may carry the function's own loans only where they were
   taken through a reference a local held. Its symbolic loans must be ones the result's
   lifetime allows under the `outlives` bounds.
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
theorem soundness (P : Program) (hfrag : inFragment P = true)
    (hcheck : ∀ f ∈ P.fns, checkFn P f = .ok ())
    (main : Nat) (f : FnDecl) (hmain : P.fns[main]? = some f)
    (hparams : ∀ i < f.sig.params.length, ∃ loc, f.locals[i]? = some loc ∧ loc.ty = tInt) :
    ∀ fuel args b, Sem.runFn P fuel main args ≠ .bad b
```

`#print axioms Borrowck.Proof.soundness` gives `[propext, Classical.choice, Quot.sound]`.
The proof uses no `sorry`, `native_decide` or `implemented_by`, and `./check-proof.sh`
enforces this. It is a joint induction on fuel over statements and loops. The loop case
uses the fixpoint that `checkLoop` certifies, and the liveness post-fixpoint that
`checkStmt` checks.

**The proven fragment** (`inFragment`, a computable test):

- **Types.** Every local is a number, a reference, or a record or sum. A reference points
  at a number or at a record without lifetime arguments whose fields are numbers, so no
  reference is reached through another. Fields are numbers or such references, and
  records may have several lifetime parameters.
- **Statements.** All of them except calls: assignment of an operand, a borrow or a
  constructor; field writes; writes through a reference; `if`; `match`; `loop`; `break`;
  `continue`; `return`; `end`.
- **Borrows** name a place of a local, not a place behind a reference (no reborrow).
- **The started function** takes only `int` parameters.

Covered: loops, branches, matches, records with two lifetimes, `&mut` written and read
through, references stored in record fields, strong update, `end`.

**Not covered yet:**

- Calls, both between functions and to builtins. Lifetime instantiation, the return
  check across frames, and every token rule are therefore checked by the checker and the
  corpus runs only, not by the proof.
- Reborrows through a dereference, and references to references (so invariance is
  vacuous in the fragment).

24 of the corpus's functions are in the fragment.


## Corpus

`./run-tests.sh` checks every `tests/*.core` against its `.expected` verdicts. It then
runs every parameterless function in the semantics and fails if an accepted one reaches
a bad state. For refused functions, the runs show the bad state that the refusal prevents.

| File | Cases |
| --- | --- |
| `nll-problem-case-3.core` | NLL problem case #3 (`first_or_fill` accepted; the version that keeps the first borrow refused) |
| `cursor-loop.core` | Walking a list with a reassigned `&mut` cursor (accepted); keeping a reborrow of the first node across the walk (refused) |
| `invariance.core` | Invariance through `&mut`: storing a value of another lifetime, in the callee and at the call; the join case below |
| `pair-lifetimes.core` | `Pair<'a, 'b>`: one field's loans only; returning `'b` as `'a` with and without `'b: 'a`; a dangling return |
| `flatten.core` | Two items of one iterator held at once, flatten over inner items (accepted); the same with a lending `next` (refused) |
| `ghostcell.core` | GhostCell `borrow`, `borrow_mut`, `borrow_mut2`: a long-lived token with a short-lived cell is refused through each; the token cannot be lent twice |
| `arena.core` | Arena claim-and-park: two `&mut` results live at once; consuming the arena while one is live (refused) |
| `tokens.core` | Token round trips at capacity zero and four; double restore at capacity zero (refused); release with a cell missing; consuming a token while its reference is live; copy, overwrite, leak |
| `self-reference.core` | A record holding a loan through its own reference, returned (refused) |
| `moves.core`, `heap-uninit.core`, `match-bind.core`, `write-operand.core`, `self-borrow.core` | The slips the proof found (below) |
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

The proof found seven more slips in the model's first version, each a program accepted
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

## Build and run

```
export PATH=<lean 4.36.0 toolchain>/bin:$PATH
cd witchyc/borrowck
lake build                      # checker, semantics and proof (about 18 s from clean)
./run-tests.sh                  # corpus
./check-proof.sh                # no sorry, only the standard axioms
./.lake/build/bin/witchy-borrowck --run tests/tokens.core
```

The project uses core Lean and Std only, with no Mathlib. It builds with
`-DwarningAsError=true`.
