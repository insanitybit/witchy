# Proved allocation ranges

A range operation works on a contiguous portion of an `Allocation<T>`. Its
proof describes the source and destination ranges, their bounds and their
initialization. Generated code computes payload addresses from the allocation
base and the element stride.

- Moving a prefix transfers initialized elements to the destination and leaves
  the source prefix uninitialized. Distinct owners establish disjoint storage.
- Copying from an allocation or slice requires Copy elements and preserves the
  source. The destination range becomes initialized.
- Filling requires Copy elements and initializes the specified range with the
  supplied value. Taking a range of Copy elements leaves it uninitialized.
- Byte-word operations read or write up to eight bytes in little-endian order.
  The proof establishes which bytes are within the initialized or spare range.

The vector uses these operations for sparse growth, copying and closing.
When at least half its slots are live it can instead ask the allocator to
[grow the allocation](wasm-proof-memory.md#fallible-growth). The deque
describes its initialized portion as one or two ranges. See the
[vector implementation](../library/wasm-vec.wy),
[proof-required memory](wasm-proof-memory.md) and
[range fixtures](../tests/fixtures/buffer/).

An ASCII fill of an empty byte vector uses the existing range fill proof.
The preconditions establish that the entire allocation is empty, the new
length fits and the repeated byte is below 128. The resulting initialized
prefix is valid UTF-8. The mutable wrapper checks these conditions before
modifying length and preserves the old prefix on failure.

Reversing an owning vector takes its last element and exchanges it with the
first. Each interior swap temporarily holds the displaced first value and
restores it before advancing. The final write moves that value into the
vacated last cell. No owner is duplicated. Shifting elements during insertion
and removal still requires exchanges since the ranges overlap.
