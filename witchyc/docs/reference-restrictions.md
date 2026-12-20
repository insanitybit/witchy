# What references may not do, and why

Each row was tried against the compiler on 2026-12-19. A restriction is one of three kinds:

- **Soundness**: lifting it as it stands admits a program that reads freed or changed memory, or
  that uses authority no signature shows.
- **Limit**: a bound on work or size, kept so checking stays predictable.
- **Strict**: the program would be safe, and the rule that refuses it has no narrower form yet.

No row is left out by choice. In a few more programs a rule is applied more strictly than it need be;
those are in the allowlists named at the end, each with its reason.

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
| A capability, or a reference to one, in an array | Soundness | An array's methods are generic over the element, and a capability is never a type argument: that is what lets `wasm-caps` and `pure fn` say exactly who holds authority (`capabilities/array*.refused.wy`). Use a record with a field for each, or a `Group` of connections. |
| A record that holds a `&mut`, or a reference to what changes through `&`, in a function proved about an `Allocation` or a record's buffers | Soundness | Those proofs keep one value for each place, and a write through a second name for it would leave that value wrong. A record of `&` references is followed (`views/proof-buffer*.wy`), and a proof over numbers follows either. Pass the `&mut` as its own parameter. |
| In a proof, what a place holds once a `&mut` to it is chosen by a branch, reached by an index, reseated, or kept in a record or a sum | Soundness | The write may reach any of several places, at any later point, and a number kept for one of them would be wrong. The proof forgets it (`views/contract-named-*.refused.wy`, `views/contract-field-unique-{option,kept}.refused.wy`): read it into a local and test it. A name given one `&mut`, once, is followed as the place itself (`views/contract-named*.wy`), and so is a `&mut` in a record written in place or lent to a call (`views/contract-field-unique*.wy`). |
| `&mut` of a value with no name, kept past its statement by anything but the `let` that lends it | Soundness | The value is gone there, and so is what the reference points at (`borrowed/temporary-unique-kept.refused.wy`). `let r = &mut Point(1, 2)` keeps it as long as `r`'s scope (`borrowed/temporary-let.wy`). |
| `&mut` of a value with no name whose disposal reads what it borrows | Soundness | The call could give it something else to borrow, which the disposal would read after it is gone. Bind it with `let`. |
| More than 16 layers of reference in a written type | Limit | The bound on how deep any written type nests. |

Records that borrow their own fields, and values that never move
([wasm-references.md](wasm-references.md#values-that-never-move-move)):

| Refused | Kind | Why, and what to write |
|---|---|---|
| `'self.f` in a place that may be written through (behind `&mut`, in a `Cell`, `GhostCell`, `Arena`) | Soundness | What is written there could borrow anything, and the record would hold it as `f`'s (`self-reference/written-*.refused.wy`). |
| `'self.f` outside the record's own fields | Soundness | It is a loan the record holds on itself, so it means nothing without the record (`self-reference/outside-record.refused.wy`). |
| A `!Move` value in a sum, an array or a `Vec`, or kept by a generator past a `yield` | Soundness | Each is moved as a whole, or moves what it holds (`immovable/in-sum.refused.wy`, `array-*`, `generator-local.refused.wy`). Box it. |
| A `'self` field that holds references, assigned or lent `&mut` whole; the field a `&'self.f mut` borrows, reached beside it | Soundness | Something that borrows elsewhere could be put there, or the contents read while they are written. Write through the field (`b.rest[0] = 1`, `w.cursor.index += 1`), or take the record apart (`self-reference/unique-*.refused.wy`). |
| A `!Move` record's field that borrows its own inline field, given anything but a shared reference to that field of the same value | Soundness | The record holds the loan itself, so it must be on the record. The field is an `Option` that starts `None`, since the place is known only once the record is made: `c.at = Some(&c.value)` (`immovable/self-inline*.wy`). |
| A field that others in a `!Move` record may borrow, written or lent `&mut` before those fields are given `None` | Soundness | A reference would see its target change. Write `c.at = None` right before (`immovable/emptied.wy`, `emptied-*.refused.wy`). |
| A field that a `&mut` in the same `!Move` record may write, reached in any way before that `&mut` is taken out or given `None`; that `&mut`'s field lent `&mut` | Soundness | The `&mut` is the only way to reach what it borrows. Take it out with `memory.exchange` and put it back (`immovable/self-inline-mutable*.wy`). |
| A generator that keeps a reference into one of its own locals, moved | Soundness | The reference is an address in the generator. Step it where it is made (`generators/kept-inline-moved*.refused.wy`). |
| One part of a generator's local, changed while a kept reference borrows another part, where the local is also needed whole | Strict | A field's type names a local and not a part of it, so the parts are kept as locals of their own where nothing needs them together ([wasm-generators.md](wasm-generators.md#locals-kept-between-steps)). One lent whole, indexed by a variable, or with an invariant or a `discard` is not taken apart (`generators/kept-inline-part-*.refused.wy`). |
| A `&mut` into a generator's own local, kept beside a `&mut` made from it or into a local that borrows another | Strict | The first is in a field that borrows its own record. That field is not lent `&mut`, since whoever has it could put a reference to something else there, and there is no narrower way to write "what it points at". One into what a `&mut` parameter points at has no such field and may be (`generators/kept-mutable-remade.wy`). Make the second again after the `yield` (`kept-mutable-beside.refused.wy`, `kept-mutable-into-borrower.refused.wy`). |

Where the compiler and the Lean model disagree is listed, each with its reason, in
[`compare-allowlist.txt`](../borrowck/compare-allowlist.txt) and
[`compare-gen-allowlist.txt`](../borrowck/compare-gen-allowlist.txt).
