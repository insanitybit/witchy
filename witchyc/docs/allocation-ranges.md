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

The vector uses these operations for growth, copying and closing. The deque
describes its initialized portion as one or two ranges. See the
[vector implementation](../library/wasm-vec.wy),
[proof-required memory](wasm-proof-memory.md) and
[range fixtures](../tests/fixtures/buffer/).
