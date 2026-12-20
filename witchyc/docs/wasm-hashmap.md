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
in the low bits. The fingerprint uses the high seven bits of the hash
multiplied by `0x517cc1b727220a95` modulo 2^64. This mixes low bits of
short strings and higher bits that can distinguish strided keys.
The original hash determines the home slot. Every candidate needs an
equality check. Equal keys, including borrowed queries, must supply
equal hashes.

A new table starts with linear probes at `hash % capacity`. When a key
crosses into a different group, a displacement of at least 8 slots
can enable SIMD filtering if the new fingerprint differs from the one
at home. Filtered linear probes skip runs with no matching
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

The payload allocation has exactly the requested capacity. Zero capacity
needs no controls. For one to 16 slots, the map allocates 16 control bytes
and leaves the unused lanes at zero. Larger tables use one control byte
per slot, 15 zero bytes, then one counter per group. Each table stores
all these bytes in a single allocation.

The [storage proof](wasm-proof-memory.md#sparse-storage-with-byte-controls)
ties each real control to its payload's initialization. It also restricts
suffix writes to bytes beyond the real controls.

A [fresh brand](design-brands.md) ties every padded probe to one opening of
the control slice. A map with at most 16 slots can only start a group
load at zero. Longer maps can start a load at any real slot. The proof
bounds the complete 16-byte load before any counter. Padding cannot
match a fingerprint, appear in iteration or supply an insertion slot.
A mutable lookup ends the control loan before lending the selected
value exclusively.

Native code can inspect the first 16 real controls of a filtered lookup
when they fit between the home slot and the end of the table.
The first vacancy ends the search and identifies the insertion slot.
The first matching tag needs a key check.
On a match the lookup lends the value directly. A short tail or a collision
can require the full search. Wasm keeps the scalar home check in the caller
and shares its filtered search with insertion.
The compiler selects this path statically. The same sequence of operations
uses the same slot order on both targets.

On a linear probe, native insertion can also check the first 16 real
controls at once. If a vacancy comes before any matching tag, inserting
there preserves the search order. A possible duplicate or a table with
holes requires the regular search.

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

## Positions that survive other removals

A caller that owns an entry can keep a position while the map changes.
Open the map once with `positions()`. This consumes the ordinary map and
fixes its capacity until `into_map()`. Opening and closing reuse the same
storage. Choose sufficient capacity before opening.

```witchy
import console
import hashmap

fn main(out: Console<Write>, heap: Allocator):
    let Ok(made): HashMap<U64, U64> = HashMap.new(&heap, 2) else Err(code):
        unreachable
    brand made.positions() as mut table:
        let Ok(first) = table.insert(4, 10) else Err(back):
            unreachable
        let Ok(second) = table.insert(6, 20) else Err(back):
            unreachable
        let old = table.remove_at(first)
        let value = table.value_mut(&second)
        *value += old.value
        out.print_int(table.entry(&second).value)
        let item = table.remove_at(second)
        table.into_map().discard()
```

This prints `30`. Each successful insertion returns a sealed
`MapPosition<G>`. A [brand](language.md#brands-and-scoped-type-identity)
ties it to this opening. It occupies one `U64` and has
`impl !Copy`. Store the position in a record or move it to a different
owner. Borrow it for `entry` or `value_mut`. Calling `remove_at` consumes
it, so the position cannot be used again even if a new entry takes the
same slot. Removal skips the key search and checks the slot through `Slots`.

For capacities up to and including 2³², the low half of the position
holds the physical slot and the high half holds the home slot. Removal
uses that home to update group counters without hashing the key again.
Larger tables use all 64 bits for the physical slot and recompute the
home from the stored key on removal. Capacity stays fixed throughout
an opening, so the representation always agrees with the table.

On failure, `insert` returns a `RejectedEntry`. Its `entry` field contains
the proposed key and value. For a duplicate, `current` is `Some` with a
borrow of the resident value, even when the map is full. For an absent
key with no space it is `None`. Finish using the borrow before changing
the map. A duplicate never issues another position.

`get` and `get_mut` borrow by key and return `None` on a miss. They also
work for entries present before opening. Discarding a position leaves
its entry in the map. To remove by key, iterate over all entries or grow
the map, first consume the table with `into_map()`. Reopening creates a
distinct brand. Positions from the previous opening cannot be used there.

[Working example with collisions](../tests/fixtures/hashmap/mutable-groups.wy)
· [Consumed position](../tests/fixtures/hashmap/position-used-twice.refused.wy)
· [Reopened map](../tests/fixtures/hashmap/position-reopened.refused.wy)

## Slot numbers, iteration and cleanup

`find` and `find_by` return the physical slot of a matching entry.
On a miss, they return the slot that `insert` would use, or the capacity
when full. The same miss rule applies to `get` and `get_mut`. A mutation
can change both slot assignments and probe order. Look up keys again
after mutation. A saved slot can serve as a hint. Use `entry` to check
that the key still matches before using the position. If the slot is
empty, out of bounds or holds a different key, search again by key.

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
