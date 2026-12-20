# Design: references to views

Status: decided 2026-11-16; steps 1-3 built; the two-level limit lifted 2026-12-11 (below,
"Any depth").

## Why

Before 2026-11-16 a `&` never pointed at a value that holds a reference (a *view*, such as `Span`,
`View<T>` or a record with a `&Point` field). That keeps every loan one level deep, and it is
why the checker is simple. It also blocks:

- closures that capture a shared reference: their `call` takes `&Self`;
- generators that walk a container, the natural iterator: `next` takes `&mut Self`;
- `Show`/`Format` and any trait method taking `&Self` on a view (they take `self` by value
  today as a workaround).

## The rule

A reference to a view is allowed, with these meanings:

1. **`&v` (shared).** Borrowing a view local lends the local, as for any value, *and* keeps
   every loan the view itself carries for as long as the reference is in use (the reference
   inherits the view's loans, as a copy of the view does today). Reading `(*r).point` through
   it gives a reference that depends on those same loans. Nothing can change through it.
2. **`&mut v` (unique), step 2.** Every field may be written through it, the whole view too
   (`*r = other`, `(*r).point = q`): what is written must be what the place may hold, so
   a callee can never store a reference that lives shorter than the caller's view (below,
   "Any depth"). `memory.exchange` takes a view only in a function whose signature ties what the
   two places hold (`exchange/holder*.wy`).
3. **Refused at first, since built.** An array of views and a reference to a reference
   ([wasm-references.md](wasm-references.md#arrays-of-references-and-the-slots-of-references)); a
   view in a `Vec`, `Box` or map; a contract over a view, for a proof over numbers
   ([views in proofs](wasm-views.md#proofs)). What is refused today, and why, is in
   [reference-restrictions.md](reference-restrictions.md).

## What changes where

- **Layout** (layout.rs): a view gets a stored form like any record; its reference fields are
  addresses. It is still never a Buffer element.
- **Types** (semantic_types.rs `Borrow`): `&V`/`&mut V` with `V` a view is a type, at any depth
  (`&'a W<'a>` with `W` holding `&'a V<'a>`), and so is a reference to a reference.
- **Checker** (check.rs `borrow`, `inherit`): borrowing a view local takes the local's loan
  and inherits its held loans; reading a reference field through a view reference inherits the
  same.

## Order

1. Shared references to views, with `Show`/`Format` taking `&Self` again as the first user.
2. Unique references with frozen reference fields; generators over containers. **Built**
   (the references; generators next): `&mut v` of a shared view takes a unique loan on it
   and keeps what it borrows; through such a reference any field is written, what is written
   held to what the place may hold (until 2026-12-11 only fields that held no reference
   were); generic code gets a
   view behind `&mut T` for any `T` not bounded `'static`, and the caller writes there only
   what the place already borrows ([wasm-views.md](wasm-views.md#a-view-as-a-type-argument);
   until 2026-12-09 this was refused where the code was made concrete, and until 2026-12-10
   it needed `T: Borrowed`, with the body never assigning a whole `T`). Fixtures: `references/view-cursor.wy`, `view-mut-*.refused.wy`.
3. Closures capturing shared references (`call(self: &Self)` then works as is). **Built**:
   a closure may capture a shared reference or slice; it is copied in,
   the closure is a view keeping the loan, and it cannot outlive what it borrows
   (`closures/capture-reference*.wy`).

## Step 1, as built

- `&v` of a whole view local (Copy, shared references only) is allowed; the reference
  inherits the view's loans (check.rs `borrow`, `whole_view`). A view's fields are lent one by
  one since 2026-12 (`view_part`).
- Reading through a reference whose pointee lends inherits the reference's loans.
- `can_hold` and `references` (semantic_types.rs) follow a reference into what it points at,
  so a call returning `&Point` from a `&Seen` argument keeps the loans `Seen` carries. Without
  this, a reference read out of a view through a call outlived the view's loan; the probe that
  found it is `references/view-reference-bad1.refused.wy`.
- A view addressed this way is laid out in the frame; reference fields are 4-byte cells
  (layout.rs `cells`, emit.rs `memory`).
- A record field that is a reference to a view came on 2026-12-11 (below), and a container
  of views with the element rules ([wasm-views.md](wasm-views.md)). (`&mut` to a view came with step 2.)

- A loan on a view itself (`&v`, kept apart as path `VIEW_ITSELF` from the references it
  carries) points into this frame, so a
  result may not keep it (check.rs `external_origin`). Round 15 found `return &s` of a view
  parameter accepted and reading a later call's frame; fixed,
  `references/view-reference-escape-*.refused.wy`. `let r = &s; return (*r).point` is
  accepted: the point is the caller's (2026-12-19, below).

Fixtures: `references/view-reference*.wy`, `view-borrowed-generic*.wy`.

## Any depth (2026-12-11)

A reference may point at a value that holds references, which may itself hold references to
values that hold references: `&'a W<'a>` where `W<'a>` holds `&'a V<'a>`, a record field
`Option<&'a Node<'a>>`, an `Arena<Node<'a>>`, `&'a GhostCell<G, Node<'a, G>>`. The checker
needs no new depth of loans for this: a holder's loans are a flat set, and each rule below
reads a value through any number of levels as carrying all of them.

- **Reading.** What is read through a shared reference carries what the place it points at
  holds, and not the loan on that place (`Held::through`, 2026-12-19): `let r = &all[0]; let q
  = *r` lends what `all[0]` borrows, and `all` may change while `q` is in use
  (`references/read-out.wy`). This is known of a reference made here, one made from a
  parameter (the caller's data), an element, part or walk of a slice, a `Result` or `Option`
  with a reference in a variant, and a reference assigned again. It is forgotten when a value
  is written into what the reference reaches, on any path (`read-out-ghost-*.refused.wy`), and
  then, or where it was never known (a `&mut`, a record that holds one, a record with a
  `'self` field, a reference held in a record's field), what is read carries every loan of the
  reference (`inherit_place`). Of a record with several lifetimes it is one set for all of
  them. Read through the result of a call `-> &'r T`, it carries only what the
  arguments lend at the lifetimes `T` names, so the `&mut GhostToken` that
  `borrow_mut` takes is not kept by a node read through it. The callee is held to that: a
  value returned there may borrow, from what a parameter holds, only at those lifetimes
  (`returned_referent`, `references/referent-widened.refused.wy`).
- **Writing.** A write through a reference whose referent holds references
  (`(*node).next = Some(to)`, `*seen = other`, a value given `&` to a `GhostCell` or an
  `Arena`, which change through `&`) is a write into every value the reference may reach:
  the roots of its loans, and the roots of theirs (`write_targets`). Each of them, and every
  local that holds a loan on one of them, takes on the written value's loans
  (`write_into`). Where a reached value is what a parameter points at, the written value must
  borrow only at lifetimes that place already holds (`places_all`: invariance), and never a
  local of the function. Which parameters are such places is read by variance, as Rust
  does: a parameter whose type names a lifetime or a type parameter at an invariant position
  (under `&mut`, in a type changed through `&`, at any depth, by the declared types'
  variance) is a place, and every parameter that names that lifetime is among its others
  (`Reading::invariant`); at the call, what they and the value itself carry joins every
  value it reaches.
- **Disposal.** A value that holds a loan on itself (an arena whose values point at each
  other) is disposed of only where its disposal cannot follow one of those references
  (`Types::disposal_follows`), [library-arena.md](library-arena.md#values-that-point-at-each-other).

Fixtures: `references/write-through*.wy`, `references/referent-*.wy`, `node-links/*.wy`,
`ghost/doubly-linked.wy`, `arena/derived-node.wy`, `arena/ghost-ring.wy`,
`arena/teardown-reverse.wy`, `arena/discard-reads-element*.refused.wy`.
