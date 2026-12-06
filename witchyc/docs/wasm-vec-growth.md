# Vector ownership and growth

`Vec<T>` stores an `Allocation<T>`, a length and a capacity. Its sealed
invariant states that the elements below length are initialized and the
spare capacity is uninitialized. The layout and initialization rules are
part of [pointer memory](pointer-memory.md).

`Vec.new` starts with an empty initialized prefix. Pushing transfers the
item to the first spare position. When the vector needs more room, it
requests a fresh allocation. If that request fails, the caller gets its
owner back and can still use the original contents. A successful growth
moves the initialized range, releases the old allocation and publishes the
new pointer and capacity. The range proof tracks the payload ownership on
both sides.

An element reference borrows the vector's initialized prefix. The loan
must end before growth or release. A mutable slice permits modifications
within the initialized prefix. Operations that change its length go
through the vector's methods.

Use `Vec.len()` and `Vec.capacity()` to inspect its bounds. A vector of
owners can transfer elements with `pop_mut` and release the backing
allocation once empty. Copy elements can be discarded in a proved range.
See the [vector implementation](../library/wasm-vec.wy) for the source API
and [proof-required memory](wasm-proof-memory.md) for the storage obligations.
