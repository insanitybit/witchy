# Traits

```
trait Area:
    fn area(self: &Self) -> U64

impl Area for Square:
    fn area(self: &Square) -> U64:
        return (*self).side * (*self).side

fn twice<T: Area>(shape: &T) -> U64:
    return shape.area() + shape.area()
```

A `trait` lists method signatures. `Self` is the implementing type.
`impl Trait for Type` provides them; its methods are ordinary methods of the
type, so `square.area()` works with or without the trait in sight.

A type parameter is bound with `T: Trait`, or several with `T: Any + Area +
Same`. Inside the function a value of type `T` has the methods of its bounds
and nothing else. A call must give each bounded parameter a type that
implements the trait, or one of the caller's own parameters with the same
bound.

Scalars can implement traits (`impl Same for U64`). A generic type implements
a trait for every instance, with bounds of its own if it needs them:

```
impl<T: Same> Same for Pair<T>:
    fn same(self: &Pair<T>, other: &Pair<T>) -> Bool:
        ...(*self).first.same(&(*other).first)...
```

`Pair<Square>` then implements `Same`, and `Pair<Plain>` does not unless
`Plain` does. `tests/fixtures/traits/shapes.wy` runs all of this in Wasmtime,
including `Pair<Pair<U64>>`.

## How

There is no dictionary and no dynamic dispatch. A trait method is a function
`Trait.method<Self>` with no body. Generic functions are checked once against
it, like any generic call. When the compiler makes the concrete instance of a
generic function, `Self` and the trait's arguments are known, and the call
becomes a call of that impl's method. The emitted Wasm has only direct calls.

`src/compiler/methods.rs` checks an impl against its trait (same parameters and
result with `Self` replaced, every method present, none extra).
`src/compiler/impls.rs` holds every impl by its trait and type and finds the
one for a type and argument list; `check/traits.rs` asks it at calls and
`instances.rs` when it replaces them.

## Refusals

- "`Plain` does not implement `Area`": a call or a conditional impl needs it.
- "no trait this type parameter is bound by has a method of this name".
- "this method's parameters and result must match the trait's, with `Self` as
  the implementing type".
- "an impl of a trait provides every method of the trait"; "this method is
  not one of the trait's".
- "this impl of `Area` overlaps another": "One impl for each type and argument
  list" below.
- "an implementation of a trait method cannot add `requires`": a generic
  caller sees only the trait's signature and could not be asked to establish
  more.

## One impl for each type and argument list

```
trait Holds<T>:
    fn hold(self: &Self, value: T) -> U64

impl Holds<U64> for P:
    ...
impl Holds<Bool> for P:
    ...
```

A type implements a trait with type parameters once for each list of arguments. Which impl
a call means is read from the trait's arguments, never found by trying impls:

- `p.hold(true)` and `Holds.hold(&p, true)`: the argument's type is the trait's argument. A
  bare number is a `U64` where nothing else says, so `p.hold(1)` is `Holds<U64>`; with no
  such impl it is refused, naming the impls the type has
  ("`P` does not implement `Holds<U64>`; it implements `Holds<U8>` and `Holds<Bool>`").
- `P.make(3)`, a method without a receiver: the same, with `Self` given as `P`.
- Through a bound `T: Holds<U64>`: the bound's arguments.

A type with one impl of the trait is called as before: the call is to that impl's method,
and the caller relies on its contract, any `ensures` the impl adds included. With several
impls of the trait (an impl for every type counts), the call is the trait's own method: the
caller shows the trait's `requires` and relies on the trait's `ensures` only, as generic code
does, and an `ensures` one impl adds is not seen. Adding a second impl can therefore take a
fact from callers of the first; state what callers need in the trait. A trait without
type parameters is implemented once, and its methods are `Type.method`. Two traits with a
method of one name are still not both implemented by one type.

Two impls of one trait overlap when some type and argument list fits both headers, and the
one declared second is refused: "this impl of `Holds` overlaps another". Only the headers
are compared (the type, with its own parameters standing for any type, and the trait's
arguments), never the bounds, and no impl is chosen over another as more specific. So
`impl<T> Holds<T> for Pair<T>` and `impl<T> Holds<U64> for Pair<T>` overlap at `Pair<U64>`,
and an impl for every type overlaps a type's own impl with arguments both can have. An alias
is the type it names.

Each impl's methods are functions of their own, `Type.method#n`, a name no source spells
(`src/compiler/methods.rs`); the impl is found by its trait and type, and then by its
arguments being the ones asked for (`Impls::select`). A message, a proof failure, `wasm-caps`
and a trap's report name such a method with its impl, `Limit.clamp (impl Clamp<Bool> for
Limit)` (`diagnostic::source_spelling`, `Plan::instance_name`); the machine-read check and
measure reports keep the compiler's own names, as they do for closures and private types.

Such a method is as private as its trait: a file that does not reach the trait calls none of
its impls' methods, as `value.method()` or as `Type.method(value)`, whether the type has one
impl of it or several (`traits/private-impl-method.refused.wy`).

The suspension check reads the trait's arguments too (`src/compiler/effects.rs`): of two
impls where one may pause, a `nosuspend` bound or block refuses the call whose arguments
name that one and takes the other (`effects/impl-arguments*.wy`). Where an argument is
still a type parameter of the function the call is in, the call may do what any of the
type's impls of the trait may. `wasm-caps` reads no arguments: a trait call on a type
reaches every impl of that trait the type has (`traits/impl-arguments-caps.wy`).

An impl is used where its file is in reach, each impl by its own file: a file that imports
one of a type's two impls calls that one and is refused the other
(`traits/impl-files-*.wy`).

`From` is the language's trait, `pub trait From<E>: fn from(value: E) -> Self`, in every
program that names it, and is implemented this way: once for each `E`. `?` calls the impl
that makes the function's error type of the error it met ([wasm-results.md](wasm-results.md)),
`Type.from(value)` the one that takes the value's type, and generic code `F.from(value)`
under `F: From<E>`, or `From.from(value)` where the result's type is `F`. The compiler
knows `From` for `?` alone, and refuses `impl<T> From<T> for T`: "every type is made of
itself already".

Fixtures: `traits/impl-arguments*.wy`, `traits/impl-files-*.wy`, `traits/second-impl-*.wy`,
`traits/contract-impl-arguments.wy`, `hashmap/text-key-both-impls.wy`, `try/from-two.wy`;
refused: `traits/impl-overlap*.refused.wy`, `traits/blanket-overlap.refused.wy`,
`traits/impl-own-parameters-blanket.refused.wy`, `traits/impl-arguments-literal.refused.wy`,
`traits/impl-arguments-two-traits.refused.wy`, `try/from-duplicate.refused.wy`,
`try/from-missing.refused.wy`.

## Associated types

```
trait Seq:
    type Item
    fn first(self: &Self) -> Self.Item

impl Seq for Count:
    type Item = U64
    fn first(self: &Count) -> U64:
        return self.from

fn head<I: Seq>(seq: &I) -> I.Item:
    return seq.first()

fn sum<I: Seq<Item = U64>>(a: &I, b: &I) -> U64:
    return a.first() + b.first()
```

A trait declares a type each impl gives: `type Item` for a copied value, and `type Item:
Any` for one that may be an owner. Either may be a `&` reference or a value that holds one (a
view), as a type parameter may ([wasm-views.md](wasm-views.md#a-view-as-a-type-argument)),
and never a capability. One that holds a reference names its lifetime: the impl's own
(`impl<'a> Seq for Holder<'a>: type Item = &'a U64`), or one the trait gives it, `type
Item<'s> where Self: 's` (a generic associated type, as `LendingIterator`'s). Written with
the lifetime elided, it is refused, as in Rust. The impl is checked
for every type it could give: under `type Item`, a type that names an `Any` parameter of the
impl is refused (`type Item = Pair<T>` with `T: Any`), as a concrete owner is. What an
impl's parameter is given is admitted again where each instance is made, so `type Item = T`
with a view for `T` is refused at the call that needs the `Item`. An impl gives each exactly once, `type Item = Type`, and may
name its own parameters and their associated types (`impl<I: Seq> Seq for Skip<I>: type
Item = I.Item`). The type is `Self.Item` in the trait and its impls, and `I.Item` on a type
parameter bound by the trait.

- In generic code `I.Item` is opaque: it is itself and nothing else, and has no methods.
- A bound may bind it, after the trait's arguments: `I: Seq<Item = U64>`, or `<T: Eq, I:
  Seq<Item = T>>` to give it a name with bounds of its own, or `B: Seq<Item = A.Item>`.
  Then it is that type, and a call must give an `I` whose impl says so.
- Knowing `I` gives `I.Item`, at a call and in each instance. The item's type never says
  what `I` is: `fn pick<I: Seq>(item: I.Item)` called with a number leaves `I` open.
- With two bounds that each declare an `Item`, `I.Item` is refused; bind it in the bound
  meant and use that name.

An associated type is a type parameter no source spells, after the written ones:
`head<I, I.Item>`, and `Seq.first<Self, Self.Item>`. A bound that binds it puts the bound
type in its place instead. Each function and impl lists what its parameters' bounds give
(`projections`); a call fills them in from the impl of the type the parameter was given
(`project_into` in `src/compiler/check/inference.rs`, `Impls::project`), and an instance has
only concrete types, as for any type parameter.

Refusals:

- "an impl of `Seq` gives its associated type `Item`: write `type Item = Type` in the
  impl"; "`Seq` has no associated type `Other`"; "an impl gives each associated type once".
- "`Vec<U64>` is not copied, and `Source` declares `type Out`, a copied value: declare it
  `type Out: Any` in the trait to give an owner".
- "a capability, or a value that holds one, is not an associated type"; "missing lifetime
  specifier: `type Item = Seen` holds a reference, and an associated type names the lifetime
  it borrows for: the impl's own, `impl<'a> Seq for Name<'a>` with `type Item = ...<'a>`, or
  a lifetime of its own in the trait, `type Item<'s>`" (`traits/associated-type-reference.refused.wy`).
- "an associated type is declared `type Name`, for a copied value, or `type Name: Any`, for
  an owner too".
- "`Flags` gives `Bool` as its `Item`, and a `U64` is asked for here": a bound's binding.
- "this is a `I.Item`, an associated type, which has no methods here".
- "`I.Item` is the associated type of two of `I`'s bounds".
- "`I.Other` names no associated type".
- "an associated type takes lifetime parameters only (`type Item<'a>`), and no type parameters"; "an associated type has no
  default"; "a trait has no associated constants".

Not taken: associated constants, associated types with type parameters (a lifetime
parameter is taken), defaults, and a bound on an associated type other than `Any`. A declared type's parameters take no bounds, so a
record field is not an `I.Item`; it is a parameter of the record (`Skip<I>` above holds an
`I`).

A trait method's contract may be stated beside an associated type, in the vocabulary
contracts have (numbers, the result, argument-free pure methods of `self`): `fn rank(self:
&Self, item: Self.Item) -> U64: ensures result <= self.len()` is proved by each impl with
its own `Item` (`traits/contract-associated-type.wy`). A clause does not yet read a value
of `Self.Item` itself, since a pure method in a clause takes only its receiver.

Fixtures: `traits/associated-type*.wy`, `traits/associated-constant.refused.wy`,
`traits/contract-associated-type*.wy`.

## Lifetimes on a trait's method

```
trait Source:
    type Item
    fn pull<'s>(self: &'s mut Self) -> Option<Self.Item>

impl<'a> Source for Cells<'a>:
    type Item = &'a U64
    fn pull(self: &mut Cells<'a>) -> Option<&'a U64>:
```

A trait's method has lifetimes as a function does
([wasm-references.md](wasm-references.md#lifetimes)), and they are every impl's:

- each impl's result may carry, at each position, only what the trait's carries there; one
  that promises more is refused ("lifetime may not live long enough: this implementation of
  `pull` gives a result that may borrow `self` itself", `traits/borrows-past-impl.refused.wy`),
  and each body is held to its own signature;
- a caller through the trait (`T: Source`, `source.pull()`) reads the trait's: an argument
  whose lifetime the result does not name is free when the call returns. Above, the result
  names `Self.Item`, which carries what `Self` borrows and not the `&mut` itself, so generic
  code may hold one item while it pulls the next (`traits/borrows-past.wy`);
- a required method that writes no lifetime and gives `Self` or an associated type is read
  as giving what its arguments of those types borrow (any whose type names `Self`, the
  trait's type parameters or an associated type), not a reference to one of them. An impl
  whose result borrows anything else is refused where it is written. `Iterator.next` is one:
  an item of a generic `I: Iterator` does not keep the iterator lent. A sequence whose items
  borrow it is a `LendingIterator` ([wasm-iteration.md](wasm-iteration.md));
- a value made through a bound carries what it is made of. A trait method that takes one
  type and gives another ties them (`Conv<R>.conv(self: Self) -> R` ties `Self` to `R`), and
  a bound maps the tie onto the function's own parameters: `fn go<T: Conv<R>, R>(x: T) -> R`
  gives a result that borrows what `x` does (`lifetimes/bound-tie*.wy`). A `T` made in a
  generic body from what is not a `T` (`T.from_ref(r)` of `T: FromRef<&'a U64>`) lives as
  long as the caller's data, as Rust's `T` does: it may hold only what the caller's `T` may,
  so a loan on the body's own value is refused ("borrowed value does not live long enough:
  `v` is given to `from_ref`, which makes of it a value of `T`",
  `lifetimes/made-from-local*.refused.wy`);
- an impl's lifetime is fixed by what it implements: one that only its associated type names
  (`impl<'a> Iterator for Unit1: type Item = &'a U64`) is refused, as Rust's E0207 ("the
  lifetime parameter `'a` is not constrained", `lifetimes/impl-unconstrained.refused.wy`);
- an impl's method asks no more than the trait's: one that asks `'static` of what the trait
  leaves free is refused ("impl has stricter requirements than trait",
  `lifetimes/impl-static-*.refused.wy`), since generic code calls it by the trait's
  signature.

Fixtures: `traits/borrows-clause.wy`, `borrows-past.wy`, and `borrows-*.refused.wy`.

## Methods without a receiver: `T.zero()`

```
trait Start:
    fn zero() -> Self
    fn named(n: U64) -> Self

fn sum<T: Start>(like: &T, n: U64) -> U64:
    return T.zero().value() + T.named(n).value()

fn failed<F: From<U64>>(code: U64) -> Result<U64, F>:
    return Err(F.from(code))
```

A trait may list a method with no `self`. On a type it is `Type.method(args)`, as any
function of the type is. On a type parameter it is `T.method(args)`: the method of that
name in a trait `T` is bound by, called with `Self` given as `T`. The trait's arguments
are the bound's (`F: From<U64>` takes a U64; a Bool is refused,
`traits/static-call-arguments.refused.wy`), and `Self` need appear nowhere in the method's
signature (`fn width() -> U64`). The call is the trait's own function with its first type
argument given instead of inferred (`src/compiler/check/resolution.rs`, `static_call`), so
each instance of the generic function calls the type's own method, as for a method with a
receiver. `From.from(value)` still works where the result's type fixes `Self`.

- "`value` takes a receiver": `T.value(given)` names a method with `self`; it is called on
  a value (`traits/static-call-receiver.refused.wy`).
- "no trait `T` is bound by has a method `zero`" (`traits/static-call-unbound.refused.wy`).
- "two traits this type parameter is bound by have a method of this name".

A local variable or an imported file of the name `T` comes first, as elsewhere.
(`traits/static-call.wy`.)

## Not yet

A method name belongs to its type, so two traits with a method of the same
name cannot both be implemented by one type. No default methods, no
trait objects. `==` and `!=` on values that are not numbers or Bools go through `Eq.eq`; no
other operator goes through a trait. A trait
method's contract speaks of its numbers, its result and pure methods of `self` ("Contracts on
trait methods" below).

## `Eq` and `==` (2026-11-15)

The library's equality trait is `Eq` (`library/wasm-hash.wy`), which was called
`Same`:

```
trait Eq:
    fn eq(self: &Self, other: &Self) -> Bool
```

`a == b` on values that are not numbers or Bools is `a.eq(&b)`, and `a != b`
is `!a.eq(&b)`; an operand that is already a reference is passed as it is
(`left == right` with two `&String`). Numbers, Bools and I64 compare as before.
A type without `Eq` is refused with a message that names it
(`tests/fixtures/eq/`). `String`, `U64` and `I64` implement it, and HashMap keys
need `Hash + Eq`.

Not yet: anything that checks that `eq` is an equivalence, or that equal keys
hash the same. Witchy 1 keeps those laws in separate markers (`Eq` beside
`PartialEq`, `LawfulEq`, rfcs/0175); here they would be proved properties of an
implementation. 
## Traits with type parameters: `Equivalent<K>` (2026-11-15)

```
trait Equivalent<K>:
    fn equivalent(self: &Self, key: &K) -> Bool

impl Equivalent<String> for Text:
    fn equivalent(self: &Text, key: &String) -> Bool:
        ...

fn get<Q: Any + Hash + Equivalent<K>>(map: &HashMap<K, V>, key: &Q) -> Result<&V, U64>:
```

A trait may take type parameters. An `impl` gives an argument for each
(`impl Equivalent<String> for Text`), and its methods must match the trait's
signatures with `Self` and the parameters put in. A bound names the arguments
(`Q: Equivalent<K>`).

The arguments are checked exactly. Where the function is called, each bound's
arguments are worked out for that call and must be the ones the type
implements: a parameter of the caller by one of its own bounds with the same
arguments, a concrete type by its `impl`. So a call through `Q: Equivalent<K>`
compares only with a `K` (`traits/generic-other-type.refused.wy`, which uses a
trait of its own, `Comparable<K>`), and a type whose `impl` names another
argument does not qualify (`generic-not-implemented.refused.wy`).

With keys now taken by any `Q`, `map.get(&7)` would leave `Q` open; a bare
number left open by everything else is a `U64`, as it is wherever no other type
is asked for.

This is hashbrown's `Equivalent` rather than Rust's `Borrow`: a lookup takes any
type that can compare itself with the key type and hashes as it does. `HashMap`
`get`, `get_mut`, `contains` and `remove` take a `Q: Any + Hash + Equivalent<K>`,
so a `HashMap<String, V>` is searched with a `Text` literal and no String is
made (`tests/fixtures/hashmap/text-key.wy`). `U64`, `I64` and `String` are
`Equivalent` to themselves, and `Text` to `String`; `Text` hashes as the String
of the same bytes. A program's own key type needs `impl Equivalent<Key> for Key`
beside its `Eq`, since there are no blanket impls.

Limits: nothing checks that an `Equivalent` hashes as the key, or that `eq` is an
equivalence.

### An impl with type parameters of its own

```
impl<T> Holds<T> for Pair<T>:
    ...
impl<T, P: Holds<T>> Holds<T> for Both<T, P>:
    ...
```

An impl of a trait with parameters may have type parameters of its own, and name them in
the trait's arguments and in its own bounds. The arguments are read with the impl's
parameters as names; where a bound is asked of a type, that type's own arguments take
their place. `Pair<U64>` is a `Holds<U64>` and meets `C: Holds<U64>`; it is not a
`Holds<Bool>`. The impl's bounds are asked the same way, each of the type's argument for
that parameter and with its arguments worked out for that type: `Both<U64, Pair<U64>>`
needs `Pair<U64>: Holds<U64>`, which holds, and `Both<U64, Pair<Bool>>` is refused
(`src/compiler/check/traits.rs`, `satisfies` and `impl_trait_arguments`). A call trait is
implemented this way too (`impl<T: Any + Eq> fn(&T) -> Bool for Same<T>`,
[closures](wasm-closures.md)), which is what a closure written in a generic function is.

Fixtures: `traits/impl-own-parameters.wy`, `traits/impl-own-parameters-bound.wy`,
`closures/callable-generic.wy`; refused: `traits/impl-own-parameters-other.refused.wy`,
`traits/impl-own-parameters-unmet.refused.wy`, `closures/callable-generic-shape.refused.wy`,
`closures/callable-generic-bound.refused.wy`,
`closures/callable-generic-lent-result.refused.wy`. Beside an impl for every type, an impl
with type parameters of its own is taken where the two do not overlap
(`traits/impl-own-parameters-blanket.refused.wy` overlaps).

Trusted, as the rest of the trait rules: the checker's bound check, which is
tested on both sides, not proved. The bound's text is read back as a type
(`parser::parse_type`) where it is checked.

## Impls for every type that meets a bound

```
impl<K: Any + Eq> Equivalent<K> for K:
    fn equivalent(self: &K, key: &K) -> Bool:
        return self.eq(key)
```

An impl whose type is its own one parameter gives the trait to every type that
meets the parameter's bounds. The library uses it so that any `Eq` key is
equivalent to keys of its own type, as hashbrown does; a program's key type now
needs only `Hash` and `Eq`.

- A type's own impl beside it, or a second impl for every type, is refused
  where the two overlap ("One impl for each type and argument list" above):
  `Text` has `Equivalent<Text>` from it and `Equivalent<String>` of its own.
- Its methods are generic functions under a name no source can spell. A call on
  a value of a concrete type, or through a bound naming the trait, reaches them
  when the type has no impl of its own.
- The impl's trait arguments may be its parameter or concrete types.
- A type with a method of the same name as one of the trait's, not from
  implementing the trait directly, is refused: a trait call would reach it.

Fixtures: `tests/fixtures/traits/blanket*.wy`.

## Contracts on trait methods (2026-11-17)

A trait method may carry a contract over its numbers and its result, written as clauses with
no body:

```
trait Score:
    fn score(self: &Self, cap: U64) -> U64:
        requires cap <= 1000
        ensures result <= cap
```

- Every implementation, a blanket one included, takes the clauses as its own and is proved
  against them (`auto`), with any `ensures` of its own added. It adds no `requires`, and
  names its parameters as the trait does.
- Generic code calling the method through a bound shows the `requires` at the call and
  relies on the `ensures` after it, as for any function with a contract: `fn total<T:
  Score>(a: &T, b: &T) -> U64: ensures result <= 2000` is proved from the bound alone.
- A clause may also read a `pure fn` of the same trait on `self` (or on a parameter of a
  bounded type): `pure fn len(self: &Self) -> U64` and `fn get(self: &Self, index: U64) -> U64:
  requires index < self.len()`. Every implementation of a pure trait method is pure
  (`law-impure.refused.wy`), so two calls on an unchanged value agree: generic code that asked
  `items.len()` may rely on it until the value may have changed (a call given `&mut items`
  forgets it, `law-len-changed.refused.wy`). An implementation proves the clause with its own
  `len` (`law-len.wy`; `law-len-unshown.refused.wy`). Clauses about `self`'s fields directly
  are still not stated.

Fixtures: `tests/fixtures/traits/contract*.wy`.

## `impl Trait` parameters

`fn least(a: impl Before, b: impl Hash) -> U64` is `fn least<A: Before, B: Hash>(a: A, b: B)`
with type parameters no source can name, one for each such parameter, so two `impl Before`
parameters may be different types (`traits/impl-parameter.wy`). Like a type parameter without
`Any`, it takes copied values, not owners (`impl-owner.refused.wy`); a function that takes an
owner writes `<T: Any + Trait>`. Local type annotations use a concrete type or a named
type parameter.

## `impl Trait` returns

An opaque return exposes the traits in the signature. For example, callers of
`fn countdown(start: U64) -> impl Iterator<Item = U64>` can use `for` or pass
the result to a generic iterator consumer. The function body chooses one concrete
type that implements the declared traits, with the specified associated types.
Different declarations give distinct opaque types, even when both return the same
concrete representation. A signature can declare several bounds with `+`.
A directly recursive return can share the hidden type determined by a concrete
base case anywhere in the body. A cycle that supplies no hidden representation
is refused.

The compiler selects the trait implementation at compile time. An owning return
declares `Discard` when the hidden value requires cleanup. A borrowing return
names the lifetimes its hidden value borrows at as bounds: `-> impl Read + 'a`,
`-> impl Read + '_` (elided as any result is), or in a bound's binding
(`-> impl Iterator<Item = &'a U64>`). As in Rust, every type parameter of the
function is captured whether or not a bound names it, and a lifetime only where
one does: a caller keeps the arguments at those lifetimes, and those whose types
name a type parameter, lent while the result is in use, and each `return` is
held to them (`traits/opaque-*.wy`). The hidden type is not `!Move`
(`immovable/opaque-return.refused.wy`): the value a caller holds moves.

## Operators

```
pub trait Add<Rhs>:
    type Output: Any
    fn add(self: Self, other: Rhs) -> Self.Output

impl Add<Duration> for Duration:
    type Output = Duration
    fn add(self: Duration, other: Duration) -> Duration:
        ...

impl Mul<U64> for Duration:        // `250ms * 4`
    type Output = Duration
    ...

impl Mul<Length> for Length:       // a length times a length is an area
    type Output = Area
    ...
```

On values that are not both numbers, `a + b` is `Add.add(a, b)`, `a - b` is `Sub.sub(a, b)`
and `a * b` is `Mul.mul(a, b)`, from `Add<Rhs>`, `Sub<Rhs>` and `Mul<Rhs>` (`import ops`,
library/wasm-ops.wy): the trait's method, never another method of the same name
(`operators-own-method.refused.wy`). The impl is the left operand's type's, with the right
operand's type as `Rhs`, so a type has one impl for each type it is used with
(`operator-rhs.wy`), and the expression's type is that impl's `Output`, which need be
neither operand's (`operator-output.wy`). Both operands are passed by value: copied in, or
moved where the type is not copied, and `Output` may be an owner (`operator-owner.wy`). Two
numbers keep their own operators, and the library gives a number no impl; a program may
(`impl Mul<Money> for U64`, `operator-number-left.wy`).

- The left operand is typed first, then the right. A bare number on the right takes the
  `Rhs` of the left type's impl when the type has exactly one impl of that trait (`level +
  255` with `Add<U8>` alone, `operator-literal-one.wy`). With several it is a `U64`, as a
  bare number is anywhere nothing else says, and the impl for `U64` is looked up; a type
  without one is refused with the impls it has ("`Money` does not implement `Mul<U64>`; it
  implements `Mul<U8>` and `Mul<Money>`", `operator-literal-several*.wy`). No impl is tried
  to see whether an operand would fit. The same holds for a bare number given to any
  trait's method called on a type with one impl of the trait (`Holds.hold(&p, 1)`,
  `impl-arguments-literal-one.wy`).
- What the result is used as never chooses the impl: `let more: Money = price + 5` where
  `Add<U64>` gives a `Total` is refused (`operator-output-asked.refused.wy`).
- `total += price` is `total = total + price`, and `-=` and `*=` likewise. It is refused
  where the impl's `Output` is not the type of `total`
  (`operator-assign-output.refused.wy`, `operator-scale-assign-output.refused.wy`).
- In generic code the bound says what a type parameter adds: `T: Add<T, Output = T>`, `T:
  Mul<U64, Output = T>`, or `T: Mul<T>` with the result a `T.Output` (`operator-generic.wy`).
- An impl may state an `ensures`, proved as any method's (`operator-contract*.wy`). The
  traits state none.
- Refusals: a type with no impl for the right operand's type, with the impls it has
  (`operator-other-type.refused.wy`); a bare number beside a type whose one impl takes
  another type ("the right operand of `+` is a number, and `Length` implements
  `Add<Length>` alone", `operator-literal-other.refused.wy`); a number on the left with no
  impl of its own (`operator-number-left.refused.wy`, `arithmetic/durations-scale-left.refused.wy`);
  a type without the trait, or without `import ops` (`operators-missing.refused.wy`).

`a < b` is `Before.before(&a, &b)`, `a > b` is `sort_after(&a, &b)` (whether `b` is before
`a`, with `a` evaluated first), and `<=`/`>=` their negations (`operators-order.wy`), from
`Before` (which `derive(Before)` makes); `==` is `eq` from `Eq`. These take two values of
the one type (`operator-compare-number.refused.wy`).

A chain (`a + b + c + ...`) is typed left to right in one pass, in steps in proportion to
its length. One expression holds up to 40 such operators, over 41 values, and a longer one
is refused at once (`generic inference complexity limit`: give its parts names with `let`;
`traits/operator-chain.wy`, `operator-chain-depth.refused.wy`).
