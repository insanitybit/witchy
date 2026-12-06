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
prefix. During growth, the migration proof tracks the old and new allocations
separately. It establishes which values were moved and which elements remain
initialized. `memory.release_allocation` consumes an owner and requires
the original capacity and an entirely uninitialized extent.

See the [pointer contract](pointer-memory.md), [proof language](wasm-proofs.md)
and [vector implementation](../library/wasm-vec.wy).
