# What references may not do, and why

Each row was tried against the compiler on 2026-12-19. A restriction is one of three kinds:

- **Soundness**: lifting it as it stands admits a program that reads freed or changed memory, or
  that uses authority no signature shows.
- **Limit**: a bound on work or size, kept so checking stays predictable.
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
| `impl Trait for &U64`, a trait for one reference type | Limit | An impl is for every instance of its type, and one is never chosen over another. `impl<T: Any + Trait> Trait for &T` is written. |
| A capability, or a reference to one, in an array | Soundness | An array's methods are generic over the element, and a capability is never a type argument: that is what lets `wasm-caps` and `pure fn` say exactly who holds authority (`capabilities/array*.refused.wy`). Use a record with a field for each, or a `Group` of connections. |
| A record that holds a reference, in a function proved about an `Allocation` or about a record's fields | Limit | Those proofs model every value the function holds, and have no model of two names for one place. Pass the reference as its own parameter. A proof over numbers follows such records (`views/contract-field*.wy`). |
| In a proof, what a `&mut` in a record points at once it is written or lent | Limit | Such a write goes through a reference the proof does not follow, so the number is not known after it (`views/contract-field-unique-*.refused.wy`). Pass the `&mut` as its own parameter, or test the number again. |
| `memory.exchange` of two values that hold references, written directly | Limit | It names two places and has no signature to tie what they hold. Call `replace.replace`, or a `swap<T: Any>` of your own (`exchange/holder*.wy`). |
| More than 16 layers of reference in a written type | Limit | The bound on how deep any written type nests. |

Where the compiler and the Lean model disagree is listed, each with its reason, in
[`compare-allowlist.txt`](../borrowck/compare-allowlist.txt) and
[`compare-gen-allowlist.txt`](../borrowck/compare-gen-allowlist.txt).
