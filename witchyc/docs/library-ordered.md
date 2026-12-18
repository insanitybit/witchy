# Ordered maps, sets and the slice algorithms

`import btree` gives a map and a set that keep their keys in order, `import hashset` a set
by hash, and `import sort` the stable sorts and the algorithms on a `Vec`. Each is generic
code checked once and compiled for the types it is used with; a key that has no order, or
no hash, is refused where the collection is made.

## `BTreeMap<K, V>`

A map whose keys are ordered (`K: Ord`, [operator traits](wasm-traits.md)). Its entries are
held in the nodes of a B-tree of up to eleven entries a node, so a lookup, an insertion and
a removal each compare against some `log n` keys, and walking the map gives the keys in
order.

```
import btree

let mut ages: BTreeMap<U64, U64> = BTreeMap.new()
let was = ages.insert(&allocator, 1984, 42)
for entry in ages.entries():
    console.print_int((*entry).key + (*entry).value)
ages.discard()
```

| Method | Gives |
| --- | --- |
| `BTreeMap.new()` | An empty map. It allocates when the first entry is inserted. |
| `len`, `is_empty` | How many entries. |
| `get(&key)`, `get_mut(&key)` | `Option<&V>`, `Option<&mut V>`. |
| `get_entry(&key)`, `contains_key(&key)` | The entry with its key, and whether there is one. |
| `first()`, `last()` | The entry with the least key, and with the greatest. |
| `next_after(&key)`, `next_before(&key)` | The entry with the least key above `key`, and the greatest below it: the key need not be in the map. |
| `entries()` | Each entry in the order of the keys, as `&BTreeEntry<K, V>`. |
| `entries_from(&key)` | The same from the first key that is not below `key`. |
| `insert(&allocator, key, value)` | `Ok(None)` for a new key; `Ok(Some(old))` where the key was there, with the entry it replaced; `Err(entry)` where the allocator had no room, with the key and value handed back. |
| `place(&allocator, entry)` | `insert` for an entry already made. |
| `remove(&key)` | `Option<BTreeEntry<K, V>>`: the entry, taken out. |
| `pop_first()`, `pop_last()` | The entry with the least key, and with the greatest, taken out. |

The numbers and `Bool` have an order, and a `String` has one, by its bytes.
A type of the program's takes one with `impl Ord`.

What a lookup gives is an `Option` of a reference: it is taken apart with `match`, or with a
method that takes the `Option` itself, such as `unwrap_or`. `is_some` and `is_none` borrow the
`Option`, and a borrow of a reference is refused.

A `BTreeEntry<K, V>` has the public fields `key` and `value`. An entry that comes back from
`insert`, `remove` or a `pop` is the caller's: where it holds an owner it is used or
discarded, like any other value. The map itself is discarded with `discard()`, which is
there when `K` and `V` can be discarded.

Walking borrows the map, so the map is not changed while a walk is in use
(`btree/walked-changed.refused.wy`), and a map that was discarded is not read (`btree/used-after-discard.refused.wy`).

## `BTreeSet<K>` and `HashSet<K>`

A set is the keys of a map. `BTreeSet<K>` keeps its items in order and needs `K: Ord`;
`HashSet<K>` needs `K: Hash + Eq`, takes a first capacity, and walks in no order that is
promised.

| Method | `BTreeSet` | `HashSet` |
| --- | --- | --- |
| `new` | `BTreeSet.new()` | `HashSet.new(&allocator, capacity)`, a `Result` |
| `insert(&allocator, item)` | `Ok(None)` for a new item; `Ok(Some(item))` where an equal one is there, with the item handed back; `Err(item)` without room | the same |
| `contains`, `remove` | by `&K` | by `&K`, or by a borrowed form (`&str` for a `String`) |
| `first`, `last`, `pop_first`, `pop_last` | the least and the greatest | |
| `take_any` | | some item, taken out |
| `items()` | each item, in order | each item |
| `items_from(&item)` | from the first that is not below `item` | |
| `is_subset(&other)`, `is_disjoint(&other)` | whether every item, and whether no item, is in `other` | the same |
| `len`, `is_empty`, `discard` | | |

A set that is inserted into keeps the item it has: `insert` of an equal item gives the new
one back, so an owned item is not lost (`hashset/basic.wy`).

## Stable sorts

`sort` and `sort_unstable` in `import sort` sort in place and allocate nothing. The sorts
below keep equal items in the order they were in, and take an allocator for their working
space, two numbers for each item; nothing is moved until the order is known, so a sort that
has no room leaves the `Vec` as it was.

| Function | Order |
| --- | --- |
| `sort_stable(&mut items, &allocator)` | `T: Before` |
| `sort_by(&mut items, &allocator, before)` | `before(&a, &b)` says whether `a` comes first |
| `sort_by_key(&mut items, &allocator, key)` | by `key(&item)`, a value with an order |

```
sort_by_key(&mut people, &allocator, fn(person: &Person) -> U64: (*person).age)?
```

## Algorithms on a `Vec`

| Function | Gives |
| --- | --- |
| `is_sorted_by(&items, before)` | Whether no item comes before the one ahead of it. |
| `partition_point(&items, front)` | Where the items that `front` holds for end, in a `Vec` that has them all first: a binary search. |
| `contains(&items, &key)`, `starts_with`, `ends_with` | By `Eq`. |
| `min_index(&items)`, `max_index(&items)` | `Option<U64>`: where the least and the greatest are, the first of equals. |
| `rotate_left(&mut items, by)`, `rotate_right` | The items moved round by `by` places, in place. |
| `retain(&mut items, keep)` | Only the items `keep` holds for, in their order; the others are discarded. |
| `dedup(&mut items)` | One of each run of equal items; the others are discarded. |

`retain` and `dedup` take items out, so the item type can be discarded
(`sort-stable/retain-owner.refused.wy`).

Fixtures: `btree/`, `hashset/`, `sort-stable/`.
