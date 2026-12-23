# Nested references and concrete dispatch

## Borrow the slot

~~~witchy
fn read<T>(slot: &T) -> T:
    return *slot

fn retarget<'a>(slot: &mut &'a U64, next: &'a U64):
    *slot = next
~~~

Given `p: &U64`, `read(p)` copies a number. `read(&p)` copies a reference.
The latter operation borrows the binding that holds the address. Changing that
binding while its slot is lent would invalidate the read. Retargeting requires
a mutable binding and a replacement that lives long enough for the caller.
A shared borrow of a slot grants no right to take a unique reference out of it.

A slot containing `&str` holds both the address and the byte count. Taking the
address of the slot gives a single pointer. Reading that slot recovers both words.
When a single slice is expected, the ordinary shared slice reborrow shorthand
still applies. Bind each intermediate reference explicitly to make the loan
boundaries visible. A named parameter with shared inner references also supports
field and method reads through the layers. An explicit parameter type has the existing
template depth limit of 16, including its reference layers. The internal
encoding caps composed paths at 32 layers. A slot cannot contain an erased
permission or host handle.

The checker records a loan on the binding and retains the loans carried by the
inner value. The model exporter represents an addressable reference as a
one-field record. Intermediate bindings keep each modeled place within one
dereference. See `reference-slots/escape.refused.wy` and `shorter.refused.wy`
for the two different ways a lifetime can be too short.

Ordinary `T` allows copies. A function taking `T: Any` can forward a unique
reference by move. Its caller still cannot use the borrowed place while the
returned reference is live. This rule grants no additional authority to store
loans in allocations, task messages or frozen constants.

A call with a fixed shared parameter may project `String` to `str`, `Vec<T>`
to `[T]` or `Box<T>` to `T` through the library's stable dereference operation.
Trait selection and generic inference use the original type. No user-defined
conversion search runs.

## Choose a body after substitution

~~~witchy
fn tag<T>(value: T) -> U64:
    return 0

specialize<U64> fn tag(value: U64) -> U64:
    return 1
~~~

This intentionally changes the result for `U64`. The same rule applies to a
generic method in an inherent implementation. The case belongs in the fallback's
module, supplies all type parameters in order, and has the signature obtained by
substitution. A generic forwarding call selects the same case as a direct call.
The compiler checks bounds on the original call before selecting the body.
No trait implementation, associated output or lifetime relation changes.

An exact case takes priority over a structural case. With no match the
fallback runs. The order of the declarations has no effect.

~~~witchy
fn tag<T: Any>(value: &T) -> U64:
    0

specialize<Vec<U8>> fn tag(value: &Vec<U8>) -> U64:
    2

specialize<Vec<T>> fn tag<T: Any>(value: &Vec<T>) -> U64:
    1 + value.len()
~~~

An empty `Vec<U8>` gives 2, an empty `Vec<U64>` gives 1 and a Boolean
gives 0. Structural parameters bind once within the input patterns.
Two structural cases cannot intersect, even when an exact case would win
at the intersection. Scope identities, lifetimes and authority cannot
select a case.

In a [case with two inputs](../tests/fixtures/specialization/ordered-slots.wy),
`specialize<Duo<Y, X>, U64> fn choose<X, Y>` binds `X` to the second
field's type. With `Duo<Bool, U64>` and `U64`, the selected body
receives `X = U64` and `Y = Bool`. The second input can distinguish
two patterns with the same outer constructor. Adding
`specialize<Duo<U64, Bool>, Z>` would [create an intersection](../tests/fixtures/specialization/shadowed-crossing.refused.wy)
at `Duo<U64, Bool>` and `U64`. A [repeated slot](../tests/fixtures/specialization/slot-twice.refused.wy)
cannot test whether two field types happen to agree.

Each argument can narrow the search. In the [two-column
example](../tests/fixtures/specialization/column-slot.wy), the case
`<X, Tag<U64>>` accepts any first input allowed by the fallback.
It overlaps `<Tag<X>, Y>` at `<Tag<Bool>, Tag<U64>>`. Neither
[writing it first](../tests/fixtures/specialization/column-left.refused.wy)
nor [reversing the declarations](../tests/fixtures/specialization/column-right.refused.wy)
can make that pair valid.

Every type that could bind a case parameter must be allowed by that
parameter. For example, `Vec<T>` can hold owners, so the case above
needs `T: Any` even if all current calls use bytes. When a fallback
requires a copied value, each [inline field](../tests/fixtures/specialization/capture-inline.wy)
and sum payload of the value is copied. A [marker](../tests/fixtures/specialization/capture-phantom.refused.wy)
that only names `T` supplies no such guarantee. If a marker also admits
types that cannot move, use [`T: Any + ?Move`](../tests/fixtures/specialization/capture-pinned.wy).
The case can use [bounds established by the input](../tests/fixtures/specialization/capture-bounded.wy).
Adding an independent trait requirement to the case is an error, even
if the program never calls it.

The fallback supplies the preconditions and postconditions. Each case must
prove the inherited guarantees and may add no preconditions. Purity and
the no-panic guarantee must agree. The checker resolves projected types
before checking a projected signature.

Specialization is for synchronous runtime functions. Neither the
[fallback](../tests/fixtures/specialization/pausing-call.refused.wy)
nor a [case](../tests/fixtures/specialization/pausing-added.refused.wy)
can declare `suspends`. Calling a function that
[may pause](../tests/fixtures/specialization/effect.refused.wy)
inside a case is also an error. A task can pause outside the call.
In this [example](../tests/fixtures/specialization/synchronous-task.wy),
it resumes or receives cancellation before choosing a case. Each
path runs cleanup once. [Compile-time functions](../tests/fixtures/specialization/compile-time.refused.wy)
remain excluded.

In the [downstream example](../tests/fixtures/specialization/downstream.wy),
the forwarding module accepts any copied type. The defining module picks
the exact case for `Wrap<U64>`, the structural case for `Wrap<Bool>` and
the fallback for `Bool`. Removing the exact case changes the first result
from 2 to 1.

## Choose an optimization

Use checked constant initializers for data known at compile time. Use a source
case when exact type identity determines the implementation. For a dynamic
quantity such as a slice length, write a normal conditional. The native range
pass can replace an unsigned test with a constant when the current bounds imply
its outcome. For example, a known minimum of 64 rules out `length < 64` and
leaves `length < 65` undecided. A missing fact or exhausted analysis budget
keeps the test. The Wasm backend executes the ordinary conditional.

Bounds do not identify a brand, supply a permission token or justify a different
return value. Equal extents on two graphs still leave the graphs distinct.

## Cases to try

- `reference-slots/depth.wy` and `local.wy` read through named reference layers.
- `shared-unique.wy` reads a number through `&&mut U64`. `unique-unique.wy` writes
  it through `&mut &mut U64`. `readonly.refused.wy` tests the permission boundary.
- `iterator.wy` implements `Iterator` for `Option<T>` and gives a mutable reference
  to a generic consumer. An iterator that borrows its own state still needs a
  lending item and cannot give away its state by value.
- `owners.wy` and `borrowed-owner.wy` pass owners and borrowed owners to fixed
  view parameters. The implicit projection is limited to named sources.
- `branded.wy` reads a node while its graph is open. `specialization/brand.refused.wy`
  rejects an attempt to choose a body by the graph's identity.
- [Module constants](wasm-constants.md) explains limits on evaluation, frozen
  storage and reporting a failure at compile time.

## Verification boundary

For specialization, the [offline type model](../type-model/StructuralCases.lean)
checks disjointness and proves that selection determines one body and
substitution on normalized inputs. Its contract theorem requires the
storage facts for each input and the contracts of the individual bodies.
See [the comparison and its limits](../type-model/README.md#structural-dispatch-on-several-inputs).

The reference model covers the ordinary slot reads and writes that the exporter
can express as record operations. A reborrow through a unique inner pointer uses
a typed external operation. Its signature is an assumption of the comparison.
Closures, some generic bounds, implicit conversions and containers of references
can still fall outside the model. Run the executable fixtures on both targets
as well as the loan comparison.

The model requires a loan written by a callee to be in the caller's mutable
place at entry. The compiler joins the replacement into a local slot at the
call, as Rust shortens the lifetime in the slot's type. The exporter writes that
step as a call of an identity function the model also checks
([borrowck/README.md](../borrowck/README.md), "Comparing with the compiler"), so
`retarget.wy` is no exception. The callee still has to meet its signature. See
`retarget-live.refused.wy` for an attempt to overwrite the replacement
while the retargeted reference is live.

The compiler expands consecutive reads on named locals in ordinary bindings,
returns, expression statements, conditions of `if` and match subjects. Use
intermediate bindings for a compound receiver or a loop test. Keep those
bindings inside the loop when the reference can change between iterations.

To inspect the native optimization, build `specialization/guard.wy` with
`WITCHY_NATIVE_RANGE_REPORT=1`, then compare with
`WITCHY_NATIVE_RANGES=no-dispatch`. The three callers pass 64, 65 and 128.
The first comparison is false on all three calls. The second still has both
outcomes. Both builds print 1, 65 and 128.
