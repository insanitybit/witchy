# The language at a glance

A tour of Witchy syntax and guarantees, followed by a [feature index](#feature-index).
The examples point to runnable fixtures and more detailed language guides.
[tour.wy](../tests/fixtures/programs/tour.wy) exercises the core constructs together.
For the libraries, see [collections](library-collections.md) and [text](library-text.md).

The fixture references use the Wasmtime host. Consult the [native target guide](native-backend.md)
for ARM64 coverage, runtime grants, and sandboxing.

## Source basics

Witchy files use the `.wy` extension. A colon opens a block, with four spaces
for each indentation level. `//` begins a line comment. An expression can
span lines inside parentheses, brackets, or braces. Bind an immutable name
with `let` and a reassignable one with `let mut`. A unique reference can also
permit writes to its referent.

`with`, `async`, and `await` are reserved for future syntax.

## Programs and capabilities

```
import console

fn main(console: Console<Write>, allocator: Allocator):
    console.print("hello")
```

The launcher supplies the grants declared by `main`, such as `--output` and
`--allocator`. A function gets authority through its arguments, including through
a reference, an owner containing a capability, or a closure that captures one.
The Wasmtime host also supplies capabilities such as `Dir<Read>`, `Clock`, and
`Listener`. [Capability and launch rules](wasm-capabilities.md)

A library can narrow an existing capability with `capability ConfigDir from Dir<Read>`,
which wraps it in a sealed type. A `grantable capability` declares sealed policy
data supplied at launch with `--grant=Type.field=value`. Its fields are `U64` or
`Bool`. Host authority travels through capability values.
[User-defined capabilities](wasm-capabilities.md#user-defined-capabilities) ·
[Grantable capabilities](wasm-capabilities.md#grantable-capabilities)

## Modules and packages

Write imports before declarations. `import vec` selects a standard module,
`import "helpers.wy"` loads a source file, and `import "@name"` selects a package
dependency. A declaration must be visible through the importing file's own
imports. Mark functions and types with `pub` to expose them to other modules.
[Modules and privacy](wasm-modules.md) · [Packages and policies](wasm-packages.md)

## Values

| Written | Type |
|---|---|
| `42`, `0xFF`, `1_000` | `U64` by default; `U8`, `U16`, `U32`, `I64` where the type says |
| `1.5`, `2.0e-3` | `F64` ([wasm-f64.md](wasm-f64.md)) |
| `250ms`, `30s`, `1m30s`, `2h`, `500us`, `40ns` | `Duration`, whole nanoseconds (`import time`; `d.ms()` and `d.nanos()` are counts, `"${d}"` shows `1m30s`: `arithmetic/durations*.wy`) |
| `'a'` | the character's Unicode scalar value |
| `"hello"`, `"\$"`, `"\0"` | `&str`, borrowed UTF-8; a `Text` where the value is stored ([text literals](wasm-text-format.md)) |
| `"total ${n}"` | an interpolated format ([interpolation](design-format.md), [Text and formatting](wasm-text-format.md)) |
| `true`, `()` | `Bool`, unit |
| `(1, true)` | a tuple ([wasm-tuples.md](wasm-tuples.md)) |
| `[1, 2, 3]`, `[0; 8]` | fixed arrays |

[Fixed array indexing](wasm-index.md#fixed-arrays-and-evaluation-order)
reads the array value before evaluating an index. A borrow or assignment
selects the actual cell. Each index runs once, even across a task pause.

A fixed array is sliced with `.slice()` and `.slice_mut()`; a `Vec` with `.as_slice()` and
`.as_mut_slice()` (the refusal for either written on the other says which). A number is
changed to another type by a call that can fail where the value may not fit: `I64.from(n)`
of a `U64` is a `Result<I64, U64>`, taken out with `?` or `match` before it is an operand
(`I64.from_bits` keeps the 64 bits and cannot fail; `U8.to_u64` and the other widenings give
the number).

Arithmetic traps on overflow; `& | ^ ~ << >>` work on unsigned numbers
([wasm-bits.md](wasm-bits.md)). On a program's own types `+ - *` call `add`, `sub`, `mul`
of `Add<Rhs>`, `Sub<Rhs>`, `Mul<Rhs>`, the impl found by both operands' types and the result
its `Output` (`impl Mul<U64> for Duration` is `250ms * 4`); `/ %`, `& | ^ << >>`, `-value`
and `~value` have traits of the same kind (`Div`, `Rem`, `BitAnd`, `BitOr`, `BitXor`, `Shl`,
`Shr`, `Neg`, `Not`), and `value[at]` has `Index`. `< > <= >=` call `lt`, `gt`, `le`, `ge` of
`Ord` where the type implements it, and otherwise `before`
([operators](wasm-traits.md#operators); `traits/operators.wy`, `operators/`; a chain of up to
40 of them in one expression, `traits/operator-chain.wy`).

## Functions

```
fn scale(n: U64, by: U64 = 10, plus: U64 = 0) -> U64:
    n * by + plus                         // the last line is the value

scale(4)                                  // 40
scale(n: 4, by: 2)                        // labels are checked
scale(4, plus: 1)                         // skip a default by label
fn least(a: impl Before, b: impl Hash) -> U64
```

([wasm-functions.md](wasm-functions.md); `functions/defaults.wy`, `labels.wy`,
`traits/impl-parameter.wy`.)

Mark a tail-recursive function `tailrec fn` to require constant-stack compilation:
all recursive calls within the function (or a closed mutually recursive `tailrec`
SCC) must be in strict tail position with no pending cleanup and no borrows of
current-frame locals. Optional `invariant` clauses in the header (with `old(param)`
for scalar or `Bool` entry parameters) carry proof obligations across iterations,
and straightforward unannotated self-tail-recursive functions are lowered to loops
automatically ([tailrec design](design-tailrec.md), [fixtures](../tests/fixtures/tailrec/)).

## Records, sums and tuples

```
type Point derive(Eq, Hash, Before, Discard):
    x: U64
    y: U64

type Shape:
    Circle(U64)
    Square(U64)
    Dot

let p = Point(x: 1, y: 2)
let q = Point(..p, y: 5)                  // the other fields from p
let (quotient, rest) = divide(17, 5)
let mut (count, total): (U64, U64) = (0, 0)
```

([wasm-sums.md](wasm-sums.md), [wasm-derive.md](wasm-derive.md),
[wasm-tuples.md](wasm-tuples.md); `derive/point.wy`, `fields/spread.wy`, `tuples/var.wy`.)

A type alias such as `type Counter = U64` gives its target a second spelling.
Anonymous records use labelled fields, as in `.{x: U64, y: U64}` and
`.{x: 1, y: 2}`. An anonymous sum such as `.[Done | Failed(U64)]` takes
values such as `.Done` and `.Failed(7)`. A compatible wider anonymous sum can
receive their values. An anonymous record, a tuple included, has `Discard` when each
of its fields does, and no other trait. [Anonymous records and tuples](wasm-tuples.md) ·
[Anonymous sums](wasm-unions.md)

## Brands and scoped type identity

Use a brand to pair values issued by the same opening. The graph library
uses `Node<G>` and `Distances<G>` to make that relationship part of the types.

```witchy
import graph

fn improve<G: Brand>(distance: &mut Distances<G>, node: Node<G>, cost: U64):
    if cost < distance.get(node):
        distance.set(node, cost)

fn first_step(roads: &Graph, allocator: &Allocator) -> Result<(), U64>:
    let infinity: U64 = 1000000
    brand roads.nodes() as nodes:
        let mut distance = nodes.distances(allocator, infinity)?
        if let Some(home) = nodes.first():
            distance.set(home, 0)
            for next in nodes.neighbors(home):
                improve(&mut distance, next, 1)
        distance.close()
    return Ok(())
```

The `brand` keyword opens a scope and binds the result to the name after
`as`; `as mut name` binds it mutable (`brand GhostToken.new() as mut token:`). In `brand roads.nodes() as nodes:`, the method declares one
`Fresh` parameter. Each opening site supplies a distinct, unnameable type
argument. Only the opening expression may call that function. Helpers
declare `G: Brand` to accept an existing brand inferred from their arguments.
Even two openings of the same graph have distinct types. Branded values
stay inside the block, including when nested in another type. An unbranded
result, such as a node number, can leave. Re-admitting that number with
`nodes.node(i)` checks it against the receiving graph.

Brands are erased after checking. A brand says which opening issued a
value. Loans govern access to backing storage, and the library governs
bounds, occupancy, and any reuse of slots. A library can use the
[sealed extent invariant](design-brands.md#one-extent-per-opening)
to prove static bounds for a fixed-size table. A graph node's offset
is below `extent(G)` and the distance table has exactly that many rows.
This supports `nopanic` reads and writes for nodes of that opening.

[Introduction to brands](../book/brands.md) ·
[Brand rules and graph API](design-brands.md) ·
[Runnable graph example](../tests/fixtures/brands/graph-first-step.wy) ·
[Cross-opening refusal](../tests/fixtures/brands/same-graph-twice.refused.wy) ·
[Escape refusal](../tests/fixtures/brands/escape.refused.wy)

`GhostToken<G>` and `GhostCell<G, T>` (`import ghost`) give exclusive mutation over many shared
values at no run-time cost. `brand GhostToken.new() as mut token:` makes the one token of a
new brand; it is never copied. A `GhostCell<G, T>` of that brand is reached through `&` from
anywhere, and its value is read with `cell.borrow(&token)` and changed with
`cell.borrow_mut(&mut token)`: the borrow checker's rules for the single token decide when any
cell of the brand can change. Each reference a cell lends lives no longer than the cell's loan
or the token's. `a.borrow_both(&b, &mut token)` lends two cells at once, after one
compare that they are not the same cell, and `a.swap(&b, &mut token)` exchanges their values. [GhostToken and GhostCell](library-ghost.md)

## Control flow

```
if n > 3: "big" else: "small"            // one line: a value, or a statement
match shape:
    Circle(r) if r > 10:                  // a guard
        1000
    Circle(r):
        r
    _:
        0
match n:
    0:
        "none"
    1..=9:
        "few"
    many:
        "lots"
if let Some(v) = lookup(1):
    console.print_int(v)
let v = if let Ok(n) = map.get(&k): *n else: 0
while let Ok(item) = items.take_last_mut():
    item.close()
for i in 0..n:                            // also a..=b
for x in &vec:                            // a `Walk` type by reference; `&mut vec` by `WalkMut`
for entry in map.entries():               // an `Iterator`: taken, stepped by `next()`, disposed of
for (i, item) in names.enumerate():       // the index too; `for (a, b) in pairs` takes apart
let Ok(file): File<Read> = dir.open("in.txt") else Err(error):
    return
let text = dir.read_text(&allocator, "rows.csv")?
```

([wasm-sums.md](wasm-sums.md); `sum/guards.wy`, `arithmetic/match-binding.wy`,
`sum/if-let*.wy`, `sum/while-let.wy`, `loops/inclusive.wy`, `loops/enumerate.wy`,
`loops/tuple-pattern.wy`, `try/chain.wy`.)

`?` hands an error of the function's own error type back as it is, and converts any other
through the language's trait `From<E>`: in a function that returns `Result<T, AppError>`, a
`?` that meets a `U64` calls `impl From<U64> for AppError`. A type takes one impl for each
`E`, so one error type is made of several.

```
impl From<U64> for AppError:
    fn from(code: U64) -> AppError:
        return NoRoom(code)

impl From<ParseError> for AppError:
    fn from(error: ParseError) -> AppError:
        return Parse(error)

fn load(allocator: &Allocator, line: Span) -> Result<U64, AppError>:
    using mut text: String = String.new(allocator)?:    // a U64 leaves as NoRoom(code)
        let value = parse(line)?                        // a ParseError leaves as Parse(error)
        return Ok(value)
```

`AppError.from(value)` is the same call written out, and generic code bounded
`F: From<E>` writes `F.from(value)`. ([wasm-results.md](wasm-results.md);
`try/from-two.wy`, `try/try-from.wy`.)

A refutable `let` evaluates the right-hand side once. It binds the payload
for the rest of the block on success. The failure arm must leave with
`return`, `break`, `continue`, or `unreachable`. A written payload type can
supply missing generic arguments to the call on the right.
[Refutable bindings](wasm-results.md#refutable-let-with-a-written-type) ·
[Typed binding example](../tests/fixtures/guard/typed.wy)

A multiline `if` or `match` can also produce a value. Each path that continues
supplies its last expression as the value. The same form works with `return` and
assignment. [Value-producing blocks](wasm-choose.md)

## Owners

A `String`, `Vec`, `File`, `Task` or record holding one is an owner.
Using it by value hands it on, or consume it through an operation such as `close`
or a supported `discard`. The checker refuses lost, doubled and used-after-move
owners. `using name = value:` calls the type's `Discard` implementation
on block exit if the binding still holds the owner.
[Discard](wasm-discard.md) · [Scoped cleanup](wasm-using.md)

A record can opt out of copying even when all of its fields are numbers.

```witchy
sealed type Ticket<G>:
    index: U64

impl !Copy for Ticket
```

Declare this once in the record's file, without type arguments. It applies to
all instances. A by-value use moves the ticket, and a record holding it
moves too. Borrow a ticket for repeated reads. A generic function that moves
one takes `T: Any`. Record update with `..base` cannot copy the marked record.

The declaration leaves layout, cleanup and worker access unchanged. A ticket
containing only a number can go unused. A field that needs closing still
needs closing. Use `sealed` to control who can create a ticket, and a
[brand](design-brands.md) to distinguish openings. A public constructor
could issue another ticket with the same index.

References (`&v`, `&mut v`) lend a place without moving it. A unique loan
excludes overlapping loans, while disjoint fields can be lent independently.
A live loan prevents conflicting writes, moves and consumption of the owner.
A returned reference must come from an eligible input loan. Returning a
reference into local storage is refused.
[Reference and loan rules](wasm-references.md) ·
[Local escape refusal](../tests/fixtures/slices/local-escapes.refused.wy) ·
[Mutation during a slice loan](../tests/fixtures/slices/mut-vec-push.refused.wy)

An owner behind a `&mut` is replaced
with `memory.exchange`, or assigned (`(*shelf).slot = Full(item)`) where the function's
proof shows the value there holds no owner. A value proved to hold no owner is ended with
`memory.vacant(value)`: nothing is closed, because there is nothing to close. Where
either proof fails, the refusal points at that statement and names the place
([wasm-exchange.md](wasm-exchange.md)).

```
let mut names = made                     // a Vec<String>
names.push_mut(&allocator, name)
console.print_int(points[i].x)            // an element's field by index
cells[0].count += 10
```

Lifetimes are written as Rust writes them (`fn first<'a>(x: &'a U64, y: &U64) -> &'a U64`,
`type Span<'a>`, `'static`, `'a: 'b`, `T: 'a`), with Rust's elision rules, and a signature
the rules leave unclear is refused with the one to write ("missing lifetime specifier"). A
result keeps lent what its lifetimes name and nothing else; a sum's variants may name
different ones (`Result<&'l U64, &'r U64>`), and a `match` on the call then frees the other
input in each arm. A record or sum with several lifetimes (`type Pair<'a, 'b>`) keeps what
it holds at each apart, in a local, a call's result and a field read through a reference to
it, and a value built at a `return` is held to its result part by part, inside a variant,
an `Option` or an alias too. A bound's lifetimes are written (`I: Iterator<Item = &'a U64>`),
and a value made through a bound (`T: Conv<R>` giving an `R` of a `T`) carries what it is
made of. A type parameter may be given a reference unless it is bounded `'static`; a `&mut`
argument and another whose type names the same lifetime or type parameter must borrow the
same things (invariance), except that a local written so joins what is written. Invariance is
read from each type's variance, as Rust's: a lifetime under a `&mut`, or in a type changed
through `&` (`GhostCell`, `Arena`, `Shared`, read from the library's own code), at any depth
(`Some(&mut w)`, a record holding one, by-value `self`, `&Job<'a, G>` holding a `&GhostCell`),
is held so too, and what is written through it joins what it points at. A record may
hold a `&'a mut` field (a cursor), and a `Vec`, `Box` or `HashMap` may hold references and
views (`Vec<&'a U64>`, `Vec<Span>`): the container keeps what they borrow lent until its last
use. A returned view keeps its backing storage lent.
A record field may borrow a sibling field's heap contents (`words: Vec<&'self.text str>`)
when that sibling is a `String`, `Vec` or `Box`, whose contents stay where they are when the
record moves; the borrows are taken with `text.deref()` before the record is built, the
owner field is not changed while the record exists, and `'self.text` is named only where a
value is read, never inside a `Shared`, `GhostCell` or `Arena` or behind `&mut`
([self-borrowing records](wasm-references.md#a-record-that-borrows-its-own-field),
[`StableDeref`](library-stable-deref.md)).
A record that says `impl !Move for Name` is made in its final place (a `let`, a field of
another `!Move` record, `memory.try_box_with`) and never moved: lent, never passed by value;
a function returning one says `return Name(...)`; it is not assigned over, and it is
disposed of in place, its `discard` taking it `&mut`. A type parameter that says `T: ?Move`
may be given one ([values that never move](wasm-references.md#values-that-never-move-move)).
No sum, array, tuple or anonymous record holds one.
The scheduler's waiters are such values, linked by address
([the wait queue](wasm-scheduler-waiters.md)).

Worker safety is separate from address stability. A record or sum can
declare `impl !Send for Name` to keep ownership on one thread or
`impl !Sync for Name` to bar concurrent shared worker access. Each applies
to every instance of the named family in its defining file. The compiler
checks the concrete contents of inputs and results, including owned boxes.
A scoped slice also requires an appropriate loan through the last join.
See [parallel work](parallel.md) for the rules and examples.

Destructuring a view can expose the individual loans it holds. An inherent
method can use a view receiver such as `self: Self { &mut count }` to borrow
only the listed fields.
[Lifetimes](wasm-references.md#lifetimes) ·
[Result loans](wasm-references.md#where-a-variant-borrows-from) ·
[View receivers](wasm-references.md#methods-that-borrow-some-fields-view-receivers) ·
[Stored references](wasm-references.md#references-held-in-records-and-containers) ·
[Views](wasm-views.md)

## Typed storage and links

`memory.try_allocate(&allocator, count)` returns a `Result<Allocation<T>, U64>`.
`memory.empty_allocation()` returns an `Allocation<T>` of capacity zero. It takes
no allocator and cannot fail.
An allocation owns contiguous storage. Its capacity and the initialization of
its elements are available in proofs. Initializing, taking and borrowing a cell
require the corresponding bounds, initialization and loan facts. Releasing an
allocation consumes its owner and requires its original capacity and an empty
range. `memory.try_box` moves one value into independently owned storage and
returns the value if allocation fails.

[`memory.try_grow(&allocator, data, capacity, length, requested)`](wasm-proof-memory.md#fallible-growth)
consumes an `Allocation<T>` with a proved initialized prefix and requires
a strictly larger capacity. It returns `Ok(grown)` or `Err(original)`.
Both arms own the same live elements in order.

`Vec<T>` stores a pointer, length and capacity. Its invariant describes the
initialized prefix. `String` uses a `Vec<U8>` with a UTF-8 invariant. Collections
with gaps can store explicit `Option<T>` entries. [Pointer memory](pointer-memory.md) ·
[Box allocation and borrowing](../examples/source-cell-contract.wy)

An allocation can also be taken out of owner mode. `memory.into_parts(owner)` gives a
raw base pointer and permission tokens: an `AllocationToken<T>` for the allocation and
a `PointsToRange<T>` over its cells. Ranges split into smaller ranges and single
`PointsTo<T>` cells, and join back. A cell is initialized, taken, or lent as `&T` or
`&mut T` through a pointer and its token. A token is linear, it is erased before code
generation, and it lives in locals, tuples, sums such as `Option` and record fields
(ghost fields, which take no memory), never in a container or a generic function's type.
A reference lent from a token lives as long as the token's loan. A full range is lent as a
slice (`memory.borrow_slice_mut`), and a `GhostPool<T>` lends cells `&mut` through a shared
reference (`memory.claim`). Every token operation is proved in a function with a scalar
contract. `memory.from_parts` restores the owner, and `memory.release` frees the
allocation in token mode. [Permission tokens](pointer-memory.md#permission-tokens)

An `Arena<T>` (`import arena`) holds values for as long as it lives: `arena.alloc(&allocator,
value)` lends each one `&mut` through `&arena`, so many are in use at once, and `discard`
disposes of them, newest first, and gives back every chunk. It is written in Witchy over
`GhostChunks<H>`, the permission tokens of its chunks. [Arenas](library-arena.md)

`Cell<T>` (`import interior`) holds a value that changes through a shared reference:
`Cell.new(value)`, `cell.replace(value)` and `cell.into_inner()` for any value, an owner
included, and `cell.get()` and `cell.set(value)` for a copied `'static` one. Its value is never
lent, so no reference into it outlives a change, and its field is reached only through these
methods.

`Box<T>` owns one initialized heap value. `Option<Box<T>>` represents an
optional owner. A typed raw pointer can name the allocation after its owner is
gone. Recovering a reference requires a live loan and proof of provenance. The
`cell_list` library also proves that traversal stays within the chosen list.
[Boxes, raw pointers, and linked lists](wasm-linked-storage.md)

## Closures, generators and tasks

```
let sq = fn(n: U64): n * n                // the result type from the body
fn apply(f: fn(U64) -> U64, n: U64) -> U64          // called any number of times
fn run<R: Any>(work: once fn() -> R) -> R           // handed over, run once: `work()`
gen fn upto(limit: U64) -> U64:
    for i in 0..limit:
        yield i
impl Counter:
    gen fn upto(self: &Counter) -> U64:   // a generator method
        ...
fn sum<I: Iterator<Item = U64>>(source: I) -> U64    // takes `upto(9)`, `0..9`, any `Iterator`
for x in filter(map(upto(9), fn(n: U64) -> U64: n * n), fn(n: U64) -> Bool: n > 9):   // `import iter`
    ...
let Ok(task): Task = Task.spawn(&allocator, 1024, worker, 3) else Err(given):
    return
```

([Closures](wasm-closures.md), [Generators](wasm-generators.md), [Tasks](wasm-tasks.md);
`closures/inferred-result.wy`, `generators/method.wy`, `programs/scheduler.wy`.)

`fn(A) -> R` and `once fn(A) -> R` are also written as a bound (`F: fn(U64) -> U64`, `W:
Any + once fn() -> R`) and as the trait of an impl (`impl fn(U64) -> U64 for Adder:`), which
makes a program's own type callable ([call traits](wasm-closures.md#call-traits-fna---r-and-once-fna---r)).

Public functions that may pause declare `suspends`.
A `nosuspend:` block limits its calls to functions that cannot pause, and
a generic bound such as `T: Read nosuspend` limits calls through that bound.
The check follows intermediate calls, including [recursive
calls](../tests/fixtures/source-effects/mutual-pause-chain.wy). When a
helper calls a method on a type parameter, passing a concrete receiver
can [identify a quiet method](../tests/fixtures/source-effects/selected-implementation.wy).
If [that implementation can pause](../tests/fixtures/source-effects/selected-implementation.refused.wy),
an enclosing `nosuspend:` block rejects the call.
[Suspension rules](design-async.md#the-rules) ·
[Effect checks](../tests/fixtures/effects/)

## Contracts and proofs

```
fn mix(a: U64, b: U64) -> U64:
    requires a < 1000000
    requires b < 1000000
    ensures result >= a
    proof:
        auto
    a * 2 + b
```

For supported contracts, the compiler generates obligations from the checked
source and the Lean kernel checks them before publication. `requires` supplies
facts to the body and creates obligations at calls. `ensures` describes the
result or state on return, and `old(...)` refers to supported entry-state
observations. Loop invariants and `assert` supply additional claims to prove.
Named `predicate` declarations let a module reuse specification expressions.
Proof models support different forms of state and control flow.
[Source contracts](wasm-source-contracts.md) ·
[Scalar proofs](wasm-scalar-proofs.md) · [Predicates](wasm-spec-predicates.md)

- **Contracts through `&mut`**: for `counter: &mut U64`, `requires *counter < 1000`
  speaks of entry; in an `ensures`, `*counter` is the value at return and `old(*counter)`
  the value on entry (fields as `(*p).left` or `p.left`, a Vec's length as `v.len()`). A
  caller learns the `ensures` as facts about the place it lent and forgets everything
  else about that place; what it did not lend keeps what was known. `old` is refused
  outside `ensures` and loop invariants, and a function returning `&mut` takes no
  contract. [Contracts through `&mut`](wasm-scalar-proofs.md#contracts-through-mut) ·
  `tests/fixtures/mut-contracts/`
- `pure fn` limits authority through parameters, including nested capabilities.
  It can compute and trap. [Purity](wasm-capabilities.md#pure-fn)
- `nopanic fn` checks that the function and what it calls cannot trap from
  the operations they use, taking admitted proofs into account. Resource
  exhaustion is a separate runtime limit. [Trap analysis](wasm-traps.md)
- `unreachable` explicitly traps if execution reaches it. A supported scalar
  proof must show that path is impossible. [Unreachable paths](wasm-unreachable.md)

When a scalar proof covers the relevant operations, the Wasm emitter can omit
overflow or bounds checks. The native emitter can omit proved bounds checks
and checks on slice accesses that the source checker establishes are in range.
For example, after rejecting `i > bytes.len() || bytes.len() - i < 8`,
a scalar proof can cover `bytes.read_le64(i)`. A second word read at an
independent offset keeps its runtime checks unless it has its own evidence.
A `nopanic` promise requires both reads to be safe. Unchecked allocation
operations always require proof of their memory obligations.
[Native lowering rules](native-backend.md#supported-operations-and-trust-boundary)

### Checking execution effects

Write `noalloc`, `noblock` or `noreentry` after a function or trait
method result to guarantee the corresponding property. Combine them
with spaces. On a callback type, write them after any `nosuspend` bound.

```witchy
fn render(sample: U64, filter: fn(U64) -> U64 noalloc) -> U64 noalloc:
    return filter(sample)
```

The first `noalloc` requires the caller to supply a callback that cannot
allocate. The second covers the entire body of `render`, including its
cleanup. A trait method promise applies to every implementation. Through
a type parameter, rely only on the promises the bound makes available.
For example, a callback parameter with no promise could allocate, even
if today's callers all supply functions that do arithmetic alone.
When a generic caller promises `noblock`, its callee's fallback and
each specialization must uphold that promise. Even a [single blocking
case](../tests/fixtures/source-effects/case-blocking.refused.wy)
can invalidate it.

The same rule applies to a [borrowed dynamic view](../tests/fixtures/source-effects/view-promises.wy).
Each method has its own promises. Passing the view through a generic
helper or a static extension preserves those limits. A call on a
[concrete receiver](../tests/fixtures/source-effects/view-concrete.wy)
can have stronger guarantees. In an effect report, `dynamic method
permission` marks an effect the interface allows even when every current
implementation happens to avoid it.

In [this extension](../tests/fixtures/source-effects/extension-promises.wy),
`More.answer` calls `Meter.value`. Both methods promise `noalloc`,
`noblock` and `noreentry`. The same helper accepts a `Reading` or a
borrowed `dyn Meter`. If you [remove `noblock` from `Meter.value`](../tests/fixtures/source-effects/extension-noblock.refused.wy),
the compiler refuses `More.answer` even though `Reading.value` only
reads a field. Every implementation of `Meter` can use the default.

On a [cycle of generic calls](../tests/fixtures/source-effects/recursive-method.wy),
pass the type parameters through unchanged. Passing a
[wrapper around a parameter](../tests/fixtures/source-effects/recursive-method.refused.wy)
would require a new type on each turn. The compiler checks this
rule before following the effects of calls around the cycle.

Follow a guard through a [pair of recursive helpers](../tests/fixtures/source-effects/recursive-quiet.wy).
The helper that returns with the guard still live calls its disposer.
Incrementing a borrowed counter there keeps all four promises. The
example prints `1` for the cleanup count, then `42` for the result.
Changing the disposer to [write to the console](../tests/fixtures/source-effects/recursive-cleanup.wy)
still permits `noreentry`, but the host write can block and its memory
use is unknown. Neither [`noblock`](../tests/fixtures/source-effects/recursive-noblock.refused.wy)
nor [`noalloc`](../tests/fixtures/source-effects/recursive-noalloc.refused.wy)
is then available. A [method that may pause](../tests/fixtures/source-effects/recursive-pause.refused.wy)
also prevents the call through the first helper in `nosuspend`.

Run `witchyc native-effects FILE` for the local native target or
`witchyc wasm-effects FILE` for Wasm. Both commands list each reachable specialization, the
authority its parameters can carry, and a shortest call path to each modeled
effect. They select the corresponding `static if` branches and pointer width
before checking source permissions, selected proofs, purity and trap promises. The report describes possible execution
before native argument elimination. For example, a function can hold an
allocator without requesting storage.

Use the instance name printed in the report to check one promise. Quote
generic names in the shell.

```sh
witchyc wasm-effects --check 'two<Memory>' nosuspend tests/fixtures/effects/readers.wy
witchyc wasm-effects --check halves noalloc tests/fixtures/tokens/returned-halves.wy
```

| Promise | What prevents acceptance |
|---|---|
| `noalloc` | A possible allocation request, task storage creation or unknown runtime or host allocation |
| `noblock` | A potentially blocking host operation, including synchronous file reads and polling |
| `nosuspend` | A possible pause of the current task |
| `noreentry` | Running another task through a step |

An unresolved call prevents all four promises. A spawn evaluates its
arguments now and lists its entry separately. The body runs later.
Stepping a task runs other code that can block or allocate. Its pause
returns a token to the caller. This permits `nosuspend` on `Task.step`
while ruling out `noreentry`, `noblock` and `noalloc`. In the
[nested example](../tests/fixtures/tasks/nested.wy), `main` can step
the outer task without pausing itself. The outer task explicitly calls
`pause` and therefore fails the same check.

Ordinary statically resolved callbacks
contribute their own effects, as does cleanup on scope exit. A release alone
is compatible with `noalloc`. That check covers modeled guest and runtime
requests and conservatively refuses host calls. It gives no bound on stack
space, startup costs, allocator internals or OS bookkeeping. None of these
checks establishes termination.

A region name such as `local 0` belongs to the last function in its witness
path. A mutable buffer passed to the host can be read or written. Heap writes
include changes to initialization. Moving a prefix reads and invalidates the
source and writes the destination. Copying it leaves the source initialized.
A byte view of borrowed text keeps the source region. Forming a substring
can read bytes to check UTF-8 boundaries. Region names are diagnostic and
establish no alias guarantees.

## Sealed types and invariants

```
sealed type Ring<T: Any + Discard>:
    slots: Vec<Option<T>>
    head: U64
    count: U64
    capacity: U64
    invariant head < capacity
    invariant count <= capacity
```

- **Sealed**: only the file that declares the type names its fields, builds a value
  (`Ring(slots: ..., head: 0, ...)`) or takes one apart. Other files hold values and call
  the type's `pub` functions.
- **`invariant CLAUSE`** says what is true of the plain fields (numbers, `Bool`s, which
  variant a field holds) of every value. Each function in the file that takes one may
  assume it; each that builds one or writes a field through `&mut` is proved, by the Lean
  kernel, to leave it true at every `return`. A clause that does
  not prove is refused by name: ``not proved: the invariant `count <= capacity` ...``.
- **`invariant when PATTERN = field:`** states clauses for the values in which `field`
  is that variant (`when Some(job) = held: id >= 1`).
- **What the defining file may do while the invariant is broken**: between two field
  writes through a `&mut` parameter the value is used only through its fields; it is not
  lent whole, copied, or passed to a method until the invariant holds again.
- **A field the invariants do not read can be lent**: in the type's own file, in a function
  proved over numbers, `(*ring).slots.at_mut(i)` keeps a `&mut` into `slots` while `head` and `count` stay proved, because no clause names
  `slots`. A field an invariant reads (as a value or as a `when` subject) is written
  directly, never through a kept reference (`tests/fixtures/sealed-storage/`;
  [wasm-references.md](wasm-references.md)).
- **`invariant forall i in (0, items.len()): CLAUSE`** says the clause of every element of a
  `Vec` field: `forall i in (0, spans.len()): spans[i].start + spans[i].len <= bytes.len()`.
  The clause reads number fields of `items[i]` and of the type itself. It is shown after every
  call that changes the elements (`push_mut`, `v[i] = x`, `set`, `swap`, `take_last_mut`) and
  every change to a field it reads, and is a fact wherever an element is read (`items[i]`,
  `items.at(i)`, a slice from `items.as_slice()`), so a read through a stored offset needs no
  range test. A value is built with the field empty; a field that bounds the elements may
  grow and not shrink ([proposal-element-invariants.md](proposal-element-invariants.md),
  `tests/fixtures/element-invariants/`).
- **A clause may read a number through a method of a field** (`invariant items.len() ==
  capacity`, `ensures queue.items.len() == ...`) when the method's body is one `return` of a
  field of its receiver (`Vec.len` returns `length`): the proof reads it as that field. Such a
  field may also be lent for good to a call whose result cannot reach that number by its
  signature (`(*q).items.at_mut(i)` answers a `&mut T`, never a `&mut U64` into the header):
  the length stays what the callee's `ensures` says (`at_mut`, `set`, `swap`, `exchange`,
  `trade`, `swap_through` and `v[i] = x` keep it), and anything that changes it (`push`, `pop`,
  `truncate_mut`, `clear_mut`, exchanging the whole Vec) is followed or forgotten, so the
  invariant is shown again at each `return` (`tests/fixtures/sealed-storage/len-*`,
  `ring-length.wy`, `pq.wy`). A clause outside the vocabulary is refused at its own line,
  saying which construct it is.
- **An owner in a field is assigned** (`(*lease).held = Some(job)`) where the proof
  shows what was there holds no owner, which is what a `when` clause is usually for; and
  a value proved to hold none is ended with `memory.vacant(value)`
  ([wasm-exchange.md](wasm-exchange.md), [wasm-scalar-proofs.md](wasm-scalar-proofs.md)).

## Rules met in the first hour

- **A name is bound once in its scope.** `let x = ...` where an `x` is already in scope is
  refused, in a nested block and in a `match` arm too (two arms may each bind `name`; an arm
  may not bind a name the function already has). `_` is the exception: it names nothing.
- **A `Result` is not dropped.** A call that gives a `Result` is handled (`match`,
  `let Ok(v): T = ... else Err(e):`, `if let`), passed on with `?`, or ignored in so many
  words: `let _ = risky()`. Left as a statement it is refused (`result/dropped.refused.wy`,
  `result/ignored.wy`). `let _ =` disposes of disposable owners. Resources requiring an explicit finish must still be handled.
  The appends of `String` (`push`, `push_text`, `push_u64`, `push_format`, ...) and
  `Vec.reserve_mut` answer `Result<(), U64>`, so they are held to this rule: `Err(1)` is no
  room, `Err(2)` an argument that was refused (not a scalar, an end inside one). In a function
  that returns `Result<_, U64>`, `text.push_text(a, "x")?`; elsewhere `if let Err(_) = ...:`.
  `.is_ok()` and `.is_err()` (`import string` brings them) read well in a condition and cost
  a call on a reference each, about twenty instructions: use a `match` or `if let` in a loop.
  `Vec.set`, `swap` and `exchange` answer `Result<(), U64>` too (`Err(1)`: not an element).
  Where the index is known to be one, write `items[i] = value`, which stops the run if it
  is not.
- **`console.line` takes a `&str`, `console.print` a format.** `console.line("done")` writes
  the text and a newline; `console.print("total ${n}")` writes anything with `${...}` in it,
  and a newline; `print_int`, `write` and `write_string` are the pieces
  ([library-text.md](library-text.md)).
- **After a nested pattern, the outer variant still needs its arm.** `Ok(Some(v)):` and
  `Ok(None):` do not cover `Err`: write `Err(_):` (or `Err(e):`) as well, or a `_:` arm.
  `Variant(_)` is refused where the value holds an owner, which has to be named and closed.
- **`using name = value:` has no `else`.** It closes `name` at the end of the block; to
  handle a failure first, take the value out with `let Ok(name): T = ... else Err(e):`.
- **A value that holds references is opened like any other**: `let Pair(left, right) = pair`,
  and `Two(a, b):` in a `match`. Each name that holds a reference keeps what the whole value
  borrowed until that name's last use (`views/opened.wy`, `views/variant-two-spans.wy`).
- **Methods and functions that need an import of their own.** A type's file gives its core
  methods; the rest are added by other modules, and the refusal names the module to import:

  | Wanted | Import |
  |---|---|
  | `text.span()`, `Span`, `write_span`, `get_by_span` | `span` |
  | `find_text`, `slice`, `parse_u64`, `push_u64`, `equals_text` on a `String` | `text` |
  | `replace(&mut place, next)` | `replace` |
  | `value.discard()` on numbers, `Vec<T>`, `HashMap`, and `using` | `discard` |
  | `sort`, `before`, `Order` | `sort` |
  | Operators on your own types (`Add<Rhs>`, `Div<Rhs>`, `Neg`, `BitAnd<Rhs>`, `Index<I>` and the rest) | `ops` |
  | `Ord`, `Ordering`, `cmp` | `order` |
  | `Some`/`None` helpers (`take`, `is_some`) | `option` |
  | `min`, `max` and other number helpers | `int` |

## Package tests

Run `grimoire test .` from a package with a `test.wy`. A `test fn` declares a
case in a selected test module. Cases can return `Result<(), Failure>` and
use `?` with helpers from `import testing`. A preceding `using provider` can
select a fixture provider. `always test fn` declares a case that runs every time,
where an unchanged case that passed is otherwise [skipped](../../grimoire/docs/package-tests.md#running-only-what-changed).
A suite can also expose inputs in
`main(tests: Tests, grants: TestGrants)`, as in the outcomes fixture, which
offers a value for the cases that ask for `input: U64`.

Test helpers can declare a caller-site parameter as
`site: U64 = source_site()`. A direct call can use the default or supply a
named site such as `source_site("nonzero")` for diagnostics.
[Inputs and assertion example](../tests/packages/outcomes/test.wy) ·
[Assertion helpers](../library/wasm-testing.wy)

## Feature index

The index lists implemented language and library surfaces. Host grants and
lowering coverage vary by target. See [native coverage](native-backend.md#supported-operations-and-trust-boundary)
and the [Wasmtime host](wasm-production-build.md).

| Feature | Guide or example |
|---|---|
| Numeric widths, checked conversions, bitwise operations, signed numbers, and F64 | [Numbers](#values), [bits](wasm-bits.md), [signed](wasm-signed.md), [F64](wasm-f64.md) |
| Module constants, `const fn`, temporary allocation and frozen slices | [Constants](wasm-constants.md), [digit parser](../tests/fixtures/static-eval/digits.wy) |
| Literal defaults, argument labels and caller-site defaults | [functions](wasm-functions.md), [package tests](#package-tests) |
| Type arguments written at a call (`zero<U64>()`, `value.method<Bool>(x)`) | [Generic functions](wasm-generic-functions.md#type-arguments-written-at-a-call) |
| Generic functions and records, the kind `Any`, `T: 'static`, type arguments that borrow (a view, a closure or generator that borrows, a sum that holds a reference), trait bounds, associated types with lifetimes (`type Item<'a>`), `impl Trait`, and blanket implementations | [Generic functions](wasm-generic-functions.md), [generic records](wasm-generic-records.md), [traits](wasm-traits.md), [type arguments that borrow](wasm-views.md#a-view-as-a-type-argument) |
| U64 and Bool parameters, defaults, inferred array lengths and checked linear sizes | [Const parameters](wasm-const-generics.md) |
| Bounds on data declarations, aliases, qualified projections, associated constants and output defaults | [Traits](wasm-traits.md#constructed-receivers-in-data-and-impl-declarations), [constants](wasm-generic-functions.md#associated-constants) |
| Families with type, lifetime and const arguments, higher-ranked lifetime bounds and opaque results | [Families](wasm-generic-functions.md#associated-families-with-type-and-constant-arguments), [lending](wasm-generic-functions.md#a-bound-for-every-step), [opaque aliases](wasm-generic-functions.md#giving-an-opaque-result-a-name) |
| Record and sum rows, named scalar refinements | [Rows](wasm-generic-functions.md#rows-of-fields-and-tags), [refinements](wasm-generic-functions.md#named-ranges-and-nonzero-values) |
| Borrowed dynamic views and static extension methods, exact and structural specialization | [Dynamic interfaces](wasm-generic-functions.md#borrowing-a-dynamic-interface), [concrete cases](reference-dispatch.md#choose-a-body-after-substitution) |
| Traits with type parameters and associated types, several impls of one trait for a type chosen by the trait's arguments, and lifetimes on a trait's method | [Traits](wasm-traits.md) |
| Methods, equality, ordering, and operators through traits with an `Output` | [Methods](wasm-methods.md), [traits and operators](wasm-traits.md#operators) |
| Nominal records, aliases, tuples, structural records, sums, and anonymous unions | [Data types](#records-sums-and-tuples), [sums](wasm-sums.md), [anonymous unions](wasm-unions.md) |
| Target and generic constant branches with `static if` | [Target selection](wasm-derive.md#target-selection-in-ordinary-code), [generic arms](wasm-const-generics.md#selecting-an-arm) |
| Derives, imported recipes, `by:` and `for:`, and compile-time iteration over fields and variants | [Derive recipes](wasm-derive.md#recipes-from-a-module), [sum recipe fixture](../tests/fixtures/derive/recipe-variants.wy) |
| `HashKey`, `Equivalent<K>`, and query types by reference | [Key law](wasm-derive.md#the-key-law), [KeyMap](library-collections.md#import-keymap-librarywasm-keymapwy) |
| Match guards, nested patterns, `if let`, `while let`, conditional expressions, and value-producing blocks | [Sums and matching](wasm-sums.md), [value-producing blocks](wasm-choose.md) |
| `Result` and `Option`, refutable `let`, and propagation with `?` | [Results](wasm-results.md), [matching](wasm-sums.md), [propagation fixture](../tests/fixtures/try/chain.wy) |
| Ranges, `for`, `Iterator`, `LendingIterator`, `Walk` and `WalkMut`, `enumerate`, `break`, `continue`, and iteration loans | [Iteration](wasm-iteration.md), [iterator fixtures](../tests/fixtures/iterators/) |
| `map` and `filter` over any `Iterator` (`import iter`). `map`'s function may give a reference; `filter`'s items are copied values, `filter_owned`'s owners with `Discard`; an adapter holding a capability closure is stepped where it is made | [Adapters](wasm-iteration.md#map-and-filter), [library reference](library-collections.md) |
| Moves, `Discard`, `using`, owner records (one that also borrows keeps its loans to its disposal), exchange, and proved vacant assignment | [Owners](#owners), [discard](wasm-discard.md), [using](wasm-using.md), [exchange](wasm-exchange.md) |
| Shared and unique references, references to values that hold references at any depth (`&'a Node<'a>`, `Option<&'a Node<'a>>` fields, writes through them), lifetimes (`'a`, `'static`, `'a: 'b`, `T: 'a`, `for<'a>`, elision), result borrowing by variant, owners with no name, view receivers, and evaluation order | [References](wasm-references.md), [borrow order](wasm-borrow-order.md) |
| Values made in place and never moved (`impl !Move`, `T: ?Move`, `memory.try_box_with`, `memory.address`) | [Values that never move](wasm-references.md#values-that-never-move-move), [the wait queue](wasm-scheduler-waiters.md), [fixtures](../tests/fixtures/immovable/) |
| Records whose fields borrow a sibling's heap contents (`'self.field`), and `StableDeref` | [Self-borrowing records](wasm-references.md#a-record-that-borrows-its-own-field), [`StableDeref`](library-stable-deref.md), [fixtures](../tests/fixtures/self-reference/) |
| Arrays, indexed places, slice and sub-slice loans, and views that carry loans | [Indexing](wasm-index.md), [slices](design-slices.md), [views](wasm-views.md) |
| `brand`, `Fresh` issuance, `Brand` inference, restricted escape, and graph nodes and tables | [Brands](#brands-and-scoped-type-identity), [graph API](design-brands.md#the-graph-library), [storage and reuse](design-brands.md#storage-reuse-and-ownership) |
| Pools of values reached by storable, branded ids with 32-bit generations (`import pool`: `Pool<G, T>`, `Id<G>`) | [Pools](library-pool.md), [pool fixtures](../tests/fixtures/pool/) |
| Arenas: values lent `&mut` through `&arena`, disposed of together (`import arena`: `Arena<T>`) | [Arenas](library-arena.md), [arena fixtures](../tests/fixtures/arena/) |
| One aliased structure changed through a single branded token (`import ghost`: `GhostToken<G>`, `GhostCell<G, T>`, `borrow_both`, `swap`) | [GhostToken and GhostCell](library-ghost.md), [ghost fixtures](../tests/fixtures/ghost/) |
| Pointer storage, initialization, and bulk slice copies and fills | [Storage](#typed-storage-and-links), [proved allocation operations](wasm-proof-memory.md), [slice operations](design-slices.md#operations-built) |
| Heap boxes, weak links, and proofs of linked-list membership | [Linked storage](wasm-linked-storage.md) |
| Sealed types, constructor privacy, and representation invariants | [Sealed types](#sealed-types-and-invariants) |
| Function values, inferred closure types, captures, closures used once, `fn` and `once fn` as bounds and as the trait of an impl (several on one type), and `nosuspend` on a function's, impl's or `gen fn`'s type parameter | [Closures](wasm-closures.md) |
| `gen fn`, `yield`, generator methods, nested generators, and generators that hold a sequence or a function value | [Generators](wasm-generators.md) |
| `noalloc`, `noblock`, `noreentry` and `nosuspend` on calls and callbacks | [Checking execution effects](#checking-execution-effects) |
| Tasks, suspension, and `nosuspend` | [Tasks](wasm-tasks.md), [task groups and the scheduler](wasm-task-groups.md), [channel](wasm-channel.md), [task exchange](wasm-task-exchange.md), [HTTP server](wasm-http-server.md), [HTTPS client](wasm-http-client.md), [tasks that borrow](wasm-borrowed-tasks.md), [shared cells](wasm-shared.md), [suspension rules](design-async.md) |
| Parallel work, transfer and sharing | [Threads, scoped slices, worker queues, `!Send` and `!Sync`](parallel.md), [movable tasks and thread channels](cores.md) |
| Contracts, `old`, loop invariants, `assert`, lemmas, named predicates, and guarded clauses | [Contracts](#contracts-and-proofs), [proof models](wasm-proofs.md), [named predicates](wasm-spec-predicates.md) |
| `pure fn`, `nopanic fn`, `tailrec fn`, `unreachable`, and defined runtime traps | [Function guarantees](#contracts-and-proofs), [tail recursion](design-tailrec.md), [tailrec fixtures](../tests/fixtures/tailrec/), [trap diagnostics](wasm-traps.md) |
| Imports, privacy, package graph, and file policies | [Modules](wasm-modules.md), [packages](wasm-packages.md), [capability policy](wasm-capabilities.md) |
| Capability wrappers, grantable policy data, and reviewed grant documents | [Capabilities](wasm-capabilities.md), [grant documents](wasm-capabilities.md#grant-documents) |
| Console, files, network and HTTP, process execution, environment, arguments, time, randomness, crypto, and secrets | [Host grants](wasm-capabilities.md), [files](wasm-files.md), [HTTP](wasm-http.md) |
| Text, owned strings, borrowed spans, interpolation, encoding, and JSON | [Text library](library-text.md), [formats](wasm-text-format.md), [JSON](wasm-json.md) |
| Vec, Deque, Heap, HashMap, KeyMap, sorting, linked lists, and graphs | [Collections](library-collections.md), [linked lists](wasm-linked-storage.md#walking-a-linked-list), [graphs](design-brands.md#the-graph-library) |
| Package test cases, fixtures, and source-site diagnostics | [Package tests](#package-tests) |
| Wasm and native ARM64 execution | [Wasmtime build and launch](wasm-production-build.md), [native coverage](native-backend.md) |

## Limits that remain

These limits bound the compiler's work, the shape of a value, and the Wasm
host's module size. Runtime memory and native frame limits have their own
settings. [Wasm memory limits](wasm-memory-sizes.md) · [Native target](native-backend.md)

| Limit | Value | What to do at it |
|---|---|---|
| Source file | 64 KiB | split the file |
| Whole program (all files) | 1 MiB, 64 files, imports 16 deep | |
| Declarations in a program | 4096 | |
| Record, array, sum and pointee layouts (every instance of a generic type counts) | 4096 | fewer distinct instances |
| Fields of a record | 32 | nest a record |
| Scalar slots in a record, including array fields | 256 | an array of more than 256 bytes uses one slot per group of eight |
| Elements of a fixed array | 1 through 256, plus multiples of eight through 1024 for `U8` | use a `Vec` for other lengths |
| Numbers a sum value holds, every variant's and the tag | 256 | box the large variant, or hold a `Vec` |
| Numbers in a function's parameters, and in its result | 256 each | pass a reference; return through `&mut` |
| Wasm locals outside the frame | 1024 numbers | index a large array in place |
| Nesting of blocks and expressions | about 60 levels | name the inner part |
| Module the engine loads by default | 64 KiB (`--module-bytes`) | |

[Nested references and concrete dispatch](reference-dispatch.md) covers borrowing a slot,
implicit receiver reads, shared projections and exact and structural generic cases.

A closure that holds a capability is not given to generic code as a type argument: the generic
signature would not show what it may do. So an adapter over an adapter whose closure holds one is
refused; step the inner one where it is made
(`iterators/adapter-capability-chained.refused.wy`).

A proved function may take, make and give back a record that holds references, and name what they
point at (`requires *view.n < 100`). A method whose answer the proof should know of, as
`text.len()` of a `Span`, is called once and bound with `let`
([views in proofs](wasm-views.md#proofs)).

## A server with state

`tests/fixtures/net/counting-server.wy` is a whole one: it counts the requests each path has
had and answers with the count. Its shape is the shape of any service that keeps something
between requests:

```
import net
import http

type Counts:                              // the state
    hits: HashMap<String, U64>
    served: U64

fn main(console: Console<Write>, listener: Listener, allocator: Allocator):
    let mut counts = Counts(made, 0)     // owned by main, for the whole run
    let mut buffer = room                // one request buffer, reused
    while serving:
        match listener.accept_blocking():
            Ok(socket):
                let _ = serve(&mut counts, &allocator, &socket, &mut buffer)
                socket.close()
            Err(failure):                 // TimedOut: no one connected in the host's wait
                serving = false
```

One arm for every `Err` is right here only because stopping is what every accept failure
should do. Do not carry the shape to a read: `Err(failure)` on `data.read_text("log")` covers
`NotFound` (start empty) and every other failure (stop, or the next write replaces a file that
was only unreadable). Match `NotFound` by name and treat the rest as a failure.

- **The state is `main`'s, lent `&mut` to one request at a time.** Nothing is global; a
  function that is not given `&mut Counts` cannot change it, and one not given the `Socket`
  cannot answer.
- **`serve` reads until `http.has_head` says the head is whole**, with `socket.read_some`
  into the buffer, and returns `Result<U64, NetError>` so `?` carries a failed read out.
- **`http.request_on(socket, bytes)` parses the request and checks its `Host`** against the
  listener the run granted; its `Err` is the status to answer (400 or 421). A server that
  uses `http.request` alone answers under whatever name the client used.
- **The parts of the request are `Span`s into the buffer**: nothing is copied until a key is
  kept (`get_or_insert` makes the `String` key only for a path not seen before).
- **The reply is built in a `String` and sent with `socket.write_all`**; each `Result` is
  handled or ignored in so many words.
- **Run it** with a grant for each of `main`'s parameters:
  `witchy-wasmtime-host server.wasm --output --allocator --listen=127.0.0.1:8080`. Output is
  shown when the run ends unless the launcher streams it; the run's budgets (`--net-bytes`,
  `--deadline-ms`, fuel) are per run, so a long-lived server raises them
  ([wasm-capabilities.md](wasm-capabilities.md)).
- For one task per connection under a runtime (`Runtime.new`, `block_on`, `listener.accept()`
  in a task), see `examples/echo/tasks.wy` and [wasm-tasks.md](wasm-tasks.md); `import net` no longer leaves too little room for it.

