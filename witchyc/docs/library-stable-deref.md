# `StableDeref`: owners whose contents stay put

`StableDeref` marks an owner that keeps its contents in an allocation of its own, which stays
where it is when the owner moves. A record field may borrow such contents of a sibling field
(`'self.field`, [wasm-references.md](wasm-references.md#a-record-that-borrows-its-own-field)).
[Fixtures](../tests/fixtures/self-reference/)

```witchy
pub trait StableDeref
```

It has no methods. It is implemented only in the standard library: an `impl StableDeref` in a
program is refused, because the borrow of a record's own field rests on it and the proof model
has no addresses to check it against.

| Type | Contents | `deref` |
| --- | --- | --- |
| `String` | its bytes | `pub fn deref(text: &String) -> &str` ([library](../library/wasm-string.wy)) |
| `Vec<T>` | its elements | `pub fn deref(value: &Vec<T>) -> &[T]` ([library](../library/wasm-vec.wy)) |
| `Box<T>` | the boxed value | `boxed.deref()` gives `&T`, as `memory.box_ref(&boxed)` does; `Box` is `StableDeref` by the language |

`owner.deref()` on a local borrows the contents, not the local: the local may then move into a
record literal whose `'self` fields take the borrows. Anywhere else it is an ordinary shared
borrow of the owner.

```witchy
type Index:
    items: Vec<U64>
    view: &'self.items [U64]

let view = items.deref()
let index = Index(items, view)
```

`owner.deref_mut()` borrows the contents uniquely: the slice `for item in &mut items` walks for a
`Vec`, and `&mut T` for a `Box`. A `String` has none, as its text is written only through its own
methods. A field that takes it is written `&'self.items mut [T]`.

What it rests on: the contents of a `String` or `Vec` move only when it grows, shrinks or is
dropped, which needs `&mut` or ownership of the owner field, and a record with dependents
refuses both while it exists; a `Box`'s value never moves.
