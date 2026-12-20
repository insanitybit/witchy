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

## Sparse storage with byte controls

`import slots` provides [`Slots<T>`](../library/wasm-slots.wy), a fixed
extent with one separately allocated control byte for each payload cell.
A zero byte means vacant. Any other byte marks an initialized cell.
`insert_tagged` can store a fingerprint. A fingerprint match only
identifies a candidate. A map must still check the key.

`with_capacity(allocator, n)` gives the control and payload buffers the
same length. `with_control_padding(allocator, n, k)` reserves another
`k` initially zero bytes at the end of the controls. It returns
`Err(1)` if the sum overflows. Both constructors make exactly `n`
addressable slots. `controls()` borrows the first `n` bytes and
`padded_controls()` borrows the whole buffer. Neither view permits
mutation. To change one byte in the suffix, call
`set_suffix_byte(index, value)` with its absolute index in `padded_controls()`.
For `n <= index < n + k` the proof preserves the payload allocation and
all other bytes. An invalid index returns `Err(1)` with both buffers intact.
[The reference](library-collections.md) lists the operations.

The proof applies to any sealed generic record with payload and byte
allocations. Each allocation has its own identity, capacity, and state.
For example, `Slots` proves the following clauses.

```witchy
invariant capacity == memory.capacity(data)
invariant extent == memory.capacity(tags)
invariant capacity <= extent
invariant forall j in (0, extent): memory.initialized(tags, j)
invariant forall j in (0, extent): memory.initialized(data, j) == (j < capacity && !memory.cell(tags, j, 0))
```

The last clause covers the entire control buffer. Only a nonzero byte
below `capacity` marks a live payload. Bytes in the suffix can hold
metadata without authorizing a payload access. For example, the
[hash map](wasm-hashmap.md) pads a short table to one 16-byte group.
For larger tables it leaves 15 zero bytes for vector loads and writes
group counters after them.

The compiler models payloads as optional values of the opaque element
type. Control cells contain optional natural numbers. A byte literal in
`memory.cell` must fit `U8`. The internal projection of an empty byte
cell has value 256, distinct from every admitted byte. Reading a byte
still requires proofs of bounds and initialization. The same index and
allocation state must justify the payload access. Taking an item clears
its control before returning. An exclusive payload loan permits any
replacement of that item while retaining its initialized state.

Construction fills just the controls. If their allocation fails, it
releases the still empty payload buffer. `try_release` scans the real controls
and returns the intact table on the first occupied slot. Successful
release proves that all payload cells are empty, marks the entire control
allocation including the suffix uninitialized, and releases both buffers.
`Discard` disposes of occupied
items in increasing index order. [An example](../tests/fixtures/slots/owned.wy)
uses owned vectors and exercises failed insertion, replacement and removal.

Consuming a table transfers both allocations to a private `SlotDrain`.
Its cursor `at` separates an empty prefix from a suffix whose controls
still describe occupancy. For each payload index `j`, the invariant is
`memory.initialized(data, j) == (at <= j && !memory.cell(tags, j, 0))`.
Taking a live item advances the cursor and transfers that item once.
Vacancies also advance the cursor. Previous control bytes need no writes
because the original table is no longer available. When `at == capacity`,
the entire payload is empty. The drain can remove the initialized control
prefix of length `extent` and release each allocation at its own size
without another vacancy scan. The public `try_release` still checks
occupancy and returns the complete table on failure.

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
