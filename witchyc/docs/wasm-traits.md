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

Scalars can implement traits (`impl Same for U64`). An impl can cover
every instance of a generic type and add its own bounds.

```
impl<T: Same> Same for Pair<T>:
    fn same(self: &Pair<T>, other: &Pair<T>) -> Bool:
        ...(*self).first.same(&(*other).first)...
```

`Pair<Square>` then implements `Same`, and `Pair<Plain>` does not unless
`Plain` does. `tests/fixtures/traits/shapes.wy` runs all of this in Wasmtime,
including `Pair<Pair<U64>>`.

## One instance of a type

```
impl Area for Pair<U64>:
    fn area(self: &Pair<U64>) -> U64: ...

impl Area for &U64:
    fn area(self: &&U64) -> U64: ...
```

An impl may name one instance of a generic type, or one reference type. Another instance has
the trait only by an impl of its own (`traits/one-instance*.wy`). No impl is chosen over another:
an instance one beside `impl<T> Area for Pair<T>` or `impl<T: Any> Area for T` is refused as
overlapping, whichever is written first (`traits/one-instance-{every,first,blanket}.refused.wy`).
Inside a generic function a `Pair<T>` is not known to be a `Pair<U64>`, so it does not have the
trait (`one-instance-generic.refused.wy`).

This holds of the traits the language calls itself: `==`, `<`, `for` and `${}` find the impl of
the instance they are used on (`one-instance-language.wy`), a derived `Eq` asks each field's type
for its own, and a map's key law is read of each instance apart (`one-instance-key.wy`,
`one-instance-key.refused.wy`). `derive(Eq)` is for every instance, so an instance's own impl
beside it overlaps (`one-instance-derived.refused.wy`). `Discard` is not for one instance: generic code
ends a `Pair<T>` without knowing which it is (`one-instance-discard.refused.wy`). A built-in capability such as
`Console<Write>` cannot implement a user trait
(`capabilities/trait-impl.refused.wy`). A [record holding a console](../tests/fixtures/dynamic/authority-unconverted.wy)
can implement a method and call it directly. The receiver keeps its
authority visible to the caller.

## How

An ordinary generic call uses static dispatch. The compiler checks the
caller against the trait signature, including the declared inputs,
outputs, contracts and effects. It checks each implementation against
that signature. When the arguments become concrete, the selected call
uses the implementing method or an applicable default. Constraints
alone cannot choose between two overlapping implementations.

A [borrowed dynamic view](wasm-generic-functions.md#borrowing-a-dynamic-interface)
requires a `dyn trait` declaration. A call through the view chooses the
implementation at runtime, including when a generic helper forwards it.
The type of the view fixes the interface and its operations.
The [static and dynamic calls](../tests/fixtures/dynamic/authority-separate.wy)
can coexist even when only one receiver can form a borrowed view.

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

A transparent receiver alias shares the impls of its target. For
example, given `type Mirror<U, V> = Pair<V, U>`, an
[impl for `&Mirror<T, U>`](../tests/fixtures/traits/receiver-alias-pointee.wy)
applies to `&Pair<Bool, U64>` with `T = U64` and `U = Bool`.
The [same impl under the other spelling](../tests/fixtures/traits/receiver-alias-pointee-overlap.refused.wy)
overlaps it. This check includes [imported aliases](../tests/fixtures/traits/receiver-alias-downstream.wy).
A receiver alias that expands to the impl's single type parameter
declares a [blanket impl](../tests/fixtures/traits/receiver-alias-blanket.wy).

Every receiver lifetime must be available independently. An alias
may [swap two lifetimes](../tests/fixtures/traits/receiver-alias-pointee-flip.wy).
It cannot [tie them together](../tests/fixtures/traits/receiver-alias-pointee-same.refused.wy)
or [fix them to `'static`](../tests/fixtures/traits/receiver-alias-pointee-static.refused.wy).
Lifetime choices cannot direct a call to a different impl.

Repeated occurrences of a parameter have to agree. In the
[routing example](../tests/fixtures/traits/header-groups.wy),
`impl<X> Route<Wrap<X>, Bool> for X` can serve a `Table` with
`Wrap<Table>`. It cannot serve a `Table` with `Wrap<Row>`, so a
separate impl can serve that call. A second impl for `Table` with
`Wrap<Table>` [would overlap](../tests/fixtures/traits/header-common-root.refused.wy).
These rules also apply to impls declared in different modules.
For example, [a route with two wrapped inputs](../tests/fixtures/traits/header-nested.wy)
can use `impl<X> Route<Wrap<X>, Wrap<X>> for X` only when both
inputs wrap the receiver type. A separate impl for `Row` with
two `Wrap<Row>` inputs [would overlap](../tests/fixtures/traits/header-nested-open.refused.wy).

### Parameters from the receiver and the trait

The [map helpers](../library/wasm-span.wy) such as `get_by_span`
remain free functions. An inherent impl must cover every instance
of a type or one specific instance. A trait impl can also bind
parameters through its trait arguments. The [query on a string
map](../tests/fixtures/hashmap/query-input.wy) uses the borrowed
key to supply one of those arguments.

```
impl<Y, X> Finish<Y> for Tag<X>:
    type Reply = Duo<Tag<X>, Y>
    fn close(self: Tag<X>, y: Y, port: &Console<Write>) -> Duo<Tag<X>, Y>:
        return Duo(self, y)
```

For a `Tag<Bool>` and a `U64`, the arguments in declaration order
are `Y = U64` and `X = Bool`. A generic caller can [pass the result
of another method](../tests/fixtures/traits/parts/input-chain.wy) as
the receiver. Its `where W.Out: Finish<C>` supplies the second method
and the type `W.Out.Reply`. The caller must respect both methods'
[declared effects](../tests/fixtures/traits/input-chain-quiet.refused.wy).

Give each parameter a direct position in the receiver or the trait
inputs. An associated output alone [cannot choose an
argument](../tests/fixtures/traits/input-open.refused.wy). The same
parameter may appear more than once. All its occurrences must agree,
even if the receiver's fields have [different
types](../tests/fixtures/traits/input-fields.wy).

When a bound or a single impl fixes some arguments, the caller can use
those facts immediately and learn the rest from another use. In the
[map example](../tests/fixtures/hashmap/query-input.wy), the receiver
`HashMap<String, V>` determines the result element type, and the
query supplies `Q`. In [this example with two bounds](../tests/fixtures/traits/input-later.wy),
`Get<X>` fixes `X` and then `Link<X, Boxed<X>>` determines the result.
Either order of bounds works. With several possible impls, [supply
enough information to identify the inputs](../tests/fixtures/traits/input-ambiguous.refused.wy).

A query can itself hold a reference. For example, the
[entry and the key](../tests/fixtures/traits/parts/input-origin.wy)
have the same lifetime parameter. The impl returns the key's stored
reference even though the result names the lifetime of the receiver
borrow. [Use that result](../tests/fixtures/traits/input-origin.wy)
before changing the value borrowed by the key.

The [direct call](../tests/fixtures/traits/query-step-direct.wy)
uses an impl with two independent inner lifetimes. The value borrowed
by the key can change while the result is live. Through a
[generic helper](../tests/fixtures/traits/query-step-forwarded.refused.wy),
the same update has to wait. The helper works for both impls.
You can [replace the key](../tests/fixtures/traits/query-step-replace.wy)
itself in either case. The method cannot
[return an address into the key](../tests/fixtures/traits/query-step-storage.refused.wy).

### Choosing the method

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
type's impls of the trait may. `wasm-caps` reads them too: a trait call on a type reaches
each impl whose arguments a type given there fits, and every impl of that trait the type has
where an argument is not known (`traits/impl-arguments-caps.wy`).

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

A trait declares an associated type, `type Item` for a copied value, and `type Item:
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

- Generic code may use the bounds declared on the output. For example,
  `type Key: Eq + Hash` lets a caller compare and hash a key. Each implementation
  must establish both bounds, even for a type parameter and even if unused.
  A plain `type Item` promises no methods.
- A bound may bind it, after the trait's arguments: `I: Seq<Item = U64>`, or `<T: Eq, I:
  Seq<Item = T>>` to give it a name with bounds of its own, or `B: Seq<Item = A.Item>`.
  Then it is that type, and a call must give an `I` whose impl says so.
  For two source parameters, `where A.Item = B.Item` and
  `where B.Item = A.Item` both require the same item type. The left side
  must name an unambiguous output. Circular bindings are rejected.
- Knowing `I` gives `I.Item`, at a call and in each instance. The item's type never says
  what `I` is: `fn pick<I: Seq>(item: I.Item)` called with a number leaves `I` open.
- If two bounds declare `Item`, write `(I as Seq).Item` or `(I as Bag).Item`.
  Include the trait arguments, as in `(I as Read<T>).Out`. Two different
  equations for the same receiver, trait, arguments and item are refused.
- Follow a chain of outputs when the intermediate bounds are known. For
  `D: Database`, a database declaring `type Table: Table`, a table declaring
  `type Row: Row`, and a row declaring `type Key: Eq + Hash` give
  `D.Table.Row.Key` both key bounds. See [the downstream client](../tests/fixtures/traits/database.wy)
  and [its declarations](../tests/fixtures/traits/parts/database.wy).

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
- A family must be applied with all of its lifetime, type and constant inputs.

A record, sum or alias can require a trait on a type parameter. Write
`type Peekable<I: Any + Iterator>` to store both an `I` and an
`Option<I.Item>`. The equivalent where clause is `where I: Any + Iterator`.
Forming the type checks the bound, including in unused signatures and
before discarding an alias argument. A function taking `&Lookup<D>` can
use the `Database` bound of `Lookup` and refer to `D.Table.Row.Key`.
See `iterators/peekable.wy`, `traits/database-record.wy` and `where/data.wy`.

Following a path uses each declared output bound in turn. A local
variable can hold an intermediate result. A helper may supply the
next receiver, including one defined later in the file. For example,
[this imported hierarchy](../tests/fixtures/traits/parts/steps.wy)
has two choices at each of 13 levels. The
[caller](../tests/fixtures/traits/paths-runtime.wy) follows only the
left results. Each impl must still supply a valid right result.
[This impl](../tests/fixtures/traits/paths-runtime.refused.wy)
violates that bound and is rejected.

Equating an output to another type carries its guarantees with it.
Suppose `Database.Table: Table`, `Table.Row: Row` and
`Row.Key: Eq + Hash`. In a function with
`D: Database<Table = T>`, the result of `d.table()` has type `T`.
The function can call `row` on that result and name `T.Row.Key`.
It does not have to repeat `T: Table`. See the
[inferred table](../tests/fixtures/traits/database-equality-implication.wy)
and the [explicit version](../tests/fixtures/traits/database-equality-explicit.wy).

A result can also be a constructed type. If `T.Row = Entry<K>`,
the path `T.Row.Key` continues on `Entry<K>`. Its `Row` implementation
can determine the result as `K`. A qualified use such as
`(T.Row as Row).Key` selects the same output. The equations can be
written [from the root](../tests/fixtures/traits/database-equation-forward.wy)
or [from the key](../tests/fixtures/traits/database-equation-reverse.wy).
An [impossible equation](../tests/fixtures/traits/database-equation-unreachable.refused.wy)
fails even if nobody calls that function.

### Reading an associated type on a concrete receiver

A named type can supply the receiver directly. For example, a page
whose only matching implementation is `Layout<Bool>` has the same
answer for `Page.Item` and `(Page as Layout<Bool>).Item`. When two
applications match a short name, include the trait and its inputs.

```wy
trait Layout<K = Bool>:
    type Item
type Packet:
    tag: Bool
impl Layout for Packet:
    type Item = U64
impl Layout<U64> for Packet:
    type Item = Bool

fn answer(flag: (Packet as Layout<U64>).Item) -> (Packet as Layout).Item:
    if flag:
        return 42
    return 0
```

Here `Packet.Item` is ambiguous. The result type uses the default
`K = Bool`. The parameter selects the other implementation. The
[complete example](../tests/fixtures/qualified-types/layout.wy) also
uses a projected type in a record, a variant and another projection.

The receiver and the trait inputs in this form must be known
independently of the function's type parameters. A family may still
take arguments from the caller. For example, a function can receive
`(Packet as Storage).Buffer<T, 2>` and return a `T`. A lending family
with type arguments keeps the step and the origins inside the element
at each use. See the [element](../tests/fixtures/qualified-types/element.wy),
[length](../tests/fixtures/qualified-types/length.wy) and
[lending](../tests/fixtures/qualified-types/lending.wy) examples.

The receiver must satisfy its own bounds, including those of a
transparent alias. A short name requires access to the selected trait.
An alias exported by its defining module can expose the result without
giving other modules permission to select a private trait. A projected
owner still moves once and an opaque output still exposes only its
declared interface.

Take an [entry with two keys](../tests/fixtures/qualified-types/selected-alias-head.wy).
`Alias<U64>` expands to `Entry<U64>` and `Arg<U64>` expands to `Bool`.
After checking the bounds on both aliases, the read
`(Alias<U64> as Row<Arg<U64>>).Key` selects `Row<Bool>`. Its key is
a boolean. The key of `Row<U64>` is a number. Removing the
[boolean implementation](../tests/fixtures/qualified-types/selected-alias-missing.refused.wy)
makes that read fail even though the numeric one is available.

### Giving a lifetime to an associated type

In this example each result borrows the field for the duration of a
particular call. The trait, implementation and caller can use different
names for that duration.

```witchy
trait Reader:
    type Result<'s> where Self: 's
    fn read<'s>(self: &'s Self) -> Self.Result<'s>

type Word:
    tag: U64

impl Reader for Word:
    type Result<'item> = &'item U64
    fn read<'q>(self: &'q Word) -> Self.Result<'q>:
        return &self.tag

fn forward<'a, W: Reader>(w: &'a W) -> (W as Reader).Result<'a>:
    return w.read()
```

Write `Self.Result<'s>` in a signature, even when no code calls the
method. A [trait with an input](../tests/fixtures/qualified-types/declaration-qualified-input.wy)
can also spell this `(Self as Reader<T>).Result<'s>` inside
`Reader<T>`. Naming a different input changes the requirement.
A default that refers to the result has to [pass its own lifetime](../tests/fixtures/qualified-types/declaration-qualified-default.wy).

The implementation gives exactly one lifetime parameter here. Its
definition can use that parameter even when no method mentions
`Result`. A lifetime from the implementing type or a trait input
is also in scope. Merely declaring another lifetime on the impl
cannot supply one. In the method, applying the equation to `'q`
gives `&'q U64`. A definition promising `&'static U64` would rule
out returning an ordinary borrow of `self.tag`.

With a known receiver, `Word.Result<'a>` and
`(Word as Reader).Result<'a>` name the same type here. A concrete
read of a family with lifetime arguments alone currently requires
one argument and a reference to a value with no further loans.
That reference must borrow for the family's own lifetime. The
[write after the last read](../tests/fixtures/qualified-types/step-last-use.wy)
is allowed. A [write before that read](../tests/fixtures/qualified-types/step-write.refused.wy)
or [returning the loan as static](../tests/fixtures/qualified-types/step-static.refused.wy)
is refused. A [unique reference](../tests/fixtures/qualified-types/step-unique.wy)
also needs an output declaration that admits a value that cannot be copied.

When two inputs have separate lifetimes, the result can borrow
just one of them. In [this example](../tests/fixtures/qualified-types/borrowed-outer.wy)
`pick` borrows its receiver. The call `reverse(&left, &right)`
passes `right` as the receiver through two generic helpers. You
can replace `left` before reading the result. Passing
[the same variable twice](../tests/fixtures/qualified-types/borrowed-outer-aliased.refused.wy)
would make that replacement invalidate the reference. It is also
an error to [write between two reads](../tests/fixtures/qualified-types/borrowed-between.refused.wy)
of the borrowed field. You can [write after its last use](../tests/fixtures/qualified-types/borrowed-last.wy).

### Equations on a constructed receiver

The [example library](../tests/fixtures/where/parts/output-constraints.wy)
implements `Family` for `Container<T>` with `Item = Entry<T>` and
`Other = T`. A function may restrict which containers it accepts.

```witchy
fn read<T>(data: &Container<T>) -> U64 where Container<T>: Family<Item = Entry<U64>, Other = U64>:
    return data.item().value
```

The [whole program](../tests/fixtures/where/output-equation-through-method.wy)
passes a container of numbers. Its caller checks the equations for that
particular container. The body can use `item()` as an `Entry<U64>`.
The equation gives no conversion for a
[separate field](../tests/fixtures/where/output-equation-unrelated-nested.refused.wy)
whose type is `T`. A [different caller](../tests/fixtures/where/output-equation-caller.refused.wy)
cannot choose a conflicting result.

All equations in the same declaration must hold together. Requiring
`Item = Entry<U64>` and `Other = Bool` would require two different
values for `T`. Requiring `Item = T` would make `T` contain itself as
a type argument. Both [conflicting requirements](../tests/fixtures/where/output-equation-conflict.refused.wy)
and [cycles across receivers](../tests/fixtures/where/output-equation-mutual.refused.wy)
fail when the compiler checks the declaration.

An implementation can fix an output independently of its receiver's
arguments. For example, [every `Packet<T>`](../tests/fixtures/where/parts/fixed-output.wy)
has `Flag.Output = Bool`. A [generic reader](../tests/fixtures/where/output-fixed.wy)
can require `Packet<Element>: Flag<Output = Bool>`. Asking for
[`Output = U64`](../tests/fixtures/where/output-fixed.refused.wy) fails
even before a caller supplies `Element`. The error names the receiver
as it appears in the reader, including the enclosing type in a
[nested application](../tests/fixtures/where/output-fixed-nested.refused.wy).

### Type arguments and projected outputs

Every argument to a trait alias must itself be a valid type. For
example, `trait Ignore<V> = Core` makes no use of `V`, but
`Ignore<Bounded<U64>>` still requires the bound of `Bounded`.
An additional layer of aliases
[preserves the same check](../tests/fixtures/where/ignored-alias-nested.refused.wy).

A generic method can use more output types than it names in its
signature. In [this example](../tests/fixtures/provided/outputs-extra.wy)
the caller asks for `D.Key` and the method calls `key` on `D`. Its
implementation can use `D.Hidden` internally. A caller cannot exchange
these types. The rule is the same for required and inherited methods.
[This example](../tests/fixtures/traits/paths-method.wy) calls a generic
default and passes its result through the remaining twelve levels.
[Another](../tests/fixtures/traits/paths-recur.wy) follows an output
through a sum payload or a recursive call on a wrapper.

A data input also supplies its equations and its requirements on nested
items. For example, a function taking `&Cache<K>` where `Cache` declares
`T: Source<Item = U8>` can call `get` on the source and use the result
as a byte. Changing `Item` in a second bound on `K` to `U64` is a
conflict. See [the record](../tests/fixtures/where/output-ordinary.wy),
[the alias](../tests/fixtures/where/output-alias.wy) and
[the nested bound](../tests/fixtures/where/output-nested.wy).

In `impl<X: Get> Read for X`, `X.Item` is supplied by the bound on
`X`. Within the impl, `Self.Item` names the output of `Read` being
defined. These can be [different types](../tests/fixtures/traits/blanket-output-different.wy).
Writing `type Item = X.Item` forwards the bound's output. Writing
`type Item = Self.Item` instead would define an item in terms of itself.

Trait arguments retain their identity when a type is formed. A
projected field that borrows needs a lifetime origin. See
[the family examples](../tests/fixtures/typed-family/storage.wy)
for type and length inputs, and [associated constants](wasm-generic-functions.md#associated-constants)
for fixed scalar arrays.

A trait can provide an overridable default such as `type Output: Any = Self`.
The compiler checks it under the trait's own requirements. An impl can
choose a different output. When one default refers to another item, the
selected impl supplies that item, including its overrides. A generic
caller still needs an equation to treat `T.Output` as `T`. The same rule
applies to a lifetime family. See `traits/associated-type-default.wy`,
`traits/default-chain.wy` and `traits/family-default.wy`.

A trait method's contract may be stated beside an associated type, in the vocabulary
contracts have (numbers, the result, argument-free pure methods of `self`): `fn rank(self:
&Self, item: Self.Item) -> U64: ensures result <= self.len()` is proved by each impl with
its own `Item` (`traits/contract-associated-type.wy`). A clause reads no value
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

An alias can spell out a method borrow. With
`type Hold<'a> = &'a U64`, a trait can return `Hold<'x>` and
its implementation can return `&'r U64` when `'r` is the
corresponding method parameter. Give every lifetime explicitly
when switching spellings. Keep the permissions and the order of
lifetimes after expanding the alias. In particular, an alias for
`Pair<'b, 'a>` exchanges two slots even if each slot holds a
reference to a U64. See the [working pair](../tests/fixtures/where/lending-alias-pair.wy)
and the [refused exchange](../tests/fixtures/where/lending-alias-pair.refused.wy).
For borrows fixed outside the method, keep one spelling throughout.

Other examples include `traits/borrows-clause.wy`, `borrows-past.wy`
and `borrows-*.refused.wy`.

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

## Impls for references

```
impl<T: Any + Area> Area for &T:
    fn area(self: &&T) -> U64:
        let inner = *self
        return inner.area()
```

A trait can have a generic implementation for `&T` and a separate
one for `&mut T`. The same overlap checks apply as for named types.
An [implementation for one reference type](../tests/fixtures/traits/one-instance.wy)
cannot coexist with a blanket one covering the same inputs.
A slice `&[T]` has its own type.

`r.area()` on an `r: &Square` still calls `Square`'s, the nearer one; the reference's own is
used where a type parameter is given the reference (`twice(&r)` of `twice<T: Area>(x: &T)`)
and for a method that takes its receiver by value. The prelude implements `Discard` for both
kinds, doing nothing, which is how a container of references is discarded
(`references/impl-for-reference*.wy`).

## What traits leave out

A bound alone provides no runtime view. Dynamic dispatch requires a
borrow and an interface whose methods can be called through it.
Generic methods and methods returning `impl Trait` require static
dispatch. A contract can refer to scalar arguments, the result and
pure methods of `self`. See [contracts on trait methods](#contracts-on-trait-methods-2026-11-17).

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
the trait's arguments and in its own bounds. Match the receiver and the trait's
inputs to find the arguments in the [impl's declaration order](#parameters-from-the-receiver-and-the-trait). `Pair<U64>` is a `Holds<U64>` and meets `C: Holds<U64>`; it is not a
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

## `where` clauses

```
fn total<T, U>(a: &T, b: &U) -> U64 where T: Any + Scored + Named, U: Any + Scored:
    ...

impl<A, B> Scored for Pair<A, B> where A: Any + Scored, B: Any + Scored:
    ...

fn first_score<S>(source: &S) -> U64 where S: Any + Source, S.Item: Scored:
    ...
```

A function's `where` clause follows its result and effect annotations.
An impl puts it after the implementing type. Records, sums and type
aliases put it after their parameters, before the body or equation.
For example, `type Saved<I> where I: Source = Cache<I>` requires the
bound each time the alias is used. See the [sum and alias example](../tests/fixtures/where/data.wy).

For `where T: Any + Scored`, add the bounds to those already on `T`.
You can split the bounds between the parameter list and the clause,
as in [this example](../tests/fixtures/where/basic.wy). In a function
you can also write a lifetime requirement such as `'a: 'b`.

An associated type can have its own requirement. With
`where S: Source, S.Item: Scored`, the body may call `Scored`
methods on the item. The [caller](../tests/fixtures/where/associated.wy)
must provide a source whose item meets that bound.
Follow the declared bounds for each step of a longer path such
as `D.Table.Row.Key`. A [missing output](../tests/fixtures/where/no-such-associated.refused.wy)
or an [unmet requirement](../tests/fixtures/where/associated-unmet.refused.wy)
is an error.

A [constructed receiver](#bounds-on-a-constructed-type) or a
reference can also be the subject of a trait requirement. For
`where Pair<T>: Score`, check the pair after substituting `T`.
For [`where Pair<U64>: Score`](../tests/fixtures/where/closed-predicate.wy)
the answer is already known. A [false requirement](../tests/fixtures/where/closed-predicate-unmet.refused.wy)
fails even if no caller uses the function. A bare name in the
parameter form has to be a declared parameter. Both an
[unknown name](../tests/fixtures/where/undeclared.refused.wy)
and [`where U64: Scored`](../tests/fixtures/where/concrete.refused.wy)
fail that check.

An ordinary trait declares [supertraits](#supertraits) on its
header. A method can have its own `where` clause. For requirements
on `Self`, see [shared helpers](#methods-with-type-parameters-of-their-own). A
trait alias can also use a condition on an associated constant
of `Self`.

## Supertraits

```
trait Ranked: Scored + Named:
    fn rank(self: &Self) -> U64
    fn total(self: &Self) -> U64:
        return self.rank() * 100 + self.score() * 10 + self.id()

fn ranked<R: Ranked>(value: &R) -> U64:
    return scored(value) + value.id() + value.rank()
```

The traits after a trait's name are its supertraits: a type that implements `Ranked`
implements `Scored` and `Named`. The list ends at the `:` that opens the trait's block, or
at the end of the line for a trait with no methods of its own (`trait Both: Eq + Hash`).

- A bound gives its supertraits, and theirs: under `R: Ranked` a value has `score` and `id`,
  is given where `S: Scored` is asked for, and `R.Item` names an associated type a
  supertrait declares. `Self` in the trait's own default methods has them too.
- An impl is refused where its type does not implement a supertrait: "`Player` does not
  implement `Scored`", at the impl. A generic impl is asked with its own bounds: `impl<T>
  Ranked for Pair<T>` needs `Pair<T>: Scored` for every `T`, so its `T` is bound as
  `Scored`'s impl for `Pair<T>` bounds it.
- A supertrait may take type arguments, written over the trait's own type parameters and
  `Self` (`trait Grow<By>: Scale<By>`), and may bind an associated type (`trait Numbers:
  Seq<Item = U64>`).
- A bound for the supertrait does not give the trait below it (`S: Scored` has no `rank`),
  and no trait is above itself ("`First` is its own supertrait").

Every path to the same trait with the same inputs contributes its equations.
For example, under `trait Numbers: Seq<Item = U64>`, both
`T: Numbers + Seq` and `T: Seq + Numbers` give `T.Item = U64`.
Repeating that equation in a separate bound is fine. A conflicting equation
such as `T: Numbers + Seq<Item = Bool>` fails at the declaration, even if
nobody calls the function. Within a single bound each item is written once.

When `Both` implies `Read<U64>` and `Read<Bool>`, a binding on
`Both<Item = U64>` is ambiguous. Write `Both + Read<U64, Item = U64>`
to bind the first application. Read the separate outputs as
`(T as Read<U64>).Item` and `(T as Read<Bool>).Item`. Two different
routes to the same `Read<U64>` count once. An alias in the input or
output must meet its own bounds even when both routes name the same
underlying type.

When two trait applications become one at a call, their associated
outputs must agree. For example, if `Via<K>` extends `Select<K>`,
then `T: Via<A, Item = U64> + Select<B, Item = Bool>` requires
different keys for `A` and `B`. See [distinct inputs](../tests/fixtures/supertraits/merged-distinct.wy),
[consistent repeated inputs](../tests/fixtures/supertraits/merged-coincident.wy)
and a [conflicting generic call](../tests/fixtures/supertraits/merged-forward.refused.wy).

These same premises apply to generic method contracts. The implementation
can rename a method lifetime in all its uses, including in a `where`
clause. A transparent alias can spell an input or the receiver of a
clause when the contract already supplies its formation requirements.
Changing a lifetime to `'static` or adding a bound on an alias is a
different requirement.

The compiler expands `Ranked` to `Ranked + Scored + Named` before
checking the generic body. For each impl it checks a generated call
whose `Self` has the required supertraits. This checks the implementing
type against each inherited requirement.

Fixtures: `tests/fixtures/supertraits/`.

## Two traits with a method of one name

```
trait Named:
    fn size(self: &Self) -> U64

trait Sized:
    fn size(self: &Self) -> U64

impl Named for Box: ...
impl Sized for Box: ...

fn sized<T: Sized>(value: &T) -> U64:
    return value.size()          // `Sized`'s: the bound says which

Named.size(&box)                 // on a value, the trait is named
```

A type may implement two traits that each have a method of one name, and may have a
method of its own of that name beside a trait's.

- Through a bound, the method is the bound's trait's. With both bounds
  (`T: Named + Sized`), `value.size()` is refused and `Named.size(value)` says which.
- On a value of the type, `box.size()` is the type's own method where it has one. With
  none of its own and two traits', it is refused: "two traits give this type a method
  `size`, `Named` and `Sized`: call the one meant as `Trait.size(value, ...)`".
- A default method of either trait calls its own trait's method.

The traits whose methods the language itself calls by name keep that name on a type that
implements them: `Discard`, `Iterator`, `LendingIterator`, `Walk`, `WalkMut`, `Eq`,
`Before`, `Hash`, `HashKey`, `Show` and the call traits. A type that
implements one has no method of its own named as one of its (`next`, `discard`, `eq`), and
not two of these with a method of one name. Another trait may still give it such a method,
called through a bound or as `Trait.method(value)`; on the value, the name is the
language's trait's.

How: where something else gives the type a method of that name, a trait's impl is filed
by its trait, as an impl of a trait with type parameters is ("One impl for each type and
argument list" below): its methods are functions of their own, `Type.method#n`, found by
the trait and the type (`src/compiler/methods.rs`, `lift`).

Fixtures: `traits/same-method*.wy`, `traits/impl-arguments-two-traits.refused.wy`.

## Default methods

```
trait Area:
    fn area(self: &Self) -> U64
    fn doubled(self: &Self) -> U64:
        return self.area() * 2

impl Area for Square:
    fn area(self: &Square) -> U64:
        return self.side * self.side

impl Area for Strip:
    fn area(self: &Strip) -> U64:
        return self.length
    fn doubled(self: &Strip) -> U64:
        return self.length + 1000
```

A trait method written with a body is a default. An impl that leaves it out has it:
`Square(3).doubled()` is 18, on the value and through a bound (`fn twice<T: Area>(shape:
&T)`). An impl that writes it has its own. A method with no body is still every impl's to
write ("an impl of a trait provides every method of the trait that has no default").

The body is checked once, where it is written, against the trait alone. `Self` there is a
type that implements the trait and nothing more is known of it: `self.area()` and another
default are called, `Self.zero()` calls a method without a receiver, and `Self.Item` and the
trait's own type parameters are types. A field of `self`, or a method of another trait, is
refused there ("field place requires a record", "no trait this type parameter is bound by
has a method of this name", "`Self` does not implement `Other`"). `Self` may be an owner,
so a default follows the rules of a type parameter declared `Any`: a `Self` it is given by
value is handed on or consumed by one of the trait's methods, never dropped.

A default is the code of its own file: it calls that file's private functions, whichever
file the impl is in. It takes capabilities as parameters as any function does. With a
contract (`requires`, `ensures`), its body proves the contract once, and a type that
leaves the method out has it with that contract, as an impl that writes the method must
prove it.

How: the parser rewrites a default into a generic function no source names
(`Trait#method`, with `Self` as its first type parameter, bounded by the trait, and the
trait's type parameters after it), and the trait keeps the signature. An impl that leaves
the method out is given a method that calls that function with its own type
(`src/parser.rs`, `default_method`; `src/compiler/methods.rs`, `defaulted`). So the type
has the method as it has those it writes, there is still no dictionary and no dynamic
dispatch, and nothing after the parser knows of defaults.

Fixtures: `tests/fixtures/defaults/`.

### Methods with type parameters of their own

```
trait Scored:
    fn score(self: &Self) -> U64

    fn beats<T: Any + Scored>(self: &Self, other: &T) -> Bool:
        return self.score() > other.score()

    fn scaled<F: fn(U64) -> U64 nosuspend>(self: &Self, f: F) -> U64:
        return f(self.score())
```

The caller chooses the method's own type arguments on each call. A
signature without a body requires an impl for every implementing type.
An ordinary generic default can be overridden. Both the default and
each override must work for every argument admitted by the bounds.
An override may rename a parameter, including the receiver of an
associated projection. Adding a new requirement is an error.

`provided/signature-alone.wy` and `provided/written-again.wy` exercise
required and overridden methods through a bound. In
`provided/serialize-renamed.wy` the serializer chosen by the caller
determines both arms of the result. In `provided/basic.wy`, `scaled`
calls a callback from a method that cannot pause. The callback needs
a `nosuspend` bound.

A shared helper can place additional requirements on the receiver.
Its `where` clauses may bound `Self` and its associated types further (`where Self:
Discard, Self.Item: Show`), so one method asks more of the type than the trait does, and
a type that lacks it is refused at that call alone. This is how `import iter`
gives every `Iterator` its [chained methods](wasm-iteration.md#chained-methods).
A direct requirement on `Self`, one of its associated types or a trait
input makes the method a shared helper. The caller may still supply
the method's own arguments, as in `it.scale<6>()`.

A requirement on the method's own parameters remains part of an
overridable signature. For example, the caller of
`fn scale<const N: U64>(self: &Self) -> U64 where N >= 4` must prove the
lower bound. An impl can rename `N` to `M` and must keep that bound.
Constructed requirements such as `where Event<T>: Encode` work on
required and default methods. The impl can reorder the requirements.
Trait inputs in them use the types selected by the impl.
See [trait-contract.wy](../tests/fixtures/const-generics/trait-contract.wy)
and [method-input.wy](../tests/fixtures/where/method-input.wy).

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
- A type parameter whose bounds meet the impl's has the trait where a bound asks for
  it: with `impl<T: Coded> Doubled for T`, a `T: Coded` is given where `D: Doubled` is
  wanted. Its methods are still called through a bound that names the trait.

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
neither operand's (`operator-output.wy`). That holds for the expression in parentheses too,
as a receiver or as an operand: `(later - earlier).ms()` calls the duration's method
(`output-receiver.wy`). Both operands are passed by value: copied in, or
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

### The other operators

`/` and `%` are `Div.div` and `Rem.rem`, and `&`, `|`, `^`, `<<` and `>>` are
`BitAnd.bitand`, `BitOr.bitor`, `BitXor.bitxor`, `Shl.shl` and `Shr.shr`: each a trait with
an `Rhs` and an `Output`, as `Add`, found and typed the same way, bare numbers and bounds
included (`operators/arithmetic.wy`, `operators/bits.wy`). `total /= 4` and `total %= step`
assign the result back and are refused where `Output` is another type. Their precedence is
the numbers'. Nothing of a number's operator carries over: a type's `/` says itself what
dividing by its zero is, and its `<<` takes whatever amount its impl takes.

```
pub trait Neg:
    type Output: Any
    fn neg(self: Self) -> Self.Output
```

`-value` is `Neg.neg(value)`, and `~value` and `!value` are both `Not.not(value)`, on a
value that is neither a number nor a Bool. A type parameter negates where its bound says so
(`T: Neg<Output = T>`).

Refusals: a type without the impl (`operators/no-div.refused.wy`, `no-neg.refused.wy`), or
without one for the right operand's type (`bits-other-type.refused.wy`); a type parameter
with no such bound (`unbound.refused.wy`).

### `Index`

```
pub trait Index<At>:
    type Output: Any
    fn index(self: &Self, at: At) -> Self.Output

pub trait IndexSet<At, Item>:
    fn index_set(self: &mut Self, at: At, item: Item)
```

`value[at]` was already the call `value.index(at)`, and `value[at] = item` the call
`value.index_set(at, item)` ([wasm-index.md](wasm-index.md)). The traits name those methods,
so a type may be indexed by more than one type, one impl each, and generic code may index a
`C: Index<U64, Output = U64>` (`operators/index.wy`). A type's own `index` method, such as
`Vec`'s, still comes first. A position of a type with no impl is refused with the impls the
type has (`index-other-type.refused.wy`), and a type that is written to and has no `index`
is not read (`index-read-unset.refused.wy`).

### `Ord`: an order in three ways

```
pub type Ordering:
    Less
    Equal
    Greater

pub trait Ord: Eq:
    fn cmp(self: &Self, other: &Self) -> Ordering
    fn lt(self: &Self, other: &Self) -> Bool:
        return self.cmp(other).is_lt()
    // le, gt and ge likewise
```

`import order`. A type writes `cmp` and has `lt`, `le`, `gt` and `ge` as default methods; it
may write any of them itself where one is cheaper than a whole `cmp`. On a type that
implements `Ord`, and on a type parameter bound by it, `a < b` is `Ord.lt(&a, &b)`, `a <=
b` is `Ord.le(&a, &b)`, `a > b` is `Ord.gt(&a, &b)` and `a >= b` is `Ord.ge(&a, &b)`, the
left operand evaluated first (`operators/ord.wy`). A type with `Before` and no `Ord` keeps
the comparisons above; one with both has `Ord`'s. `Ordering` has `is_lt`, `is_le`, `is_gt`,
`is_ge`, `is_eq`, `reverse` and `then` (this order, or the next where this one is `Equal`:
orders by a first key, then a second). `U8` to `U64` and `Bool` implement `Ord`.

`Ord` has `Eq` above it, so an ordered type has `==`
(`operators/ord-no-eq.refused.wy`), and nothing checks that `cmp` is an order, as nothing
checks `before`. A type with neither trait has no `<` (`ord-unordered.refused.wy`).

A chain (`a + b + c + ...`) is typed left to right in one pass, in steps in proportion to
its length. One expression holds up to 40 such operators, over 41 values, and a longer one
is refused at once (`generic inference complexity limit`: give its parts names with `let`;
`traits/operator-chain.wy`, `operator-chain-depth.refused.wy`).

## Concrete cases

A [specialized function or inherent method](reference-dispatch.md#choose-a-body-after-substitution)
can supply an exact or structural case. The generic declaration determines
the caller's bounds and result type. Trait lookup still chooses one implementation.
The source authority report conservatively follows every case of a reachable fallback.

### Naming a group of bounds

`trait Lookup<K: Any> = Hash + Equivalent<K>` lets a query take both
requirements as `Q: Any + Lookup<K>`. The caller supplies the same impls
as for the expanded bounds. Implement the individual traits. A direct
impl of the alias or a cycle between aliases is an error.

An alias can bind an output, as in `trait Items<T> = Seq<Item = T>`.
An additional equation for the same trait, arguments and output must
agree. See `traits/alias-lookup.wy` for the expanded and abbreviated forms
and `traits/alias-out.wy` for a projected return type.

### Trailing type arguments

In `trait Add<Rhs = Self>`, omitting `Rhs` gives it the implementing
type. Thus `impl Add for Duration` and `impl Add<Duration> for Duration`
overlap. `impl Add<Duration> for Instant` has a different receiver.
A bound `T: Add` means `T: Add<T>`. It says nothing about the output
beyond the declared requirements.

A data type can refer to an earlier parameter, as in `type Duo<A, B = A>`.
Use `Duo<Duration>` for two durations or `Duo<Instant, Duration>` for
the mixed pair. An explicit argument takes precedence. Defaults must be
trailing. The compiler checks them at the declaration even if every
caller supplies the argument. A later parameter or a name available
only at the call site cannot supply a default.

A [scalar default](wasm-const-generics.md#defaults) can follow a type
default. Named equations come after the positional inputs. In
[`Scale<Output = U64>`](../tests/fixtures/defaults/mixed-equation.wy),
both the type and the width come from the declaration.

A borrowed view may omit inputs that follow from the declaration and
the supplied arguments. For [`dyn trait Check<X = U64, const Width: U64 = 7>`](../tests/fixtures/defaults/mixed-view.wy),
`&dyn Check` and `&dyn Check<U64, 7>` give access to the same methods.
Passing one spelling to a function expecting the other preserves
[the loan on the receiver](../tests/fixtures/defaults/mixed-view-lend.wy).
A [default of `Self`](../tests/fixtures/defaults/mixed-view-closed.wy)
requires the caller to write the type because a view hides the receiver.
Keep any [associated equations](../tests/fixtures/defaults/mixed-view-output.wy)
in the view.

A default can project through the bounds of an earlier parameter.

```wy
trait Read:
    type Item

type Pair<S: Read, V = S.Item>:
    tag: S
    val: V

trait Tag<V = Self.Item>: Read:
    fn val(self: &Self) -> V
```

If `One` implements `Read` with `Item = U64`, then `Pair<One>`
stores a `One` and a `U64`. A [generic caller](../tests/fixtures/defaults/scope-projection.wy)
can return the second field as `S.Item`. The same rule works with
[a where clause](../tests/fixtures/defaults/scope-where.wy).
If the default uses a declared lifetime, the resulting borrow uses
the [actual lifetime](../tests/fixtures/defaults/scope-renamed.wy)
supplied in that position. Passing a type as an argument preserves
the lifetimes in that type.

`Tag` can use the output of `Read` because that supertrait is
available before choosing `V`. A parent that [needs `V`](../tests/fixtures/defaults/scope-super-cycle.refused.wy)
cannot determine it. The same restriction applies to an output of
`Tag` itself. If both traits declare `Item`, use
[`(Self as Read).Item`](../tests/fixtures/defaults/scope-super-both.wy)
to select the parent's output. Parent outputs also work directly
in a [required method](../tests/fixtures/traits/parent-output-repeated.wy)
or a [generic default method](../tests/fixtures/traits/parent-output-generic-forward.wy).

An implementation can mention a bounded type before the implementation
that satisfies its bound. See [an example](../tests/fixtures/where/header-ordinary.wy).
The dependencies must bottom out. A [cycle](../tests/fixtures/where/header-recursive.refused.wy)
does not establish a bound.

### Bounds on a constructed type

A function can require an implementation for the whole receiver.

```wy
fn emit<T>(e: &Event<T>) -> U64 where Event<T>: Encode:
    e.encode()

fn outer<T>(e: &Event<T>) -> U64 where Event<T>: Encode:
    emit(e)
```

The first call uses the signature of `Encode.encode`. The second function
can pass its own guarantee to `emit`. A caller with `Event<U64>` must
supply `Encode` for that event. An implementation for `U64` alone would
leave the call unsatisfied. A reference can have its own requirement,
as in `where &T: Tag`. See `where/constructed.wy` and `where/ref-dot.wy`.
A bound can also fix an output. For example, `Parcel<M>: Mark<Output = Bool>`
[refuses a parcel producing U64](../tests/fixtures/lifetimes/constructed-associated-conflict.refused.wy).
For a projected result from a reference, keep the subject's lifetime.
[This function](../tests/fixtures/lifetimes/nested-reference-projection.wy)
can return a value from the first reference. Substituting the
[second reference](../tests/fixtures/lifetimes/nested-reference-projection-wrong.refused.wy)
would lend the wrong input.

### Constructed receivers in data and impl declarations

A requirement on a record, sum or alias is checked wherever the
type is formed. An input of that type gives the same guarantee to
the receiving function.

```wy
type Envelope<T> where Event<T>: Encode:
    event: Event<T>

fn emit<T>(e: &Envelope<T>) -> U64:
    return e.event.encode()
```

Here `T` can lack an `encode` method. The guarantee belongs to
the event. The type checker substitutes the arguments of the
application into both the receiver and the trait. It does this
before expanding an alias, even if the expansion erases a parameter.
A reference may also name a fresh lifetime. A guarantee for
`&'static T` alone cannot provide `for<'a> &'a T: View`.

A field declaration must justify its requirements from the outer
type's own premises. A concrete requirement must hold even in an
unused declaration. A circular requirement on the type being
formed is rejected. An impl can impose a requirement on a
constructed receiver. Its methods can rely on it, and a caller
must supply it after selecting the impl. See
[one such impl](../tests/fixtures/where/premise-impl.wy),
[an erased alias](../tests/fixtures/where/premise-erased.wy)
and [a missing premise](../tests/fixtures/where/premise-nested.refused.wy).

### A bound that refers to a trait input

In `trait Source<K>`, the declaration `type Item: Convert<K>` promises
that the item accepts the same key as the source. A function bounded by
`S: Source<X>` can call the item's conversion with an `X`. Even an unused
implementation of `Source<U64>` must supply an item implementing
`Convert<U64>`. An output bound may refer to the implementing type as
`Self`. See `traits/head-bound.wy` and `traits/head-self.wy`.


## Outputs used by a method

A method can use just one of a trait's associated types. In the
[generic callback example](../tests/fixtures/provided/demand-authority.wy),
`Execute` declares `Item` and `Extra`. The method `run` takes
`Self.Item` and a callback. The caller only needs an `Execute`
bound. It can pass `v.get()` directly to `v.run`. The callback
retains its own effect restriction and its captured console authority.

The [higher-ranked example](../tests/fixtures/where/witness-upper-unused.wy)
uses a trait on a borrowed value for every lifetime. The generic
helper can use the trait's number and constant without choosing a
concrete type for an unrelated output. The bound is still required
at the call.

A `where` premise can also give an associated type for a constructed
receiver. For example, `where for<'a> &'a T: Pick` makes
`(&T as Pick).Value` available in a generic helper. The output keeps
the origin of the receiver's borrow. A helper returning a value tied
to its first reference cannot return one borrowed from a second
reference with a different lifetime. The examples in
[`lifetimes/`](../tests/fixtures/lifetimes/nested-reference-projection.wy)
exercise this rule, a captured reference, and a visible implementation
whose const argument is symbolic.
