# `for`

```
for index in 0..count:
    total += index

for name in &names:
    console.print_int(name.byte_len())
```

`for i in a..b:` counts from `a` up to but not including `b`, in `U64`; `for i in
a..=b:` includes `b`, and stops by comparing with `b`, so a range ending at the largest U64
ends (`loops/inclusive.wy`). Both ends are evaluated once. A loop over `a..=b` takes no
invariants, and a generator counts with `a..b` only (`loops/inclusive-invariant.refused.wy`,
`generators/inclusive.refused.wy`).

What else a `for` goes over is decided by the traits the type implements, never by the
names of its methods. Three traits are the language's, in every file with no import:

```
pub trait Iterator:
    type Item: Any
    fn next(self: &mut Self) -> Option<Self.Item>

pub trait LendingIterator:
    type Item<'a>: Any where Self: 'a
    fn next<'a>(self: &'a mut Self) -> Option<Self.Item<'a>>

pub trait Walk:
    type Item: Any
    fn at(self: &Self, index: U64) -> Result<&Self.Item, U64>

pub trait WalkMut:
    type Item: Any
    fn at_mut(self: &mut Self, index: U64) -> Result<&mut Self.Item, U64>
```

An `Iterator`'s item does not borrow the iterator: two items are held at once, and one is
kept after the next is asked for. An item that is a reference names, in the impl, what it
borrows (`impl<'a> Iterator for Cells<'a>: type Item = &'a U64`), never the iterator
itself (`iterators/view.wy`). A `LendingIterator`'s item borrows the iterator for one step
(`Item<'a>`, a generic associated type): it is in use only until `next` is asked again. A
`for` over one ends each item's loan at the end of the body, so the body may use it and the
next step may change the sequence (`iterators/lending-for.wy`, `lending-two-held.refused.wy`). A generator that holds an owner
and yields references into it is a `LendingIterator`
([wasm-generators.md](wasm-generators.md)). One is given where an `Iterator` is asked for
(`map`, `filter`, generic code) is refused, naming the difference
(`iterators/lending-generator-map.refused.wy`). Generic code names a lending item where it
uses it, with the lifetime of the `&'a mut` it comes from: `fn first<'a, I:
LendingIterator>(it: &'a mut I) -> Option<I.Item<'a>>` (`iterators/lending-named.wy`). A bound
does not bind it to a type parameter (`LendingIterator<Item = R>`): each item borrows its own
step, which one `R` cannot say, and that is refused as Rust refuses it ("missing generics for
associated type", `iterators/lending-binding*.refused.wy`).

`Option` (`Some(T)` or `None`) is the language's type too; `import option` gives its
methods. A program declares no trait or type of these names
(`iterators/declares-*.refused.wy`).

| Written | The type | What happens |
| --- | --- | --- |
| `for i in a..b` | U64 ends | counts; no value is made |
| `for x in sequence` | `Iterator` | the loop takes the value and steps it |
| `for item in &c` | `Walk` | `c.at(0)`, `c.at(1)`, ... until `Err`; `item` is `&Item` |
| `for item in &mut c` | `WalkMut` | `c.at_mut(0)`, ... ; `item` is `&mut Item` |
| `for item in c` | `Walk`, not `Iterator` | as `&c`: nothing is taken out |
| `for item in move c` | `IntoIterator` | the loop takes `c` and steps `IntoIterator.into_iter(c)` |
| `for item in c` | `IntoIterator` alone | the same |
| any of them | an array, a slice | by index (below) |

A type that fits none is refused, and the refusal names the trait: a type with a method
`at` and no `impl Walk` is told to write one, and so for `at_mut` and `next`
(`iterators/at-no-walk.refused.wy`, `at-mut-no-walk-mut.refused.wy`,
`cursor-form.refused.wy`, `for/no-at.refused.wy`).

## A container by value: `IntoIterator`

```
pub trait IntoIterator:
    type Iter: Any
    fn into_iter(self: Self) -> Self.Iter

for ticket in move seats:      // seats: Vec<Ticket>
    keep(ticket)
```

`IntoIterator` is the language's fourth trait here, in every file that names it.
`for item in move c` takes the container and steps what `IntoIterator.into_iter(c)` makes
of it, so each item is the loop's own, an owner too, and `c` is gone afterwards
(`into-iter/own.wy`, `used-after.refused.wy`). The `move` is what says so: `for item in c`
on a type that is walked still walks it and takes nothing, as before. Only a type that is
neither stepped nor walked is taken with no `move`.

What `into_iter` makes is an `Iterator` (`not-iterator.refused.wy`); a type with no impl is
refused, naming the trait (`no-impl.refused.wy`). Generic code says it with a `where`
clause on the associated type:

```
fn total<C: Any + IntoIterator>(items: C) -> U64 where C.Iter: Iterator<Item = U64> + Discard:
    for item in move items:
        ...
```

`import iter` implements it for `Vec<T>`: `VecItems<T>` owns the items and gives them
first to last; leaving the loop early discards those not yet given, as any sequence a
`for` holds is discarded (`into-iter/vec.wy`).

## Chained methods

```
import iter

let total = (0..100).filter(fn(n: U64) -> Bool: n % 3 == 0).map(fn(n: U64) -> U64: n * n).take(5).fold(0, fn(sum: U64, n: U64) -> U64: sum + n)

for pair in squares(9).enumerate():       // (index, item)
    ...
```

`import iter` declares `trait Iter: Iterator`, implemented for every `Iterator`: a range, a
generator, a type with a `next` of its own, generic code's `I: Iterator`. Its methods have
type parameters of their own, so each is the trait's one function
([wasm-traits.md](wasm-traits.md#methods-with-type-parameters-of-their-own)); a type does
not write them, and a type with a method of one of these names keeps its own.

Adapters make a sequence from a sequence. Each holds its source (and its function) and
asks for an item only when it is asked for one; each is also a function, `map(source, f)`.

| Method | The sequence it makes |
| --- | --- |
| `map(f)` | `f(item)` for each item |
| `filter(keep)` | the items `keep` says yes to |
| `enumerate()` | `(index, item)`, counted from 0 |
| `take(count)`, `skip(count)` | the first `count` items; those after them |
| `take_while(keep)`, `skip_while(drop)` | the items up to, or from, the first the function says no to |
| `step_by(step)` | the first item and every `step`th after it |
| `chain(second)` | this sequence's items, then `second`'s |
| `zip(second)` | `(left, right)` in step, until either ends |
| `inspect(look)` | each item, after `look` has seen it |

`filter`, `skip`, `take_while`, `skip_while`, `step_by` and `inspect` pass over items they
do not hand on, so their items are copied values: numbers, references, copied views.
`filter_owned(source, keep)` is the one for owners. `zip` discards an item of the first
sequence that has no partner, so those items have `Discard`.

Consumers step the sequence to its end, or to an answer, and dispose of it, so the
sequence has `Discard` (a range and a generic generator over a `Discard` source do;
`iterators/chained-consumer-undisposed.refused.wy`).

| Method | Gives |
| --- | --- |
| `fold(start, f)` | `f(f(start, first), second)` and so on |
| `for_each(f)` | nothing: `f(item)` for each |
| `count()` | how many items there were |
| `any(f)`, `all(f)` | whether `f` says yes to some item, to every item; asked no further than the answer |
| `find(f)` | the first item `f(&item)` says yes to |
| `position(f)` | where the first item `f` says yes to is |
| `last()`, `nth(index)` | the last item; the item at `index` |
| `collect(&allocator)` | `Ok(Vec)` of the items in order, or `Err(1)` where the allocator refused |

`count`, `find`, `last`, `nth` and `collect` discard the items they pass over or cannot
keep, so those items have `Discard`. A consumer's function is a closure that holds
numbers and shared references; an adapter's may hold more, since the adapter keeps it
([wasm-closures.md](wasm-closures.md)). A function that does not take the sequence's
items is refused, naming what it was given
(`iterators/chained-function-other-item.refused.wy`), and a type that is not an
`Iterator` has none of the methods (`chained-not-iterator.refused.wy`).
`iterators/chained.wy` runs each of them.

## Walking a container: `Walk` and `WalkMut`

```
impl Walk for Shelf:
    type Item = U64
    fn at(self: &Shelf, index: U64) -> Result<&U64, U64>:
        if index < self.used && index < 4:
            return Ok(&self.items[index])
        return Err(1)
```

`for item in &shelf:` asks `at` for each position from zero and stops at the first `Err`.
The library's `Vec`, `Deque` and `Span` implement `Walk`; `Vec` implements `WalkMut`.
Generic code bounds by the trait: `fn total<C: Walk<Item = U64>>(c: &C) -> U64`, with
`C: Any + Walk<Item = U64>` where the container may be an owner such as a `Vec`
(`iterators/walk.wy`).

The loop variable is a `let`. The container is lent until the last use of the variable in
the loop body, by the ordinary rule for references (`docs/wasm-references.md`). After that
the body may change the container; the next step asks `at` again, so a loop over a
shrinking or growing container is still safe.

`for x in &grid[0]`, where the element that `grid`'s `index` gives owns something (a `Vec`
in a `Vec`): the element is lent once, before the loop, and walked through that reference,
so `grid` is lent for the whole loop. `&mut grid[1]` changes the element in place
(`for/element-of-owners.wy`, `element-of-owners-changed.refused.wy`). An element of an
element, `&deep[0][1]`, is lent through each container's `cell` in turn
(`deep.cell(0).cell(1)`), shared or unique, in a `for` or a `let`
(`for/element-nested.wy`, `element-nested-lent*.refused.wy`).

## Stepping a sequence: `Iterator`

```
type Countdown:
    from: U64

impl Iterator for Countdown:
    type Item = U64
    fn next(self: &mut Countdown) -> Option<U64>:
        if self.from == 0:
            return None
        self.from -= 1
        return Some(self.from)

for left in Countdown(3):
    console.print_int(left)
```

`for x in e:` over an `Iterator` is

```
let mut sequence = e            // hidden; moved in, or copied where the type is Copy
let mut more = true             // hidden
while more:
    match sequence.next():
        Some(x):
            body
        None:
            more = false
```

`e` is evaluated once and the loop owns the value. Where the loop ends, by its end, `break`,
a `return` or a `?` in the body, the sequence is disposed of as any local is at the end of
its scope: exactly once, through its `Discard` if it holds an owner
(`iterators/owning.wy` prints from one on each way out). A sequence that holds an owner and
has no `Discard` is refused, with the advice to bind it and step it by hand
(`owner-no-discard.refused.wy`). `break`, `continue` and invariants are as in a `while`
(`iterators/plain.wy`, `invariant.wy`). There is no position form: an iterator gives
items, and `for index, x in` over one is refused (`position.refused.wy`), as is
`for x in &sequence` (`by-reference.refused.wy`).

An iterator may be a view: a record that holds a reference into a container, whose items
are references (`type Item = &U64`). The container is then lent for the whole loop, since
the loop's sequence holds the reference, and is the program's again after it
(`iterators/view.wy`, `container-changed.refused.wy`). An item that holds a reference
keeps the sequence lent, uniquely, until the item's last use, as any result of a
`&mut self` method does, unless the iterator's `next` says where its items come from. So
an item of a generic iterator (`I: Iterator`) is not kept across the next step and not
returned from the function (`item-held.refused.wy`): `Iterator.next` names no lifetime,
since an iterator may own what it gives out. An iterator that is a view over something else
names the view's lifetime in its items, `fn next(self: &mut Words<'t>) -> Option<Span<'t>>`
([wasm-references.md](wasm-references.md#what-was-read-out-of-a-view)): `Words`, `Lines` and
a generator that holds no owner do. Their items borrow from the text or the container, are
kept across steps and returned, and keep that source lent (`item-kept.wy`,
`item-returned.wy`, `item-outlives-text.refused.wy`).

Generic code takes any sequence, and steps it with `for` or by `next()`:

```
fn sum<I: Iterator<Item = U64>>(source: I) -> U64:
    let mut total: U64 = 0
    for n in source:
        total += n
    return total

sum(squares(3))      // a generator
sum(0..5)            // a range
sum(Countdown(4))
```

A sequence that holds a reference is bounded `I: Iterator<Item = &'a U64>`, with `'a`
declared on the function (`fn sum<'a, I: Iterator<Item = &'a U64>>`, `iterators/generic.wy`).
A bound's lifetimes are not elided: `Iterator<Item = &U64>` or `Iterator<Item = Span>` is
refused ("missing lifetime specifier", `lifetimes/bound-elided-*.refused.wy`).

### Ranges as values

`a..b` and `a..=b` written as a `let` value or a call's argument are values of the
language's `Range` and `RangeInclusive` (records of numbers), which implement `Iterator`
with `Item = U64`. A `for i in a..b` still counts directly and makes no value. A program
that writes a range as a value declares no `Range` of its own (`range-own.refused.wy`).

### The library's iterators

`HashMap.entries()` and `KeyMap.entries()` give a view whose items are `&Entry<K, V>`;
`Span.words()` and `Span.lines()`, `String.chars()`, a graph's `neighbors` and the test
runner's case list are iterators. A map is lent while its entries are walked; to change it
while walking, count over its slots (`for slot in 0..map.capacity():` with
`map.entry(slot)`, `hashmap/walk.wy`).

## `map` and `filter`

```
import iter

for x in map(evens(&numbers), fn(n: U64) -> U64: n * by):
    ...
for x in filter(map(0..10, fn(n: U64) -> U64: n * by), fn(n: U64) -> Bool: n > 50):
    ...
console.print_int(sum(map(Countdown(4), fn(n: U64) -> U64: n + 1)))
```

`map(source, f)` gives `f(item)` for each item of a sequence; `filter(source, keep)` gives
the items `keep(item)` says yes to. One of each is in the library (`library/wasm-iter.wy`),
for every source: a generator over a borrowed container, a range, a type with a `next` of
its own, another `map` or `filter`. Each is a `gen fn` that holds its source and its
function ([wasm-generators.md](wasm-generators.md#a-sequence-or-a-function-as-an-argument)),
so each is an `Iterator` itself: a `for` steps it, generic code takes it, `next()` asks it
for one item. Nothing is computed until an item is asked for
(`iterators/map.wy`, `filter.wy`, `adapters-chained.wy`).

```
pub gen fn map<R: Any, I: Any + Iterator, F: Any + fn(I.Item) -> R nosuspend>(source: I, f: F) -> R
pub gen fn filter<T, I: Any + Iterator<Item = T>, F: Any + fn(T) -> Bool nosuspend>(source: I, keep: F) -> T
```

- **The source** may own something and may hold references. What it borrows stays lent
  while the adapter is in use, and the adapter is disposed of with its source where its loop
  ends, at `break`, and when it is dropped unused or half-way, once each
  (`adapter-owning.wy`, `map-changed.refused.wy`, `map-closed.refused.wy`). It is
  `Discard` for generic code when its source and its function are; a closure is not, so
  generic code that takes `I: Any + Discard + Iterator` is given one over an owning source
  with a function value of a type that implements `Discard`.
- **The function** is called with the item as the source gives it, a reference or a copied
  view too. It may be a closure that captured numbers, shared references or a copied view,
  or one that took over a capability, which `wasm-caps` then reports for `iter` through
  the type argument (`adapter-capability.wy` and its policy). An adapter holding such a
  closure is stepped where it is made and is given to no other generic code
  (`adapter-capability-chained.refused.wy`). The function does not pause: `next` does
  not, so its type is bounded `nosuspend`, and a closure that may pause is refused where
  it is given, as needing "a type whose methods never pause" (`map-pauses.refused.wy`).
- **What `map` gives** may hold a reference: what an item borrows, given back by the
  function, or what the function holds (`map-references.wy`, `map-reference.wy`); it keeps
  the source's loans while it is held (`map-reference-outlived.refused.wy`,
  `closures/map-captured-freed.refused.wy`). **What `filter` gives** are the source's own items, each
  copied to ask about it and then handed on: numbers, references into what the source
  borrows, copied views; not owners (`filter-owner.refused.wy`). Owners go through
  `filter_owned(source, keep)`, whose `keep` is asked by reference (`fn(s: &String) ->
  Bool`) and which discards an item it does not keep, so the items have `Discard`
  (`closures/view-parameter.wy`). The two are not one function: a copied view need not
  have `Discard`, and an owner cannot be copied to ask. An item that is a
  reference keeps the adapter lent while it is in use, so two are not held at once
  (`filter-two-items.refused.wy`).

A `for` over a `map` or `filter` is written around its source's loop, a counting loop for
`a..b`, a generator run in place, another adapter's loop or a type's own `next()`:

```
for x in filter(map(0..n, f), keep):        let f' = f; let keep' = keep
    body                             is      for item in 0..n:
                                                 let y = f'(item)
                                                 if keep'(y):
                                                     let x = y
                                                     body
```

`break` and `continue` are the source loop's; nothing is stepped through `next()` and no
adapter record is made. This is done for any `gen fn` whose body is one `for item in
source:` over a parameter, yielding a value or yielding under an `if`, where the value and
the test name only the item and the other parameters (`inline_generator.rs`, `adapt`).
The loop as written is still what is judged: it is checked first with an empty body, so
the call meets its bounds, and its calls are kept, so `nosuspend` and `wasm-caps` judge the
adapter as given (`map-pauses.refused.wy`). A source that a call does not make (a borrowed
container a generator walks) is bound for the whole loop, as the adapter would hold it
(`adapter-walk-changed.refused.wy`). Where the rewritten loop is refused, the loop as
written is checked and stepped, so the rewriting never changes what is accepted. Arguments
other than a source a call makes are names, references to names, numbers and closure
literals, which do nothing when made, so binding them first keeps the order of effects
(`adapter-in-place.wy`, `adapter-in-place-lent.refused.wy`).

Measured in Wasmtime, median of 9 runs, before and after (the hand-written loop beside it):

| Loop | Items | Stepped | In place | By hand |
|---|---|---|---|---|
| `map` over a range | 400M | 641 ms | 122 ms | 121 ms |
| `filter` of `map` of a generator | 100M | 460 ms | 66 ms | 64 ms |
| `map` of `filter` of `map` over a range | 100M | 440 ms | 64 ms | 63 ms |
| `filter` of `map` of a generator over a `Vec` | 100M | 497 ms | 71 ms | 70 ms |

A range through generic `sum<I: Iterator>` is still stepped (290 ms for 400M). Compile
time is unchanged within noise (seven programs, 25 runs each, -1.6% to +2.2%).

## `break` and `continue`

`break` leaves the innermost loop; `continue` goes on to its next step. Both
work in `while` and `for`, and inside the arms of a `match` in the loop body:

```
for value in values:
    if *value == 0:
        break
    if *value % 2 == 1:
        continue
    sum += *value
```

The ownership rules at the jump are the ones at the end of the loop body: an
owner made in the body must already be consumed, and an owner from outside the
loop must be as the loop found it. A function with a contract may use both;
after a loop that can `break`, its proof knows only the loop's invariants.
`tests/fixtures/loops/jumps.wy` runs in Wasmtime.

## How

The hidden counter moves on before the body runs, so `continue` cannot skip the
step. `src/compiler/iteration.rs` rewrites `for` into a hidden counter, a `while` and,
for a container, a `match` on `at`; for an `Iterator`, into the hidden sequence, a `while`
and a `match` on `next()`. The checker, the emitter and the proofs see
only statements they already know. Nothing is specific to `Vec`.

## Walking a slice

`for item in s` over a shared slice (`&[T]`) binds the slice once to a hidden `let`, reads
its length once, and reaches each element at a counter below that length: no bounds test and
no `Result` per element, and the counter's step is unchecked, as a counting `for`'s. Nothing can
change a shared slice, or what it lends from, while the loop holds it, so every position the
counter takes is in range by construction; no proof is involved.

A `Walk` type that has `elements(self: &Self) -> &[T]`, its elements in order as one slice, is walked
over that slice when the loop is shared and the body does not name the container. `Vec` has
it. A body that names the container is walked through `at`, asked again each step, so it may
still change the container once it is done with the element (`for/slice-walk-change.wy`). A
type whose `elements` is shaped otherwise is walked through `at` as before.

`for item in &mut container` is walked the same way over `elements_mut(self: &mut Self) -> &mut [T]`
where the type implements `WalkMut` and the body does not name the container; `Vec` has it.

A loop over a million-element `Vec<U64>` summing its elements: 0.99 to 0.51 ns per element; one
writing each element through `&mut`: 1.06 to 0.56
(`for/slice-walk.wy`, `for/elements-own.wy`).

## Changing the elements

```
for name in &mut names:
    name.push_text(allocator, "!")?
for value in &mut numbers:
    *value += 1
```

`for item in &mut container:` calls `container.at_mut(0)`, `at_mut(1)`, ...
and the loop variable is a `&mut` reference. Any type that implements `WalkMut`
can be walked this way. The container is lent uniquely until the last use of the variable in
the body. `tests/fixtures/for/change.wy` runs in Wasmtime.

## Arrays

```
for value in values:          // values: [U64; 4], or a reference to one
    sum += *value
for value in &mut values:
    *value = *value * 10
for value in [4, 5, 6]:
```

An array implements no trait, so it is not asked for `at`: it is walked by index, from
zero to its length, and `item` is `&array[index]` (`&mut` after `&mut`). The index
is below the length by construction, so no element can be missing.

To tell an array from a container, a `for` over a container is now expanded when the
checker reaches it, where the type of what it walks is known, into a block of its
own; a counting `for` is still expanded with the rest of its block. The loop lends
the array while an element is in hand, so assigning to the array inside the loop is
refused, as it is for a Vec.

`tests/fixtures/for/array.wy` runs in Wasmtime; `array-assigned.refused.wy` and
`no-at.refused.wy` (a record, which is neither) must not compile.

## `for` in a function with a contract

```
for index in 0..n:
    invariant sum == index * 3
    invariant index <= n
    sum += 3
```

A `for` takes `invariant` lines as a `while` does. In a counting loop the name, in
an invariant, stands for the index the next pass will have: `start` on entry, and
`end` when the loop is left, provided an invariant says `index <= end` (the loop
alone says only that the index is not below the end). In a walk over a container
or an array the element has no name at the head of the loop, so invariants speak of
the other locals.

A walk over a container stops when the container answers `Err`, and also if its
hidden counter reached the largest U64, which no container does. That bound is what
lets a function with a contract show that stepping the counter cannot overflow;
before it, such a function could not walk a Vec with `for` at all.

`tests/fixtures/scalar/for-loops.wy` runs in Wasmtime: `result == n * 3`, a count
from `low` to `high`, a bounded count over a Vec, and a bounded sum over an array.
Four `for-*.refused.wy` must not compile: a step that does not keep the invariant,
a missing `index <= n`, a false bound over a Vec, and an invariant in a function
with no contract.

Nothing new is trusted: the loop is rewritten into the `while` the proof walk
already reads.

## The position of each element

```
for index, item in &numbers:
    console.write_u64(index)
```

`for index, item in container:` also names where each element is, counting
from zero. It is the loop's hidden counter read before the body, so `continue`
and `break` leave it right, and it cannot be assigned
(`tests/fixtures/for/positions-assigned.refused.wy`). It works for arrays and
for any `Walk` or `WalkMut` type, with `&` and `&mut`; an `Iterator` has no positions. A count has one name; `for i, x in
a..b` is refused. Invariants cannot speak of the position: at the head of the
loop it has no name. `tests/fixtures/for/positions.wy` runs in Wasmtime.

## Counting up to a slice's length

In `for j in a..s.len():`, with `s` a shared slice of Copy elements, each read `s[j]` in the body
has no test: the counter is below the length, read once before the loop, and a slice's length
cannot change (no slice is held in a `let mut`, and the counter is not written in the body).
The checker uses the receiver's type at each marked read, including slices inferred
from earlier local bindings. A range over a user type evaluates its start, calls the written
`v.len()` once for its end, and uses the type's ordinary `index` method for each `v[j]`,
unless the type's own methods say, as written, that the read is a slice's element (below).

**A container whose `index` reads a slice it says is as long as `len()`** (2026-11-24). In
`for j in a..v.len():` with `v` a name bound once (a parameter or a `let`) of a type whose
`index(c, i)` is `return c.m()[i]`, whose `len(c)` is `return c.p` for a path of fields and
argument-free methods, and whose `m` takes `&c`, requires nothing, returns a `&[T]` and has
`ensures result.len() == c.p` (or `== c.len()`), each `v[j]` is `v.m()[j]` read with no test:
`index` is that read, the range's end is `c.p`, `v` cannot change in the loop, and `m`'s proved
`ensures` makes the slice that long. When `v` is a `&` and `m` runs no loop and no call (only
fields and `memory.` operations under its proof, or forwarding to such a method of a field),
`v.m()` is made once after the end (`for#N.view`), so the loop is one load and one comparison a
pass. The library's `Vec.index` is `return vector.as_slice()[index]` and `as_slice` says
`result.len() == value.length`; a type named `Vec` with another `index` keeps its own
(`slices/counted-view*`, `slices/counted-container.wy`, `check/methods.rs` `counted_container`).
Measured: Astra's 64-element sum 32 times, 138,648 fuel before, 57,656 after; the explicit
`let s = v.as_slice()` form is 57,560. To count through a container that does not say this,
bind its slice once (`let s = v.as_slice()`) and use `for j in a..s.len():` with `s[j]`. Writes, element
borrows and reads of a unique slice keep their ordinary behavior. See `slices/counted-read*`.

A proved loop can also use the container's own methods. In `slices/counted-projection.wy`,
`Tape.len()` returns the logical count. The loop proves `i < tape.len()` at the call to
`Tape.index`. Inside that method the type invariant bounds the count by the size of the
backing array, so the proof covers the read from its slice. This works with spare cells.

The same holds after a test in `&&`: in `i < s.len() && ... s[i] ...` (or `s.len() > i`), the
right side runs only once the left held, and an expression assigns nothing, so each `s[i]` there
on a shared slice of Copy elements has no test (`check/rewrites.rs` `guarded_reads`). An expression that
takes `&mut i`, or calls a method on `i`, anywhere (also on the left after the test: `&&` groups
to the left) is left as written. `slices/guarded-read*`.

And at the head of a `while`: in `while i < s.len() ...:` (the test among the condition's `&&`
conjuncts), each `s[i]` in the body's first statements, before the first that could change `i`
(assigns it or through it, takes `&mut i`, calls a method on it, binds the name, or is a statement
this does not know), runs right after the test held, so it has no test (`check/statements.rs`, the `While`
arm; `touches`). `slices/while-prefix-read*`.
