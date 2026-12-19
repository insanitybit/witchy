# HashMap

`library/wasm-hashmap.wy` is a generic `HashMap<K: Any + Hash + Eq, V: Any>`
written as ordinary Witchy code. It owns a
[sparse table](wasm-proof-memory.md#sparse-storage-with-byte-controls)
of key and value pairs.

```
let made: Result<HashMap<String, U64>, U64> = HashMap.new(&allocator, 4)
...
map.insert(key, 3)          // Result<(), Entry<K, V>>: a present key or a full table hands the entry back
map.get(&key)                    // Result<&V, U64>: the map stays lent while the reference is used
map.contains(&key)
map.remove(&key)                 // Result<Entry<K, V>, U64>
map.take_next(&mut cursor)       // the next entry; in a loop, empties the map in one pass
map.take_any()                   // any one entry (scans from the first cell: emptying a map
                                 // with it is quadratic, 1.5 s for 20,000 entries against 1.2 ms)
map.resize(&allocator, 16)       // Result<HashMap, HashMap>: a new table, every entry moved over
map.try_release() / map.release()
```

The map is sealed. Construct it with `HashMap.new` or `HashMap.for_entries`. `new` takes a
count of cells. `for_entries` takes a count of entries and makes twice as many cells, so the
map is half full once they are all in (three quarters full for at most 12).

The table uses linear probing. `Slots<Entry<K, V>>` stores each entry
once. A separate control byte marks a vacancy with zero or an initialized
entry with a fingerprint from 1 through 128. Insertions, removals and
moves update both arrays under the same exclusive loan. The storage
proof relates the byte to the entry's initialization. The map checks the
key because distinct keys can have the same fingerprint.

Above 16 cells, the control array ends with 15 additional zero bytes.
The entry allocation always has exactly the requested number of cells.
If either allocation fails, construction returns an error and frees any
partial allocation. A failed resize returns the original map. If growth
fails, `put` and `get_or_insert` can still use an existing free cell.

An insertion displaced by at least 16 slots can enable filtering when
the low six bits of its control byte differ from those of the resident
at its home. Enabling the filter costs constant time, even for a large
sparse table.

A filtered search borrows the controls under a [fresh brand](design-brands.md).
Its extent is the bucket count. A start belongs to this opening and
must name a real bucket. The extra 15 bytes let a proved load read a
full group of 16 even at the final bucket. The first zero in the padding
stops the skip exactly at the end. If any positions remain to search,
the next bucket checked is zero. A group with no candidates skips
all 16 cells. A mutable lookup ends the control loan before borrowing
the selected payload exclusively.

The first possible match or vacancy stops a skip. A zero control lets a
lookup report a miss without loading the entry. Borrowing a value still
requires a filled bucket and key equality. Scalar and filtered searches
visit at most the table's capacity. A slot number returned by `find` is
checked again on use and may refer to a different entry after a mutation.

Deletion repairs the probe chain without tombstones. During a long repair, the
last entry in the run can fill the hole if that entry's probe path crosses it.
Otherwise repair continues with selective backward shifts. `insert` keeps the
current capacity. `put` attempts growth past three-quarters load, and
`resize` changes capacity on request.

`library/wasm-hash.wy` declares the two traits a key needs, `Hash` and `Eq`,
and implements them for `U64`. `library/wasm-string.wy` implements them for
`String`. `tests/fixtures/hashmap/numbers.wy` drives a map whose keys all
collide; `tests/fixtures/hashmap/words.wy` is a `HashMap<String, U64>`.

## Grouped lookups

For a read-heavy phase with long probe chains, import `grouped_hashmap` and call
`map.into_grouped(&allocator)`. It consumes the map and samples evenly spaced slots. When a
sampled key is at least 16 slots from home, it scans the table to build a
fingerprint index. Otherwise lookups use the original table directly. A sample
can miss a local cluster, which affects performance only. Allocation failure
returns the original map in `Err`.
The fingerprint index stores 16 fingerprint bytes per group of 16 slots, including padding
in the last group. Its `get(&query)` compares those bytes with Witchy's
`U8x16`, checks key equality for candidate slots, and stops at the first empty
slot. It accepts the same borrowed keys and returns the same miss index as
`HashMap.get`. Call `index.into_map()` to release the index and resume writes.

## Iteration and cleanup

`for entry in &map:` visits entries in bucket order. The iterator can
reuse a mask of occupied lanes because it borrows the map for the walk.
Each group of 16 controls supplies one mask. Padding contributes no
occupied lanes to the last group. A table without controls uses
individual bucket reads.

`entry(index)` borrows one bucket and `get_mut` borrows its value for
mutation. `try_release`
returns a nonempty map to its caller. `discard` consumes the entries before
releasing the storage. A key's `Hash` implementation must agree with its
`Eq` implementation for lookups to find equal keys.
