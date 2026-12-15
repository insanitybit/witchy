# Proof-required generic memory

The checker establishes ownership and loan permissions for `Allocation<T>`
and `Box<T>`. It then generates obligations for bounds, initialization,
values moved or read, and the authored postconditions. Lean checks those
obligations. The compiler and allocator implement the connection between a
proved allocation and its physical extent.

In contracts, `memory.capacity(data)` describes the extent in elements.
`memory.initialized(data, index)` and `memory.cell(data, index, value)` describe
the initialized elements. `old(data)` names the incoming proof state.
`memory.same_allocation(data, old(data))` relates states of the same
allocation. `memory.prefix(data, length, capacity)` establishes a contiguous
initialized prefix with uninitialized spare capacity.

A proved call to `memory.init_unchecked` requires a mutable loan, an in-bounds
index and an uninitialized element. A read with `memory.ref_unchecked`
requires an initialized element and a shared loan. A move out with
`memory.take_unchecked` returns the element and leaves its position
uninitialized. Range operations prove the corresponding facts across the
whole range. These operations address payload bytes using the base pointer
and the element stride.

The sealed `Vec<T>` invariant relates length and capacity to the initialized
prefix. `memory.release_allocation` consumes an owner and requires the
original capacity and an entirely uninitialized extent.

## Fallible growth

`memory.try_grow(allocator, data, capacity, length, requested)` takes an
`&Allocator`, the exclusive owner `Allocation<T>` and three `U64` counts
in elements. The owner's element layout supplies the stride and alignment.
The record proof must establish `memory.prefix(data, length, capacity)` and
`capacity < requested` before either outcome. This checks the actual old
capacity, every initialized cell and all unused slots. The result has type
`Result<Allocation<T>, Allocation<T>>`.

- `Ok(grown)` contains a new logical owner with exactly `requested` slots.
  The first `length` values transfer in order. Every other slot is empty.
  The old allocation identity ends even if the address stays the same.
- `Err(original)` returns the original owner unchanged. A request can fail
  even when the requested capacity fits the target word. The proof must
  handle both possibilities.

Ordinary native builds can use `realloc` on nonempty payloads. A zero-byte
layout uses an aligned sentinel. Growth from zero bytes to a nonempty
payload makes a fresh request. The [native growth policy](native-backend.md#allocation-values-and-the-three-builds)
also uses fresh storage for some large requests on macOS. Checked native
builds independently validate the original extent and initialized ranges
in their shadow table and move the live prefix to fresh storage. Wasm uses
its existing allocator, moves the prefix and releases the old extent only
after allocation succeeds. Both backends reject unrepresentable extents
without consuming the old storage.

See the [pointer contract](pointer-memory.md), [proof language](wasm-proofs.md)
and [vector implementation](../library/wasm-vec.wy).
