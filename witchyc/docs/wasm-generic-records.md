# Generic records

A record can name its type arguments, take them from the fields of a
constructor or get them from a later use.

```wy
import console

type Packet<T>:
    value: T

type Pair<A, B>:
    first: A
    second: B

fn packet(x: U8) -> Packet<U8>:
    return Packet(x)

fn main(console: Console<Write>):
    let p: Pair<Packet<U8>, [U16; 2]> = Pair(packet(3), [10, 20])
    console.print_int(U8.to_u64(p.first.value))
    let q = Packet(42)
    let n: U8 = q.value
    console.print_int(U8.to_u64(n))
```

Here the result of `packet` specifies its constructor's argument.
The field read fixes the type of `q`. Removing both uses of `q` leaves
an undetermined record parameter. A bare number in a constructor
doesn't choose that parameter's width on its own. Once a typed local
supplies the value, `Packet(n)` works without any later use.
See [typed fields](../tests/fixtures/generic/constructed.wy) and
[undetermined fields](../tests/fixtures/generic/constructed-open.refused.wy).
`Packet<U8>` and `Packet<U16>` are distinct. Records of different
names are distinct even when they have the same fields.

## Bounds and storage

In a function, plain `T` supplies a copied value. Use `T: Any` to
accept a move-only value. An unbounded storage slot in a data
declaration can already hold an owner, as in `Vec<Vec<U64>>`.
For a trait bound on the slot, write `T: Any + Trait` to admit owners
implementing that trait. The record's fields determine what it owns,
what it borrows and how it can be used. A
[marker](../tests/fixtures/specialization/capture-marker.wy) can name
an owner without storing it. Follow the rules for
[owners](language.md#owners) and [borrowed fields](wasm-views.md).
An indirection such as a vector permits a
[recursive tree](../tests/fixtures/generic/unused-tree.wy).
A [cycle in inline storage](../tests/fixtures/generic/unused-cycle.refused.wy)
fails even when unused.

```wy
type Request<I: Read<K>, K>:
    source: I
    key: K
    saved: I.Out
```

The bound lets the field name the output of this particular
`Read<K>`. Forming the type checks the bound. Receiving a request
provides the same guarantee after substitution. A single reader can
supply [different outputs for different keys](../tests/fixtures/where/bounded-head.wy).
A [where clause](wasm-traits.md#constructed-receivers-in-data-and-impl-declarations)
can require a trait on a whole constructed type. Records, sums and
aliases also accept [constant arguments](wasm-const-generics.md#records-sums-and-aliases)
and [trailing defaults](wasm-const-generics.md#defaults).

## Checking and layout

The compiler checks a template's parameter scope, field names, type
applications and minimum storage even if the program never requests a
layout. It checks the complete shape again for each concrete layout.
A template can be valid while one application exceeds a layout limit.
Template validation allows eight type parameters, 1 to 32 fields,
depth 16 and 4096 type visits. See the [layout limits](language.md#limits-that-remain)
for arrays, slots and the shared descriptor budget.

The Wasm layout records flattened slots, storage alignment and offsets.
A repeated application reuses the descriptor. The receipt's
`generic_record_templates` lists the template validation result
(`structural-copyable-template` or `structural-owning-template`).
`aggregate_layouts` contains the requested concrete layouts.
Validating a template does not establish a program contract or
guarantee every application fits.
