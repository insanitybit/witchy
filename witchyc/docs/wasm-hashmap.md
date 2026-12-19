# HashMap

`library/wasm-hashmap.wy` is a generic `HashMap<K: Any + Hash + Eq, V: Any>`
written as ordinary Witchy code. It owns a
[sparse table](wasm-proof-memory.md#sparse-storage-with-byte-controls)
of key and value pairs.

```
let made: Result<HashMap<String, U64>, U64> = HashMap.new(&allocator, 4)
...
map.insert(key, 3)               // a duplicate key or a full table returns the entry
map.get(&key)                    // Result<&V, U64>: the map stays lent while the reference is used
map.contains(&key)
map.remove(&key)                 // Result<Entry<K, V>, U64>
map.take_next(&mut cursor)       // the next entry; in a loop, empties the map in one pass
map.take_any()                   // remove the first occupied slot, starting at zero
map.resize(&allocator, 16)       // Result<HashMap, HashMap>: a new table, every entry moved over
map.try_release() / map.release()
```

The map is sealed. Construct it with `HashMap.new` or `HashMap.for_entries`. `new` takes a
count of cells. `for_entries` takes an expected entry count `n`. For more than
12 entries it allocates `2 * n + 1` cells. For smaller counts it chooses the
smallest odd capacity that holds `n` entries at or below three quarters full.

## Probes and deletion

`Slots<Entry<K, V>>` stores each entry once. A zero control byte means the
slot is vacant. A live entry has the high bit set and a seven-bit fingerprint
in the low bits. The fingerprint folds bits 21 through 27 of the hash into
bits 0 through 6 with XOR. This lets low bits distinguish short strings and
higher bits distinguish keys with the same home slot. Every candidate still
needs an equality check. Equal keys, including borrowed queries, must supply
equal hashes.

A new table starts with linear probes at `hash % capacity`. A key displaced
by at least 16 slots can enable SIMD filtering when its fingerprint differs
from the one at its home. Filtered linear probes skip runs with no matching
tag and no vacancy. If a group boundary counter reaches 255 while
filtering is active, the table switches to grouped probing. These
thresholds tune performance and may change.

Removing an entry with `remove`, `take_next` or `take_any` leaves its slot
empty and switches to grouped probing. All other entries stay in their slots.
An empty slot can now precede a live key, so the search must be able to cross
a hole. The table stays in grouped mode until it is rebuilt.

A grouped search starts at the beginning of the 16-slot group containing the
home slot. It considers matching tags in increasing slot order, remembers the
first vacancy, and wraps from the last group to the first. A one-byte counter
per group tracks entries whose path crosses its outgoing boundary. Insertion
records crossings even during linear probing, so switching modes takes no
table scan. Deletion subtracts the removed entry's crossings. A counter that
reaches 255 stays there until a rebuild. This can prolong a search but
cannot cause an early miss.

A group with a zero outgoing count rules out a later match. A miss still
needs a real vacancy or a full circuit. For example, in a 32-slot table
with 17 keys hashing to slot zero, the first group's count is one.
Removing the first key opens slot zero. Looking up the seventeenth key
still checks the second group. A missing key can reuse slot zero.

## Storage and growth

The payload allocation has exactly the requested capacity. The control
allocation holds one byte per slot. A nonempty table adds 15 zero bytes,
then a counter for each group if the table spans multiple groups. The
counters share the control allocation and never appear in a group load.
The [storage proof](wasm-proof-memory.md#sparse-storage-with-byte-controls)
ties each real control to its payload's initialization. It also restricts
suffix writes to bytes beyond the real controls.

A [fresh brand](design-brands.md) ties each SIMD start to one opening of
the control slice. The start must identify a real slot. The padding allows
a proved 16-byte load at the final slot. Padding cannot match a fingerprint,
appear in iteration or supply an insertion slot. A mutable lookup ends
the control loan before lending the selected value exclusively.

Native code can lend a value directly from a matching filtered probe. Wasm
uses the same slot search for reads and writes to keep the module smaller.
The compiler selects this path statically. The same sequence of operations
uses the same slot order on both targets.

`insert` keeps the current capacity. `put` attempts growth past three
quarters full. `resize` rebuilds the controls and crossing counts for
the new capacity. If either allocation fails, construction releases any
partial allocation. Failed resize returns the original map. When growth
fails, `put` and `get_or_insert` can still use an existing vacancy.

`library/wasm-hash.wy` declares the two traits a key needs, `Hash` and `Eq`,
and implements them for `U64`. `library/wasm-string.wy` implements them for
`String`. `tests/fixtures/hashmap/numbers.wy` drives a map whose keys all
collide; `tests/fixtures/hashmap/words.wy` is a `HashMap<String, U64>`.

## Read-only lookups

Import `grouped_hashmap` to give another function ownership of a read-only
map. The conversion takes constant time and requires no allocator. The
view uses the same probe rules, including the same insertion slots on
misses. It allocates no second index.

```witchy
let index = map.into_grouped()
if let Ok(count) = index.get(&key):
    console.print_int(*count)
let mut restored = index.into_map()
```

Existing callers can replace the fallible `map.into_grouped(&allocator)`
call and its error handling with the first line above. The former
`MapProbeIndex` helper type is no longer part of the library.

## Slot numbers, iteration and cleanup

`find` and `find_by` return the physical slot of a matching entry.
On a miss, they return the slot that `insert` would use, or the capacity
when full. The same miss rule applies to `get` and `get_mut`. A mutation
can change both slot assignments and probe order. Look up keys again
after mutation instead of caching slot numbers.

`entry(index)` borrows one occupied slot. `for entry in map.entries():`
visits live entries in ascending physical slot order. The iterator borrows
the map and consumes one occupancy mask per group. Programs that need a
stable ordering across different table histories can sort the keys.

Repeated `take_any()` calls restart at slot zero and can take quadratic time.
To drain a map, start a cursor at zero and repeatedly call
`take_next(&mut cursor)`. A successful call advances the cursor past
the slot it cleared. The next search wraps at capacity. An empty map
returns `Err(1)` without changing the cursor. `try_release` returns a
nonempty map to its caller. `discard` consumes the entries before releasing
both allocations.
