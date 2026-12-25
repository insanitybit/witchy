# Tail-call optimization and `tailrec fn`

Witchy guarantees constant-stack recursion through the `tailrec` function
modifier and shared logical-IR loop lowering, backed by a Lean 4 equivalence
and preservation proof (`witchyc/tailrec/`).

## Motivation

Tail-call optimization (TCO) does not require a proof of termination: a
tail-recursive function transforms into a loop with identical termination and
non-termination behavior. In Witchy, doing this transformation in the shared
checked representation (`logical_body`) rather than only as a best-effort
native backend pass gives four concrete properties:

1. **Enforceable language guarantee (`tailrec fn`).** Like `pure fn` and
   `nopanic fn`, `tailrec` is checked before target lowering and fails closed
   when constant-stack execution cannot be guaranteed.
2. **Backend parity (Wasm and Native).** Both WebAssembly and native ARM64
   receive explicit loops with O(1) stack depth. WebAssembly keeps its closed
   binary profile (`.wasm_tail_call(false)`), and native keeps its standard
   calling conventions.
3. **Proof and `nopanic` integration.** Lowering self-tail recursion to a loop
   removes the cycle from the contract call graph, so Lean checks precondition
   preservation, inductive `invariant` clauses, arithmetic safety, and
   postconditions using Witchy's existing loop VC rules.
4. **Exact ownership, borrowing, and destructor semantics.** Frame-local
   borrows escaping into recursive calls and pending `Discard` cleanups after a
   recursive call are rejected rather than silently miscompiled or reordered.

## Surface syntax

`tailrec` is a contextual modifier before `fn`, following `const`, `pure`, and
`nopanic`:

```python
[pub [sealed]] [const] [pure] [nopanic] [tailrec] fn name<...>(...) -> T:
    requires ...
    invariant ...
    ensures ...
    proof:
        ...
```

- Valid on top-level functions, inherent methods, trait implementation methods,
  and generic functions/methods.
- Refused on `gen fn`, bodyless trait method signatures, and `fn main`.
- `invariant <expr>` clauses are allowed in a `tailrec fn` header alongside
  `requires` and `ensures`. Inside a `tailrec` invariant, parameter names refer
  to the current iteration's values, and `old(param)` refers to the original
  entry parameter value.

## Phase 1: Self-tail recursion and automatic self-TCO

### Admission rules for `tailrec fn`

A function `f` marked `tailrec` belongs to a call-graph strongly connected
component `C` (via `call_graph::components`):

1. **Must recurse.** `f` must call itself or belong to a mutual cycle `|C| > 1`.
   A `tailrec fn` with no recursive call is refused.
2. **Closed SCC.** Every function in `C` must also be marked `tailrec`.
   Mutual recursion through a non-`tailrec` helper is refused.
3. **Strict tail position.** Every call to any function in `C` must appear in
   strict tail position:
   - `return callee(args...)` with no work after the call, or
   - for `()` return type, `callee(args...)` immediately followed by `return`
     (with only logical `Expire` steps allowed in between), or
   - binding the call result directly to a temporary immediately returned with
     no intervening statements.
   Any post-call computation (arithmetic, wrapping in `Ok`/`Some`, another call)
   or pending destructor (`Discard` / `using` late disposal) after the call is
   refused with a targeted diagnostic.
4. **No frame-local borrows in recursive arguments.** Every loan carried by an
   argument to a recursive tail call must originate outside the current frame
   (an entry borrow parameter or what it carries). Passing `&local`, `&mut local`,
   `&param`, a temporary borrow `&expr`, or a view/slice borrowing current-frame
   storage is refused, because reusing the frame would alias or invalidate the
   reference.
5. **No suspending `tailrec`.** Functions marked `suspends` use task-stack
   resumption state machines and are currently refused with `tailrec`.
6. **Uniform SCC return type.** All members of an SCC share the same return
   type (enforced by direct tail returns) and identical generic type parameters
   (enforced by `instances::check_recursion`).

### Self-loop lowering

For a self-recursive `tailrec fn` `f(p_0: T_0, ..., p_{n-1}: T_{n-1}) -> R`:

1. Allocate mutable shadow locals `cur_0..cur_{n-1}` and initialize them from
   the entry parameters `p_0..p_{n-1}` before the loop. Entry parameters
   themselves are never mutated, preserving ABI input assumptions, loan roots,
   and `old(param)` / `ensures` entry bindings.
2. Rewrite references to `p_k` inside the original body to `cur_k`.
3. Wrap the body in `while true:`.
4. Replace every self tail call `f(a_0, ..., a_{n-1})` with:
   - left-to-right evaluation of `a_0..a_{n-1}` into fresh temporary locals
     `tmp_0..tmp_{n-1}` (preventing parallel-update aliasing such as `f(b, a)`),
   - assignment `cur_k = move/read tmp_k` for each parameter `k`,
   - logical expiration of dead iteration locals if any, and
   - `continue` (or, when inside a nested `while`/`for` loop, setting a loop
     jump flag `?tail_jump = true`, breaking out of the inner loop, and
     continuing the outer tail loop immediately after the inner loop).
5. Remove the self-call edge from `f.calls`.

### Proof and contract integration

When a contracted self-`tailrec` function is lowered to `while true:`:

- Every `requires` clause is rewritten from entry parameters `p_k` to current
  locals `cur_k` and attached to the `while true:` loop's `Invariants.scalar`.
- Every header `invariant` clause is likewise attached, with `param` mapped to
  `cur_k` and `old(param)` kept as the immutable entry parameter `p_k`.
- Witchy's existing `scalar_vc` loop verification checks:
  - **Entry:** `requires` implies all loop invariants on first entry.
  - **Preservation:** every tail call (`continue`) re-establishes all
    preconditions and invariants under the new arguments.
  - **Safety:** all arithmetic, indexing, and `unreachable` checks inside every
    iteration are proved, enabling `nopanic` and unchecked codegen.
  - **Postcondition:** every base-case `return` proves `ensures` against the
    entry parameters `p_k` and loop invariants.

### Automatic self-tail-call elimination

Unannotated functions that are straightforward self-tail-recursive (not `main`,
not `suspends`, not `const`, no contracts, no nested loops, strict self-tail
calls with no frame-local borrows or pending cleanup) are also lowered to loops
in the shared IR when they are not better served by native's existing
accumulator-fold pass (`native/tail_calls.rs`), giving automatic O(1) stack
self-TCO on both Wasm and Native.

## Phase 2: Mutually recursive `tailrec` functions

For an SCC `C = [f_0, f_1, ..., f_{K-1}]` (`K >= 2`) of mutually recursive
`tailrec` functions:

1. Construct a synthetic tagged state sum type `TailState` with `K` arms:
   - Arm `k` carries `f_k`'s non-unit parameters (`Unit` if 0, `T_0` if 1, or an
     anonymous record of the non-unit parameters if `>= 2`).
2. Synthesize one private dispatch function `tailrec#dispatch#<id>(init: TailState) -> R`:
   - Holds `let mut state: TailState = move init` and enters `while true:`.
   - Matches `move state` across arms `0..K`, unpacking arm `k`'s payload into
     `f_k`'s parameter locals and executing `f_k`'s body.
   - Replaces every intra-SCC tail call `f_j(a_0, ..., a_{m-1})` with:
     - left-to-right evaluation of arguments into temporaries,
     - `state = TailState::Arm_j(pack(temps))`,
     - `continue` (using the `?tail_jump` flag protocol when inside nested
       loops).
   - Non-SCC calls and base-case `return` statements execute unchanged.
3. Replace each `f_k`'s body with a single forwarding stub:
   `return tailrec#dispatch#<id>(TailState::Arm_k(pack(p_0, ..., p_{m-1})))`.

Every external caller keeps `f_k`'s exact signature and ABI, while arbitrary
mutual recursion depth executes in constant stack space on both Wasm and Native.
Generic mutually recursive `tailrec` functions are monomorphized first by
`instances::plan` and then SCC-lowered on the concrete instance graph.

## Phase 3: Lean 4 formal verification (`witchyc/tailrec/`)

The standalone Lean 4 package in `witchyc/tailrec/` formalizes and verifies the
transformation without `sorry` or non-standard axioms (only `propext`,
`Classical.choice`, and `Quot.sound`):

- **Core IR and operational semantics** (`Tailrec/Syntax.lean`,
  `Tailrec/Semantics.lean`): step-indexed small-step/fuel semantics with local
  environments, explicit ownership/drop traces, frame-local vs external borrow
  tracking, arithmetic overflow/underflow traps, call stack depth tracking, and
  divergence (non-termination) preservation.
- **Admission checker** (`Tailrec/Check.lean`): executable Lean specification
  of strict tail position, pending-drop rejection, frame-local borrow rejection,
  and closed `tailrec` SCCs.
- **Self-TCO theorems** (`Tailrec/SelfProof.lean`):
  - Exact semantic equivalence (same return value, same arithmetic trap, or
    same non-termination across all fuel bounds — no termination proof needed).
  - Exact drop/destructor trace preservation.
  - Precondition, loop invariant, and postcondition preservation.
  - Constant call-stack depth bound (`stackDepth <= 1`).
  - Borrow safety: counterexample witnessing unsoundness when a frame-local
    borrow escapes into a tail call, and soundness when only external borrows
    are forwarded.
- **Mutual-recursion SCC dispatch theorems** (`Tailrec/MutualProof.lean`):
  - Exact semantic equivalence, drop-trace equivalence, trap equivalence,
    contract preservation, and `O(1)` stack depth (`stackDepth <= 2`: stub +
    dispatch loop) for arbitrary finite `tailrec` SCCs.
- **Conformance suite** (`Tailrec/Tests.lean`, `check-proof.sh`, `run-tests.sh`):
  verifies `#print axioms` cleanliness and checks admission/refusal parity
  between the Lean model and `witchyc`.
