# What references may not do, and why

Each row was tried against the compiler on 2026-12-19. A restriction is one of three kinds:

- **Soundness**: lifting it as it stands admits a program that reads freed or changed memory.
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
| Assigning a `&mut` field (`m.at = &mut b`) | Not built | A reference field is bound once, so a record's loans are fixed where it is made. Build a new record. |
| `&mut view.item.n`, `*f(&mut a) = v` | Not built | A write needs its reference bound first, so the order of the call and the value shows. `&view.item.n` is lent, and `view.item.n` read, as written. |
| `view.cells[i]` of `cells: &[T; N]` | Not built | Bind it: `let cells = view.cells`. |
| A generator step that writes one parameter's reference through another (`*slot = x`) | Not built | The generator's record has one lifetime for both. |
| A closure that captures a local with no evident type | Not built | Closures are written out before types are known. Write the type. |
| `impl Trait for &U64`, a trait for one reference type | Limit | An impl is for every instance of its type, and one is never chosen over another. `impl<T: Any + Trait> Trait for &T` is written. |
| A contract that names a field behind a record's reference | Not built | No proof reads a view. Contracts over `&T` and `&mut T` parameters, with `old(*p)`, are proved. |
| A capability in an array | Not built | An array literal copies its elements. |
| More than 16 layers of reference in a written type | Limit | The bound on how deep any written type nests. |

Where the compiler and the Lean model disagree is listed, each with its reason, in
[`compare-allowlist.txt`](../borrowck/compare-allowlist.txt) and
[`compare-gen-allowlist.txt`](../borrowck/compare-gen-allowlist.txt).
