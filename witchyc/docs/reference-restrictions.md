# What references may not do, and why

Each row was tried against the compiler on 2026-12-19. A restriction is one of four kinds:

- **Soundness**: lifting it as it stands admits a program that reads freed or changed memory, or
  that uses authority no signature shows.
- **Limit**: a bound on work or size, kept so checking stays predictable.
- **Choice**: a sound rule could admit it. It is left out on purpose, and what to write instead does
  the same.
- **Not built**: a sound rule exists and the compiler does not have it yet.

| Refused | Kind | Why, and what to write |
|---|---|---|
| `&'a mut W<'a>`: a `&mut` that lends a value for as long as the value itself borrows | Soundness | A reference into the value could be kept in it, and every later use would read or write what is still lent. Rust keeps the value lent for good; here the type is refused where it is written. Give the `&mut` a lifetime of its own: `<'m, 'a>` and `&'m mut W<'a>`. |
| `&mut` through a `&` (`p: &&mut T`, a `&mut` field behind `&self`) | Soundness | Two holders of the `&` would each write. Take `&mut` of the outer value. |
| `*r` of a `&mut` behind a reference, as a value | Soundness | It would be held twice. Lend it on: `&mut **r`. |
| `&y.at` of a `&mut` field returned for the field's own lifetime | Soundness | It is reached through the outer loan, so it lasts no longer. |
| A plain `fn` closure that captures a `&mut` | Soundness | `call` takes `&self`. A `once fn` may take it over. |
| Two elements lent `&mut` by indexes not known apart (`&mut v[i], &mut v[j]`) | Soundness | `i` may be `j`. Split the slice. |
| References in work that starts a task or a thread | Soundness | The work may outlive the call: it is bounded `'static`. |
| A `&mut` given for a plain `T` (`v.get(i)`, `Vec.filled`, `close`) | Soundness | A plain `T` is copied, and a `&mut` is never copied. A `T: Any` takes one: `at`, `at_mut`, `take_last_mut`, `discard`. |
| A `&mut` (or an `&` into what it points at) used after it is written into what a parameter points at | Soundness | The caller reads it there once the function returns: `(*d).q = v`, then `*v = 3`. Use it first. |
| `impl Trait for &U64`, a trait for one reference type | Choice | An impl is for every instance of its type, and one is never chosen over another. `impl<T: Any + Trait> Trait for &T` is written. |
| A capability, or a reference to one, in an array | Soundness | An array's methods are generic over the element, and a capability is never a type argument: that is what lets `wasm-caps` and `pure fn` say exactly who holds authority (`capabilities/array*.refused.wy`). Use a record with a field for each, or a `Group` of connections. |
| A record that holds a `&mut`, or a reference to what changes through `&`, in a function proved about an `Allocation` or a record's buffers | Soundness | Those proofs keep one value for each place, and a write through a second name for it would leave that value wrong. A record of `&` references is followed (`views/proof-buffer*.wy`), and a proof over numbers follows either. Pass the `&mut` as its own parameter. |
| In a proof, what a place holds once a `&mut` to it once a `&mut` to it is kept in a name, a record or a sum | Choice | A write through the kept reference may come at any later point. A proof forgets the number there, for a plain local too, and does not track which name points where; read the number into a local and test it. Written in place (`*r.n = v`) or lent to a call, a `&mut` in a record is followed as a `&mut` parameter is (`views/contract-field-unique*.wy`). |
| `memory.exchange` of two values that hold references, written directly | Choice | It names two places and has no signature to tie what they hold. Call `replace.replace`, or a `swap<T: Any>` of your own (`exchange/holder*.wy`). |
| `&mut` of a value with no name (`f(&mut Point(1, 2))`) | Choice | What is written there would be lost with the value, which is more often a mistake. Bind it with `let mut`. |
| More than 16 layers of reference in a written type | Limit | The bound on how deep any written type nests. |

Records that borrow their own fields, and values that never move
([wasm-references.md](wasm-references.md#values-that-never-move-move)):

| Refused | Kind | Why, and what to write |
|---|---|---|
| `'self.f` in a place that may be written through (behind `&mut`, in a `Cell`, `GhostCell`, `Arena`) | Soundness | What is written there could borrow anything, and the record would hold it as `f`'s (`self-reference/written-*.refused.wy`). |
| `'self.f` outside the record's own fields | Soundness | It is a loan the record holds on itself, so it means nothing without the record (`self-reference/outside-record.refused.wy`). |
| A `!Move` value in a sum, an array or a `Vec`, or kept by a generator past a `yield` | Soundness | Each is moved as a whole, or moves what it holds (`immovable/in-sum.refused.wy`, `array-*`, `generator-local.refused.wy`). Box it. |
| A `'self` field that holds references, assigned or lent `&mut` whole; the field a `&'self.f mut` borrows, reached beside it | Soundness | Something that borrows elsewhere could be put there, or the contents read while they are written. Write through the field (`b.rest[0] = 1`, `w.cursor.index += 1`), or take the record apart (`self-reference/unique-*.refused.wy`). |
| A type parameter or a lifetime of the record named by a `'self` field, or by the field it borrows (`items: Vec<T>`, `first: &'self.items T`) | Soundness | The record holds these loans itself and a holder's loans pass them by, so what `T` borrows would be held by no one. Other fields may name them (`self-reference/parameters.wy`, `parameter-in-*.refused.wy`, `lifetime-in-*.refused.wy`). |
| A `!Move` record's field that borrows its own inline field, given anything but a shared reference to that field of the same value | Soundness | The record holds the loan itself, so it must be on the record. The field is an `Option` that starts `None`, since the place is known only once the record is made: `c.at = Some(&c.value)` (`immovable/self-inline*.wy`). |

Where the compiler and the Lean model disagree is listed, each with its reason, in
[`compare-allowlist.txt`](../borrowck/compare-allowlist.txt) and
[`compare-gen-allowlist.txt`](../borrowck/compare-gen-allowlist.txt).
