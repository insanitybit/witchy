# Brands and scoped identity

A brand ties values to one `brand` opening. The graph library pairs
`Node<G>` with tables and views from the same opening. Two openings of the
same graph have distinct types, even if the graph has the same node count.

[Language guide and example](language.md#brands-and-scoped-type-identity) ·
[Runnable graph example](../tests/fixtures/brands/graph-first-step.wy) ·
[Cross-opening refusal](../tests/fixtures/brands/same-graph-twice.refused.wy)

## Opening and using a brand

- `Fresh` and `Brand` are compiler-recognized bounds. Source cannot declare
  or implement either as a trait.
- `brand expression as name:` supplies a brand to the call at the root of
  the expression, before its arguments are checked. A function can have
  one `Fresh` parameter, including parameters inherited from its impl. Its
  argument types cannot mention that parameter. Calling it outside the
  opening expression or fixing the fresh type through inference is refused.
- `G: Brand` accepts an existing brand, including a caller's abstract
  `Brand` or `Fresh` parameter. Helpers can name `G` in types such as
  `Heap<Visit<G>>`. Callers infer it from their arguments.
- The identity is specific to the opening site at compile time. A generic
  body is checked with abstract parameters, so a recursive helper cannot
  mix its incoming brand with the brand it opens locally.
- Types that carry the brand cannot cross the opening's boundary, including
  through aggregates. An unbranded scalar derived inside can leave. The
  checker erases brand identities before code generation, including nested
  brand arguments, so helpers can share code across openings. There is no
  runtime token or per-execution generation.

[Fresh call refusal](../tests/fixtures/brands/without-brand.refused.wy) ·
[Recursive mixing refusal](../tests/fixtures/brands/recursion.refused.wy) ·
[Escape refusal](../tests/fixtures/brands/escape.refused.wy) ·
[Nested brand erasure](../tests/fixtures/brands/erased-tuple.wy)

## The graph library

`import graph` provides `Graph.new` and `connect` to build a graph with
numeric endpoints. `brand roads.nodes() as nodes:` opens a `Nodes<G>` view
that shares a loan of the graph while in use.

- `nodes.count()` reports the node count. `nodes.first()` and
  `nodes.node(i)` return optional sealed `Node<G>` values.
- `nodes.neighbors(node)` returns a sealed iterator for use in `for`.
- `nodes.distances(allocator, fill)` creates a fallible, owned
  `Distances<G>` table. Its `get` and `set` take a node from the same
  opening. Consume the table with `close` before leaving.
- `nodes.number(node)` projects a node to an ordinary integer. Admitting
  that integer through another view's `node(i)` checks its bounds again.
  Equal counts do not imply equal node order.

Sealing restricts construction to the library. The shared graph loan
prevents mutation while the view is in use. The library admits numeric
indices at `nodes.node(i)`, including targets read by the neighbor
iterator. The opening carries a copy of the count. Proofs tie every
node and table to that count and let `Distances.get` and `Distances.set`
use ordinary indexing in `nopanic` functions.

[Graph implementation](../library/wasm-graph.wy) ·
[Mutation while open refused](../tests/fixtures/brands/connect-while-open.refused.wy) ·
[Complete Dijkstra example](../tests/fixtures/brands/dijkstra.wy)

## One extent per opening

A sealed type can use a single numeric invariant to relate a field to
the size chosen by an opening. Consider three types in the same module.

```witchy
sealed type Domain<G>:
    n: U64
    invariant n == extent(G)

sealed type Row<G>:
    at: U64
    invariant at < extent(G)

sealed type Table<G>:
    items: Vec<U64>
    invariant items.len() == extent(G)

fn rows<D: Fresh>(n: U64) -> Domain<D>:
    ensures true
    proof:
        auto
    return Domain(n)
```

`extent(G)` is available only in these invariant forms. It introduces
no runtime value. The two bare fields have type `U64`. For a container,
`len()` must expose a stable U64 field that a numeric proof can read.
A fresh constructor chooses the size once by directly returning the
sealed record with the equality on a bare field. Zero is a valid size.

In a function with `G: Brand`, an incoming equality for that same type
parameter supplies the size. On entry to a lookup, `row.at < extent(G)`
and `table.items.len() == extent(G)` together imply
`row.at < table.items.len()`. The proof uses the slice length promised
by the vector accessors, including `as_mut_slice()`. It covers the
exact read or write. Other accesses keep their checks unless they have
evidence of their own.

An issuer proves the bound before returning a row, including inside a
successful `Result` or an optional value. Every returned or changed
record must satisfy its relation to the size on **entry**. Changing the
witness itself cannot change the size. Without an incoming equality a
strict bound alone gives no usable size. Two distinct type parameters
supply different witnesses, even if their runtime numbers agree.

[Complete table and accessors](../tests/fixtures/brands/extent-table.wy) ·
[Short table refused](../tests/fixtures/brands/extent-short.refused.wy) ·
[Size change refused](../tests/fixtures/brands/extent-change.refused.wy)

## Storage, reuse and ownership

Brand checking is shared by both targets. Running an example also requires
support for its operations on the chosen target. See the
[native coverage guide](native-backend.md#supported-operations-and-trust-boundary)
and [Wasmtime build and launch](wasm-production-build.md).

A brand identifies an issuing scope. Two handles to successive occupants of
one slot could have the same brand. An arena that reuses slots must check
generations or guarantee that old handles are unusable before reuse. `import pool` does the first: each slot keeps a
generation that removal advances ([pools](library-pool.md)).
Sealed constructors can restrict issuance to the arena. References are
subject to separate loan rules. A live reference into storage prevents a
conflicting reset or move when that operation needs exclusive access to the
same place. A copied index carries no loan on its own.

Allocation remains fallible. A scope and its brand do not consume owners.
An arena holding nontrivial values must consume them through supported
cleanup before freeing their storage.
[References and loans](wasm-references.md) ·
[Allocation and release](pointer-memory.md) ·
[Scoped owner cleanup](wasm-using.md)

## One permission for many cells

`import ghost` has a token and cells that share a brand
([library-ghost.md](library-ghost.md)). Writing a cell takes `&mut` of the
token and `&` of the cell, and the reference given back keeps both lent. Not
proposed: an identity for each run of an opening. The brand names the place
in the source, and a value that carries it cannot leave the opening, so two
runs never meet.
