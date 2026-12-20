# Collections and sequences: library reference

Generated from the library source by `scripts/library-reference.py`; each line is a public
function as declared, with the first sentence of its comment. `self: &String` is called as
`text.name(...)`; a function with no `self` is called as `name(...)`.

## `import vec` (library/wasm-vec.wy)

| Function | Signature | What it does |
| --- | --- | --- |
| `Vec<T>.with_capacity` | `(allocator: &Allocator, requested: U64) -> Result<Vec<T>, U64>` | An empty Vec with room for `requested` elements. |
| `Vec<T>.new` | `() -> Vec<T>` | An empty Vec with no room. |
| `Vec<T>.len` | `(value: &Vec<T>) -> U64` | How many elements it holds. |
| `Vec<T>.capacity` | `(value: &Vec<T>) -> U64` | How many it has room for before it must grow. |
| `Vec<T>.get` | `(value: &Vec<T>, index: U64) -> Result<T, U64>` | A copy of the element at `index`. |
| `Vec<T>.at` | `(value: &Vec<T>, index: U64) -> Result<&T, U64>` | A reference to an element in place. |
| `Vec<T>.at_mut` | `(value: &mut Vec<T>, index: U64) -> Result<&mut T, U64>` | A reference to an element for changing it where it is. |
| `Vec<U8>.push_word_mut` | `(vector: &mut Vec<U8>, word: U64, count: U64) -> Result<(), U64>` | Append the low `count` bytes of `word`, lowest first: eight bytes in one step where one at a time would be eight (`String.push_text` copies a literal a word at a time). |
| `Vec<U8>.push_full_word_mut` | `(vector: &mut Vec<U8>, word: U64) -> Result<(), U64>` | Append all eight bytes of `word`, lowest first. |
| `Vec<U8>.push_from_mut` | `(vector: &mut Vec<U8>, source: &Vec<U8>, at: U64, count: U64) -> Result<(), U64>` | Append the `count` bytes of `source` from `at`, at most eight, in one read and one write (`String.push_string` copies a word at a time). |
| `Vec<U8>.word_at` | `(vector: &Vec<U8>, from: U64, count: U64) -> U64` | Bytes `from..from + count` (eight when `count` is more) as one number, lowest byte first: a byte past `count` or past the end reads as zero. |
| `Vec<T>.close` | `(input: Vec<T>) -> ()` | The cells past `length` are empty already, so only the first `length` are emptied. |
| `Vec<T>.try_release` | `(input: Vec<T>) -> Result<(), Vec<T>>` | Release an empty Vec. |
| `Vec<T>.push_spare` | `(input: Vec<T>, item: T) -> Result<Vec<T>, VecPushError<T>>` | Append into room already there, by value. |
| `Vec<T>.take_last` | `(input: Vec<T>) -> Result<VecTaken<T>, Vec<T>>` | Take the last element out, by value. |
| `Vec<T>.reserve` | `(input: Vec<T>, allocator: &Allocator, requested: U64) -> Result<Vec<T>, Vec<T>>` | Make room for `requested` elements in all, by value. |
| `Vec<T>.push` | `(input: Vec<T>, allocator: &Allocator, item: T) -> Result<Vec<T>, VecPushError<T>>` | Append, growing when full, by value. |
| `Vec<T>.push_spare_mut` | `(vector: &mut Vec<T>, item: T) -> Result<(), T>` | Append into room already there. |
| `Vec<T>.take_last_mut` | `(vector: &mut Vec<T>) -> Result<T, U64>` | Move the last element out. |
| `Vec<T>.replace_mut` | `(vector: &mut Vec<T>, index: U64, item: T) -> Result<T, T>` | Put `item` where the element at `index` was and hand that element back. |
| `Vec<T>.truncate` | `(input: Vec<T>, length: U64) -> Vec<T>` | Discard the Copy suffix in a single range operation. |
| `Vec<T>.filled` | `(allocator: &Allocator, count: U64, item: T) -> Result<Vec<T>, U64>` | A vector of `count` copies of `item`. |
| `Vec<T>.index` | `(vector: &Vec<T>, index: U64) -> T` | `items[index]`: the element at `index`. |
| `Vec<T>.index_set` | `(vector: &mut Vec<T>, index: U64, item: T) -> ()` | `items[index] = item`. |
| `Vec<T>.set` | `(vector: &mut Vec<T>, index: U64, item: T) -> Result<(), U64>` | Store a value over the element at `index`. |
| `Vec<T>.swap` | `(vector: &mut Vec<T>, first: U64, second: U64) -> Result<(), U64>` | Exchange the elements at two indexes. |
| `Vec<T>.truncate_mut` | `(vector: &mut Vec<T>, length: U64) -> ()` | Drop trailing items in place until at most `length` remain. |
| `Vec<T>.release_empty` | `(input: Vec<T>) -> ()` | Release a vector that holds no elements. |
| `Vec<T>.trade` | `(vector: &mut Vec<T>, index: U64, held: &mut T) -> ()` | Put `held` where the element at `index` is, and hold that element instead. |
| `Vec<T>.swap_through` | `(vector: &mut Vec<T>, hand: &mut T, first: U64, second: U64) -> ()` | Exchange the elements at two indexes through `hand`, a spare value that ends as it began: three trades in place, so no element leaves the vector (unlike `exchange`, which takes the last one out and puts it back, two calls into the allocator). |
| `Vec<T>.put_back` | `(vector: &mut Vec<T>, item: T) -> ()` | Push into room that is known to be there. |
| `Vec<T>.exchange` | `(vector: &mut Vec<T>, first: U64, second: U64) -> Result<(), U64>` | Exchange the elements at two indexes, owners included. |
| `Vec<T>.reserve_mut` | `(vector: &mut Vec<T>, allocator: &Allocator, requested: U64) -> Result<(), U64>` | Make room for at least `requested` elements. |
| `Vec<T>.push_mut` | `(vector: &mut Vec<T>, allocator: &Allocator, item: T) -> Result<(), T>` | Append, doubling the capacity when the vector is full. |
| `Vec<T>.cell` | `(vector: &Vec<T>, index: U64) -> &T` | `&v[i]`: a reference to the element at `index`; past the end the run stops, as `v[i]`. |
| `Vec<T>.cell_mut` | `(vector: &mut Vec<T>, index: U64) -> &mut T` | `&mut v[i]`: the same, to change the element where it is. |
| `Vec<T>.as_slice` | `(value: &Vec<T>) -> &[T]` | The elements as a slice (docs/design-slices.md): every cell below the length holds a value, which the type's invariant says and the proof uses. |
| `Vec<T>.deref` | `(value: &Vec<T>) -> &[T]` | The heap contents `StableDeref` lends (docs/library-stable-deref.md): the elements, whose storage stays where it is when the Vec is moved. |
| `Vec<T>.elements` | `(value: &Vec<T>) -> &[T]` | The elements in order, as one slice: what `for item in &v` walks (iteration.rs: a type with `elements` is walked over it, the length read once and no test per element). |
| `Vec<T>.elements_mut` | `(value: &mut Vec<T>) -> &mut [T]` | The elements in order, as one unique slice: what `for item in &mut v` walks. |
| `Vec<T>.as_mut_slice` | `(value: &mut Vec<T>) -> &mut [T]` | The elements as a `&mut [T]`: they may be written, and the vector stays lent uniquely while the slice is used. |
| `Vec<T>.remove_at` | `(vector: &mut Vec<T>, index: U64) -> Result<T, U64>` | Take out the element at `index`; those after it move down one. |
| `Vec<T>.insert_at` | `(vector: &mut Vec<T>, allocator: &Allocator, index: U64, item: T) -> Result<(), T>` | Put `item` in at `index` (up to the length); those from there move up one. |
| `Vec<T>.reverse` | `(vector: &mut Vec<T>) -> ()` | The elements in the opposite order. |
| `Vec<T>.extend_copy_mut` | `(vector: &mut Vec<T>, allocator: &Allocator, other: &Vec<T>) -> Result<(), U64>` | Append a copy of each of `other`'s elements, in order. |
| `Vec<T>.push_all_copy_mut` | `(vector: &mut Vec<T>, source: &Vec<T>) -> Result<(), U64>` | Append every element of `source` into room already there, in one copy. |
| `Vec<T>.clear_mut` | `(vector: &mut Vec<T>) -> ()` | Remove every Copy element in one range step, keeping the room. |
| `Vec<U8>.filled_ascii` | `(allocator: &Allocator, count: U64, byte: U8) -> Result<Vec<U8>, U64>` | Build a UTF-8 prefix with one range fill, rejecting non-ASCII input. |
| `Vec<U8>.fill_ascii_spare` | `(vector: &mut Vec<U8>, byte: U8, count: U64) -> Result<(), U64>` | Fill a reserved empty buffer in place. |
| `Vec<U8>.utf8_boundary` | `(value: &Vec<U8>, index: U64) -> Bool` | Check whether an initialized byte can begin a UTF-8 scalar. |
| `Vec<U8>.truncate_utf8_mut` | `(vector: &mut Vec<U8>, length: U64) -> ()` | Keep a shorter prefix in place, provided it ends at a scalar boundary. |
| `Vec<U8>.append_ascii_spare` | `(vector: &mut Vec<U8>, byte: U8) -> Result<(), U64>` | Write one ASCII byte into already reserved space. |
| `Vec<U8>.append_spare_utf8` | `(vector: &mut Vec<U8>, source: &str) -> Result<(), U64>` | Append text into reserved space while preserving the UTF-8 prefix. |
| `Vec<U8>.append_spare_slice` | `(vector: &mut Vec<U8>, source: &[U8]) -> Result<(), U64>` | Append into vacant cells without allocating. |
| `Vec<U8>.extend_from_slice_mut` | `(vector: &mut Vec<U8>, allocator: &Allocator, source: &[U8]) -> Result<(), U64>` | Append the bytes of source in order. |

## `import slots` (library/wasm-slots.wy)

| Function | Signature | What it does |
| --- | --- | --- |
| `Slots<T>.with_capacity` | `(allocator: &Allocator, requested: U64) -> Result<Slots<T>, U64>` | Only control bytes are initialized. |
| `Slots<T>.with_control_padding` | `(allocator: &Allocator, requested: U64, padding: U64) -> Result<Slots<T>, U64>` | Reserve a zero-filled suffix without adding payload slots. |
| `Slots<T>.try_release` | `(input: Slots<T>) -> Result<(), Slots<T>>` | On failure the caller gets every element and both buffers back. |
| `Slots<T>.capacity` | `(table: &Slots<T>) -> U64` | Number of addressable slots. |
| `Slots<T>.controls` | `(table: &Slots<T>) -> &[U8]` | One control byte per addressable slot. |
| `Slots<T>.padded_controls` | `(table: &Slots<T>) -> &[U8]` | All controls followed by the optional suffix, which starts out zero. |
| `Slots<T>.set_suffix_byte` | `(self: &mut Slots<T>, index: U64, value: U8) -> Result<(), U64>` | Set a suffix byte at its absolute index in padded_controls(). |
| `Slots<T>.shared` | `(table: &Slots<T>, index: U64) -> Result<&T, U64>` | Borrow an occupied slot. |
| `Slots<T>.insert` | `(self: &mut Slots<T>, index: U64, value: T) -> Result<(), T>` | An occupied or out-of-range index returns the item to the caller. |
| `Slots<T>.insert_tagged` | `(self: &mut Slots<T>, index: U64, mark: U8, value: T) -> Result<(), T>` | A nonzero control can carry a fingerprint. |
| `Slots<T>.take` | `(self: &mut Slots<T>, index: U64) -> Result<T, U64>` | Move the item out and clear the control. |
| `Slots<T>.replace` | `(self: &mut Slots<T>, index: U64, value: T) -> Result<T, T>` | Replace an occupied value, keeping its control byte. |
| `Slots<T>.borrow_mut` | `(self: &mut Slots<T>, index: U64) -> Result<&mut T, U64>` | Borrow an occupied value exclusively. |

## `import hashmap` (library/wasm-hashmap.wy)

| Function | Signature | What it does |
| --- | --- | --- |
| `Buckets<T>.new` | `(allocator: &Allocator, count: U64) -> Result<Buckets<T>, U64>` |  |
| `Buckets<T>.capacity` | `(buckets: &Buckets<T>) -> U64` |  |
| `Buckets<T>.shared` | `(buckets: &Buckets<T>, index: U64) -> Result<&T, U64>` |  |
| `Buckets<T>.unique` | `(buckets: &mut Buckets<T>, index: U64) -> Result<&mut T, U64>` |  |
| `Buckets<T>.occupied` | `(buckets: &Buckets<T>, index: U64) -> Bool` |  |
| `Buckets<T>.try_init` | `(buckets: &mut Buckets<T>, index: U64, item: T) -> Result<(), T>` |  |
| `Buckets<T>.take` | `(buckets: &mut Buckets<T>, index: U64) -> Result<T, U64>` |  |
| `Buckets<T>.try_release` | `(input: Buckets<T>) -> Result<(), Buckets<T>>` |  |
| `HashMapEntries<'a, K, V>.next` | `(self: &mut HashMapEntries<'a, K, V>) -> Option<&'a Entry<K, V>>` | Return each occupied entry in ascending cell order. |
| `HashMap<K, V>.new` | `(allocator: &Allocator, capacity: U64) -> Result<HashMap<K, V>, U64>` | Create an empty map with the requested number of slots, or return Err(1) on allocation failure. |
| `HashMap<K, V>.for_entries` | `(allocator: &Allocator, entries: U64) -> Result<HashMap<K, V>, U64>` | A map that holds `entries` entries without growing: twice as many cells, rounded up to odd (`new` takes cells, not entries), so it is half full when they are all in. |
| `HashMap<K, V>.len` | `(map: &HashMap<K, V>) -> U64` | Number of stored entries. |
| `HashMap<K, V>.capacity` | `(map: &HashMap<K, V>) -> U64` | Number of addressable slots. |
| `HashMap<K, V>.find` | `(map: &HashMap<K, V>, key: &K) -> Result<U64, U64>` | Return the slot containing this key. |
| `HashMap<K, V>.find_by` | `<Q: Any + Hash + Equivalent<K>>(map: &HashMap<K, V>, key: &Q) -> Result<U64, U64>` | `find` for a key of any type that compares with keys and hashes as they do (`Equivalent<K>`): a Text literal finds a String key without making a String. |
| `HashMap<K, V>.contains` | `<Q: Any + Hash + Equivalent<K>>(map: &HashMap<K, V>, key: &Q) -> Bool` | Whether a value is stored under this key. |
| `HashMap<K, V>.get` | `<'m, Q: Any + Hash + Equivalent<K>>(map: &'m HashMap<K, V>, key: &Q) -> Result<&'m V, U64>` | Borrow the value stored under this key. |
| `HashMap<K, V>.get_mut` | `<'m, Q: Any + Hash + Equivalent<K>>(map: &'m mut HashMap<K, V>, key: &Q) -> Result<&'m mut V, U64>` | Borrow the value stored under this key for in-place changes. |
| `HashMap<K, V>.entry` | `(map: &HashMap<K, V>, slot: U64) -> Result<&Entry<K, V>, U64>` | Borrow the entry at a physical slot. |
| `HashMap<K, V>.entries` | `(map: &HashMap<K, V>) -> HashMapEntries<K, V>` | Visit occupied slots in ascending order while the map stays lent. |
| `HashMap<K, V>.insert` | `(map: &mut HashMap<K, V>, key: K, value: V) -> Result<(), Entry<K, V>>` | Store a new key. |
| `HashMap<K, V>.place` | `(map: &mut HashMap<K, V>, entry: Entry<K, V>) -> Result<(), Entry<K, V>>` | Store an entry, returning it on duplicate keys or a full table. |
| `HashMap<K, V>.remove` | `<Q: Any + Hash + Equivalent<K>>(map: &mut HashMap<K, V>, key: &Q) -> Result<Entry<K, V>, U64>` | Take a key and its value out without moving any other entry. |
| `HashMap<K, V>.take_any` | `(map: &mut HashMap<K, V>) -> Result<Entry<K, V>, U64>` | Take the first occupied slot. |
| `HashMap<K, V>.take_next` | `(map: &mut HashMap<K, V>, cursor: &mut U64) -> Result<Entry<K, V>, U64>` | Take the next entry in slot order and advance the cursor past it. |
| `HashMap<K, V>.resize` | `(input: HashMap<K, V>, allocator: &Allocator, capacity: U64) -> Result<HashMap<K, V>, HashMap<K, V>>` | Move every entry into a table of the requested capacity. |
| `HashMap<K, V>.put` | `(map: &mut HashMap<K, V>, allocator: &Allocator, key: K, value: V) -> Result<(), Entry<K, V>>` | Store a new key, moving to a table twice the size when this one is three quarters full. |
| `HashMap<K, V>.try_release` | `(input: HashMap<K, V>) -> Result<(), HashMap<K, V>>` | Release a map that holds no entries. |
| `HashMap<K, V>.release` | `(input: HashMap<K, V>) -> ()` | Release a map that holds no entries; one that still holds some stops the run (a trap). |
| `HashMap<K, V>.get_or_insert` | `<'m, Q: Any + Hash + Equivalent<K> + KeyFor<K>>(map: &'m mut HashMap<K, V>, allocator: &Allocator, query: &Q, value: V) -> Result<&'m mut V, Missed<K, V>>` | The value stored under `query`, to change in place, or `value` stored under the key `query` makes, after one search either way (`counts.get_or_insert(&allocator, &word, 0)` then `*found += 1`; a get_mut then a put searched twice for each new key). |
| `HashMap<K, V>.positions` | `<G: Fresh>(input: HashMap<K, V>) -> PositionedMap<G, K, V>` | Open a fixed-capacity session with `brand map.positions() as mut table`. |
| `PositionedMap<G, K, V>.len` | `(map: &PositionedMap<G, K, V>) -> U64` | Count every entry, including those without a position. |
| `PositionedMap<G, K, V>.capacity` | `(map: &PositionedMap<G, K, V>) -> U64` | Number of slots, fixed for this opening. |
| `PositionedMap<G, K, V>.get` | `<'m, Q: Any + Hash + Equivalent<K>>(map: &'m PositionedMap<G, K, V>, key: &Q) -> Option<&'m V>` | Borrow by key. |
| `PositionedMap<G, K, V>.get_mut` | `<'m, Q: Any + Hash + Equivalent<K>>(map: &'m mut PositionedMap<G, K, V>, key: &Q) -> Option<&'m mut V>` | Borrow the value exclusively by key, leaving its position valid. |
| `PositionedMap<G, K, V>.insert` | `<'m>(map: &'m mut PositionedMap<G, K, V>, key: K, value: V) -> Result<MapPosition<G>, RejectedEntry<'m, K, V>>` | A duplicate or a full table returns the original key and value. |
| `PositionedMap<G, K, V>.entry` | `<'m>(map: &'m PositionedMap<G, K, V>, position: &MapPosition<G>) -> &'m Entry<K, V>` | A borrowed position can be used repeatedly until consumed. |
| `PositionedMap<G, K, V>.value_mut` | `<'m>(map: &'m mut PositionedMap<G, K, V>, position: &MapPosition<G>) -> &'m mut V` | Borrow the value exclusively by position. |
| `PositionedMap<G, K, V>.remove_at` | `(map: &mut PositionedMap<G, K, V>, position: MapPosition<G>) -> Entry<K, V>` | Take this entry without another probe. |
| `PositionedMap<G, K, V>.into_map` | `(input: PositionedMap<G, K, V>) -> HashMap<K, V>` | Consuming the only table of this brand ends access by position. |

## `import grouped_hashmap` (library/wasm-grouped-hashmap.wy)

| Function | Signature | What it does |
| --- | --- | --- |
| `HashMap<K, V>.into_grouped` | `(input: HashMap<K, V>) -> GroupedHashMap<K, V>` | Suspend mutation without allocating, scanning or moving entries. |
| `GroupedHashMap<K, V>.get` | `<'m, Q: Any + Hash + Equivalent<K>>(map: &'m GroupedHashMap<K, V>, key: &Q) -> Result<&'m V, U64>` | Use the map's probe order for both matches and insertion slots. |
| `GroupedHashMap<K, V>.into_map` | `(input: GroupedHashMap<K, V>) -> HashMap<K, V>` | Resume mutation with the same keys, values and slot numbers. |

## `import hashset` (library/wasm-hashset.wy)

| Function | Signature | What it does |
| --- | --- | --- |
| `HashSetItems<'a, K>.next` | `(self: &mut HashSetItems<'a, K>) -> Option<&'a K>` |  |
| `HashSet<K>.new` | `(allocator: &Allocator, capacity: U64) -> Result<HashSet<K>, U64>` | A set with room for `capacity` items before it grows. |
| `HashSet<K>.len` | `(self: &HashSet<K>) -> U64` |  |
| `HashSet<K>.is_empty` | `(self: &HashSet<K>) -> Bool` |  |
| `HashSet<K>.contains` | `<Q: Any + Hash + Equivalent<K>>(self: &HashSet<K>, item: &Q) -> Bool` | Whether an item equal to `item` is in the set. |
| `HashSet<K>.insert` | `(self: &mut HashSet<K>, allocator: &Allocator, item: K) -> Result<Option<K>, K>` | Put an item in. |
| `HashSet<K>.remove` | `<Q: Any + Hash + Equivalent<K>>(self: &mut HashSet<K>, item: &Q) -> Option<K>` | Take an item out. |
| `HashSet<K>.items` | `(self: &HashSet<K>) -> HashSetItems<K>` | Each item: `for item in set.items():`. |
| `HashSet<K>.take_any` | `(self: &mut HashSet<K>) -> Option<K>` | Take any one item out, for emptying a set whose items have no `Discard`. |
| `HashSet<K>.try_release` | `(self: HashSet<K>) -> Result<(), HashSet<K>>` | Release a set that holds no items; one that holds some comes back. |
| `HashSet<K>.is_subset` | `(self: &HashSet<K>, other: &HashSet<K>) -> Bool` | Whether every item of this set is in `other`, and whether none is. |
| `HashSet<K>.is_disjoint` | `(self: &HashSet<K>, other: &HashSet<K>) -> Bool` |  |

## `import btree` (library/wasm-btree.wy)

| Function | Signature | What it does |
| --- | --- | --- |
| `BTreeMap<K, V>.new` | `() -> BTreeMap<K, V>` | An empty map, which holds no memory. |
| `BTreeMap<K, V>.len` | `(self: &BTreeMap<K, V>) -> U64` |  |
| `BTreeMap<K, V>.is_empty` | `(self: &BTreeMap<K, V>) -> Bool` |  |
| `BTreeMap<K, V>.contains_key` | `(self: &BTreeMap<K, V>, key: &K) -> Bool` |  |
| `BTreeMap<K, V>.get` | `<'m>(self: &'m BTreeMap<K, V>, key: &K) -> Option<&'m V>` | The value of a key. |
| `BTreeMap<K, V>.get_mut` | `<'m>(self: &'m mut BTreeMap<K, V>, key: &K) -> Option<&'m mut V>` | The value of a key, to change. |
| `BTreeMap<K, V>.first` | `<'m>(self: &'m BTreeMap<K, V>) -> Option<&'m BTreeEntry<K, V>>` | The entry with the least key, and with the greatest. |
| `BTreeMap<K, V>.last` | `<'m>(self: &'m BTreeMap<K, V>) -> Option<&'m BTreeEntry<K, V>>` |  |
| `BTreeMap<K, V>.next_after` | `<'m, 'k>(self: &'m BTreeMap<K, V>, key: &'k K) -> Option<&'m BTreeEntry<K, V>>` | The entry with the least key greater than `key`, and with the greatest key less. |
| `BTreeMap<K, V>.next_before` | `<'m, 'k>(self: &'m BTreeMap<K, V>, key: &'k K) -> Option<&'m BTreeEntry<K, V>>` |  |
| `BTreeMap<K, V>.entries` | `(self: &BTreeMap<K, V>) -> BTreeEntries<K, V>` | Each entry from the least key to the greatest: `for entry in map.entries():`. |
| `BTreeMap<K, V>.entries_from` | `<'m>(self: &'m BTreeMap<K, V>, from: &'m K) -> BTreeEntries<'m, K, V>` | The entries whose keys are `from` or greater, in order. |
| `BTreeMap<K, V>.insert` | `(self: &mut BTreeMap<K, V>, allocator: &Allocator, key: K, value: V) -> Result<Option<BTreeEntry<K, V>>, BTreeEntry<K, V>>` | Put an entry in. |
| `BTreeMap<K, V>.place` | `(self: &mut BTreeMap<K, V>, allocator: &Allocator, entry: BTreeEntry<K, V>) -> Result<Option<BTreeEntry<K, V>>, BTreeEntry<K, V>>` | `insert`, of an entry. |
| `BTreeMap<K, V>.remove` | `(self: &mut BTreeMap<K, V>, key: &K) -> Option<BTreeEntry<K, V>>` | Take a key's entry out. |
| `BTreeMap<K, V>.pop_first` | `(self: &mut BTreeMap<K, V>) -> Option<BTreeEntry<K, V>>` | Take out the entry with the least key, and with the greatest. |
| `BTreeMap<K, V>.pop_last` | `(self: &mut BTreeMap<K, V>) -> Option<BTreeEntry<K, V>>` |  |
| `BTreeEntries<'a, K, V>.next` | `(self: &mut BTreeEntries<'a, K, V>) -> Option<&'a BTreeEntry<K, V>>` |  |
| `BTreeMap<K, V>.get_entry` | `<'m>(self: &'m BTreeMap<K, V>, key: &K) -> Option<&'m BTreeEntry<K, V>>` | A key's entry. |
| `BTreeSet<K>.new` | `() -> BTreeSet<K>` | An empty set, which holds no memory. |
| `BTreeSet<K>.len` | `(self: &BTreeSet<K>) -> U64` |  |
| `BTreeSet<K>.is_empty` | `(self: &BTreeSet<K>) -> Bool` |  |
| `BTreeSet<K>.contains` | `(self: &BTreeSet<K>, item: &K) -> Bool` |  |
| `BTreeSet<K>.insert` | `(self: &mut BTreeSet<K>, allocator: &Allocator, item: K) -> Result<Option<K>, K>` | Put an item in. |
| `BTreeSet<K>.remove` | `(self: &mut BTreeSet<K>, item: &K) -> Option<K>` | Take an item out. |
| `BTreeSet<K>.first` | `<'s>(self: &'s BTreeSet<K>) -> Option<&'s K>` | The least item, and the greatest. |
| `BTreeSet<K>.last` | `<'s>(self: &'s BTreeSet<K>) -> Option<&'s K>` |  |
| `BTreeSet<K>.pop_first` | `(self: &mut BTreeSet<K>) -> Option<K>` | Take out the least item, and the greatest. |
| `BTreeSet<K>.pop_last` | `(self: &mut BTreeSet<K>) -> Option<K>` |  |
| `BTreeSet<K>.items` | `(self: &BTreeSet<K>) -> BTreeItems<K>` | Each item from the least to the greatest: `for item in set.items():`. |
| `BTreeSet<K>.items_from` | `<'s>(self: &'s BTreeSet<K>, from: &'s K) -> BTreeItems<'s, K>` | The items that are `from` or greater, in order. |
| `BTreeSet<K>.is_subset` | `(self: &BTreeSet<K>, other: &BTreeSet<K>) -> Bool` | Whether every item of this set is in `other`, and whether none is. |
| `BTreeSet<K>.is_disjoint` | `(self: &BTreeSet<K>, other: &BTreeSet<K>) -> Bool` |  |
| `BTreeItems<'a, K>.next` | `(self: &mut BTreeItems<'a, K>) -> Option<&'a K>` |  |

## `import keymap` (library/wasm-keymap.wy)

| Function | Signature | What it does |
| --- | --- | --- |
| `KeyMapEntries<'a, K, V>.next` | `(self: &mut KeyMapEntries<'a, K, V>) -> Option<&'a Entry<K, V>>` | The next entry at or after the cell, which moves past it. |
| `KeyMap<K, V>.new` | `(allocator: &Allocator, capacity: U64, policy: Policy) -> Result<KeyMap<K, V>, U64>` | An empty map of `capacity` cells. |
| `KeyMap<K, V>.for_entries` | `(allocator: &Allocator, entries: U64, policy: Policy) -> Result<KeyMap<K, V>, U64>` | A map that holds `entries` entries without growing: the cells `put`'s three-quarters rule asks for, `ceil(4 * entries / 3)` (`new` takes cells, not entries). |
| `KeyMap<K, V>.len` | `(map: &KeyMap<K, V>) -> U64` | How many entries it holds. |
| `KeyMap<K, V>.capacity` | `(map: &KeyMap<K, V>) -> U64` | How many cells it has. |
| `KeyMap<K, V>.find` | `(map: &KeyMap<K, V>, key: &K) -> Result<U64, U64>` | Ok: the cell that holds this key. |
| `KeyMap<K, V>.find_by` | `<Q: Any + HashKey + Equivalent<K>>(map: &KeyMap<K, V>, key: &Q) -> Result<U64, U64>` | `find` for a key of any type that compares with keys and hashes as they do (`Equivalent<K>`): a Text literal finds a String key without making a String. |
| `KeyMap<K, V>.contains` | `<Q: Any + HashKey + Equivalent<K>>(map: &KeyMap<K, V>, key: &Q) -> Bool` | Whether a value is stored under this key. |
| `KeyMap<K, V>.get` | `<'m, Q: Any + HashKey + Equivalent<K>>(map: &'m KeyMap<K, V>, key: &Q) -> Result<&'m V, U64>` | A reference to the value stored under this key. |
| `KeyMap<K, V>.get_mut` | `<'m, Q: Any + HashKey + Equivalent<K>>(map: &'m mut KeyMap<K, V>, key: &Q) -> Result<&'m mut V, U64>` | A reference to the value stored under this key, for changing it where it is. |
| `KeyMap<K, V>.entry` | `(map: &KeyMap<K, V>, slot: U64) -> Result<&Entry<K, V>, U64>` | The entry in one cell, for walking the map in time proportional to its capacity: `for slot in 0..map.capacity():` and skip the cells that answer Err (empty). |
| `KeyMap<K, V>.entries` | `(map: &KeyMap<K, V>) -> KeyMapEntries<K, V>` | Each entry in turn: `for entry in map.entries():`. |
| `KeyMap<K, V>.insert` | `(map: &mut KeyMap<K, V>, key: K, value: V) -> Result<(), Entry<K, V>>` | Store a new key. |
| `KeyMap<K, V>.place` | `(map: &mut KeyMap<K, V>, entry: Entry<K, V>) -> Result<(), Entry<K, V>>` | Store an entry whose key is not present. |
| `KeyMap<K, V>.remove` | `<Q: Any + HashKey + Equivalent<K>>(map: &mut KeyMap<K, V>, key: &Q) -> Result<Entry<K, V>, U64>` | Take a key and its value out. |
| `KeyMap<K, V>.take_any` | `(map: &mut KeyMap<K, V>) -> Result<Entry<K, V>, U64>` | Take any one entry out, for emptying the map before it is released. |
| `KeyMap<K, V>.take_next` | `(map: &mut KeyMap<K, V>, cursor: &mut U64) -> Result<Entry<K, V>, U64>` | Take entries out one after another: `while map.take_next(&mut cursor)` empties the map in one pass over its cells (calling `take_any` until Err scanned from cell 0 each time). |
| `KeyMap<K, V>.resize` | `(input: KeyMap<K, V>, allocator: &Allocator, capacity: U64) -> Result<KeyMap<K, V>, KeyMap<K, V>>` | Move every entry into a table of the requested capacity. |
| `KeyMap<K, V>.put` | `(map: &mut KeyMap<K, V>, allocator: &Allocator, key: K, value: V) -> Result<(), Entry<K, V>>` | Store a new key, moving to a table twice the size when this one is three quarters full. |
| `KeyMap<K, V>.try_release` | `(input: KeyMap<K, V>) -> Result<(), KeyMap<K, V>>` | Release a map that holds no entries. |
| `KeyMap<K, V>.release` | `(input: KeyMap<K, V>) -> ()` | Release a map that holds no entries; one that still holds some stops the run (a trap). |

## `import sort` (library/wasm-sort.wy)

| Function | Signature | What it does |
| --- | --- | --- |
| `sort_after` | `<T: Any + Before>(a: &T, b: &T) -> Bool` | `a > b` and `a <= b` on a program's type: whether `b` is before `a`, with `a` evaluated first, as written (red-team review: `b.before(&a)` evaluated `b` first). |
| `total_key` | `(value: F64) -> U64` | A U64 whose order is the F64's totalOrder: a negative's bits reversed, a positive's above every negative's. |
| `precedes` | `<T: Any + Before>(items: &Vec<T>, first: U64, second: U64) -> Bool` | Whether the element at `first` comes before the one at `second`. |
| `sort` | `<T: Any + Before>(items: &mut Vec<T>) -> ()` | Sort in place, least first. |
| `is_sorted` | `<T: Any + Before>(items: &Vec<T>) -> Bool` | Whether each element is not before the one ahead of it. |
| `search` | `<T: Any + Before>(items: &Vec<T>, key: &T) -> Result<U64, U64>` | Where `key` is in `items`, which are sorted least first: Ok(an index holding an element neither before nor after it), or Err(where it would go to keep them sorted). |
| `index_of` | `<T: Any + Eq>(items: &Vec<T>, key: &T) -> Result<U64, U64>` | The first index whose element equals `key`. |
| `sort_by` | `<T: Any, F: fn(&T, &T) -> Bool>(items: &mut Vec<T>, allocator: &Allocator, before: F) -> Result<(), U64>` | Sort in place by a function that says whether its first argument comes before its second, keeping the order of those that neither comes before: a stable sort. |
| `sort_stable` | `<T: Any + Before>(items: &mut Vec<T>, allocator: &Allocator) -> Result<(), U64>` | A stable sort, least first: elements that are equal keep the order they had. |
| `sort_by_key` | `<T: Any, K: Before, F: fn(&T) -> K>(items: &mut Vec<T>, allocator: &Allocator, key: F) -> Result<(), U64>` | A stable sort by a key made from each element, least key first: `sort_by_key(&mut people, &allocator, fn(p: &Person) -> U64: p.age)`. |
| `is_sorted_by` | `<T: Any, F: fn(&T, &T) -> Bool>(items: &Vec<T>, before: F) -> Bool` | Whether each element is not before the one ahead of it, by `before`. |
| `partition_point` | `<T: Any, F: fn(&T) -> Bool>(items: &Vec<T>, front: F) -> U64` | The number of elements at the front for which `front` holds, in a Vec where they all come before those for which it does not. |
| `contains` | `<T: Any + Eq>(items: &Vec<T>, key: &T) -> Bool` | Whether an element equals `key`. |
| `starts_with` | `<T: Any + Eq>(items: &Vec<T>, start: &Vec<T>) -> Bool` | Whether `items` begins with the elements of `start`, and whether it ends with those of `end`. |
| `ends_with` | `<T: Any + Eq>(items: &Vec<T>, end: &Vec<T>) -> Bool` |  |
| `min_index` | `<T: Any + Before>(items: &Vec<T>) -> Option<U64>` | The place of the least element, and of the greatest; of equal ones, the first. |
| `max_index` | `<T: Any + Before>(items: &Vec<T>) -> Option<U64>` |  |
| `rotate_left` | `<T: Any>(items: &mut Vec<T>, by: U64) -> ()` | Turn the elements `by` places towards the front: the one at `by` comes first, and those before it follow the rest. |
| `rotate_right` | `<T: Any>(items: &mut Vec<T>, by: U64) -> ()` | Turn the elements `by` places towards the back: the last `by` come first. |
| `retain` | `<T: Any + Discard, F: fn(&T) -> Bool>(items: &mut Vec<T>, keep: F) -> ()` | Keep the elements for which `keep` holds, in their order; the others are discarded. |
| `dedup` | `<T: Any + Eq + Discard>(items: &mut Vec<T>) -> ()` | Of each run of neighbouring elements that are equal, keep the first; the others are discarded. |

## `import deque` (library/wasm-deque.wy)

| Function | Signature | What it does |
| --- | --- | --- |
| `Deque<T>.len` | `(deque: &Deque<T>) -> U64` | How many elements it holds. |
| `Deque<T>.capacity` | `(deque: &Deque<T>) -> U64` | How many it has room for. |
| `Deque<T>.push_back_mut` | `(deque: &mut Deque<T>, item: T) -> Result<(), T>` | Append at the back. |
| `Deque<T>.push_front_mut` | `(deque: &mut Deque<T>, item: T) -> Result<(), T>` | Put in at the front. |
| `Deque<T>.pop_front_mut` | `(deque: &mut Deque<T>) -> Result<T, U64>` | Take the front element out. |
| `Deque<T>.pop_back_mut` | `(deque: &mut Deque<T>) -> Result<T, U64>` | Take the back element out. |
| `Deque<T>.get` | `(deque: &Deque<T>, index: U64) -> Result<T, U64>` | A copy of the element `index` places from the front. |
| `Deque<T>.at` | `(deque: &Deque<T>, index: U64) -> Result<&T, U64>` | A reference to the value `index` places from the front, for `for item in &deque:`. |
| `Deque<T>.new` | `(allocator: &Allocator, requested: U64) -> Result<Deque<T>, U64>` | An empty deque with room for `requested` elements. |
| `Deque<T>.try_release` | `(input: Deque<T>) -> Result<(), Deque<T>>` | Release a deque that holds nothing. |
| `Deque<T>.reserve` | `(input: Deque<T>, allocator: &Allocator, requested: U64) -> Result<Deque<T>, Deque<T>>` | Room for at least `requested` values, in a new allocation if this one is smaller. |
| `Deque<T>.refill` | `(from: Deque<T>, into: Deque<T>) -> Deque<T>` | Move every value of `from` to the back of `into`, which has room for them, and release `from`. |
| `Deque<T>.release_empty` | `(input: Deque<T>) -> ()` | Release a deque that holds nothing. |
| `Deque<T>.reserve_mut` | `(deque: &mut Deque<T>, allocator: &Allocator, requested: U64) -> Result<(), U64>` | Make room for at least `requested` values. |
| `Deque<T>.room_mut` | `(deque: &mut Deque<T>, allocator: &Allocator) -> Result<(), U64>` | Room for one more, growing to twice the capacity and four more when full. |
| `Deque<T>.push_back` | `(deque: &mut Deque<T>, allocator: &Allocator, item: T) -> Result<(), T>` | Add `item` at the back, growing if full. |
| `Deque<T>.push_front` | `(deque: &mut Deque<T>, allocator: &Allocator, item: T) -> Result<(), T>` | Add `item` at the front, growing if full. |
| `Deque<T>.close` | `(input: Deque<T>) -> ()` | The cells outside the deque are empty already, so only the deque's are emptied. |

## `import heap` (library/wasm-heap.wy)

| Function | Signature | What it does |
| --- | --- | --- |
| `Heap<T>.new` | `(allocator: &Allocator) -> Result<Heap<T>, U64>` | An empty heap. |
| `Heap<T>.len` | `(self: &Heap<T>) -> U64` | How many elements it holds. |
| `Heap<T>.is_empty` | `(self: &Heap<T>) -> Bool` | Whether it holds none. |
| `Heap<T>.first` | `(self: &Heap<T>) -> Result<&T, U64>` | The element that `pop` would take. |
| `Heap<T>.push` | `(self: &mut Heap<T>, allocator: &Allocator, item: T) -> Result<(), T>` | Add an item. |
| `Heap<T>.pop` | `(self: &mut Heap<T>) -> Result<T, U64>` | Take the element that comes before all the others. |
| `Heap<T>.into_vec` | `(self: Heap<T>) -> Vec<T>` | The elements as a Vec, in no particular order. |

## `import iter` (library/wasm-iter.wy)

| Function | Signature | What it does |
| --- | --- | --- |
| `map` | `<R: Any, I: Any + Iterator, F: Any + fn(I.Item) -> R nosuspend>(source: I, f: F) -> Iter<R>` | `f(item)` for each item. |
| `filter` | `<T, I: Any + Iterator<Item = T>, F: Any + fn(T) -> Bool nosuspend>(source: I, keep: F) -> Iter<T>` | The items `keep` says yes to. |
| `filter_owned` | `<T: Any + Discard, I: Any + Iterator<Item = T>, F: Any + fn(&T) -> Bool nosuspend>(source: I, keep: F) -> Iter<T>` | The owners `keep` says yes to. |
| `flatten` | `<'a, T: Any, C: Any + Walk<Item = T>, I: Any + Iterator<Item = &'a C>>(rows: I) -> Iter<&'a T>` | Each item of each container the source gives, in order (a `Vec`, a `Deque`, anything that implements `Walk`): a reference into the container, which the source lends for as long as the generator is in use. |
| `enumerate` | `<I: Any + Iterator>(source: I) -> (U64, I.Item) -> Iter<()>` | Each item with its position, counted from 0: `(index, item)`. |
| `take` | `<I: Any + Iterator>(source: I, count: U64) -> Iter<I.Item>` | The first `count` items. |
| `skip` | `<T, I: Any + Iterator<Item = T>>(source: I, count: U64) -> Iter<T>` | The items after the first `count`, which are copied values. |
| `chain` | `<T: Any, I: Any + Iterator<Item = T>, J: Any + Iterator<Item = T>>(first: I, second: J) -> Iter<T>` | The items of `first`, then those of `second`. |
| `step_by` | `<T, I: Any + Iterator<Item = T>>(source: I, step: U64) -> Iter<T>` | The first item and every `step`th after it. |
| `take_while` | `<T, I: Any + Iterator<Item = T>, F: Any + fn(T) -> Bool nosuspend>(source: I, keep: F) -> Iter<T>` | The items up to the first that `keep` says no to. |
| `skip_while` | `<T, I: Any + Iterator<Item = T>, F: Any + fn(T) -> Bool nosuspend>(source: I, drop: F) -> Iter<T>` | The items from the first that `drop` says no to. |
| `inspect` | `<T, I: Any + Iterator<Item = T>, F: Any + fn(T) -> () nosuspend>(source: I, look: F) -> Iter<T>` | Each item, after `look` has seen it. |
| `zip` | `<I: Any + Iterator, J: Any + Iterator>(first: I, second: J) -> Zip<I, J> where I.Item: Discard` |  |

