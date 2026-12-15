# Vector ownership and growth

`Vec<T>` stores an `Allocation<T>`, a length and a capacity. Its sealed
invariant states that the elements below length are initialized and the
spare capacity is uninitialized. The layout and initialization rules are
part of [pointer memory](pointer-memory.md).

`Vec.new()` makes an empty vector with no room. It takes no allocator,
touches no heap and cannot fail, so a function given no capability can make
one and release one that never grew. `Vec.with_capacity(&allocator, n)`
requests room for `n` elements and returns a typed failure if the request
cannot be met. Both start with an empty initialized prefix. Pushing
transfers the item to the first spare position. `push_spare_mut` never
allocates: with no room left it returns the item and leaves the vector as
it was. When the vector needs more room, `push_mut` and `reserve_mut` take
the allocator and request a larger capacity. If the request fails, the
caller retains the original owner, length, capacity and contents.

`reserve` returns the vector directly when its capacity already suffices.
Otherwise, when at least half the slots are live, it uses
[`memory.try_grow`](wasm-proof-memory.md#fallible-growth). On native targets
the system allocator can grow an existing block in place or move it.
Large blocks that cross a size boundary on macOS can also take the
[fresh storage path](native-backend.md#allocation-values-and-the-three-builds).
When spare slots outnumber live ones, `reserve` allocates a new block,
moves only the initialized prefix and releases the empty old block. This
bounds how much unused storage the allocator might have to copy. Both
paths preserve the order and single ownership of every live element.
`String` uses the same mechanism through its byte vector.

An element reference borrows the vector's initialized prefix. The loan
must end before growth or release. A mutable slice permits modifications
within the initialized prefix. Operations that change its length go
through the vector's methods.

Use `Vec.len()` and `Vec.capacity()` to inspect its bounds. A vector of
owners can transfer elements with `pop_mut` and release the backing
allocation once empty. Copy elements can be discarded in a proved range.
See the [vector implementation](../library/wasm-vec.wy) for the source API
and [proof-required memory](wasm-proof-memory.md) for the storage obligations.
