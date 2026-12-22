# Shared references

What is refused, and whether for soundness, as a limit or as not built yet, is listed in
[reference-restrictions.md](reference-restrictions.md).

`&T` is a value: it can be returned, bound with `let`, held in a variant
(`Result<&T, U64>`, `Option<&T>`) and passed on. It points at a value that stays
where it is.

```
impl<T: Any> Vec<T>:
    fn at(value: &Vec<T>, index: U64) -> Result<&T, U64>

match names.at(index):
    Ok(name):
        console.print_int(name.byte_len())
    Err(code):
        console.print_int(code)
```

`tests/fixtures/references/elements.wy` reads a `Vec<String>` in place, hands a
reference back through a second function, and grows the vector again once the
reference is no longer used.

## The rule

A call whose result holds a reference keeps what its arguments borrowed lent.
Containment is recursive: `Result<Option<&U64>, U64>` and deeper declared sums
keep the same loans through constructors, copies, calls and matches.
The loan passes to whatever holds the result:

- a `let` keeps it until the last statement of its block that names it;
- a `match` binder keeps it until the last statement of its arm that names it;
- a copy of a reference, or a reference returned by a call that was given one,
  keeps the same loan;
- anything else ends it with the statement.

While a value is lent it can be read and lent again with `&`. It cannot be
written, moved, closed or lent with `&mut`: "this value is lent: a reference
into it is still in use".

A record may hold `&` references (it is then a view, and keeps their loans while it is
used). A `Vec`, a box and [an array](#arrays-of-references-and-the-slots-of-references)
hold them too; a `Buffer` does not. The checker tracks
loans on bindings and match payloads; a record that holds references declares their
lifetimes ([Lifetimes](#lifetimes)), and a value of it keeps what they name lent.

A function may return a reference only if every loan it depends on is on one of
its own `&` parameters or references carried in its by-value sum parameters.
Borrowing the address of the parameter itself still cannot escape the function.
The signature's lifetimes say which parameters the result may borrow from, and the caller
keeps those arguments lent while the result is in use ([Lifetimes](#lifetimes)). A function
that returns a reference may also take a `&mut` parameter whose lifetime the result does not
name (below).

Mutable borrows delegate write permission. Borrowing a field or an indexed
element with `&mut` requires permission from every sealed record along the
projection, just like assignment. This also applies to automatic method receiver
borrows and memory primitive arguments. Borrowing a whole sealed value for its
public API remains allowed; changing an invariant-bearing field in its defining
file still requires a supported proof that covers the mutation.

## Where references come from

`memory.ref_unchecked(&buffer, index)` gives the address of a cell. Like
`memory.get_unchecked` it is allowed only in a function with a contract and a
proof, and the proof must show the index is in bounds and the cell holds a
value. In a proof a shared reference stands for the value it points at: the
buffer cannot change while the reference is in use, so `memory.cell(buffer,
index, result)` says the same thing for a reference as for a copy.

`Vec.at` checks the index at run time and calls it; the type invariant of
`Vec` says the cells below the length hold values.

`&v[i]` and `&mut v[i]` lend one element of a container that is no array or slice:
they are the container's `cell(i)` and `cell_mut(i)`, a reference to the element or, past
the end, a trap, as `v[i]` reads one. `Vec` has both. A program's own container may
define them; they must take the receiver by `&` (`&mut`) and an index, and return a reference
of the same kind, so the element is borrowed from the container, which stays lent while the
reference is used. `v.at(i)` is the form that gives `Err` instead of trapping.
(`tests/fixtures/vec-access/lend-element*`, `element-borrow-*`.)

An element that is itself a `&mut` (`Vec<&mut T>`) is not copied out. What it points at is
reached through the same two methods: `*v[i]` and `v[i].x` are read and written, `&*v[i]` and
`&mut *v[i]` lend it on, and `see(v[i])` does where a reference is asked for. In a write the
position runs first and then the value. (`references/element-mut-*`.)

## Borrowing a value that has no name

`double(&21)`, `area(&Square(5))` and `Point(3, 4).sum()` are accepted. The
value is written to a frame cell of its own, made for that one expression,
and the reference points at the cell. Two temporaries in one call have a cell
each; one inside a loop is written again each time round. The value is gone where
its statement ends, as Rust's temporary is: a reference the call hands back is good until
then (`double(pick(&77))`), and one kept past it, by a `let`, an assignment or a value
written into a container, is refused ("a value with no name is still borrowed where its
statement ends", `references/temporary-kept-*.refused.wy`). Bind the value with `let` first.
A refutable `let` (`let Some(r) = optref(&Point(n, 3)) else ...`) and `?` (`let r =
resref(&Point(n, 3))?`, or `f(resref(&Point(n, 3))?)`) end theirs where the `let` or the
statement ends too, so a name they bind may not keep a reference to one
(`flow/let-else-keeps-unnamed*.refused.wy`, `flow/try-keeps-unnamed*.refused.wy`).

`&mut` lends one too (`bump(&mut Point(1, 2))`, `Point(4, 5).bump()`): the call writes it, and
what it gives back may be used until the statement ends (`borrowed/temporary-unique*.wy`). One
that holds references holds what the call writes into it as well. One whose disposal reads what it
borrows is not lent `&mut`, since the call could give it something else to borrow.

`let r = &Point(1, 2)` and `let r = &mut Point(1, 2)` keep the value as long as the scope of the
`let`, which disposes of it if it owns something. The parser gives the value a name of its own
(`Parser::outlives`), so every later rule is the one for names (`borrowed/temporary-let*.wy`).
`r = &mut Point(1, 2)`, an assignment, is refused: no name ends the value.

A function proved about an `Allocation` or a record's buffers borrows named values only.
Fixture: `tests/fixtures/references/temporary.wy`.

An owner with no name (`fill(&allocator, 10).len()`, `&make_string()`) is disposed of where
the statement that made it ends, as a scope's end disposes of a name. Three rules follow:

- What the statement binds keeps every loan on named values, as if the owner were not
  there: after `let s = pick(&numbers, fill(&allocator, 10).len())`, `numbers` is lent
  while `s` is in use (`references/temporary-beside-*.refused.wy`, one for each statement
  form, and `temporary-beside-let.wy`).
- A value that borrows from the owner itself does not outlive the statement: `let s =
  same(&fill(&allocator, 10))` is refused ("a value with no name is still borrowed where
  its statement ends: bind it with `let` first"). An `if let` or a `match` over such a
  value holds the owner until its block ends (`temporary-through-if-let.wy`); a `for` does
  not, since the loop runs after the statement that made its sequence
  (`temporary-borrowed-*.refused.wy`).
- The owner is made on every path of its statement and disposed of once. So it is refused
  in the right side of `&&` and `||`, which runs on one path
  (`temporary-right-of-and.refused.wy`), in the condition of a `while`, which runs each
  time round (`temporary-in-while.refused.wy`), and where a `?`, or a `return`, `break` or
  `continue` in a block the statement holds, leaves before the statement ends
  (`temporary-left-by-*.refused.wy`). The refusal is at the exit: the `return` (at the
  value it gives, where it gives one), the `break` or the `continue`. In a loop body it is
  disposed of each time round (`temporary-in-loop.wy`).

Two forms are worked out first, so that control leaves after the owner is disposed of:

- `return make().len()`: the value a `return` gives, when the function's result holds no
  reference. It is a statement of its own, whose end disposes of the owner; then the
  function returns. A closure's body is such a `return`.
- `if make().len() > n: break`: the condition of an `if` whose blocks hold a `return`, a
  `break` or a `continue`, an arm of a `let x = match` in them too
  (`borrowed/temporary-leaves-choose.wy`). The owner is disposed of before the blocks run.

Both only where the words themselves lend a value with no name (`&make()`, a method called
on what a call gave); any other statement is as written (`borrowed/temporary-leaves.wy`,
`references/temporary-left-by-break.wy`; a result that borrows stays refused,
`borrowed/temporary-leaves-borrowed.refused.wy`).

One owner with no name may borrow another (`both(&fill(&allocator, 10)).len()`): the
statement's end disposes of them last made first, so the borrower's `discard` reads what it
borrows while that is still held. A name that would keep either is refused as above
(`borrowed/temporary-borrows-temporary*.wy`). A method whose result names the lifetime of
what its receiver borrows, not the receiver's own (`fn head<'a>(self: &Both<'a>) -> &'a
U64`), gives, on a receiver with no name, a result that keeps only what the receiver
borrowed from named values: `let h = both(&numbers).head()`
(`borrowed/temporary-past-*.refused.wy` for the edges). A reference a call gave is kept
whole: `pass(&both(&numbers)).head()` keeps the owner with no name lent too, and is refused
at the end of its statement ("a value with no name is still borrowed where its statement
ends"), since a reference a call gave may point into that owner whatever the method's
lifetimes say (`borrowed/past-through-call-*.refused.wy`, `temporary-chain-*.refused.wy`).

## Checked and trusted

Proved: `Vec.at` against its contract; three refusal controls (off-by-one
bound, wrong cell, no bound check).

Tested, not proved: the lending rule itself (`src/compiler/references_tests.rs`).
The rule is part of the checker, which is trusted, as is the emitted address
arithmetic.

## Unique references

`&mut T` is a value too: it can be returned, bound with `let`, held in a
variant and passed on.

```
impl<K: Any + Hash + Eq, V: Any> HashMap<K, V>:
    fn get_mut(map: &mut HashMap<K, V>, key: &K) -> Result<&mut V, U64>

match counts.get_mut(&word):
    Ok(seen):
        *seen += 1
    Err(code):
        ...
```

The rules, beyond those for `&T`:

- While a `&mut` reference is in use, what it borrows is not read, written,
  moved or lent at all. The loan ends at the last use, as for `&T`.
- It is never copied. `let s = r` and `f(r)` lend `r` on: `r` cannot be used
  until the last use of `s`, or until the call returns, and then it can again.
  A variant that holds one is moved, once.
- One reference is not given to a call twice (`two(r, r)`).
- A function returns a `&mut` reference only if it borrows from one of its own
  `&mut` parameters (or a reference carried in a by-value parameter). The
  caller keeps the arguments the result's lifetimes name lent while the result is used.
- A function that returns `&` references may take a `&mut` parameter; where the result names
  its lifetime, the caller keeps it lent uniquely while the result is used.
- A kept `&mut` reference does not reach a field that an invariant of its type
  reads, in the defining file either: the writes made through it later would
  not be seen by the proof that keeps the invariant. A field no invariant reads
  is lent, in the type's own file and in a function proved over numbers
  (`(*ring).slots.at_mut(i)` beside `invariant count <= capacity`): the proof
  forgets that field from the lend on and keeps what it knows of the others
  (`tests/fixtures/sealed-storage/`; decisions.md, 2026-11-22). The other way
  in is a proved `memory.mut_unchecked`, below. Nor does it reach inside a sealed type from
  outside its file. In a sealed type's own file, with no invariant, the fields
  are the file's to write and so to lend
  (`tests/fixtures/references/unique-own-sealed.wy`; the refusals are
  `unique-sealed-outside.refused.wy` and `unique-sealed-invariant.refused.wy`).
  A reference to the whole value is fine anywhere, since only the type's own
  functions can use it.
- A function with a contract holds no `&mut` reference as a value, except in
  what a function proved about a Buffer returns. Its proof reads the body in
  order and would not know which value a later write changes.
- A type parameter takes a `&` reference unless it is bounded `'static`
  ([wasm-views.md](wasm-views.md#a-view-as-a-type-argument)), and a `&mut`
  reference never, so generic code that copies a `T` cannot copy one.

`memory.mut(&mut buffer, index)` is the checked source: `Result<&mut T, U64>`,
`Err` when the index is out of range or the cell is empty. It is the same
allocator operation as `memory.ref`.

How it is checked (`src/compiler/check/loans.rs`): each lent root has a count of shared
loans and a count of unique ones. A new unique loan needs both to be zero. A
value derived from a `&mut` local takes a unique loan on that local and repeats
the loans the local holds, so the source stays lent for as long as either is
used. `tests/fixtures/references/unique.wy` runs in Wasmtime; seven refusal
fixtures sit beside it and `src/compiler/unique_reference_tests.rs` checks 30
programs, 21 of them refusals.

Trusted: this rule, like the shared one, is part of the checker and is tested,
not proved. Nothing changed in the emitted code's shape: a `&mut` value is an
address, as a `&mut` parameter already was.

## A `&mut` reference to an element of a sealed container

```
impl<T: Any> Vec<T>:
    fn at_mut(value: &mut Vec<T>, index: U64) -> Result<&mut T, U64>

match names.at_mut(1):
    Ok(name):
        name.push_text(allocator, " changed")?    // a String inside a Vec<String>
    Err(code):
        ...
```

`memory.mut_unchecked(&mut buffer, index)` gives the address of a cell for
writing. It is allowed only in a function with a contract and a proof about a
Buffer, and only in the value the function returns. The proof must show the
index in bounds and the cell occupied, as for `memory.ref_unchecked`.

The holder of the reference may store any value of the element type in the
cell after the function has returned. So from the point where the reference is
made the proof treats the cell as holding an arbitrary value: one unknown,
quantified over all values. Everything proved afterwards, the type's invariant
included, therefore holds whatever is stored later. The cell stays occupied: a
value cannot be moved out through a reference.

Consequences, each with a control:

- `Vec.at_mut` proves: `Vec`'s invariant speaks of which cells are occupied,
  not of what they hold.
- It cannot claim the buffer is unchanged, or that the old value is the one
  referred to (`scripts/check-vec-refusals.py`, six `Vec.at_mut` cases).
- A type whose invariant names a cell's value can hand out `&` to that cell and
  not `&mut`: `tests/fixtures/references/invariant-value.wy` proves and
  `invariant-value-mut.refused.wy`, the same function with `&mut`, is refused.

While the reference is in use the vector is lent uniquely, so it cannot grow
and move its cells under the reference. `tests/fixtures/references/elements-mut.wy`
changes numbers, appends to a String inside a `Vec<String>`, and runs in Wasmtime.

Trusted here: the model rule itself (`src/compiler/memory_model.rs`, the
`MutUnchecked` arm), that a write through `&mut T` stores a whole `T` and
cannot empty the cell, and the borrow rule that keeps the vector lent.

## Fields and elements through a reference

```
fn larger(pair: &Pair) -> U64:
    if pair.left > pair.right:
        return pair.left
    return pair.right

fn clear(heap: &mut Heap):
    heap.count = 0
    heap.items.truncate_mut(0)
```

`r.field` and `r[i]`, where `r` is a reference, mean `(*r).field` and
`(*r)[i]`. The checker writes the long form out before it does anything else
with the expression (`src/compiler/check/places.rs`, `through`), so every rule is the one
for the long form: a field of `&T` cannot be assigned, a value cannot be moved
out, loans are counted as before.

`src/compiler/through_reference_tests.rs` compiles fourteen programs both ways.
Accepted, the two modules are the same bytes; refused, the same refusal.
`tests/fixtures/programs/paths.wy` (shortest paths with a binary heap over
`Vec<Vec<Edge>>`) is written this way and runs in Wasmtime.

A reference used whole still needs its `*`: `*r = value`, `*r + 1`. The proof
models read the checked form of a body, so a proved function may use the short
form too: `Vec.push_spare_mut` rewritten with `vector.length` was checked by
Lean afresh and ran. Contract clauses already named fields this way.

### Through a reference no name holds

A reference held in a record, or given by a call, is read where the read is written, inside
any expression: `*view.item`, `view.item.size`, `*v.cell(0) + 1`, `while *cursor.left > 0:`
(`references/held-read*.wy`, `references/deref-call.wy`). What ran before it in the statement
is seen. Only what is read is copied, so `view.owner.count` is a read of one number though the
owner is not Copy. The loans end with the read, unless the copy holds a reference itself
(`held-read-outlived.refused.wy`, `held-read-argument.refused.wy`).

`*cursor.count = v`, `+=` and `cursor.at.x = v` write through a `&mut` held in a record: the
value runs first, then the field is reborrowed and the value stored
(`references/held-write*.wy`). The record must be one that may be written.

A part of what it points at is lent as it is read, `&view.item.size` or `&mut view.item.size`,
and so is an element of an array or a slice it points at: `view.cells[i]`, `view.cells[i].n = 3`,
`&mut view.cells[i]` (`references/held-array-*.wy`, `held-part*.wy`). Two fields lent this way
are two places, and two elements by indexes not known apart are one. It lasts no longer than the
references it goes through: `&mut d.view.item.n` of `d: &'s mut Deep<'m, 'a>` is an `&'s mut`
(`lent-out-two-deep.refused.wy`), while an `&'a` copied out from there is still an `&'a`
(`copied-out-two-deep.wy`), from behind `&`s as from behind `&mut`s
(`copied-out-two-shared*.wy`, `copied-out-three-shared.wy`).

`*f(...) = v` runs `v` first, then the call, then the write, as every assignment through a
reference with no name does (`references/write-through-call.wy`).

A read of a type that is not Copy takes a `let`. Soundness: it would leave two owners.

In a function with a proof the value read is an unknown number, and no clause may name it.

## Arrays of references, and the slots of references

```
let mut best = [&a, &b]
best[0] = &c
for r in &best:
    total += **r
```

An array holds references and records that hold them. A `Vec` holds
`&` references only. An index can be computed at run time, so an array
keeps all the elements' loans together until their last use. If the
elements are shared references, `read(rs[i])` copies the reference
directly into the argument. The index is evaluated once. A
[reference returned by the call](../tests/fixtures/references/array-pass-bound.wy)
keeps its source lent. Writing to the source
[too early](../tests/fixtures/references/array-pass-return.refused.wy) fails.

These restrictions remain in force.

- Two elements through variable indexes at once. A soundness rule: `a[i]` may be any element, so
  a loan through it is a loan of the whole array. `a[0]` beside `a[1]` is allowed.
- A `&mut` repeated (`[&mut x; 2]`) or moved out (`let r = a[0]`): it would have two holders.
  Assigned in place (`a[0] = &mut z`) it has one, and the old one ends.
  `replace.replace(&mut a[0], &mut z)` gives the old one back.
- A reference to a capability, at any depth. A choice, shared with `Vec`: containers store data,
  so authority stays visible in the types of records and parameters.
- `for r in [&a, &b]`, an array written in the loop's header: give it a name first. An
  implementation limit.

A `Vec`, a `Box`, a map, a deque, a heap, a list, an arena, a pool or a cell holds `&mut` the
same way (`references/container-*.wy`): nothing in the checker names them. A `&mut` is moved
into a `T: Any`, and the container holds its loan from then on, as a record holds its field's.
`v.at_mut(i)` gives `&mut &mut T`, written as `**r`, and `for r in &mut v` gives each in turn.
A method over a plain `T` copies, so it refuses one (`get`, `filled`, `close`); `discard` ends
the container, since a reference's own `Discard` does nothing.

An array of `&mut` is moved, not copied, and is written through where the array itself may be
written: `*a[i] = v`, `*a[i].at += 1` of a record that holds one, and `for r in &mut a`
(`references/array-mut*.wy`).

A record's field may be a sum that holds a `&mut`, or a record that holds one
(`item: Option<&'a mut T>`, `references/sum-mut*.wy`). `match &mut h.item` names a `&mut &'a mut T`
in its arm and `match &h.item` a `&`; the sum is matched by value once, or taken out with
`replace.replace(&mut h.item, None)`.

The slot of a reference, a field or an element, is lent like any place: `&rec.r` is a
`&&'a T` and `&mut rec.r` a `&mut &'a T`, which a callee may retarget
(`references/reference-slot*.wy`). The slot is storage of the frame that holds the record, so
`return &rec.r` is refused even where the reference in it may be returned. A function with a
contract lends one too, unless its proof is about an `Allocation` or a record's fields.

`f(...).size` reads a field through the reference a call gives.

## `match` through `&mut`

```
fn add(doc: &mut Doc, allocator: &Allocator, more: Text) -> Result<(), U64>:
    match doc:
        Words(words):
            return words.push_text(allocator, more)
        Many(items):
            ...items.push_mut(allocator, made)...
        Nothing:
            return false
```

Matching a `&mut` reference to a sum leaves the sum where it is and makes each
arm's name a `&mut` reference to the value its variant holds, as `&` already
made it a shared one. A sum that owns a String or a Vec is changed in place;
before, it had to be taken apart and rebuilt.

The danger is the name outliving its variant: replace the sum and the name
would refer to another variant's value. The name takes over the matched
reference's unique loan, by the same code that gives a shared name its loan,
and holds it until its last use in the arm. Until then the sum cannot be read,
written, replaced, moved or lent; a use inside a loop counts as a use after
everything in the loop. After the last use the arm may replace the sum
(`*light = Red`).

Limits. An arm names one of the values of a variant that holds several and
writes `_` for the others, because loans are counted by the value borrowed and
not by field; hold the values in a record (`Sized(Size)`) to change several.
A function with a contract cannot match this way. The scalar proof walk treats
whatever the matched reference borrows as unknown from the match on.

`src/compiler/match_unique_tests.rs`: eight programs accepted, eleven refused.
`tests/fixtures/match/through-mut.wy` runs in Wasmtime, with two refusals
beside it. Trusted: this rule in the checker; it is tested, not proved.

## References held in records and containers

A record or sum may hold a `&'a mut T` field, and a `Vec`, `Box`, `HashMap` or allocation may
hold `&T` references and records that hold them (`Vec<&'a U64>`, `Vec<Span>`). A value put
in a container carries its loans into the container's (above), and the container keeps them
until its last use:

```
type Cursor<'a>:
    buffer: &'a mut Vec<U8>
    at: U64

let mut cursor = Cursor(&mut bytes, 0)
while cursor.upcase_next():
    ...
bytes.close()                       // after the cursor's last use
```

- A record that holds a `&mut` is the loan's one holder: what it borrows is not used while
  the record is in use, moving the record moves the loan, and taking it apart hands the loan
  to the binding (`references/field-mut-*.wy`).
- `&mut *c.buffer`, and a method call through the field, reborrow through the record: a child
  loan, after whose last use the record is used again. A field reached through `&` of the
  record is not borrowed mutably. A record bound without `mut` lends what its `&mut` points at,
  as a name that is a `&mut` does; its own fields are not assigned (`references/holder-let*.wy`).
- A reference to a local never leaves the function in a record or container, and a record
  that would hold an owner and a reference into the owner itself is refused where the owner
  moves in: the record's own locals are lent while it moves
  (`self-referential-returned.refused.wy`). A field may borrow what a sibling keeps on the
  heap, written `'self.field` ([below](#a-record-that-borrows-its-own-field)).

References to values that hold references (2026-12-11). A reference may point at a value that
holds references, at any depth: `&'a Seen<'a>`, `&'a mut Vec<&'b T>`, `Option<&'a Node<'a>>` are
types, record and sum fields, `Vec` and box elements and type arguments. Reading through two
levels keeps both lent: what is read carries the loans of everything it was read through. A
write through a reference of a value that holds references is a write into every value the
reference may reach (what its loans point at, and what theirs do): each of them, and every
holder that reads one, takes on what is written (`seen.point = &b` keeps `b` lent while `seen`
is in use, `references/write-through*.wy`). Where what is reached is what a parameter points
at, its caller holds it by the signature: what is written must be what that place may hold
(`*seen = other` of `seen: &mut Seen<'a>` and `other: Seen<'b>` is refused, "an invariant
position"), and never a reference to the function's own locals. Behind `&`, a value changed
through `&` is such a place too: its lifetimes are invariant, as Rust's `UnsafeCell<T>` is in
`T`. Which types those are is read from the library, not from a list of names: a sealed type
whose own file changes it through `&self` with a memory primitive (`cell_set`, `ghost_mut`,
`claim`, `pool_add`, `chunk_push`, `chunk_claim`, `box_from_word`) is one (`Cell`,
`GhostCell`, `Arena`, `Shared`), and so is a type that holds one.

[Nested references](reference-dispatch.md) distinguish a slot loan from the
reference stored in it. A move-only function parameter (`T: Any`) can take a unique
loan, and so can a record, a tuple (which is how `split_at_mut` gives two unique slices), a sum,
an array, and a `Vec`, `Box` or map. Two such values are
exchanged by `memory.exchange`, `replace.replace` or any `swap<T: Any>(a: &mut T, b: &mut T)`
(`exchange/direct*.wy`, `exchange/holder*.wy`). A walk over a `Vec<&T>` lends each slot as `&&T`
(`reference-slots/vector.wy`). Reassigning a `&mut` cursor in a loop (`cur = memory.box_mut(next)`) is a
strong update ([below](#flow-sensitive-loans), `tests/fixtures/flow/cursor-last.wy`).

## A record that borrows its own field

A record field may borrow the heap contents of a sibling field. Its type names the sibling as
`'self.field`:

```witchy
type Parsed:
    text: String
    words: Vec<&'self.text str>

fn parse(allocator: &Allocator, text: String) -> Result<Parsed, U64>:
    let words = split(allocator, text.deref())?
    return Ok(Parsed(text, words))
```

The owner field (`text`) must be `StableDeref`: a `String`, a `Vec` or a `Box`, whose contents
live in an allocation of their own that stays where it is when the owner moves
([library-stable-deref.md](library-stable-deref.md)). `x.deref()` borrows those contents, not
`x` itself.

**Building.** A record literal may move a local that is borrowed when:

- every borrow of it reaches only its heap contents, through `deref` (a borrow of the local
  itself, `&text`, is refused: `borrows-itself.refused.wy`);
- every value holding such a borrow is moved into the same literal (`borrower-left-out.refused.wy`);
- each goes into a field whose type names `'self.F`, where `F` is the field that receives the
  local; a value that borrows anything else is refused there (`other-owner.refused.wy`).

A plain reference given to such a field is copied, so it is not used after the literal: the
record holds that loan now (`copy-used-after.refused.wy`). Nor is it named anywhere else in
the statement that builds the record, before the literal or after it, in another field, in a
call beside it or in a record around it: it is given to that one field and nowhere else
(`given-twice-*.refused.wy`). When the borrows are taken and
something fails before the literal (a `?`), the owner is disposed of as any owner is
(`error-path.wy`).

**Using.** A value read through a `'self` field borrows the record: through `&Parsed` it lives
as long as that borrow, and in a local it keeps the record lent until its last use
(`outlives-record.refused.wy`, `outlives-through-mut.refused.wy`). Read through a local
`&mut`, it keeps that name lent too (`read-through-local*.wy`). Moving the whole record, or
exchanging it whole through `&mut`, is allowed (`exchange-whole.wy`). The owner field is not
written, moved out or lent `&mut` while the record exists (`mutate-owner.refused.wy`,
`move-owner-out.refused.wy`), and neither is the dependent field. To change them, take the
record apart: the dependent binding then borrows the owner binding, as any borrow does
(`take-apart.wy`).

**Disposal.** Dependents are disposed of before the field they borrow, whatever order the
fields are declared in: in the field-by-field disposal at the end of a scope, and in
`derive(Discard)` (`disposal-order.wy`, `derived-order.wy`). A hand-written `Discard` that
disposes of the owner first is refused, as any use of a borrowed owner is (`wrong-order.refused.wy`).

A dependent field names `'self.F` only where it is read: not where a value may be written
through it, at an invariant position (inside a `Shared`, `GhostCell`, `Arena` or `Cell`, a
record holding one, or behind `&mut`). A value written there could borrow anything, and the
record would hold it as `F`'s (`written-*.refused.wy`).

**Parameters, and several owners.** Such a record may have type and lifetime parameters, and a
`'self` field and the field it borrows may name them (`First<T>` of `items: Vec<T>` and
`first: &'self.items T`; `two: Two<'self.text, 'b>`). The record holds the loan on the sibling
itself, and whoever holds the record carries what `T` and `'b` borrow, as of any record
(`outer-loans.wy`, `outer-*.refused.wy`). A sibling may borrow another (`chain-*.refused.wy`). A field may
borrow two siblings (`both: Both<'self.first, 'self.second>`, `two-siblings.wy`); taken apart, it
keeps both lent (`two-siblings-*.refused.wy`). One lifetime cannot name two siblings.

**Writing the sibling's contents.** `rest: &'self.items mut [U64]` borrows them uniquely, from
`items.deref_mut()` of a `Vec` or a `Box` (a `String` lends its text for reading only):

```witchy
type Writer:
    items: Vec<U64>
    cursor: Cursor<'self.items>          // at: &'a mut [U64], index: U64

self.cursor.at[self.cursor.index] = value
self.cursor.index += 1
```

While the record exists its contents are reached through that field alone: `items` is not even
read, and no other field borrows it. What the field points at is written, and so is a part of the
field that holds no reference (`index`). The field itself is not assigned or lent `&mut`, since
something that borrows elsewhere could be put there. Taken apart, the owner stays lent while the
`&mut` is in use (`unique-*.wy`).

Not accepted ([restrictions](reference-restrictions.md)): `'self` in a sum or a signature
(`outside-record.refused.wy`). Fixtures: `tests/fixtures/self-reference/`.

## Values that never move: `!Move`

A record that says `impl !Move for Name` is made in its final place and never moved, so its
address holds for as long as it lives, and something may point at it: a waiter in the
scheduler's list, linked by address ([wait queue](wasm-scheduler-waiters.md)).

```witchy
type Node:
    links: Links<Node>
    mark: U64
impl !Move for Node

fn node(mark: U64) -> Node:
    return Node(Links(0, 0), mark)
```

**Where one is made.** In a `let` (`let a = Node(...)`, or `let a = node(1)`), as a field of
another `!Move` record, or in a box: `memory.try_box_with(&allocator, fn() -> Node: Node(...))`
allocates first and makes the value only then, in the box (`Result<Box<Node>, ()>`); the work
may be a closure kept in a local (`let make = fn() -> Node: ...`), called through a loan
(`box-with-local.wy`). A
function that returns one makes it in its caller's place, and so has two forms of `return`:
`return Node(...)`, and `return node(1)`, a call that gives one (`return-call.wy`). Returning a
local would move it (`return-local.refused.wy`). Nothing can learn a value's
address before it is in its place, so the record literal is built as any is and lands there.

**Never moved.** A `!Move` value is lent (`&`, `&mut`), never passed by value: a parameter of
its type is refused, a method takes `self: &Node`. It is not moved into another local, a
tuple, an array, a closure, a sum (`Option<Node>`, or a sum the program declares: `type S:
A(Node)` is refused, `in-sum.refused.wy`) or a `Vec`; there is no array of them
(`array-*.refused.wy`); it is not taken apart (`let
Node(a, b) = n`); not assigned over, through `&mut` either (`*r = Node(...)`,
`memory.exchange`); a boxed one is not unboxed; it is not the base of `Node(..base)`, which
would read its fields into a second one (`spread.refused.wy`); and it is not bound by `using`,
which hands its value to `discard` (`using.refused.wy`; `tests/fixtures/immovable/*.refused.wy`).
Its fields are read and written as any record's.

**Disposed of in place.** Where its scope ends, on every path out of it (`return`, `?`,
`break`), its `discard` runs where it is, taking it `&mut` (`fn discard(self: &mut Node)`;
by value is refused), with every field still there; then each field is disposed of, the last
first, a `!Move` field in place in turn. A boxed one is disposed of in its box, then the box
is freed. The language calls `discard`; calling it by name is refused (`in-place.wy`).

**A record holding one** inline is `!Move` too and says so (`holder-moves.refused.wy`).
A generic record says it of every instance: `impl<T: Any> !Move for Cell<T>` (`generic.wy`,
`generic-returned.refused.wy`).

**Generics.** A type parameter is a type whose values move. A record's parameter, or a
function's, that says `T: ?Move` may be given a `!Move` type: such generic code holds a `T`
only behind a reference or a box (a `?Move` parameter is never taken by value, copied out of
a reference, returned or assigned over), so it cannot move one (`Links<T: ?Move>`,
`fn look<T: ?Move>(value: &T)`). Any other parameter, `Vec`'s and `Option`'s included, is
not given one (`move-generic*.refused.wy`).

**Its address.** `memory.address(&value)` gives where a value is, as a word: unchecked, as
`memory.box_into_word` is. The scheduler's list uses it and the trusted library reads the
word back as a box. Two values' addresses tell them apart; the word is nothing more.

**Pointing at its own field.** `at: Option<&'self.value U64>` may borrow a sibling kept in the record
itself, which stays where the record does. The place is known only once the record is made, so the
field starts `None` and is assigned after: `c.at = Some(&c.value)`, or in a method `self.at =
Some(&self.value)`. What is assigned borrows that field of the same value and nothing else. What is
read out of `at` borrows the record (`self-inline*.wy`).

The field it points at is written, lent `&mut` or exchanged only when nothing in the record can
borrow it: each field whose type names it was given `None` in the statements right before
(`emptied.wy`).

```witchy
c.at = None
c.value = 5
c.at = Some(&c.value)
```

Nothing may come between that could fill the field again or keep what it held
(`emptied-*.refused.wy`).

`at: Option<&'self.value mut U64>` may write the sibling, so it is the only way to reach it while it is
there: the sibling is not read, written or lent until each field that may write it was given `None`
right before, and no other field or value borrows it beside this one. A `&mut` is not copied, so it
is used by taking it out and putting it back (`self-inline-mutable*.wy`):

```witchy
let mut held: Option<&mut U64> = None
memory.exchange(&mut c.at, &mut held)   // what comes out borrows `c`
let Some(at) = held else None:
    return
*at += 1
c.at = Some(at)
```

What goes in, by assignment or exchange, is held to the same rule. The field itself is not lent
`&mut`, which could put a reference to something else in it.

A generator that keeps a reference into one of its own locals past a `yield` is such a value
([wasm-generators.md](wasm-generators.md#locals-kept-between-steps)).

Not accepted ([restrictions](reference-restrictions.md)): a `!Move` local in a `gen fn` kept past
a `yield`, refused where the generator is declared (`generator-local.refused.wy`); a `!Move` sum; a
`&mut` into a sibling kept in the record itself.

## Flow-sensitive loans

A local that holds loans keeps them until its last live use. `x = value` with a value that
does not read `x` ends the old value's life: a use after it is of the new value.

The last use is found inside the statement that makes it (`flow/last-use*.wy`):

- In a branch. Where the last statement to name `r` is an `if`, a `match` or a block, `r` lends
  in each branch to its last use there, and not at all in one that never names it.
- Among operands. `n = *r + n` writes `n` once the value is worked out, so this may be the last
  use of an `r` that borrows `n`. `v.push_mut(allocator, *r)` reads `*r` before it lends `v`:
  arguments are worked out in the order written, and one that only takes an address runs
  nothing.

- Among the operands of arithmetic and of a value built here. `Pair(*m, x)` and `*m * 10 + x` of
  `m = &mut x` read `*m` first, so `x` is free where it is read, and `Pair(x, *m)` is refused. An
  operand read before the rest is a copied value that borrows nothing
  (`flow/last-use-operand-order*.wy`).

A loop's body runs again, so a use in it is a use after everything that can come round to it. A value
whose scope's end disposes of it, reading what it borrows, lends to that disposal. A call's
early operands must be copied values that borrow nothing.

Assigned in the block that declares it, a `let mut` local that holds references is given the
value's loans in place of its old ones (a strong update): after `r = &b`, `a` is free to change.
A reference local reassigned ends every reborrow made through it, so a cursor walks a list:

```witchy
fn last(list: &mut List) -> &mut List:
    let mut cur = list
    while let Cons(_, next) = cur:
        cur = memory.box_mut(next)
    return cur
```

Assigned in a block inside the one that declares it (a branch, a loop body), the local is in use
there only while the value it has may still be read: later in the block, after it, or where a
`break` or a `continue` goes (`flow/reassigned-inside.wy`). So `change(&mut a)` may stand between the
last read of `r` and `r = &a`, in each round of a loop, and not where some path reads the old value
(`flow/reassigned-inside-*.refused.wy`). Past the block the local holds what it held before it as well
as what it was given: another path may not assign it. Where the branches meet,
a local that holds its loans at several positions (`Pair<'a, 'b>`) and was given them at other
positions on some path holds them at every position. Nothing after a branch that leaves the
function runs on its path, so a local read in neither is free there
(`flow/reassigned-in-leaving-branch.wy`).

A loop is checked again, with each holder from outside it also holding what the previous pass
gave it, until no holder gains a loan, at most 8 passes ("this loop's loans are not stable
after 8 passes", naming the holder). The head is reached again from the end of the body and
from every `continue`, so a body that ends in `continue`, or whose every branch ends in
`continue` or `break`, is checked again too; after the loop, a holder holds what it held at
the head and what it held at any `break`. A reference pushed into a `Vec` on one pass is then
still held when a later pass closes, grows or changes what it points into
(`tests/fixtures/flow/loop-*.refused.wy`).

A field or an element that is a `&mut` is assigned as one that is an `&`: `c.at = &mut b`,
`a[i] = &mut b`, `(*c).at = r` (`references/mut-field-assigned*.wy`). The holder borrows the new
place too, and goes on borrowing the old one, since an assignment to a part is a weak update.
So is a part that is an `Option<&mut T>`, or any other value that holds a `&mut` and no owner
(`references/option-mut-assign-*.wy`).

What is written into what a parameter points at is read by the caller after the function returns.
So it stays lent until then, on every path from the write: `(*d).q = v` and then `*v = 3`, or
`(*d).s = v`, is refused, and so is the same by a call, through a name for `v`, or the next time
round a loop (`references/kept-by-caller-*.refused.wy`). Two fields of `*v` are two places.

A name a pattern binds (`Ok(n):`, `if let`, `while let`) lives in its arm's block: a value
outside it may not keep a reference to it past that block.

Calling a function value through a function type that takes `&mut` (`F: fn(&mut T) -> R`,
`Shared.update`) may write what the value holds into what the argument points at, so what it
borrows stays lent while that place is in use. A function value whose `call` ties two of its
arguments' lifetimes is not given for a function type that leaves them apart ("implementation
is not general enough"); name one lifetime in both places of the bound.

A value of a type with several lifetimes holds, at each, what its parts of that lifetime borrow. Opened
(`let Two(x, y) = k`, or `Both(x, y):` in a `match`), each name borrows what a read of its own field does:
`x` at `'a` and `y` at `'b`, so `a` may change once `x` is read no more while `y` is still in use. Where two
parts name one lifetime, both names borrow what either holds (`flow/opened-apart*.wy`). A number given
for a part carries nothing of what it was read from: `Peek(s.n, &b)` borrows `b` and not `s`.

A reference in a field of a local may be given another while one made through the old is in use:
after `let r = &mut c.item.n` and `c.item = &mut o`, `r` still points into what `c.item` was, which stays
lent for `r`, and not into `o`. A reference to the field itself (`&c.item`) does conflict.

## Passing on what a call returns

A reference that a call returns may be
passed straight on: `f(names.at(0))`. Functions with
a contract can call `Vec.at` and `Vec.at_mut` and hold what they return; what a container's
element holds is an unknown value to a proof over numbers. A proof about an `Allocation`
holds no `&mut` reference as a value.

## What a `&mut` result keeps lent

```
match groups.get_mut(&name):
    Ok(group):
        name.close()                    // the key is free
        group.push_mut(allocator, word)
```

`fn get_mut<'m>(map: &'m mut HashMap<K, V>, key: &K) -> Result<&'m mut V, U64>` names the
map's lifetime in its result and not the key's, so the key is free as soon as the call
returns ([Lifetimes](#lifetimes)).

The signature could say no other thing: a `&mut` in the result has to come from
somewhere the function could write. It cannot come from a `&` parameter,
because no `&mut` is made from a `&`
(`tests/fixtures/references/unique-key-sneak.refused.wy`), and a `&` points at
no value that itself holds a reference, so nothing unique is reachable through
one. It cannot come from the function's own locals, which a returned reference
may not point into. That leaves the `&mut` arguments, which stay lent
(`unique-key-map.refused.wy`). A result that can also hold a `&`, such as
`Result<&'a mut U64, &'a U64>`, keeps what `'a` names lent
(`unique-key-mixed.refused.wy`).

`unique-key-free.wy`, `unique-key-wrapped.wy` and `programs/anagrams.wy` run in
Wasmtime. Like the rest of the borrow checker this rule is tested, not proved,
and it leans on the two refusals named above staying in place.

## A reference last used in an `if` condition

```
for letter in &letters:
    if let Err(_) = made.push(allocator, *letter):
        letters.close()                 // `letter` is not used from here on
        return Err(1)
```

A name that holds a reference keeps its value lent until its last use in its block
([above](#flow-sensitive-loans)). When the statement that makes it is an `if` and the name appears in
the condition only, in neither branch, the loan ends once the condition has
been evaluated, so a branch may change or consume what was borrowed.

Why that is the same program: the name is bound in this block, so nothing
reads it after this statement, in this pass of a loop or a later one; the
branches do not name it; and a copy of the reference under another name holds
the loan separately. A `while` condition is read again after the body and is
not treated this way (`tests/fixtures/references/last-use-while.refused.wy`).
A reference used in one branch keeps the loan in that branch, to its last use there, and not
in the other (`last-use-else.wy`); one used after the `if` keeps it in both
(`last-use-later.refused.wy`, `last-use-for-branch.refused.wy`). `last-use-if.wy`, `last-use-nested.wy` and
`last-use-for.wy` run in Wasmtime. Tested, not proved.

A `match` is treated the same way: a name used in the matched value and in no
arm is free in the arms (`last-use-match.wy`, `last-use-match-value.wy`). When
the match is through a reference, each binder is a reference into the matched
value and lends again for itself until its own last use
(`last-use-match-binder.refused.wy`); a name an arm reads keeps its loan in
that arm alone (`last-use-match-arm.wy`).

## A value that owns and borrows: lent to its disposal

The last-use rule is for values that are copied or ended by doing nothing: a
reference, a copied view. A value that is moved and holds a reference (a record
with a `&` field and a `Vec`, an `Option` or tuple of one, a value of a type
parameter declared `Any`) is ended by a disposal that may read what it borrows,
so its loans last to that disposal on every path that makes it: the end of its
scope, a `return`, a `?`, a `break` or `continue` that leaves the scope, and for
a value with no name the end of its statement. A disposal the end of a scope
asks for counts as a use of such a name, in the two rules above too: a branch
or arm that leaves disposes of it, so it is in use there. Where the value is
gone on every path (handed on, discarded) and is not assigned again, its loans
end as before. [wasm-views.md](wasm-views.md#a-view-that-owns-lent-until-it-is-disposed-of);
`borrowed/disposal-*.refused.wy`, `disposal-scope-ended.wy`.

In a branch that leaves the function on every path (an `if` or `match` arm ending in
`return`), nothing after the branch runs, so such a name from outside it is ended in the
branch as a name of the branch's own is: its loans end at its last use there, the disposal
the `return` asks for or a `discard()` written before. What it borrowed may then be handed
on, inside a loop too: `return shut(b)` after `c`, which borrows `b`, is disposed of
(`borrowed/leave-after-disposal.wy`). Still refused where `c`, or a name that took it
over, is used after `b` is handed on, and at a `?`, whose success path goes on with `c`
(`leave-after-disposal-*.refused.wy`). The refusal names the holder: "`c` holds a
reference into it, and its scope's end discards it, which reads what it borrows; end `c`
before this (`c.discard()`), or hand it on".

## Lifetimes

```
fn longest<'a>(x: &'a U64, y: &'a U64) -> &'a U64:
    ...

fn first<'a, 'b>(x: &'a U64, y: &'b U64) -> &'a U64:
    return x

let kept = first(&config.port, &b)
b += 1                                  // `b` is free: the result names only `'a`
```

Lifetimes are written as Rust writes them, and mean what Rust's mean: a lifetime parameter on a
function, a type, an `impl` or a trait's method (`<'a, T>`), `&'a T` and `&'a mut T` (so
`&'a [T]` and `&'a str` too), lifetime arguments to a type (`Span<'a>`, `Words<'t>`), `'_`
for an elided one written out, `'static`, the bounds `'a: 'b`, `T: 'a` and `T: 'static`, and
`for<'a>` before a function type. A text literal is a `&'static str`.

A lifetime is a set of loans (`src/compiler/check/lifetimes.rs`; LIFETIMES-DESIGN.md §4). Each
parameter has at most two:

- `Own(p)`, the reference itself: the loan a caller's `&place` or `&mut place` takes on the
  place it points at (a reference parameter only);
- `Inner(p)`, what the value given already borrows: the references the referent holds, for a
  reference to a view, and every loan of a value given whole (a view, a closure, a value of a
  type parameter).

`'a` is every lifetime of the parameters where it is written: `x: &'a T` gives it `Own(x)`,
and `Inner(x)` too, since what `*x` borrows outlives `*x`; `s: Span<'a>` and `w: &Words<'a>`
give it `Inner`. `'b: 'a` adds `'b`'s set to `'a`'s, and so does `&'a T` for every lifetime
inside `T` and `T: 'a` for what a `T` carries. A type parameter is a lifetime of its own: a
result that names `T` (or `T.Item`) carries `Inner` of every parameter whose type names `T`,
and nothing of the others.

The result has one *position* per variant when it is a sum whose variants name different
lifetimes (the next section), and otherwise one. At a call, each position carries the loans
the arguments took at the lifetimes named there, and an argument's loans that no position
names are free when the call returns. A `return` in the body is held to the same list
(`returned_sources` in `check/loan_flow.rs`), so nothing here rests on an argument about what
a body can do; each body is checked against its signature
(`borrowed/release-body-held.refused.wy`, `lifetimes/may-not-live.refused.wy`). That
refusal opens with rustc's words and then says what to write:

```
lifetime may not live long enough: this returns a value borrowed from `y` (`'b`), where the
signature promises `'a`: write `'b: 'a`, or give `y` the lifetime `'a`, ...
```

`'b: 'a` lets the body return a `'b` value where `'a` is promised, and a caller keeps both
lent (`lifetimes/outlives.wy`, `outlives-kept.refused.wy`).

### Elision

A lifetime left out of a signature is elided, by Rust's rules:

1. each elided lifetime among the parameters is one of its own;
2. if there is exactly one lifetime among the parameters, an elided lifetime of the result is
   that one (`lifetimes/elision-one.wy`; a number or a `Bool` parameter has none);
3. in a method whose receiver is `self: &...` or `self: &mut ...`, an elided lifetime of the
   result is the receiver's (`lifetimes/elision-receiver.wy`: `HashMap.get`'s key is free
   when the call returns; `elision-receiver-other.refused.wy`);
4. otherwise an elided lifetime in the result is refused, as rustc refuses it, with the
   signature to write:

```
missing lifetime specifier: this function's result holds a reference, but the signature does
not say whether it is borrowed from `x` or `y`. Write `fn longest<'a>(x: &'a U64, y: &'a U64)
-> &'a U64` if it may be any of them, or give the result the lifetime of the one it is
borrowed from
```

With no lifetime among the parameters the refusal suggests `'static` instead
(`lifetimes/missing-specifier.refused.wy`, `missing-specifier-static.refused.wy`,
`missing-lifetime.refused.wy`).

Before 2026-12-10 a result with no annotation borrowed from every parameter the types did
not rule out, compared by shape (`can_hold`), and `borrows` clauses narrowed that. Both are
gone; the library, fixtures and programs were annotated with what the old reading meant where
elision gives less, so every verdict but those listed in decisions.md stayed.

### Types

A type that holds a reference, or a type with lifetimes, declares its lifetimes, as Rust's
does: `type Span<'a>`, `type Words<'a>: text: Span<'a> ...`, `type Pair<'a, 'b>`. Refused, in
rustc's words: a reference in a type with no lifetime ("missing lifetime specifier",
`lifetimes/type-missing.refused.wy`), a lifetime declared and not used
(`type-unused.refused.wy`), a lifetime not declared ("use of undeclared lifetime name",
`messages/lifetime-syntax.refused.wy`), and
lifetime arguments that are not all the type has (`type-arity.refused.wy`). In a signature a
type's lifetime arguments may be elided as a reference's may (`Span` is `Span<'_>`). A
type's `impl` names them (`impl<'a> Iterator for Words<'a>`, `lifetimes/types.wy`). A type
the compiler writes (a closure's, a generator's) declares none: its references have one
lifetime of their own, and a result of such a type carries every parameter's lifetimes, as an
`impl Trait` result captures every lifetime in scope.

A value holds its loans by lifetime as well as by variant: of a `Pair<'a, 'b>`, read `p.a` out
and only what `'a` names stays lent, for a local and for a call's result.

A value built at a `return` is held to the result part by part where the result's parts name
different lifetimes: a record inside a variant, an `Option` or an alias of an anonymous
record (`return Both(Pair(y, x))` for `Either<'a, 'b>` is refused, "in a part of the result
where the signature promises `'a`", `lifetimes/pair-swap-variant.refused.wy` and the
refusals beside it). A record read whole through a reference to it (`sw(*pair)` of `pair:
&Pair<'l, 'r>`) keeps each field at its own lifetime (`lifetimes/pair-read-whole.wy`), and
given as `&pair`, the call keeps lent only what the result's lifetimes name
(`lifetimes/pair-reference-part.wy`). A value that holds two lifetimes as one set (a binder of
a sum's variant, an alias) may borrow for any of them, and returning it where one is promised
says so ("which holds `'a` and `'b` as one set of loans here").

A bound names its lifetimes, as Rust's do: `I: Iterator<Item = Span<'x>>` with `'x` declared
on the function, which the result may name too (`lifetimes/bound-own-lifetime.wy`). Elided
there, it is refused ("missing lifetime specifier: `Span` in the bound `Iterator<Item = Span>`
names no lifetime", `lifetimes/bound-elided-*.refused.wy`).

### `'static`, bounds and `&mut`

A parameter of lifetime `'static`, or of a type parameter bound `T: 'static`, keeps what it is
given for as long as the program runs, so it takes only a value that borrows nothing: a
number, a text literal (`lifetimes/static-literal.wy`, `static-bound.wy`). Given a reference
into a local, the call is refused: "`held` does not live long enough: argument requires that
`held` is borrowed for `'static`" (`static-required.refused.wy`, `static-bound.refused.wy`).
A function with no reference parameter may return a `&'static str`.

`&'a mut T` is invariant in `T`, as in Rust: when a `&mut` parameter's referent names a
lifetime another parameter has too (`slot: &mut Span<'a>, part: Span<'a>`), the body may write
the second into the first. Where the place is a local of the caller that holds its references
itself, not behind one (`&mut all` of a `Vec<&U64>`, `&mut held` of a `Span`), what is written
joins the local's loans: the local then borrows it too, on every path that reaches the call,
and what it borrows is not changed or closed, nor its block ended, while the local is in use
(`lifetimes/vec-of-references*.wy`, `invariant-widening.refused.wy`, "borrowed value does not
live long enough: ... still holds a reference into it (a value put into it through `&mut`)").
Two arguments at one invariant position each join what the other borrows, so both carry one
set, as Rust's one `'a` for both (`invariant-arguments-joined.wy`). Any other place (one
reached through a reference, a `&mut` chosen from two places, a parameter's) takes only what
it already borrows or what the signature lets it hold: a holder chosen from two places would
carry both sets, and a write through it reach only one ("lifetime may not live long enough (an
invariant position)", `invariant-holder-*.refused.wy`).

What a place may hold is read from its declared type, position by position
(`check/declared.rs`). A slot of `&'a T` takes a `&'a T`, written out or with `T` given a
reference, and a value whose lifetimes the signature says outlive the slot's
(`declared-places/replace.wy`, `fields.wy`). Fitting one position is not fitting another: a
value that borrows at `'a` is not written where the place holds `'b`
(`other-position.refused.wy`), and a reference that lives long enough is refused where what it
points at does not (`inner-*.refused.wy`). A call matches the callee's type for the place with
the caller's, then holds every other argument to what that makes of its type. A callee that
names one lifetime at two positions (`p: &mut Pair<'a, 'a>`), or says that one outlives the
other, may move a value between them. A parameter whose signature keeps the two apart is not
given there, and a local given there is no longer read position by position after the call
(`other-position-*.refused.wy`). The fields of a type say what its parameters outlive, as in
Rust: in `map: &'a Map<K>`, `K` outlives `'a` (`implied-position.refused.wy`).

Which parameters are places is read by variance, as in Rust. Every declared type has a
variance in each of its lifetime and type parameters (covariant, contravariant, invariant or
unused), read from its fields and variants to a fixed point: `&'a T` is covariant in `'a` and
`T`, `&'a mut T` covariant in `'a` and invariant in `T`, a function type contravariant in its
arguments, `*mut T` and a type changed through `&` invariant in everything. A lifetime at an
invariant position of any parameter's type, at any depth (behind `&`, in an `Option`, a
`Result`, a tuple, a record's field, a `Vec`'s or a slice's elements, by-value `self`), makes
that parameter a place, and every parameter that names the lifetime one of its others, itself
included (it may carry the value written into what it reaches: a record holding both the
`&GhostCell` and the value). A type parameter the function can act on (one with a bound, or
named by a bound's arguments: `c: R` of `R: Poke<X, G>`, `f: &F` of a callable `F`) is read as
invariant wherever it is named, with its bound's family. At the call, a place given a type that
reaches no invariant position (`set(None, ..)` of a `U64`, a `&R` given a `&U64`) costs
nothing; otherwise what the others carry, and what the place carries itself, joins every value
its `&mut`s and its `&`s to what changes through `&` reach, and every holder of one:
`set(Some(&mut w), &u)` keeps what `u` borrows lent while `w` is in use
(`references/by-value-*.refused.wy`, `variance-*.refused.wy`, `by-value-written.wy`,
`variance-*-written.wy`). A function that hands such a parameter on is held as one given the
place: what it writes there must be what the signature lets the place hold
(`by-value-forwarded.refused.wy`, `variance-record-forwarded.refused.wy`), at the lifetimes at
the place's invariant positions only. A covariant type holding references (`Rec<'a>` with `next: Option<&'a Rec<'a>>`) is no
place (`variance-recursive-read.wy`). A function type's own `call` is not read so: its
arguments' lifetimes are each call's, and an implementation that would write one into another
is refused where it is chosen.

A `&'a mut W<'a>`, where the value borrows for the same `'a` it is lent for, is refused where it
is written: in a parameter, a result, a declared type's field, or a generic type's argument, and
where the two are one by a bound (`'a: 'b` with `&'a mut W<'b>`). Whoever holds one may keep in
`w` a reference into `w`, so `w` would stay lent for as long as it is used at all. Give the
`&mut` a lifetime of its own, `&'m mut W<'a>` (`references/self-loan*.refused.wy`,
`self-loan-two-lifetimes.wy`).

Building a record or a variant is held to the same rule as a call, with its fields as the
parameters: `H(&mut w, &y)` of `type H<'m, 'a>` with `m: &'m mut W<'a>` and `u: &'a U64` says
that `u` may be written through `m`, so `w` borrows `y` from there on, whether or not anything is
written (`references/tie-*.wy`). A tuple's type says no such thing. Opened, matched or read field
by field, each part keeps the lifetime the type declares for it, so what `H` ties may be stored
and what it keeps apart may not (`references/holder-*.wy`).

A `&mut` the function returns is invariant in what it points at too. Returned into what a
parameter points at (`return x`, `&mut (*x).field`, a call given `x`), the lifetimes in the
type there must be the result's, not ones that outlive them: `x: &'r mut Slot<&'c U64>` is
returned as `&'r mut Slot<&'c U64>`, or as `&'r mut Slot<&'b U64>` only where `'b: 'c` and
`'c: 'b`; with `'c: 'b` alone a caller could write a `&'b` value where `x`'s place holds
`&'c` ones ("lifetime may not live long enough (an invariant position): this returns a `&mut`
that points into what `x` points at", `lifetimes/invariant-result-*.refused.wy`,
`invariant-result-equal.wy`). From a place the body's loans do not name (a call's result), every
lifetime inside the parameter's type must be the one under the result's `&mut`. A `&mut`
inside a returned sum, record or tuple, at any depth, is held so too (`-> R<'r, 'b>` with a
variant `Has(&'r mut Slot<&'b U64>)`, `references/by-value-returned-sum.refused.wy`).

A function that returns a `&` may take a `&mut` parameter. Where the result names its
lifetime, the caller keeps that argument lent, uniquely, while the result is in use
(`points-cursor-same.refused.wy`, `borrowed/mut-beside-result.wy`); a cursor whose lifetime
the result does not name is free when the call returns (`points-cursor.wy`). The body may
return a `&` into what a `&mut` parameter points at only where the result names that
parameter's lifetime (`borrowed/mut-reborrowed-shared.refused.wy`). A trait's `fn next<'s>(self:
&'s mut Self) -> Option<Self.Item<'s>>` with `type Item<'s> where Self: 's` follows from
this (`borrowed/next-item.wy`, `next-item-held.refused.wy`, `next-item-two.refused.wy`,
`next-item-source.refused.wy`).

`for<'a>` before a function type (`F: for<'a> fn(&'a U64) -> &'a U64`) is read, and a
function type keeps its lifetimes: its elided result is the call's argument's, or with no
reference argument the function value's own, and generic code holds a call's result to
that (`lifetimes/bounds.wy`, [closures](wasm-closures.md#references-a-closure-gives-back)).

A value given for a part of the result with lifetimes of its own that is not built at the
`return` (a local, a call's result) is held to that part: a local of a record with several
lifetimes field by field, any other value at every one of its leaves
(`lifetimes/nested-part-value-*.refused.wy`, `nested-part-value.wy`; bind a call's result
with `let` to have it held part by part). The parts are read eight types deep; below that a
part may carry only what every lifetime it names allows (`nested-part-deep-*.refused.wy`).

### Trait methods

A trait method's lifetimes are every implementation's: an implementation's result may carry,
at each position, only what the trait's carries there, so generic code that calls the method
through the trait is right about every implementation (`traits/borrows-clause.wy`,
`borrows-past.wy` and the refusals beside them). A required method that writes no lifetime
and gives `Self` or an associated type (`Iterator.next`) gives what every argument lends: an
iterator that owns what it gives out (`Vec`'s `IntoIter`, a generator that holds an owner)
could not keep less, so an item of a generic iterator keeps the iterator lent. An
implementation names its own type's lifetimes, as `Words` does:

```
impl<'t> Iterator for Words<'t>:
    type Item = Span<'t>
    fn next(self: &mut Words<'t>) -> Option<Span<'t>>:
```

so a word borrows the text, not the `Words` (`iterators/item-returned.wy`).

An implementation also asks no more of its arguments than the trait does, and ties no two
arguments the trait keeps apart: a `'static` the trait's signature does not ask ("impl has
stricter requirements than trait", `call-impl-static-argument*.refused.wy`), and a lifetime
that lets one argument be written into what a `&mut` argument points at where the trait's
lifetimes do not ("lifetime parameters or bounds on method ... do not match the trait
declaration", `impl-ties-arguments*.refused.wy`), are refused at the implementation. A
written `impl fn(A) -> R for T` is held to its function type the same way, each elided
lifetime in the header the call's own (`call-impl-ties-*.refused.wy`). A function-type bound
written on an impl (`impl<F: fn(&Vec<U64>) -> R, R> Runs<R> for Runner<F, R>`) is checked
where the impl is chosen, as a function's own bound is (`impl-bound-function-type*.refused.wy`).

What all this rests on, checked elsewhere and listed so that a change to any of them is seen
to matter:

- a function body is checked with its type parameters opaque, so `return b` where a `&A` is
  wanted is a type error (`points-params-sneak.refused.wy`);
- there is no way to ask what a type parameter is, and no specialisation that generic code
  can reach: `impl Name<U64>` makes ordinary functions on that one type;
- a reference points at no sum that holds a reference (a view record is allowed), a record
  field holds no reference to a value that holds one, and a returned reference never points
  into the function's own locals.

Fixtures: `tests/fixtures/lifetimes/`, `references/points-*.wy`, `hashmap/walk*.wy`. Tested,
not proved.

## Where a variant borrows from

```
pub fn choose<'left, 'right>(left: &'left U64, right: &'right U64, flag: Bool) -> Result<&'left U64, &'right U64>:
    ...

match choose(&a, &b, flag):
    Ok(item):
        b = 3                           // `item` borrows only from `a`
    Err(item):
        a = 3
```

A sum result whose variants name different lifetimes has a position per variant. The body is
held to each: every `return Variant(...)` may carry only that variant's lifetimes, and a value
returned that is not built at the `return` (a local, a call) could be any variant, so it may
carry only what every variant names (`borrows-swapped.refused.wy`,
`borrows-unbuilt.refused.wy`).

A caller that matches the call directly gives each arm only its variant's loans: the other
inputs are free in that arm (`borrows-other.wy`, across files; the arm's own source stays
lent, `borrows-own-ok.refused.wy`, and two arguments that are one place stay lent in both,
`borrows-alias.refused.wy`). A parameter whose lifetime no variant names is free as soon as
the call returns, matched or not (`borrows-scratch.wy`: a parser takes `&mut` scratch and
returns text from its input).

A variant may name a `&mut` parameter's lifetime: `Decoded(&'s String)` beside
`scratch: &'s mut String` lets that variant hand out a `&` into what the parameter points at
(`return Decoded(&*scratch)`), and a caller's arm for it keeps the scratch lent, uniquely,
while the reference is in use; the other arm's input is free (`borrows-mut-source.wy`,
`borrows-mut-source-held.refused.wy`). This is what lets a parser return text from its input
or decoded into its scratch (`packages/config-app.wy`, with the package in
`packages/config/`).

A result bound with `let` and matched later is split the same way, when the match is the
name's last use (`borrows-let.wy`); a name used again after the match keeps every loan until
then (`borrows-let-later.refused.wy`, `borrows-mut-source-let.refused.wy`). A function may
forward another's result, `return choose(left, right, flag)`: each variant's loans are judged
against its own lifetimes (`borrows-forward.wy`, `borrows-forward-swapped.refused.wy`).

A variant, or a whole result, may hold a value of a type parameter: it
carries what the arguments whose types name the parameter carry, and nothing of the others,
so a parameter the result does not name is free when the call returns, a view given by value
too (`borrowed/borrows-whole-generic.wy`, `borrows-variant-generic.wy`, the `-lie` and
`-held` fixtures beside them, `parametric-*.wy`, `mut-beside-result-generic.wy`). This is
sound because a body cannot make a `T` from anything but a `T` it was given.

### What was read out of a view

A function that steps a view it is lent returns a part of what the view borrows, not a part
of the view, and says so by naming the view's lifetime rather than the reference's:

```
fn step<'s>(self: &mut Cells<'s>) -> Option<&'s U64>:
```

The result then carries `Inner(self)` alone. The body is held to it: a returned value that
depends on `self` must have been read out of `*self` (a field that is a reference, or holds
one), never be a reference to `*self` or a part of it (`borrowed/past-own-field.refused.wy`,
`past-owned-items.refused.wy`, `past-handed-on.refused.wy`,
`past-view-forwarded-inside.refused.wy`). At a call, the loan the argument took on the view
itself ends with the call, and what the view borrows stays lent with the result: the view
may be stepped again or dropped, and its source stays lent while an item is in use
(`past-items.wy`, `past-forwarded.wy`, `past-view-forwarded.wy`,
`past-source-closed.refused.wy`, `past-view-forwarded-closed.refused.wy`). A result that
holds a `&mut` keeps everything, since no `&mut` is read out of a value.

It is sound because a view never points into its own storage, a reference field is never
assigned through a reference, and what the view borrows is lent by whoever holds the view
for as long as the result is in use.

## Loans on alternative paths

The branches of an `if` and the arms of a `match` are alternatives, so each is
checked from the loans in force before it: a loan one arm keeps (a reference it
gives to `let name = match ...`) is not in force in another arm, and a loan one
arm releases is not released for another. After all of them, the changes are
combined. So the arm that leaves may close a container that the arm giving a
reference keeps lent (`tests/fixtures/borrow-paths/`). Before this, arms were
checked one after another with the loans of the arms before them in force,
which refused the first and could have let a release in one arm count in the next.

## Fields are lent separately

A loan covers the field path it was taken through: `&p.left` and `&mut p.right` may be held
at once, and so may `&mut p.inner.a` beside `&p.inner.b`. Two loans conflict when they are of
one value and one path begins the other (`p.inner` and `p.inner.a`; the whole `p` and any of
its fields): `borrow-order/disjoint-fields.wy`, `overlapping-fields.refused.wy`,
`field-then-whole.refused.wy`. Reading or writing a field is checked against the loans of that field's path, so
`b.count = 3` is fine while a reference into `b.items` is in use
(`field-write-beside-loan.wy`); reading or writing the whole value still counts every
field's loan. In `check/loans.rs` a field loan has an id of its own (`loan_id`, `FIELD_LOAN`), and `overlaps`
decides conflicts. Fields reached through a reference parameter are lent separately too
(`param-fields.wy`). Elements of a fixed array named by literal indexes are separate places
(`g.cells[0]` beside `g.cells[1]`, `array-elements.wy`); any other index may be any element,
so it overlaps all of them (`array-element-unknown.refused.wy`).

## Methods that borrow some fields: view receivers

```
impl Counter:
    fn bump(self: Self { &mut count, &step }):
        self.count += self.step
```

`c.bump()` lends `c.count` mutably and `c.step` shared, and nothing else of `c`, so
`let name = &c.name` stays usable across the call (`borrow-order/view-receiver.wy`). In the
body, `self.count` is the listed field; any other field, or `self` as a whole, is refused
(`view-receiver-unlisted.refused.wy`). The receiver is one reference parameter per field
(`Counter.total(&c.count, &c.step)` calls it directly), so the checker and code generator
see nothing new: the parser expands it, methods.rs gives each the record's field type, and
the method call lends the fields (`check/methods.rs` `method_call`). A view receiver is for a type's
own methods, not a trait's. A type with an invariant lends its fields to a view receiver
shared only (`view-receiver-invariant.refused.wy`): writing one field alone could break it. Through a shared reference a `&mut` field is refused
(`view-receiver-shared.refused.wy`); outside a sealed type's file, so is a `&mut` field of
it, as any write to its fields is.


## Checked against the reference model

The rules above are also written as a small core language with a checker and a soundness
proof in Lean (`witchyc/borrowck`, OWNERSHIP-DESIGN §9). `witchyc emit-core FILE` writes
the program's functions in that language, each with the compiler's verdict, and
`loans fixtures` checks them with the model: `t/test borrowck` (and `t/test` when
Lean 4.37.0 is installed, `t/bootstrap --proofs`) fails when the two disagree on a fixture
in a way `borrowck/compare-allowlist.txt` does not explain. A function the core cannot say
(some callees' signatures, some of the compiler's memory operations) is left out with a reason;
on the fixtures about 70% of the functions are inside (`borrowck/README.md`, "What the comparison
reaches"). They agree on every
function inside the model, and the allowlist is empty (`borrowck/README.md`, "Comparing with the compiler"). The same comparison runs on programs
`loans generated` writes from fixed seeds (2000 in `t/test borrowck`); what
they found, all of it fixed, is in `borrowck/README.md`, "Generated programs".
