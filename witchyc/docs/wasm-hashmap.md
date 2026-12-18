# HashMap

`library/wasm-hashmap.wy` is a generic `HashMap<K: Any + Hash + Eq, V: Any>`
written as ordinary Witchy code. It uses the vector library for storage.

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
The table uses linear probing over a vector of buckets. Every bucket contains
an initialized value, either `Vacant` or `Filled(entry)`. This lets the map
borrow an entry through a normal vector reference. Replacing a bucket
transfers ownership of its entry.

For capacities above 16, construction can reserve fingerprint storage.
Allocation failure leaves scalar probing available. Each group of up to
16 buckets uses a 16-byte vector. A group comparison can skip buckets with
different fingerprints. A matching fingerprint still requires equality
checking and the first vacancy ends the probe.

A long insertion probe can activate the filter if its key and the resident at
its home have different signatures. Groups acquire metadata on subsequent
writes. Unindexed groups are probed normally. An indexed group stores one byte per slot. Zero marks a vacancy and
values 1 through 128 encode seven hash bits. Moving an entry updates its byte
at both the source and destination.

The reservation holds a dense vector of 16-byte groups. In a group
without metadata, the first byte is 255. Such a group always uses individual
bucket checks. A read, a mutable lookup or an insertion can skip a run only
up to the first possible match or vacancy. No probe can examine more slots
than the capacity. Partially filled final groups keep zero padding.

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

`for entry in &map:` visits entries in bucket order. `entry(index)` borrows
one bucket and `get_mut` borrows its value for mutation. `try_release`
returns a nonempty map to its caller. `discard` consumes the entries before
releasing the storage. A key's `Hash` implementation must agree with its
`Eq` implementation for lookups to find equal keys.
