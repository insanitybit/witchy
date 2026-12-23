# Generic functions

The compiler checks a generic body against its declared bounds, even if
the program never calls it. A concrete call instantiates the checked
body. Instance selection, target layouts and any remaining obligations
must succeed before publication. Repeated calls with the same arguments
can share code.

```text
fn id<T>(value: T) -> T:
    return value

fn main():
    let byte: U8 = id(1)
    let word: U64 = 2
    let same_word = id(word)
```

Type parameters belong to the declaring function and have a position
in its parameter list. Renaming a parameter preserves its identity.
A plain `T` permits copying. Use `T: Any` to allow owners and `()`.
A parameter can also stand for a [borrowed value](wasm-views.md#a-view-as-a-type-argument)
unless a bound such as `'static` excludes the borrow. A body may use
the operations guaranteed by its bounds. Copying alone gives no method
for arithmetic, equality or field access.

A generic function can have contracts. The checker distinguishes
the caller's obligation from the proof of the body, including on
[trait methods](wasm-traits.md#contracts-on-trait-methods-2026-11-17).
A successful type check alone establishes neither.

## Inference without argument effects

A result annotation, a typed argument or a later use can supply a
type. For example, `let x = id(1)` followed by `let b: U8 = x`
makes the argument a byte. With no other constraint, `id(1)` uses
the default number type U64. A parameter that occurs only in an
unconstrained result needs an annotation or an explicit type
argument. See also [constructor inference](wasm-generic-records.md)
and [later uses](#type-arguments-from-a-later-use).

Inference gathers constraints without evaluating expressions or
changing loans. Once a type is known, only constraints that depend on
it need another look. Ordinary argument checking still happens once
in source order. A conflicting argument or later use fails even if
another use has already determined the type.

## Constraints and recursive instances

Bodies retain semantic element-width obligations and call edges with substitutions
in caller types. After all selected bodies are checked, requirements propagate
through those edges without walking source AST or rechecking ownership. Requirement
states are deduplicated per definition; at most 4096 states per definition, not a
global call/token ceiling. Repeated empty-edge visits are not new constraints.

Recursive SCCs must preserve identical parameter substitutions on each edge.
Same-substitution cleanup and mutual recursion are supported; expanding
polymorphic recursion refuses even in unused generic definitions. Function scopes
are compared by real parameter identities, not parameter spelling or index alone.

One deterministic instance inventory keys FunctionId plus actual concrete types.
Nongeneric definitions occupy the initial prefix in source order. Generic instances
are discovered by ordered typed-body traversal, with argument calls first and a
registered/active instance before traversing its callees. Repeated keys reuse the
same ordinal; recursion never starts another body check.

Only actual substituted types enter the concrete lowerer. Unbound parameters
refuse physical lowering. Concrete types map independently across U8, U64, Bool,
arrays and nominal padded records; no global parameter-to-first-client cache is
used. Generic record identity retains definition plus arguments, not printed
names. Canonical names are deferred and appended under depth16/4096-visit and
64KiB name bounds before allocation; symbolic parameters have no concrete name.

Concrete parameter, result, local, frame and descriptor limits apply after
substitution. The emitter also accounts for the imports and helpers of
the final module when checking target limits.

## Ordinary source Vec algorithms

Generic source functions can relay records containing owners, borrow an
`Allocation<T>`, push into spare capacity and take initialized elements.
The checker applies the same ownership and loan rules as in concrete code.
The compiler checks the vector's range operations through its contracts.
See [vector ownership and growth](wasm-vec-growth.md).

## Diagnostic inventory and binding

All programs use `witchy.logical-body.v2`. semantic_body counts N selected
definitions/body checks and M concrete instances, with ordered per-definition
checks/instance counts. selected_functions and coverage keep every semantic
definition once, including unused generics with zero instances.

function_instances lists definition, canonical concrete type_arguments and actual
ordinal for each emitted instance. Calls/helper indices and that receipt use the
same inventory. The reports also record concrete pointee layouts and the
selected [runtime profile](wasm-store-confinement.md).

## Type arguments from a later use

`let mut numbers = Vec.with_capacity(allocator, 2)?` leaves the element type
open. Reading `numbers.len()` before the first push is fine. A push can
take its type from a later local such as `let n: U64 = 17`, including one
inside a branch. An ordinary helper taking `&Vec<U64>` also determines the
element when passed `&numbers`. Every use must agree, including in the other
branch. A number without a determining context falls back to U64.

The same rule applies to `let mut numbers = Vec.new()`. A call to
`accepts<T>(items: &Vec<T>, example: T)` can determine the element
through its second argument. A local alias of `&numbers` carries that
constraint back to the binding. An explicit result type can also fix a
method's receiver argument. See [several vectors in one block](../tests/fixtures/inference/many-later.wy).

The result can pass through a local. In [this example](../tests/fixtures/inference/later-index.wy),
`let value = numbers.index(n)` and a later call to
`show(value)` with parameter type `U8` determine `Vec<U8>`.
The earlier literal `42` fits that element type. A second use that
requires the same value to be a Boolean is an error.

Reading only the length still leaves the element ambiguous. Annotate the
binding in that case. A [generic function](../tests/fixtures/inference/later-free.wy)
can leave the same question open as a constructor. Returning the vector
from a function declared to return `Vec<Bool>` settles it. So does passing
it through [an identity function](../tests/fixtures/inference/later-nested.wy)
to a consumer of `Vec<Bool>`. When pushing the result of a
[local closure](../tests/fixtures/inference/later-chain.wy), a declared
result independent of the captures can settle the element type as well.
A [method on a known receiver](../tests/fixtures/inference/method-argument.wy)
can also determine a vector passed as an argument. For example, calling
`sink.fill(&allocator, &mut entries)` on a `Sink<U64>` with a final
parameter `&mut Vec<T>` fixes the element type to U64. Inference stays
within the current function.
See [the branch and helper examples](../tests/fixtures/inference/receiver.wy).

A later use can also fix a record or a variant. For example, if
`show` expects `&Event<U8>`, then `let event = Event(42)` followed by
`show(&event)` makes an `Event<U8>`. Using `256` in its place fails at
the literal. Using the value as both `Event<U16>` and `Event<U8>`
fails in [either](../tests/fixtures/inference/uses-branch.refused.wy)
[order](../tests/fixtures/inference/uses-swapped.refused.wy). With no
use that determines `T`, annotate the record binding.

The type arguments of a bound count as evidence for inference. Under
`where Event<T>: Encode<U64>` a call that needs `Event<T>: Encode<K>`
can infer `K` as `U64`. Repeating the same bound leaves this answer
unchanged. Two different applications require something else to select
one. The [forwarding example](../tests/fixtures/inference/scoped-inputs.wy)
and its [ambiguous case](../tests/fixtures/inference/scoped-inputs-ambiguous.refused.wy)
show how the receiver and the arguments travel together. A bound that
does not mention a parameter cannot determine that parameter by its
position. Write the [missing argument](../tests/fixtures/inference/scoped-written.wy)
or use the parameter in the bound.

With `let made = memory.try_box(&allocator, value)`, the input and
the failure arm have the same type `T`. The success arm holds
`Box<T>`. Either a [use after unboxing](../tests/fixtures/inference/box-direct-match.wy)
or a [use of the returned input](../tests/fixtures/inference/box-later-err.wy)
can determine an integer literal's width. The same rule applies
[through `?`](../tests/fixtures/inference/box-question-inferred.wy).
[Conflicting widths](../tests/fixtures/inference/box-conflict.refused.wy)
fail even if the allocator always succeeds at run time.

The context can pass through a [chain of calls](../tests/fixtures/inference/uses-chain.wy),
through [separate field reads](../tests/fixtures/inference/uses-pair.wy)
or back from an [indexed element](../tests/fixtures/inference/uses-indexed.wy).
An unannotated number can therefore take its width from the declared
result of the enclosing function, even through `let n = keep(42)`
where `keep<T>(x: T)` returns `T`. Writing `keep<U64>(42)` fixes it to
`U64`. Choosing a width inserts no narrowing conversion.

For example, an array's length and its element type can come from
different places. In [this function](../tests/fixtures/inference/equations-array-call.wy)
`[n, 21]` gives the length two. The later call takes `&[U8; N]`,
which gives the element type and hence the width of `n`. A [literal
outside that width](../tests/fixtures/inference/equations-array-call.refused.wy)
fails where it was written.

A constraint can also pass through a [nested record](../tests/fixtures/inference/equations-nested.wy),
a [generic return type](../tests/fixtures/inference/equations-pattern.wy),
a [matched payload](../tests/fixtures/inference/equations-sum.wy)
or the [arms of a choice](../tests/fixtures/inference/equations-yield.wy).
Qualify the variant when several sums define it and the enclosing
type is still open. The compiler never selects a sum by trying its
payload against several declarations.

Only type information travels back from those uses. Loans and moves
occur in source order. A reference [held by a closure](../tests/fixtures/inference/equations-read-capture.wy)
still [prevents a write](../tests/fixtures/inference/equations-read-mutate.refused.wy)
until its last use. A call to another named function uses that
function's declared signature. Its body contributes no local equations.

## Type arguments written at a call

`zero<U64>()`, `Box.of<U64>(4)` and `box.or<Bool>(true)` give a call its type arguments.
A function is given all of its type parameters or none; a method is given its own, or its
impl block's followed by its own. A parameter the signature does not spell (a `fn(..)`
parameter's type, an `impl Trait` parameter's) is not in the list, and an associated type
(`I.Item`) follows from the type it is of. A written type is held to what an inferred one
is: the kind the parameter admits (`Any`, `'static`), its bounds, the impl chosen and the
loans an argument that borrows carries. It must agree with the arguments and with what the
result is used as.

`<` opens type arguments when it follows a function's or method's name with nothing
between, what is up to its `>` reads as types, and `(` follows the `>` with nothing
between. With one type nothing else could be meant: `a<B>(c)` compared a Bool with a
number and was refused. With several, `f(a<Floor, Roof>(d))` could be two comparisons,
and stays those when `a`, `Floor` or `Roof` is a value: a local, a parameter, a constant
or a variant. A record or a variant takes no type arguments: its type comes from where it
is used. Fixtures: `generic/type-arguments*.wy`.


## Bounds inside an impl receiver

A bound on a field type applies when a record or sum appears in an
impl header. For example, if `Wrapped<T: Read>` is the type of a
packet field, `Wrapped<U64>` requires `U64` to implement `Read`.
The impl for `U64` can appear [after](../tests/fixtures/where/header-field.wy)
or [before](../tests/fixtures/where/header-field-early.wy) the impl
for the packet. A [bounded alias](../tests/fixtures/where/header-field-alias.wy)
makes the same demand before expansion. The field remains required
in both orders. A [sum](../tests/fixtures/where/header-field-sum.wy)
also keeps its payload. A [missing implementation](../tests/fixtures/where/header-field-absent.refused.wy)
fails even if the program never constructs a packet.

If the impl itself names a [bounded alias](../tests/fixtures/traits/receiver-alias-bounded.wy),
write its required bounds on the impl. They must hold even on
[arguments the alias discards](../tests/fixtures/traits/receiver-alias-phantom.refused.wy).
Check the [expanded receiver and the trait inputs](wasm-traits.md#parameters-from-the-receiver-and-the-trait)
for a position that determines each impl parameter. A name that
[disappears during expansion](../tests/fixtures/traits/receiver-alias-pointee-erased.refused.wy)
cannot supply such a position.

## A bound for every step

```witchy
fn show<I: Any + LendingIterator>(it: &mut I) -> U64 where for<'s> I.Item<'s>: Display:
    match it.next():
        Some(x):
            return x.display()
        None:
            return 0
```

Here `Display.display` consumes its receiver and returns a number.
The bound holds for any step during which the iterator is lent. The
iterator can borrow local data. Each item still keeps the particular
step's loan. See `higher-ranked/higher.wy` and `iterators/lending-named-two.refused.wy`.

A reference can also be the receiver, as in `where for<'a> &'a C: Display`.
A premise for a single long borrow cannot establish this bound. Use
each fresh lifetime once in binder order in the receiver. The names
leave scope before the trait inputs and the next clause. These binders
range over lifetimes only.

A lending family can take more inputs after the step lifetime.
Here a source lends back a reference to an element. The caller
must be able to score the result for every step at `U64`.

```witchy
fn take<S: Source>(s: &S, x: &U64) -> U64 where for<'s> S.Item<'s, U64>: Score:
    return s.lend(x).score()
```

The binder introduces only `'s`. The [element](../tests/fixtures/higher-ranked/family-open.wy)
and any [length](../tests/fixtures/higher-ranked/family-length-open.wy)
or flag come from the surrounding scope. A bound for one
[element](../tests/fixtures/higher-ranked/family-heads-missing.refused.wy)
or [length](../tests/fixtures/higher-ranked/family-length.refused.wy)
gives no guarantee at another. The result of a particular call
keeps the loan from that call.

When several bounds give an `Item`, write the trait as well.
For example, `for<'s> (V as Source<U64>).Item<'s, U64>: Score`
lets [a helper](../tests/fixtures/higher-ranked/family-two-heads.wy)
call a function that requires this family. A guarantee about
[`Source<Bool>`](../tests/fixtures/higher-ranked/family-two-heads.refused.wy)
does not suffice, even when both implementations use the same
representation. A [record](../tests/fixtures/higher-ranked/family-data.wy)
can require the same guarantee before any of its fields are read.

When the receiver is a reference, a qualified result can select a
particular input lifetime. In this example `Pick` can return a value
borrowing from its receiver.

```witchy
fn project<'x, 'y, T>(v: &'x T, w: &'y T) -> (&'y T as Pick).Value where for<'s> &'s T: Pick:
    let a = read(&v)
    let b = read(&w)
    return b
```

The [caller](../tests/fixtures/lifetimes/reference-outputs.wy) can
mutate the referent of `v` while using the result. Returning `a`
would require `'x` to outlive `'y`. The same rule applies with
separate premises for `&'x T` and `&'y T` in either order. Writing
`(&T as Pick).Value` under the universal premise keeps both
possible origins.

The trait's own type inputs also select the output. For a bound
`T: Convert + Convert<Bool>` where `Convert<K = U64>` declares
`type Output: Any = K`, use `(T as Convert<Bool>).Output` with
`Convert<Bool>.convert(value, flag)`. The [default result](../tests/fixtures/defaults/qualified-output.wy)
is `Bool` in that implementation. An [override](../tests/fixtures/defaults/qualified-override.wy)
can give `U64`. Generic code needs an explicit binding to rely on
either concrete result.

For a trailing type argument, omitting the argument applies the
declared default before the checker selects an implementation.
For example, `T: Tag` under `trait Tag<V = Self.Item>: Read`
supplies the type that `Read` gives `T`. A caller can project
through [several such bounds](../tests/fixtures/defaults/scope-super-chain.wy).
See [trailing type arguments](wasm-traits.md#trailing-type-arguments)
for the declaration scope and the effect of an explicit argument.

### Giving an opaque result a name

Use a named opaque type when two producers return the same private
representation or when a record needs to hold the result.

```wy
type Numbers = impl Iterator<Item = U64>

type Stream:
    items: Numbers

fn numbers(n: U64) -> Numbers:
    return Counter(n)

fn more() -> Numbers:
    return numbers(40)
```

Here `Counter` implements `Iterator` with `Item = U64`. Users of
`Numbers` can call `next`. A method declared only on `Counter` is
private to the representation. Two aliases with the same bounds and
representation still name different types.

Define the representation in the alias's module. Give each producer
the alias parameters in order. The compiler needs enough information
from one return to reserve a layout. A record constructor, a typed
local or a helper's result can establish that layout, including in an
arm of a branch. It follows local initializers with a bounded search.
Give the returned local a type if the search cannot determine one.
Every producer and every return still has to agree on one hidden type
at each substitution. Another function may accept a `Numbers` and
return it unchanged.
Name a borrowed capture explicitly, as in
`type Reading<'a> = impl Read + 'a`. A caller keeps that input lent
through the last use of the result, including after forwarding it.

On a statically dispatched method, write the bounds in the trait.
A required method and an overridable default can both return
`impl Trait`. Repeat the same bounds and captures on a written implementation.

```wy
trait Factory:
    fn make<'s>(self: &'s Self) -> impl Readout + 's
```

Each impl chooses its own representation. A generic caller may use
`Readout` and must respect the borrow of the receiver. When callers
need to name the family, declare `type Made<'s>: Any + Readout` and
return `Self.Made<'s>` instead. An impl can then give
`type Made<'s> = impl Readout + 's`. The examples in
[the opaque fixtures](../tests/fixtures/opaque-alias/) exercise both
forms with two different borrowing records.

A method may also introduce type and constant parameters. In this
[example](../tests/fixtures/opaque-alias/method-lend.wy), `Link` holds
a reference to the argument. `Readout<T>` consumes it to read a `T`.

```wy
trait Factory:
    fn make<'s, T: 'static>(self: &Self, x: &'s T) -> impl Readout<T> + 's:
        return Link(x)
    fn tag(self: &Self) -> U64
```

Here `'s` keeps `x` borrowed. The receiver's outer borrow can end at
the call. A hidden result may also store values of the captured type
parameters. Those values can themselves contain loans. A caller that
returns a borrowed value extracted through a generic receiver must
allow for the loans held inside that receiver. See
[an outlives bound](../tests/fixtures/opaque-alias/method-reborrow.wy)
and [a static receiver type](../tests/fixtures/opaque-alias/method-param-static.wy).

The default is checked even when every implementation overrides it.
Its private result family depends on the receiver, the trait inputs
and the method inputs. An override can choose another representation.
For example a [length parameter](../tests/fixtures/opaque-alias/method-const-consume.wy)
selects the size of a private array. A Boolean cannot fill a length slot.
The interface must expose `Discard` for a result that requires cleanup.
See [automatic cleanup](../tests/fixtures/opaque-alias/method-cleanup-auto.wy)
and [explicit cleanup](../tests/fixtures/opaque-alias/method-cleanup.wy).
An opaque result cannot hide authority or appear on a `dyn trait`.

An opaque alias can hide the reply from a database adapter. In
[the adapter](../tests/fixtures/traits/parts/adapter.wy), the
request must implement `Policy` for the database's key type.
The [downstream caller](../tests/fixtures/traits/middleware.wy)
forwards that condition as `where Request<D.Table.Row.Key>: Policy`.
It can call `present()` on `Response<D>`. It cannot read the
private field that holds the answer.

### Associated families with type and constant arguments

A storage policy can supply a different buffer representation for
each element type and length.

```wy
trait Storage:
    type Buffer<T, const N: U64>: Any

impl Storage for Inline:
    type Buffer<E, const M: U64> = [E; M]

impl Storage for Heap:
    type Buffer<E, const M: U64> = Box<[E; M]>

type Buffers<S: Storage>:
    short: S.Buffer<U8, 16>
    long: S.Buffer<U8, 64>
```

Here `Inline` and `Heap` are record types. The trait's `Any` lets
the heap policy return an owner. Open the record and consume both
boxes, as shown in the [storage example](../tests/fixtures/typed-family/storage.wy).
The [large buffer example](../tests/fixtures/typed-family/large.wy)
holds 16 and 1024 bytes together. For a U8 array longer than 256
elements, use a multiple of eight through 1024 and initialize it
with a repeat such as `[0; 1024]`. The size limit for a list of
individual elements is still 256. Indexing and slicing count bytes.
Each group of eight bytes of a large array takes one parameter
or result slot. The 256-slot limit still applies to the whole value.

The element parameter is copied. Write `T: Any` on both declarations
for a family that accepts owners as inputs.

Use the same parameter kinds in the trait and the impl. Parameter names
can differ. A typed family can declare a bound such as
`type Entry<T>: Read<T>` or a default such as `type Item<T> = T`.
An impl can override that default. Generic callers know only the
guarantees in the trait.

A [storage policy](../tests/fixtures/typed-family/parts/policy.wy) can
declare `type Buffer<T, const N: U64>: Any = [T; N]`. The default uses
a copied element parameter and a length from this family. A boxed
default requires an `Any` output. The impl can omit the equation or
supply a different one. A caller given only `S: Storage` cannot
index a buffer as an array.

A [generic method](../tests/fixtures/typed-family/method.wy) can
return `Self.Buffer<T, 2>`. An implementation using the inline
default can write `[T; 2]`. An array of length three fails the
signature check. The example bounds the element by `'static`
because the family gives the caller no lifetime for a borrowed
element. Removing that bound would allow the array to retain a
borrow that the caller could no longer see.

A length can be a U64 parameter from the surrounding function or
record. A [generic method](../tests/fixtures/typed-family/open-method.wy)
can take its own length and return `Self.Buffer<T, N>`. Applications
also work in [local annotations](../tests/fixtures/typed-family/open-forward.wy)
and [record fields](../tests/fixtures/typed-family/open-carrier.wy).
For example, this function returns a buffer with its original length.

```wy
fn keep<S: Storage, T, const N: U64>(s: S, b: S.Buffer<T, N>) -> S.Buffer<T, N>:
    return b
```

Array length and total layout limits still apply when a caller
selects concrete arguments. A family can take [Boolean arguments](../tests/fixtures/typed-family/open-flag.wy)
too. Give all arguments in the declared order, as in
`type Input<const On: Bool, T, const N: U64>` and `S.Input<true, U64, 7>`.
An implementation can rename these binders while preserving their kinds.

A declared [guarantee](../tests/fixtures/typed-family/open-guarantee.wy)
such as `type Entry<T, const N: U64>: Size<N>` holds for every admitted
`T` and `N`. An implementation restricted to positive lengths cannot
meet that requirement because it excludes zero. A default must meet
the same guarantee even if every current implementation overrides
it. Only the declared guarantee is available to generic callers.

When two traits declare an `Item` family, use
`(S as Left).Item<U64, N>` or `(S as Right).Item<U64, N>`.
The [qualified example](../tests/fixtures/typed-family/open-qualified.wy)
returns an array from the first policy. Returning the scalar from
the other policy is a type error. A record field keeps its chosen
trait when the surrounding function has both bounds.

A [length expression](../tests/fixtures/typed-family/open-linear.wy)
such as `M + 1` requires enough information to rule out overflow.
The same check applies to every intermediate, even when a later
subtraction would recover the original length.

### Borrowing from a typed family

A [lending window](../tests/fixtures/typed-family/window.wy) can
declare `type Item<'a, T, const N: U64> where Self: 'a`. The
implementation can name its parameters differently and give
`type Item<'step, E, const M: U64> = &'step [E; M]`. An application
must give the lifetime first. An array needs a copied element. A
reference to a single element can also [borrow an owner](../tests/fixtures/typed-family/capture-owner.wy)
when the family declares `T: Any`. The owner stays live and cannot
be disposed of while the result is in use.

Two applications with the same element and length can use different
[origins](../tests/fixtures/typed-family/origin-first.wy). Returning
the first keeps the first input lent while the caller uses the
result. Returning the second in its place requires an outlives
relationship. A [record field](../tests/fixtures/typed-family/read.wy)
must carry the origin through the enclosing record's lifetime.

A [shared default and a mutable override](../tests/fixtures/typed-family/window-permissions.wy)
can implement the same interface.

```witchy
trait Source:
    type Item<'a, T, const N: U64>: Any where Self: 'a = &'a [T; N]
    fn lend<'s, T: 'static, const N: U64>(self: &Self, x: &'s mut [T; N]) -> Self.Item<'s, T, N>
```

The mutable implementation declares
`type Item<'step, U, const K: U64> = &'step mut [U; K]`. Its method
returns a unique reference. The shared implementation can omit the
equation and return a shared reborrow. While the receiver is generic,
the caller has only the declared guarantees. Write `: Any` whenever a
unique result is possible. A generic caller cannot duplicate it.

The compiler checks the default even if an implementation overrides
it. Each [additional output bound](../tests/fixtures/typed-family/lend-bound-default.wy)
must hold for every allowed argument.

Remove `T: 'static` from both methods and the caller to permit a
[window of references](../tests/fixtures/typed-family/capture-array.wy).
The result borrows the array for the step and keeps each stored
reference live. For example, `S.Item<'a, &'b U64, 2>` has a step
`'a` and an element lifetime `'b`. A caller can shorten the step
when the outlives relation permits it. It must preserve the element
lifetime in both directions because the selected implementation
might lend a mutable window. Merely [exchanging the names](../tests/fixtures/typed-family/capture-swap.refused.wy)
would give a different promise even though the layout is identical.

Name each lifetime in the family argument. The check follows an
[optional field](../tests/fixtures/typed-family/capture-optional.wy)
and substitutes the element type supplied to the enclosing record.
When a [local holds static text](../tests/fixtures/typed-family/capture-literal.wy)
the text can satisfy a static element requirement. The local stays
lent through the last use. If the compiler cannot separate what
the reference points to from what it holds, it checks all the loans.

For [two projected fields](../tests/fixtures/typed-family/dual-reorder.wy),
returning them in reverse order requires reversing the corresponding
lifetimes in the result. A direct read of one field can pass through
[a generic identity function](../tests/fixtures/typed-family/dual-forward.wy).
The checker needs a single unconstrained input type and the same
result type for that forwarding rule.

A lending equation declares one lifetime and borrows a type parameter
or an array of it. An ordinary storage family without a lending binder
still rejects [a borrowed argument](../tests/fixtures/typed-family/borrow.refused.wy).

### Returning a borrowed field

The lifetime on a field describes a loan of the slot holding the
value. The value's type can carry separate loans.

~~~witchy
type View<'a, T>:
    val: &'a T

fn get<'b, T: 'static>(v: View<'b, T>) -> &'b T:
    return v.val
~~~

A [local number](../tests/fixtures/lifetimes/generic-field-static.wy)
can supply the slot. Even with `T: 'static`, returning `&'static T`
would promise the caller more than the field gives. The caller keeps
the number lent through the last use of the reference.

For [two fields of the same type](../tests/fixtures/lifetimes/generic-field-split.wy)
each loan must fit the result field that receives it. Exchanging
the fields requires exchanging the lifetimes too, or evidence that
the source lifetimes outlive their destinations. An immutable local
can keep a record made from fields whose origins are known.

### Borrowing a dynamic interface

Declare a trait with `dyn trait` when clients need to choose an
implementation at runtime. The trait remains usable as a static bound.

~~~witchy
dyn trait Rule:
    fn accepts(self: &Self, value: U64) -> Bool

trait Pair: Rule:
    fn both(self: &Self, x: U64, y: U64) -> Bool:
        return self.accepts(x) && self.accepts(y)

impl<T: Any + Rule> Pair for T

fn test<T: Any + Rule>(rule: &T) -> Bool:
    return rule.both(40, 42)

fn valid(rule: &dyn Rule) -> Bool:
    return test(rule)
~~~

Call `valid(&minimum)` for a local value of a type implementing
`Rule`. A binding such as `let view: &dyn Rule = &minimum` holds
the loan until the last use of the view. The shared helper is written
once. Its calls to `accepts` still go through the view.

With `rules: [&dyn Rule; 2]`, you can call `valid(rules[i])` directly.
An [array of views](../tests/fixtures/dynamic/list.wy) can hold rules
provided by different modules. A closure can
[borrow the array](../tests/fixtures/dynamic/list-capture.wy).
The original rules stay lent until the last use of the borrowed views.

A receiver must be eligible for the view. In [this example](../tests/fixtures/dynamic/authority-separate.wy),
both `Test` and `Logger` implement `Rule`. Call `valid(&rule)` on a
`Test` and `log.accepts(43)` directly on a `Logger`. Converting
[the logger](../tests/fixtures/dynamic/authority-separate.refused.wy)
would hide its console. The same restriction applies to a
[stored grant](../tests/fixtures/dynamic/authority-grant.refused.wy),
a scoped brand or a receiver declared `!Move`. Passing a view through
a generic helper preserves these checks. If a [movable holder](../tests/fixtures/dynamic/immovable-box.wy)
owns a box containing a self-borrowing node, borrow the holder.
The node itself still [cannot supply the view](../tests/fixtures/dynamic/immovable-box.refused.wy).

Use `&mut dyn Handler` for a unique view. A method declared
`suspends` may pause even if today's implementation always completes
immediately. This matters in a `nosuspend` block and through generic
forwarding. A different method on the same interface can still be
called in that block if it has no permission to pause.

For a trait with inputs and associated outputs, fix both at the
borrow site. In the [reader example](../tests/fixtures/dynamic/selector.wy),
`&dyn Read<U64, Item = U64>` accepts two readers. A third reader
also takes a U64 index but returns Bool, so it cannot join this
view. Even a method such as `size()` with no index argument uses
the implementation for the chosen input. Give inputs in order,
then each associated type and constant by name in any order. Write
each output even when it agrees with a default. Use closed types
and concrete scalar constants. A view can include named applications,
fixed arrays, records and sums. It cannot leave a type variable or
lifetime argument open.

You can give a fixed input or output a transparent alias. For
example, if `type Count = U64`, a view of `Read<Count, Item = U64>`
and a view of `Read<U64, Item = Count>` use the same readers in
the same order. You can pass one to a function expecting the other.
Each use still needs to satisfy the alias bounds, even for an argument
that disappears on expansion. Keep the same alias name on both sides
when its definition needs a qualified projection. The interface
lookup cannot infer the projected answer from the name alone.
See [two modules sharing a view](../tests/fixtures/dynamic/key-alias-module.wy)
and [an unmet bound](../tests/fixtures/dynamic/key-alias-bound.refused.wy).

In the [downstream example](../tests/fixtures/dynamic/fixed-module.wy),
two readers use `Read<Request, Out = Response<U64>>`. A third returns
`Status`. The same memory layout does not make those answers interchangeable.
The [constant example](../tests/fixtures/dynamic/fixed-bindings.wy) uses
`&dyn Read<2, DOUBLE = true, Item = U64, LEN = 2>`. The selected
implementation overrides `DOUBLE` and inherits `LEN` from its input.
A generic helper can use both results in a static branch.

A borrowed view can have up to 32 eligible implementations with
the same inputs and outputs. Changing an alias spelling does not
create a separate allowance. The shared and exclusive views of
that interface have the same set of owners. The shared view can
only call methods that take a shared receiver. A larger group can
still use static calls and other interfaces can still have borrowed
views.

The lowering covers concrete implementations of interfaces
with borrowed receivers and fixed signatures. A view cannot expose
`Self` as a result, require a generic method or associated family,
or hide capabilities. Keep interfaces with unbound associated
outputs or blanket implementations as static bounds.

### Associated constants

~~~witchy
trait Encode:
    const WIDTH: U64
    const FAST: Bool = false
    fn encode(self: &Self) -> [U8; Self.WIDTH]

trait SmallEncode = Encode where Self.WIDTH <= 16

fn bytes<E: Any + Encode>(e: &E) -> [U8; E.WIDTH]:
    return e.encode()

fn size<E: Any + SmallEncode>(e: &E) -> U64:
    static if E.FAST:
        return E.WIDTH
    return (E as Encode).WIDTH
~~~

Give each required constant in the impl, for example `const WIDTH: U64 = 4`.
An implementation can replace `FAST`. Both branches of the example
must type check. The concrete call uses the selected Boolean to keep
only the chosen arm. Qualify an item when more than one bound declares
it. A narrower caller can pass a stronger interval to a function asking
for a weaker one. The compiler first resolves the implementation, then
checks its constant against the required range.

Include the trait inputs when the same trait occurs twice. For
example, `where (T as Layout<Bool>).WIDTH = 2` lets the caller
rely on that width for Bool. It says nothing about
`(T as Layout<U64>).WIDTH`, even when the two implementations
happen to agree. See [the two-input client](../tests/fixtures/associated-constants/inputs.wy).

You can read the constant on a named type without constructing a value.
In [this module](../tests/fixtures/associated-constants/parts/default-layout.wy),
`Packet` implements `Layout<Bool>` and `Layout<U64>`. The trait's
default input is `Bool`, so the array has two bytes and `wide()`
returns 40.

```witchy
fn bytes(xs: [U8; (Packet as Layout).WIDTH]) -> U64:
    return xs.len()

fn wide() -> U64:
    ensures result == (Packet as Layout<U64>).WIDTH
    return (Packet as Layout<U64>).WIDTH
```

[Run both reads](../tests/fixtures/associated-constants/closed-reader.wy).
Write `Packet.WIDTH` only if there is one choice. A default input
applies after you name the trait. It cannot settle an
[ambiguous read](../tests/fixtures/associated-constants/closed-identical.refused.wy),
even if both widths are equal. You can also supply receiver inputs
as in [`(Tag<U64> as Size).WIDTH`](../tests/fixtures/associated-constants/closed-applied.wy).
Inside a generic function, the [impl's prerequisites](../tests/fixtures/associated-constants/closed-premise.wy)
must hold for every permitted receiver. The same rule applies in
[a length](../tests/fixtures/associated-constants/closed-premise-length.refused.wy)
and in a contract.

A reference can be the receiver type. For example, under
`where &'a T: Layout`, a promise and a return expression may both
read [`(&'a T as Layout).WIDTH`](../tests/fixtures/associated-constants/closed-view-ensures.wy).
This read creates no reference value. The shared and mutable
implementations can choose [different values](../tests/fixtures/associated-constants/closed-view.wy).
A premise about a shared reference cannot justify a read on
[`&mut T`](../tests/fixtures/associated-constants/closed-view-unique.refused.wy).
The same restriction applies to a [constructed receiver](../tests/fixtures/associated-constants/closed-subject.wy).

Associated constants can occur in `requires` and `ensures`. A trait
method can promise `ensures result == Self.N`. A [provided method](../tests/fixtures/associated-constants/proof-trait-provided.wy)
has to meet that promise for every allowed implementation. A caller
using the concrete type can rely on the selected override or the
inherited value. The [downstream example](../tests/fixtures/associated-constants/proof-client.wy)
uses two inputs to the same trait. It checks both a numeric result
and a Boolean result through generic functions.

~~~witchy
fn wide<S: Any + Layout<U64> + Layout<Bool>>(p: &S) -> U64:
    ensures result == (S as Layout<U64>).WIDTH
    return read_width(p, 4)
~~~

Changing the key argument to `true` selects the other input and
[loses the proof](../tests/fixtures/associated-constants/proof-client.refused.wy).
A contract can use facts supplied by the type bounds. A proof cannot
supply a missing type bound.

An array length can refer to an associated U64 in a signature, field
or local type annotation. In `[E; T.WIDTH]` the element has the usual
array storage rules. The selected implementation fixes the length.
`where T.WIDTH = 4` permits use as `[E; 4]`. A default of four on
the trait alone gives no such guarantee.

When two bounds declare the same constant, write
`[U8; (T as Layout<Bool>).WIDTH]`. A range on that application can
justify passing the array to a [helper](../tests/fixtures/associated-constants/dimension-choice.wy)
requiring `N >= 2`. A range on `Layout<U64>` cannot justify that call.
Two arrays of [different elements](../tests/fixtures/associated-constants/dimension-two.wy)
can supply a common length parameter when their lengths come from the
same receiver, trait, inputs and item. The
[mutation example](../tests/fixtures/associated-constants/dimension-mutable.wy)
still needs an exclusive loan of the array.

The same rules cover addition, subtraction and multiplication by a
known number. Supply enough information to make *each step* fit U64.
For example, a [wider array](../tests/fixtures/associated-constants/arithmetic-basic.wy)
can use one expression for the result and the repeat count.

```witchy
fn grow<T: Any + Layout<Bool>>(x: &T) -> [U64; T.WIDTH + 1] where T.WIDTH <= 5:
    let _ = x
    return [42; T.WIDTH + 1]
```

Without an upper bound even `(T.WIDTH + 1) - 1` can overflow.
A [static comparison](../tests/fixtures/associated-constants/arithmetic-guard.wy)
such as `static if T.WIDTH >= 4` makes `T.WIDTH - 3` valid in the
first arm. The fact ends there. Reading the width into a local and
testing the local leaves the type unchanged. After substitution the
length must fit the target's array limits.

Compare two symbolic sizes directly. For example, a caller of
[this function](../tests/fixtures/associated-constants/relation-subtract.wy)
must show that subtracting the supplied length is safe.

~~~wy
fn grow<T: Any + Layout<Bool>, const N: U64>(x: &T) -> [U64; T.WIDTH - N] where T.WIDTH >= N:
    let _ = x
    return [42; T.WIDTH - N]
~~~

The [reverse comparison](../tests/fixtures/associated-constants/relation-reverse.wy)
supports subtraction in the opposite order. A product needs a fixed
factor. A bound on a [different application](../tests/fixtures/associated-constants/relation-wrong-head.refused.wy)
of the same trait gives no guarantee about this width. An equation
[can determine N](../tests/fixtures/associated-constants/relation-infer.wy)
when the input type selects a unique width. Check the operands of
a [static comparison](../tests/fixtures/associated-constants/relation-guard-plus.wy)
before using its result in either arm. For example, testing
`T.WIDTH + 1 > N` first requires an upper bound on the width.

The same constraint can guard a record, sum, alias or implementation.
This record names the exact width needed to read the last byte.

~~~wy
type Frame<T: Encode> where T.WIDTH = 4:
    packet: T
    bytes: [U8; T.WIDTH]

fn last<K>(frame: &Frame<K>) -> U8:
    return frame.bytes[3]
~~~

A caller forming `Frame<Packet>` must establish that the selected
implementation has width four. Inside `last` the input provides that
fact. A bound of at most four would allow shorter packets and would
not establish the same array type. [The field example](../tests/fixtures/associated-constants/formation-field.wy)
uses width 42. [The constrained implementation](../tests/fixtures/associated-constants/formation-forward.wy)
requires both a width limit and a Boolean flag.

### Rows of fields and tags

A function can work on just the fields it needs and return every field
the caller supplied. Declare the remaining fields with `row R` and put
`..R` last in the record.

```wy
fn shift<row R>(p: .{x: U64, y: U64, ..R}) -> .{x: U64, y: U64, ..R}:
    let mut q = p
    q.x = q.x + 1
    return q
```

For a point with a color and a vector of samples, the two extra fields
travel with the point. The function can move the record once. The caller
receives the vector back and must handle its disposal. A point with just
the two coordinates also works. Two uses of the same row in a signature
require the same remaining labels and types.

A parser can add an error while preserving every error from its input.

```wy
fn widen<row E>(e: .[Empty | ..E]) -> .[Empty | Missing | ..E]:
    return e
```

The input must include `Empty` and exclude `Missing`. The caller can
pass the result to another such function before matching the closed
sum. Each variable stands for fields or for tags. Unknown variants
cannot be matched inside the generic body. The compiler determines
the layout of each instance statically.

### Named ranges and nonzero values

```wy
type NonZero = U64 where self != 0

fn divide(n: U64, divisor: NonZero) -> U64:
    ensures divisor != 0
    proof:
        auto
    return n / divisor
```

A refinement is a distinct type. Use a base of `U8`, `U16`, `U32`,
`U64`, `Usize`, `I64` or `Bool`. A `Usize` literal has to fit the
current target. The proof language does not cover `F64`.

```wy
type Enabled = Bool where self
type Delta = I64 where self >= -20 && self <= 20
```

Give a value of the base type where `NonZero` is expected
and the existing proof checker requires evidence for `self != 0`.
A branch that rules out zero can provide it. A failed proof stops
compilation. There is no generated predicate test.

Reads and arithmetic use the base value. An assignment, including
through `&mut NonZero`, needs evidence again when assigning a scalar.
For `i += step` the checker asks about the sum. A `step` that fits
the bound by itself need not produce a valid result.
A reference to a refined value cannot be used as `&mut U64`.
To pass a `NonZero` to a function taking `Small` with `self < 100`,
prove the upper bound on that value. Knowing that the value is
nonzero alone is insufficient. See `tests/fixtures/refinements/step.wy`.

An inline field or a closure capture of type `Slot` carries the same
bound into the function body. A callback that returns `U64` exposes
only `U64`, even if its result came from a `Slot`. Return `Slot` to
preserve the guarantee, or check the bound again before converting.

Trait aliases can require a particular refinement as an associated
type. Trait selection uses its name and never asks a prover.

A fixed bound such as `type Slot = U64 where self < 3` continues to
hold when a vector shrinks. It says nothing about the vector's current
length. Handle the error from `get` or prove a bound for the current
collection. In `tests/fixtures/refinements/index-refined.wy`, index 1
selects the second element. After the collection shrinks, the same
index still has type `Slot`. A new length test selects the empty case.
The `index-refined-stale` example fails when it skips that test.

### Calling a generic default from another module

The [visitor library](../tests/fixtures/provided/parts/visitor.wy)
requires a generic `serialize` method. Its default `preview` calls
that method with the same serializer. A hidden value overrides
`preview` to send zero. The [client](../tests/fixtures/provided/visitor.wy)
supplies one serializer returning `Result<U64, Bool>` and another
returning `Result<Bool, U64>`. Both the default and the override must
work for any serializer. Swapping the result and error in an
implementation fails at the method declaration.

### Reading a projected type mismatch

A type parameter can supply several outputs with the same final
name. For example, `D.Left.Value` and `D.Right.Value` can differ
even when both implement the same traits. A function promised to
return the first cannot return the second without an equation.
A bounded record may store the first without naming the second.

### Inferring two dimensions across a module

The [append implementation](../tests/fixtures/const-generics/parts/windows.wy)
takes references to two arrays of lengths `M` and `N` and returns
an array of length `M + N`. A caller with arrays of lengths two and
three can write either `append(&a, &b)` or `append<2, 3>(&a, &b)`.
The result has five elements. A method called `append` on another
type does not compete for this free call. The inferred sizes must
meet both of the library's bounds.

### Storing an opaque iterator

In [the collection module](../tests/fixtures/opaque-alias/parts/collection.wy),
`Sequence` promises `Iterator<Item = U64> + Remaining`. Both
constructors produce the same cursor type. The
[adapter](../tests/fixtures/opaque-alias/collection.wy) stores a
`Sequence` in a field and passes a unique loan of that field to a
generic consumer. It can request the remaining count. The cursor's
internal position method is outside the public bounds.

### Combining a refined item and an encoder limit

The [Compact alias](../tests/fixtures/traits/parts/compact.wy)
requires both `Iterator<Item = NonZero>` and `Encoder` with
`Self.WIDTH <= 16`. The [client](../tests/fixtures/traits/compact.wy)
writes those conditions out and passes its iterator to a function
using the alias. A width of 15 or 16 works. A guarantee of at most
17 is insufficient even if every current caller uses a smaller
width. An iterator of plain U64 values also fails the item equation.

In [the subtraction example](../tests/fixtures/traits/operator-default.wy)
the trait defaults both the right operand and the output to Self.
Duration uses both defaults. Subtracting two instants explicitly
selects the Instant operand and overrides the result to Duration.

### Read access and fixed outputs

A [meter](../tests/fixtures/dynamic/mixed-read.wy) has a shared
`read` and a mutable `bump`. A caller holding `&dyn Meter` can read
it. Use `&mut dyn Meter` to update it or to pass the full interface
to a generic function requiring mutable access. The shared view
provides no implementation of the full mixed trait.

An output may also be a fixed array of scalars. In the
[frame reader](../tests/fixtures/dynamic/frame.wy), a source
of three words cannot enter a view promising two. The
[length example](../tests/fixtures/dynamic/fixed-extent.wy) ties the
array in the method signature to an associated constant. Passing the
view on to a generic function preserves the length equation.

### Widening through a checked call

The [downstream error handler](../tests/fixtures/rows/errors.wy)
adds `Malformed(U64)` and then `Timeout` to a sum with a pending
operation. The caller proves the offset is below 256 before the
first call. Each helper preserves the unknown payload. The final
match can see the complete set of variants and must dispose of
the pending operation if it receives one.

### Determining a length from a later binding

The [array result example](../tests/fixtures/const-generics/length-output.wy)
defines `fill<const N: U64>() -> [U64; 2 * N + 1]` for small N.
The length in the last line determines N as 4.

~~~wy
let later = fill()
let first = later[0]
let again = later
let chosen: [U64; 9] = again
~~~

An annotation in a nested branch can also constrain an enclosing
binding. The solver combines lengths of arguments and the result.
It requires a unique whole-number solution. For example, a result
length of 8 would require a fractional N. Use explicit size arguments
when the expected length is hidden inside a larger expression.

### Blanket implementations with different constant inputs

In the [Fetch example](../tests/fixtures/traits/constant-head.wy),
every tagged receiver implements `Fetch<U64, 1>`. A also implements
`Fetch<U64, 2>`. The first generic function calls the blanket method
and the second calls the method specific to A. A call such as
`x.read(1)` alone cannot choose between the two constant inputs.
Changing the second declaration to `Fetch<U64, 1>` creates an
overlap even if no caller uses the method.

### Reserving one extra element

A trait alias can combine the size of a particular implementation
with a length supplied by its caller.

```witchy
pub trait Fits<K, const N: U64> = Layout<K> where Self.WIDTH <= 8, Self.WIDTH + 1 >= N
pub trait Readable<const N: U64> = Fits<Bool, N>

pub fn width<T: Any + Readable<M>, const M: U64>(x: &T) -> U64:
    let _ = x
    return T.WIDTH
```

In [the example module](../tests/fixtures/associated-constants/parts/reserve.wy),
`Packet` has width 2 for `Bool` and 40 for `U64`. It satisfies `Readable<3>`
and fails `Readable<4>`. The first clause guarantees that adding one
is safe for every permitted width. Removing that clause leaves a
possible overflow in the alias itself, even before its first use.
With two possible inputs in scope, qualify the access as
`(Self as Layout<K>).WIDTH`. A [bounded record](../tests/fixtures/associated-constants/predicate-frame.wy)
can use a lower bound to subtract a reserved length in a field type.

### Requiring a width on a wrapper

A bound on a constructed type applies to the entire type. Pass
the same bound through a helper when the helper makes that call.

```witchy
fn good<T, const M: U64>(x: &T) -> U64 where Wrap<T>: Fits<Bool, M>:
    let _ = x
    return 42

fn relay<A, const N: U64>(x: &A) -> U64 where Wrap<A>: Fits<Bool, N>:
    return good<N>(x)
```

[Run this example](../tests/fixtures/associated-constants/subject-relay.wy)
with the [wrapper implementations](../tests/fixtures/associated-constants/parts/wrapped.wy).
For the Bool input, `Wrap<Packet>` has width 2 and `Wrap<U64>`
has width 7. Only the latter can supply `Fits<Bool, 8>`. Requiring
`A: Fits<Bool, N>` in the relay leaves the wrapper unchecked and
the call fails. The receiver can also be a [projected item](../tests/fixtures/associated-constants/subject-item.wy)
or [a fresh shared reference](../tests/fixtures/associated-constants/subject-ref.wy).

If a bound such as `Readable<N>` chooses `Layout<Bool>` for its
constant, it keeps this meaning when the caller also has
`Layout<U64>`. A fresh read of WIDTH at that call site still
requires qualification where both heads are visible.

### Qualifying a projection with default inputs

With `trait Layout<K = Bool>`, the paths `(T as Layout).WIDTH` and
`(T as Layout<Bool>).WIDTH` select the same constant. This also works
in a condition on a generic function.

```witchy
fn good<T: Any + Layout + Layout<U64>>(x: &T) -> U64 where (T as Layout).WIDTH < 10:
    let _ = x
    static if (T as Layout).WIDTH + 1 > 2:
        return 42
    else:
        return 0
```

[Run the example](../tests/fixtures/associated-constants/complete-guard-plus.wy).
The second layout has width 40. A bare `T.WIDTH` would be ambiguous.
If the default is [an earlier input](../tests/fixtures/associated-constants/complete-ordered.wy)
it is filled from the preceding arguments. If it is
[`Self`](../tests/fixtures/associated-constants/complete-self.wy) it is
filled from the receiver of the projection.

### Opaque widths

A trait alias can state how much space an opaque result provides.

```witchy
trait Fits<K, const N: U64> = Layout<K> where Self.WIDTH <= 8, Self.WIDTH + 1 >= N
trait Readable<const N: U64> = Fits<Bool, N>

fn make<const N: U64>() -> impl Readable<N> where N <= 8:
    return Parcel<N>(42)
```

The [generic caller](../tests/fixtures/associated-constants/opaque-input-generic.wy)
can forward the result to a function requiring `Readable<N>`. Asking
for [one more](../tests/fixtures/associated-constants/opaque-input-generic-bad.refused.wy)
fails. Even though this particular parcel has width `N`, the
signature only guarantees a width from `N - 1` through 8 for positive
`N`, and from 0 through 8 for zero.

A [named result](../tests/fixtures/associated-constants/opaque-input-named-offset.wy)
keeps the same guarantees wherever that name is used. An equality
[can establish a particular array length](../tests/fixtures/associated-constants/opaque-literal.wy).
Without one, two calls of the same producer with the same arguments
give [the same abstract length](../tests/fixtures/associated-constants/opaque-nested-same-size.wy).
Another producer can have a [different length](../tests/fixtures/associated-constants/opaque-nested-different-size.refused.wy)
even when both bodies happen to return the same parcel. The implementation
must prove the bounds even if a caller [discards the result](../tests/fixtures/associated-constants/opaque-unused.refused.wy).
