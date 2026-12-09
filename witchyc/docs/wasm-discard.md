# Discarding a value and what it owns

`Discard` is the language's trait: it is what the end of a scope calls
(docs/wasm-using.md), it is in every file's reach, and nothing imports it.

```
trait Discard:
    fn discard(self: Self)
```

`value.discard()` consumes the value and releases every allocation it owns.
It is implemented for `U64`, `Bool` and `()` (which own nothing), `String`,
`Vec<T>` and `HashMap<K, V>` whose parts are `Discard`, and for `Option<T>` and
`Result<T, E>` whose values are (so a `Vec<Option<String>>` is discarded in one call;
`tests/fixtures/discard/option.wy`), and for a tuple or any anonymous record whose fields
are (`(String, U64)`, `.{name: String, count: U64}`; `tests/fixtures/tuples/discard-bound.wy`).
So `Vec<String>`,
`Vec<Vec<String>>` and `HashMap<String, Vec<String>>` are each discarded in
one call. Each impl sits in the library of its own type; those for the
numbers, `()`, `Text` and `Result` come with the trait, so `()` and a
`Result<(), U64>` meet a `Discard` bound (`tests/fixtures/discard/unit.wy`).
A trait is implemented for the unit type as for any other, `impl Trait for ():`;
the receiver of its methods is the one unit parameter a function declares. A program that never names
`Discard` or `discard` carries none of it.
A type with owners of its own implements the trait by taking itself apart
and discarding each part; `Json` and `Member` in `library/wasm-json-tree.wy`
do, and each calls the other through `Vec<Json>` and `Vec<Member>`.

`Vec.close` is still the way to close a Vec of Copy values. It clears cells
without looking at them, which is only right when a cell owns nothing.

The method is `discard` and not `close` because a method name belongs to its
type: `String.close` exists and carries a proof, and a trait method cannot
carry a contract yet.

Fixture: `tests/fixtures/discard/words.wy`.

## Checked and trusted

Nothing new is proved. The ownership checker refuses a `discard` that leaves
an owner behind, since every path must consume what it holds; that checker is
trusted. That every allocation really goes back is tested (the fixture
allocates again afterwards), not proved.

## A `discard` that reads what the value borrows

A type that owns one thing and borrows another may read the borrowed part in its
`discard` (a count kept beside a container, a flush into a buffer it was lent).
The end of a scope calls it unasked ([wasm-using.md](wasm-using.md)), so what
such a value borrows stays lent until the value is disposed of, on every way out
of its scope, and is not closed, moved or changed before that
([wasm-views.md](wasm-views.md#a-view-that-owns-lent-until-it-is-disposed-of);
`tests/fixtures/borrowed/disposal-*.refused.wy`). `value.discard()` written out
ends the loans where it is written.
