# Generators: `gen fn` and `yield`

```
gen fn squares(limit: U64) -> U64:
    let mut n: U64 = 1
    while n <= limit:
        yield n * n
        n += 1

fn main(console: Console<Write>):
    for square in squares(4):
        console.print_int(square)
```

A `gen fn` writes a sequence as an ordinary loop (book: introduction.md). Calling it
runs nothing: `squares(4)` is a value holding the argument. `for` runs the body a step at
a time, each `yield` handing out one value, until the body ends or reaches `return` (at any depth: inside a `match`, a `for` or a loop
that does not yield, `generators/return-nested.wy`)
(`tests/fixtures/generators/squares.wy`: several yields, `break` and `continue` in a
loop that yields, a value kept between steps, `return` to stop, and stepping by hand).

## What it is

The parser turns a `gen fn` into ordinary declarations (src/parser/generator.rs; design in
docs/design-generators.md), so the checker, the proof models and the code generator see
nothing new. One that keeps a value other than a number or a Bool between steps is turned
into them after its body is checked ([below](#locals-kept-between-steps)). What it makes:

- a sealed record named after the function (`squares` makes `Squares`), holding the
  arguments, the locals and the step it stopped at;
- `squares(limit)`, which builds one;
- `impl Iterator for Squares` with `type Item = U64`, whose
  `next(self: &mut Squares) -> Option<U64>` runs the body from where it stopped to the
  next `yield` (`Some`) or to its end (`None`, and every call after). The body is cut into
  steps at each `yield` and at each loop or branch around one; a step is one arm of a loop
  over the step number.

So a generator is an `Iterator` like any other (docs/wasm-iteration.md): `for x in
squares(4)` steps it, generic code bounded `I: Iterator<Item = U64>` takes it
(`iterators/generic.wy`), and one held in a `let mut` is stepped by hand:

```
let mut g = squares(4)
while let Some(square) = g.next():
    console.print_int(square)
```

A `gen fn` is not named for one of the language's traits: `gen fn walk` would make a type
`Walk` (`generators/name-language.refused.wy`).

## What a `gen fn` takes

- Locals are any values: numbers (F64 included: `f64/generator.wy`) and Bools, and owners,
  records, arrays and references kept between steps as
  [below](#locals-kept-between-steps). Yielded values are any
  values: numbers, records (`generators/yield-record.wy`), and references or values that
  hold one (below). A `gen fn` may be generic, and a generator
  method of a generic impl takes the impl's type parameters: the record is generic over them
  (`generators/generic*.wy`). The state also keeps
  [const parameters](wasm-const-generics.md#generators) and their bounds.
  In `generators/generic.wy`, `above` returns an `Above<T>` that keeps a
  borrow of `items`. The limit is a separate integer field. The core
  signature names the lifetime of the input in the returned state,
  even though the constructor and the fields share a source location.
  The authority check follows the fields with their own declared parameters,
  including elements of arrays whose lengths are still open
  (`generators/const-wrapped.refused.wy`). Arguments may also be shared references
  and slices: `gen fn evens(items: &[U64]) -> U64` walks a container, and the generator then
  keeps what it borrows lent while it is in use (`generators/over-slice.wy`, `over-vec.wy`,
  `over-slice-changed.refused.wy`, `over-slice-escape.refused.wy`). One may be a `&mut`: the
  record holds it, and each step lends it on from there (`generators/mutable-*.wy`). What the record keeps
  holds no capability as written (`generators/*.refused.wy`); a function value it is given
  may (below). Arguments may be owners:
  `gen fn above(items: Vec<U64>, limit: U64)` holds the Vec, its steps borrow it, and
  `g.finish()` hands it back, done with or not, to be closed or passed on; with several,
  `finish` gives an anonymous record of them (`.{left, right}`). A generator holding one is
  itself an owner, so forgetting `finish` is refused (`owner.wy`, `owners.wy`,
  `owner-unfinished.refused.wy`). A `for` that takes such a generator disposes of it, and
  of the owners with it, where the loop ends (`iterators/owning-generator.wy`): a
  generator's record is disposed of field by field wherever it ends, in another file than
  its `gen fn`'s too. A generator whose owners are all of its own type parameters' types
  (`source: I`) implements `Discard` when those types do (`I: Discard`), so generic code
  that takes `I: Any + Discard + Iterator` takes it (`iterators/adapter-owning.wy`); one
  given no owner at all implements it too, so a consumer may end it (`evens(9).count()`,
  `iterators/chained.wy`). One
  that holds an owner of a written type (`items: Vec<U64>`) does not: in generic code step
  it by `next()` and end it with `finish()`. Owner *locals* kept across a `yield` are below.
- A local's type is written (`let mut n: U64 = 1`) unless its value shows it: a whole number is a
  U64, a decimal an F64, a comparison a Bool, a parameter or earlier local its own type, and
  arithmetic the type of an operand that shows one, and a plain function's call its signature's
  result type (`generators/local-types.wy`, `closures/captures-calls.wy`), and a `gen fn`'s
  call the generator it makes (`let mut inner = items(v)`); a generic call's
  result is written out. A name is used once. What `let Pair(a, b) = p`, `let Some(v) = o
  else`, `let (a, b) = t` and a value `if` or `match` bind is kept past a `yield` when its
  type is shown: by the record's declaration (a record of the generator's own file, not
  generic), by the type of the local or parameter taken apart, or as written (`let Some(v):
  U64 = found(n) else`, `let v: U64 = if`); otherwise it is refused with what to write
  (`generators/kept-opened.wy`, `kept-guard.wy`, `kept-chosen.wy`, `kept-typed-binding.wy`).
  In a generator lowered after its body is checked ([below](#locals-kept-between-steps)) the
  checker's types are used, so nothing has to be shown (`kept-untyped-binding.wy`).
- A `yield` sits in the body, in `while` loops, in counted `for i in a..b` loops (the
  counter and the end are kept between steps; the end is read once and `continue` still
  moves the counter on: `generators/counted.wy`), in `if` branches, and in `match`
  arms (`generators/match.wy`). An arm's binding is a local like any other, kept past a
  `yield` when it is still read (`kept-arm-binding.wy`). A `yield` inside `for item
  in container` (a parameter or local, a field of one such as `self.items`, or `*name`) keeps
  the position between steps, and `item` too where it is read later (`generators/for-container.wy`);
  `for item in &container` and `for item in &mut container` do the same, each step lending the
  container for one element (`kept-mutable-for*.wy`);
  `for index, item in` keeps the index as a local too. An `if` that yields may test the
  element in its condition (it is evaluated before the step), and when each branch begins
  with its `yield` that value may name the element too: `if *x % 2 == 0: yield *x`
  (`generators/filter.wy`, `filter-field.wy`). One inside a `let ... else`
  or a value `match` is refused with what to write instead.
- No contracts.


## Locals kept between steps

A local that is not a number or a Bool (`let kept: Vec<U64> = row`, `let p: Pair`, `let
walked: &'a Vec<T> = row`) is kept between steps where the checked body holds it. Which
owners hold a value at each `yield` is a flow fact, so such a generator is lowered in two
passes (OWNERSHIP-DESIGN §8, case 2; src/compiler/mod.rs, `lower_generators`):

1. The body as written is checked as a function of its own (`generator::shadow`): the
   generator's record by `&mut`, each owned parameter by `&`, and a value of the item's type
   for each `yield`. Each place a step may begin is marked, and the checker notes there each
   local in scope and whether an owner is held on every path, on none, or on some
   (src/compiler/check/generators.rs).
2. The generator is cut into steps again with those facts. Each local kept has a field of
   type `Option<T>` in the record. A step that begins where an owner is held takes it out of
   its field (`memory.exchange` with `None`), and every way out of the step to one that
   begins with it held puts it back; a copy is read out and written back. Where the
   generator stops, each field holds exactly the owners the body holds there, so a generator
   dropped between steps (`discard`, the end of a `for`, `finish`) disposes of exactly those
   (`generators/kept-owner.wy`, `kept-owner-branches.wy`: stopped after each number of
   steps in a heap that holds only a few rows, the heap is whole each time).

A reference kept past a `yield` may point at three things.

**What the generator was lent.** Where its `&` parameters point, or into an item a source gave
that borrows from its caller: the caller's value stays lent while the generator is in use
(`generators/kept-reference-parameter.wy`; `flatten` in `import iter`, `iterators/flatten.wy`).

**The heap contents of an owner it keeps**, a local or a parameter of a `StableDeref` type
(`String`, `Vec`), borrowed through `deref` or `deref_mut` (OWNERSHIP-DESIGN §8, case 2):

```
gen fn word_lengths<I: Any + Iterator<Item = String>>(source: I) -> U64:
    for line in source:
        let text: String = line
        let mut words: Words<'_> = Span.of(text.deref().as_bytes()).words()
        while let Some(word) = words.next():
            yield word.len()
        yield text.byte_len() + 1000
```

The generator moves between steps; `text`'s bytes do not, and the checker keeps `text`
unchanged while `words` borrows them. Where a step begins with an owner and what borrows
its heap contents, the lowering keeps them together in one record that borrows its own
field (`'self.text`), with a field of type `Option` of it in the generator's record. A step
takes the record apart into its names and every way out of the step builds it again, so the
checker verifies each time that what the record holds borrows only its owners. Owners that
one value borrows share a record (`kept-heap-two-owners.wy`), and so does a value that borrows
from outside the generator as well (`kept-heap-mixed.wy`). The value may be a sum
(`kept-heap-option.wy`), a record or a `&mut` (`kept-heap-mutable.wy`), its type may name the
generator's type parameters (`kept-heap-generic.wy`), and its lifetime need not be written
(`kept-heap-unnamed-lifetime.wy`). Wherever the generator stops, the record's disposal takes the
dependents first, then the owners (`kept-heap-words.wy`, `two-points-finish.wy`: stopped after
each number of steps in a heap that holds only a few texts, the heap is whole each time).

**A local itself**: a field, an element, a slice of an array, a number, or the whole value
(`kept-inline.wy`).

```
gen fn both(n: U64) -> U64:
    let mut pair: Pair = Pair(n, 4)
    let left: &U64 = &pair.left
    yield *left
    yield *left + pair.right
    pair.left = 8          // `left` is not read again
    yield pair.left
```

Such a local stays in its place in the generator's record, and each step reads it there. So the
generator must stay in its place too: its record is `!Move`
([wasm-references.md](wasm-references.md#values-that-never-move-move)). It is made by a `let`, a
`for` over the call or a `return` of it, stepped with `next()`, and disposed of where its scope
ends, so it has no `finish` and no `discard` to call. It is not moved, given to generic code by
value, or kept in a `Vec` (`kept-inline-moved*.refused.wy`, `kept-inline-invec.refused.wy`). Nothing is
allocated for it, and a generator that keeps no such reference past a `yield` still moves. Before
the local is changed, the fields that borrow it are emptied, which the checker requires of any
record that borrows itself; what a name that is no longer read would hold is not put back.

What is kept may be a `&mut`, or hold one (`let edit: Edit = Edit(&mut pair.left, 2)`): the local is
written through it in one step and the next, and read by name again once the `&mut` is not
(`kept-mutable.wy`, `kept-mutable-shapes.wy`), and a generator may hand out `&mut` into its own local,
one at a time (`kept-mutable-items.wy`). A step takes the `&mut` out of its field and puts it back. One
made from a `&mut` parameter points at what the caller lent, so it is kept without fixing the
generator in its place (`kept-mutable-parameter.wy`).

Refused, as each would leave a reference to what has changed or gone: changing or moving an
owner while what borrows it is in use (`kept-heap-changed.refused.wy`,
`kept-heap-moved.refused.wy`, `kept-inline-assign.refused.wy`, `kept-mutable-read.refused.wy`); keeping
a reference to the name of a `&mut` itself, or to a temporary, which are in one step's frame
(`kept-mutable-name*.refused.wy`, `../borrowed/temporary-let-yield.refused.wy`); writing what borrows the generator's
own values where the caller keeps it (`kept-heap-stored.refused.wy`).

A field's type says which local is borrowed and not which part. Where one part is changed, or kept
`&mut`, while a kept reference borrows another, the local is kept as its parts, each a local of its
own, and the generator is checked again so (`kept-inline-part*.wy`). That needs a record of numbers of
the generator's own file, with no invariant and no trait of its own, or an array of at most 16
numbers; made once, by a literal, with its type; whose parts are named (`pair.left`, `all[2]`, not
`all[i]`); and that is not itself lent (`&pair`, `all.slice()`).

A reference made from a kept `&mut` (`&*x`, `&mut *x`, or what a function returned of it) may be handed
out or kept beside it, and `x` is used again once that one is not (`kept-mutable-remade.wy`).

Refused, though each would be safe: parts of a local used apart that cannot be kept so
(`kept-inline-part-whole.refused.wy`), for which each part is written as a local; a `&mut` into the
generator's own local kept beside a `&mut` made from it (`kept-mutable-beside.refused.wy`), or into a
local that itself borrows another (`kept-mutable-into-borrower.refused.wy`). A
generator may be given up at any `yield`, so an owner it keeps there is one its scope's end could
dispose of: not a `Box`, which a plain function ends by name too. One handed on along some paths to a
`yield` is disposed of at the end of the others (`kept-heap-maybe.wy`).

A generator's steps are one function, and taking out and putting back what is kept counts toward the
4,096 operations a function may have.

A generator that keeps no such local is lowered in one pass, and a library's that nothing names,
in the program or in the body of another generator that is lowered so, keeps a stand-in that is
never called, so a program that does not use one pays nothing for it
(`generators/library-inside-deferred.wy`). How the lowering is checked against plain functions is
in [the loan checker's README](../borrowck/README.md#generators-against-plain-functions).

What the lowering writes names no binding of the program's: the record's field for where it
stopped and the module of `memory.exchange` have names no source spells, so a parameter or a
local may be called `state` or `memory` (`generators/state-*.wy`, `memory-parameter.wy`).

## A sequence or a function as an argument

```
gen fn doubled<I: Any + Iterator<Item = U64>>(source: I, by: U64) -> U64:
    for item in source:
        yield item * by
```

A parameter whose type is a type parameter bounded `Iterator` is a sequence the generator
holds: `for item in source` with a `yield` in it steps it where it is kept, in the record,
one item for each step of the generator (`generators/source.wy`). A `for` over it with no
`yield` in it runs to the end within one step (`generators/source-no-yield.wy`). It is
named nowhere else in the body (`source-named.refused.wy`). With `Any` the sequence may own something,
and goes with the generator; it may hold references too (a generator over a borrowed Vec),
which stay lent while the generator is in use, as for any type parameter.

Any other parameter whose type is a type parameter without `Any` (`x: T`) is copied into
each step, as generic code copies any such value. It is given a view or a bare reference
alike, and may be yielded (`borrowed/generator-reference.wy`, `generator-yields.wy`).

A generator that yields a reference into what it holds by value (a `&` to a by-value
parameter, or a method of one called on it) lends from its own record: it is a
`LendingIterator`, not an `Iterator`, and each item is in use only until the next step
(`iterators/generator-points-in.refused.wy`, `lending-generator-map.refused.wy`). One that
yields what its parameters borrow is an `Iterator`.

One that holds a `&mut` and yields a reference lends from its own record too, whatever the
reference points at: the next step may write there (`generators/mutable-yield-live.refused.wy`).
A step may write one parameter's reference through another, as a function may: `*slot = x` of
`slot: &mut &'a T` and `x: &'a T` (`generators/slot-written.wy`). The signature must say that what
is written lives long enough (`slot-written-shorter.refused.wy`). A generator that names lifetimes
and takes such a `&mut` keeps them in its record, with one of its own for each the signature leaves
out, so a step and its callers are judged as with a record written by hand.

A parameter may be a function value: `f: fn(U64) -> U64 nosuspend`, `each: &fn(U64) -> ()
nosuspend`, or a type parameter bounded by a function type. The record is generic over the
function's type. `next` does not pause (`Iterator.next` does not), so the function's type
is bounded `nosuspend`; without it the `gen fn` is refused, and a closure that may pause
is refused where it is given (`generators/closure-parameter.refused.wy`,
`iterators/map-pauses.refused.wy`). A closure that took over a capability is lent
(`&fn`) or handed to `F: Any + fn(...)`; `wasm-caps` then reports the capability for the
`gen fn` and its `next`, through the type argument (`generators/closure-parameter.wy` and
its policy). Such a generator is stepped where it is made: it is no type argument for
other generic code (`iterators/adapter-capability-chained.refused.wy`).

`map` and `filter` (`import iter`, [wasm-iteration.md](wasm-iteration.md)) are written
this way.

## Yielding references

```
gen fn each(items: &Vec<U64>) -> &U64:
    for item in items:
        yield item

gen fn halves(text: &String) -> Span:
    yield text.span()
```

A generator yields references and values that hold one. Its `next` is checked like any
method that returns a reference: what it hands out points into what a `&` parameter points
at (`generators/yield-view.wy`), or into what the generator keeps itself: an owner it holds, an
owner local's heap contents (`kept-heap-yielded*.wy`), or a local (`kept-inline-items.wy`). In
those cases `next` gives items of the generator's own lifetime, so an item is in use only until
the next step, which may change or dispose of what it points at
(`kept-inline-item-past.refused.wy`, `kept-heap-yielded-last.refused.wy`). In a `for` the container stays lent
while the loop runs (`yield-changed.refused.wy`). A generator that holds no owner gives
out only what its parameters point at, and the `next` the rewrite writes gives items of
what the generator borrows, not of the generator
([wasm-references.md](wasm-references.md#what-was-read-out-of-a-view)): stepped by hand, an item is kept
across the next step and keeps the container lent, not the generator (`yield-kept.wy`,
`yield-kept-closed.refused.wy`). One that holds an owner, or one stepped in generic code,
keeps the generator lent until the item's last use, so two items are not in use at once
(`yield-held.refused.wy`, `iterators/filter-two-items.refused.wy`).

A parameter that may own something (`x: T` with `T: Any`) is held by the generator and
lent to each step, so it is not yielded by value (`yield-owner.refused.wy`): yield a
reference to it (`-> &T`), and `finish()` hands it back (`yield-owner-reference.wy`).

An adversarial review found `break` and `continue` inside a `let ... else` arm, a
`using` body or a value `match` copied through untranslated, aimed at the generator's own
loop: wrong values or an early end, never unsafe memory. They are translated like an
`if` branch's now (`generators/continue-in-guard.wy`, `break-in-choose.wy`,
`break-outside.refused.wy`). A name bound by `let ... else` or a value `match` at the
level being cut is kept between steps when its type is shown ([above](#what-a-gen-fn-takes)).

## Generator methods

```
impl Counter:
    gen fn upto(self: &Counter) -> U64:
        let mut i: U64 = 0
        while i < self.n:
            yield i
            i = i + self.step
```

A `gen fn` in an impl (not a trait's) is a method that makes the generator: `for x in
c.upto():` (`generators/method*.wy`). Its state type is named after the type and the method
(`CounterUpto`); the receiver is held in it like any parameter, so `self: Counter` copies or
takes the value and `self: &Counter` borrows it, which leaves it readable while the loop runs.
The result may be written `-> Iter<U64>`, the book's spelling of `-> U64`.

## A generator inside a generator

A `gen fn` whose parameters are all numbers or Bools makes a record of numbers, so another
`gen fn` may hold one as a local and step it with `for`:

```
gen fn fibonacci(limit: U64) -> U64:
    let mut a: U64 = 0
    let mut b: U64 = 1
    while a < limit:
        yield a
        let next = a + b
        a = b
        b = next

gen fn even_fibonacci(limit: U64) -> U64:
    let mut numbers = fibonacci(limit)
    for n in numbers:
        if n % 2 == 0:
            yield n
```

The inner generator is bound to a name first (`let mut numbers = ...`); the two functions may be
declared in either order. One that is not a record of numbers, because it holds a reference
(`gen fn items(v: &Vec<U64>)`) or keeps a local that is not a number, is a local of the outer
like any other value that is not a number, kept between steps as
[above](#locals-kept-between-steps) (`generators/compose-reference.wy`,
`kept-generator-owner.wy`, `kept-generator-text.wy`, `kept-generator-finished.wy`).

## A `for` over a generator

`for item in g(arguments):` over a `gen fn` runs the generator's body in place: its locals are
the loop's, and each `yield value` is the loop's body with `item` bound to the value, so no record
is made and nothing is saved or restored between items. `break` in the loop's body stops the
generator, `continue` goes on to its next `yield`, and the generator's `return` ends the loop, as
stepping it would (src/compiler/inline_generator.rs; `tests/fixtures/generators/inline-flow.wy`).

A generator is stepped through `next()` instead when it is generic, holds an owner, the loop is in a function
with a proof (its obligations would change), the loop has an index or invariants, or its body uses
something the loop's file may not: a private function or type of another file
(`inline-private.wy`). The result is checked as ordinary code, so nothing here is trusted.

A counting generator, 12M items: 27.0 to 4.1 ms. `text.chars()` over 12M characters: 71 to 49 ms.
