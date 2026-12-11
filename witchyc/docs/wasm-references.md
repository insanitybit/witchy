# Shared references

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
used). A reference cannot be stored in a `Buffer` or an array, and a plain reference
variable cannot be assigned again. A reference may point at a view record, but not at a
sum that itself contains references. The checker tracks
loans on bindings and match payloads; it does not implement lifetimes for stored
references.

A function may return a reference only if every loan it depends on is on one of
its own `&` parameters or references carried in its by-value sum parameters.
Borrowing the address of the parameter itself still cannot escape the function.
The caller keeps all its borrowed arguments lent, so it does not matter which parameter the result came from. A function that returns a
reference may also take a `&mut` parameter that the result cannot point into (below).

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

## Borrowing a value that has no name

`double(&21)`, `area(&Square(5))` and `Point(3, 4).sum()` are accepted. The
value is written to a frame cell of its own, made for that one expression,
and the reference points at the cell. Two temporaries in one call have a cell
each; one inside a loop is written again each time round. The cell lasts as
long as the function's frame, so a reference the call hands back stays good.

`&mut 3` is refused (the change would be lost). A function with a contract borrows named
values only. Fixture: `tests/fixtures/references/temporary.wy`.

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
(`borrowed/temporary-borrows-temporary*.wy`). A method that says `borrows from past self`
gives, on a receiver with no name, a result that keeps only what the receiver borrowed
from named values: `let h = both(&numbers).head()` (`borrowed/temporary-past-*.refused.wy`
for the edges). So does a receiver a call gave, a reference to such an owner
(`pass(&both(&numbers)).head()`), where nothing else in that argument is lent from it:
the result points only where the owner's own references point (`borrowed/past-through-call.wy`;
refused where the owner borrows another owner with no name, where the method says no
`past`, and where `numbers` is closed while the result is in use:
`past-through-call-*.refused.wy`).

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
  caller keeps every borrowed argument lent while the result is used.
- A function that returns `&` references may take a `&mut` parameter only when its result
  cannot point into it.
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
- A type parameter takes a `&` reference only where it is declared `Borrowed`
  ([wasm-views.md](wasm-views.md#a-view-as-a-type-argument-borrowed)), and a
  `&mut` reference never, so generic code that copies a `T` cannot copy one.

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

## Not yet

A reference that a call returns may be
passed straight on: `f(names.at(0))`. Functions with
a contract can call `Vec.at` and read what it returns as an unknown value; they
cannot yet hold a `&mut` reference as a value, so not `Vec.at_mut` or
`HashMap.get_mut`. `&mut` cell references are not taken inside a proved loop.

## What a `&mut` result keeps lent

```
match groups.get_mut(&name):
    Ok(group):
        name.close()                    // the key is free
        group.push_mut(allocator, word)
```

A call whose result holds a reference keeps its reference arguments lent while
the result is in use. When the result's only references are `&mut` (`&mut T`,
`Result<&mut V, U64>`), that is narrowed to the arguments borrowed with `&mut`:
what the call borrowed with `&` is free as soon as the call returns
(`src/compiler/check/calls.rs`).

Why that is the same program: a `&mut` in the result has to come from
somewhere the function could write. It cannot come from a `&` parameter,
because no `&mut` is made from a `&`
(`tests/fixtures/references/unique-key-sneak.refused.wy`), and a `&` points at
no value that itself holds a reference, so nothing unique is reachable through
one. It cannot come from the function's own locals, which a returned reference
may not point into. That leaves the `&mut` arguments, which stay lent
(`unique-key-map.refused.wy`). A result that can also hold a `&`, such as
`Result<&mut U64, &U64>`, keeps everything lent as before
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

A name that holds a reference keeps its value lent until the last statement of
its block that uses it. When that statement is an `if` and the name appears in
the condition only, in neither branch, the loan ends once the condition has
been evaluated, so a branch may change or consume what was borrowed.

Why that is the same program: the name is bound in this block, so nothing
reads it after this statement, in this pass of a loop or a later one; the
branches do not name it; and a copy of the reference under another name holds
the loan separately. A `while` condition is read again after the body and is
not treated this way (`tests/fixtures/references/last-use-while.refused.wy`).
A reference used in either branch or after the `if` keeps the loan
(`last-use-else.refused.wy`, `last-use-later.refused.wy`,
`last-use-for-branch.refused.wy`). `last-use-if.wy`, `last-use-nested.wy` and
`last-use-for.wy` run in Wasmtime. Tested, not proved.

A `match` is treated the same way: a name used in the matched value and in no
arm is free in the arms (`last-use-match.wy`, `last-use-match-value.wy`). When
the match is through a reference, each binder is a reference into the matched
value and lends again for itself until its own last use
(`last-use-match-binder.refused.wy`); a name an arm reads keeps its loan in
every arm (`last-use-match-arm.refused.wy`).

## A value that owns and borrows: lent to its disposal

The last-use rule is for values that are copied or ended by doing nothing: a
reference, a copied view. A value that is moved and holds a reference (a record
with a `&` field and a `Vec`, an `Option` or tuple of one, a type parameter
declared `Any + Borrowed`) is ended by a disposal that may read what it borrows,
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

## What a result can point into, by type

```
match groups.get(&name):                // HashMap<String, U64>
    Ok(count):
        name.close()                    // the key is free: `count` points into the map
for entry in &map:                      // `next(&map, &mut cursor)` returns `&Entry`
```

A call's result carries loans one set per *lifetime position*, and a signature says
which of its arguments' loans each position may carry
(`src/compiler/check/lifetimes.rs`; LIFETIMES-DESIGN.md §4, stage 1: nothing is written
yet, so every signature is read as if annotated). A lifetime is a set of loans. Each
parameter has at most two:

- `Own(p)`, the reference itself: the loan a caller's `&place` or `&mut place` takes on
  the place it points at (a reference parameter only);
- `Inner(p)`, what the value given already borrows: the references the referent holds,
  for a reference to a view, and every loan of a value given whole (a view, a closure, a
  value of a `Borrowed` type parameter).

The result has one position per variant when its clauses speak of variants (the next
section), and otherwise one. At a call, each position carries the loans the arguments took
at the lifetimes written there; an argument's loans at a lifetime no position names are
free when the call returns. A `return` in the body is held to the same list
(`returned_sources` in `check/loan_flow.rs`).

With no clause, a position may carry every parameter's lifetimes except those the types
alone rule out. A reference parameter is ruled out when no reference in the result can
point into what it points at, compared by shape with two facts:

- a `&mut` in the result comes only from a `&mut` parameter (the section "What
  a `&mut` result keeps lent" above); a `&mut X` in the result also reaches
  whatever `X` borrows, so a `&mut Peek` keeps what the `Peek` borrows
  (`borrowed/mut-to-view-result*.refused.wy`);
- a reference to an `A` points only into a parameter whose type can hold an
  `A`: the type itself, or a field, a variant's value, an array or buffer
  element, or a type argument of it, at any depth (`can_hold` in
  `src/compiler/semantic_types.rs`). A type argument counts whether or not a
  field shows it (`borrowed/release-type-argument-held.refused.wy`).

`fn get(map: &HashMap<K, V>, key: &K) -> Result<&V, U64>` cannot make a `&V` of a `&K`, so
the key is free even in a `HashMap<U64, U64>`; `through(&holder, &n)` with a `&Vec<U64>`
result leaves `n: U64` free (`borrowed/release-as-given.wy`), and with a `&U64` result
keeps it lent (`release-as-given-held.refused.wy`).

**Type parameters are positions.** A type parameter is a type unlike every other, so a
result of type `T` carries what the arguments whose types mention `T` carry there, and
nothing of an argument whose type does not. That holds for a function to which its type
parameters are only names. A trait's method as the trait declares it (its `Self` is
whatever implements the trait), and a function with a bound, on any type parameter, of a
trait one of whose methods gives back a reference or a value of a type the trait does not
fix (`Self`, a type argument of the trait, an associated type), have a *way in*: such a
method takes and gives whatever its impl says, so with `C: Conv<B, A>` a `&B` may become
an `&A`, and with `S: Seq` a `&S` may become an `&S.Item`. Such a function reads each of its
type parameters as any type at all: a parameter whose type or whose result's type
mentions one is never ruled out, and only one whose type and the result's are both fixed
can be (`references/points-trait.wy`: a `&U64` points into no `Bool`). A call trait
(`F: fn(&K) -> &V`) is a way in. A trait all of whose methods give back a value of a fixed
type that holds no reference (`Hash`, `Eq`, `Discard`) is not, and neither are the kinds
`Any`, `Borrowed`, `Brand` and `Fresh`. This is why `HashMap.get` still frees its key
(`hashmap/key-released.wy`).

At a position of a `Borrowed` type parameter, a call keeps one more conservative word: an
argument the types alone rule out, and no clause does, still stays lent there where its
referent could hold what the type given at the call points at, or where that type is not
known at the call (`borrowed/mut-beside-result-held.refused.wy`;
`mut-beside-result.wy` for one that is free). A type parameter not declared `Borrowed`
that is given a type that holds a reference at a call (`Self` of a trait's method given a
view) is no position the signature speaks of, and the call keeps every argument lent.

The body of a function is held to its positions: a `return` whose value borrows from a
parameter that a caller has free is refused
(`borrowed/release-body-held.refused.wy`). So none of this rests on an
argument about what generic code can do; each body is checked against it.

Until 2026-12-09 the rule tried to be exact about bounds: it followed the type
arguments of the lent parameter's own bounds, and no others. It was wrong three
times. A bound on another parameter related the two
(`borrowed/bound-relates-result-*.refused.wy`), an associated type was not
counted as reachable from the parameter it belongs to
(`borrowed/associated-result-*.refused.wy`), and `T.make(r)` made a view from a
reference it was given (`borrowed/release-made-held.refused.wy`). Each ran to a
use after free. The rule above replaces it: any bound that could relate two
types makes every type parameter of the function any type. The fixtures of the old rule
still hold (`points-trait.refused.wy`, `trait-argument-loan.refused.wy`,
`trait-argument-chain.refused.wy`). Until 2026-12-10 a call also judged its arguments by
the types given at it, when they named no type parameter; the types as written, with a
way in read as above, now decide everywhere but at a `Borrowed` position, and every
fixture and review probe keeps its verdict.

A function that returns a `&` may take a `&mut` parameter. Where the result
could point into it, by its positions above, the caller keeps that argument lent,
uniquely, while the result is in use (`points-cursor-same.refused.wy`,
`borrowed/mut-beside-result.wy`); a cursor the result cannot point into is free
when the call returns (`points-cursor.wy`). The body may return a `&` into what
a `&mut` parameter points at only under a clause that names the parameter
(`borrowed/mut-reborrowed-shared.refused.wy`). A trait's `fn next(self: &mut
Self) -> Option<Self.Item>` with `type Item: Borrowed` follows from this: the
receiver is lent uniquely while an item is in use and is free after the item's
last use (`borrowed/next-item.wy`, `next-item-held.refused.wy`,
`next-item-two.refused.wy`, `next-item-source.refused.wy`).

## Where a variant borrows from

```
pub fn choose(left: &U64, right: &U64, flag: Bool) -> Result<&U64, &U64>:
    borrows Ok from left
    borrows Err from right
    ...

match choose(&a, &b, flag):
    Ok(item):
        b = 3                           // `item` borrows only from `a`
    Err(item):
        a = 3
```

When two parameters have the same type, the signature alone cannot tell which one a
reference in the result points into, so both stay lent. A clause `borrows Variant from p,
q` says that the references a result of that variant holds borrow only from those
parameters. The borrow checker holds the function to it, with no proof: every `return
Variant(...)` may carry loans only on the parameters named, and a value returned that is
not built at the `return` (a local, a call) could be any variant, so it may carry loans
only on parameters every clause names (`borrows-swapped.refused.wy`,
`borrows-unbuilt.refused.wy`).

A caller that matches the call directly gives each arm only its variant's loans: the
other inputs are free in that arm (`borrows-other.wy`, across files; the arm's own
source stays lent, `borrows-own-ok.refused.wy`, and two arguments that are one place stay
lent in both, `borrows-alias.refused.wy`). A parameter no clause names, when every variant
that holds a reference has a clause, is free as soon as the call returns, matched or
not; and a `&mut` parameter no clause names no longer stops the function from returning
a `&` (`borrows-scratch.wy`: a parser takes `&mut` scratch and returns text from its input).

A clause may name a `&mut` parameter: `borrows Decoded from scratch` lets that variant hand
out a `&` into what the parameter points at (`return Decoded(&*scratch)`), and a caller's
arm for it keeps the scratch lent, uniquely, while the reference is in use; the other arm's
input is free (`borrows-mut-source.wy`, `borrows-mut-source-held.refused.wy`). This is what
lets a parser return text from its input or decoded into its scratch
(`packages/config-app.wy`, with the package in `packages/config/`).

A result bound with `let` and matched later is split the same way, when the match is the
name's last use (`borrows-let.wy`); a name used again after the match keeps every loan until
then (`borrows-let-later.refused.wy`, `borrows-mut-source-let.refused.wy`).

`borrows from p, q` with no variant speaks of the whole result, whatever its type: every
reference it holds borrows only from those parameters (`borrowed/borrows-whole.wy`,
`borrows-whole-held.refused.wy`, `borrows-whole-lie.refused.wy`). It is the function's one
clause. A sequence that owns its items says `borrows Some from self` on `next(self: &mut
Self)` (`borrowed/next-item-own.wy`, `next-item-own-held.refused.wy`).

A clause may speak of a variant, or a whole result, that holds a value of a type
parameter declared `Borrowed`: such a value is followed in the body as a view is, so the
function is held to the clause (`borrowed/borrows-whole-generic.wy`,
`borrows-variant-generic.wy`, and the `-lie` and `-held` fixtures beside them). A
parameter a clause leaves out is free when the call returns, a view given by value too;
with no clause every view given by value stays lent (`borrowed/by-value-kept.refused.wy`).
A type parameter without that kind holds no reference, so its variant borrows from nothing.

A function may forward another's result, `return choose(left, right, flag)`: each variant's
loans are judged against its own clause for that variant (`borrows-forward.wy`,
`borrows-forward-swapped.refused.wy`). A result bound to a local and returned is still held
to every clause at once.

What this rests on, all of it checked elsewhere and listed here so that a
change to any of them is seen to matter:

- a function body is checked with its type parameters opaque, so `return b`
  where a `&A` is wanted is a type error (`points-params-sneak.refused.wy`);
- there is no way to ask what a type parameter is, and no specialisation that
  generic code can reach: `impl Name<U64>` makes ordinary functions on that
  one type;
- trait methods have no type parameters of their own (traits themselves may);
- a reference points at no sum that holds a reference (a view record is allowed), and a returned
  reference never points into the function's own locals;
- the ways one type holds another are fields, variants, array elements and
  buffer elements. A new kind of container type has to be added to
  `can_hold`, `references` and `lends` together.

Arguments that are not references (a view passed by value) are not judged by
type: they stay lent unless a clause leaves them out. Fixtures: `tests/fixtures/references/points-*.wy` and
`tests/fixtures/hashmap/walk*.wy`. Tested, not proved.

### `borrows from past p`: what was read out of `p`

A function that steps a view it is lent (`fn next(self: &mut Words) -> Option<Span>`)
returns a part of what the view borrows, not a part of the view. By its types alone the
result keeps the view lent, uniquely, so no second step could be taken while the first
item is in use. `past` says the other thing:

```
pub fn next(self: &mut Words) -> Option<Span>:
    borrows Some from past self
```

`past p` is said of a reference parameter. The result then borrows only from what the
value `p` refers to borrows: copies of references that value holds. The function is held
to it at each `return`: a returned value that depends on `p` must have been read out of
`*p` (a field that is a reference, or holds one), never be a reference to `*p` or to a
part of it (`borrowed/past-own-field.refused.wy`, `past-owned-items.refused.wy`,
`past-handed-on.refused.wy`, `past-view-forwarded-inside.refused.wy`). At a call, the loan
the argument took on the value itself ends with the call, and the loans on what the value
borrows stay with the result: the view may be stepped again or dropped, and its source
stays lent while an item is in use (`past-items.wy`, `past-forwarded.wy`,
`past-view-forwarded.wy`, `past-source-closed.refused.wy`,
`past-view-forwarded-closed.refused.wy`). A parameter is named one way, `past p` or `p`, in
all of a function's clauses (`past-mixed.refused.wy`); a result that holds a `&mut`
keeps everything, since no `&mut` is read out of a value.

It is sound because a view never points into its own storage, a reference field is never
assigned through a reference, and what the view borrows is lent by whoever holds the view
for as long as the result is in use.

### A trait method's clauses

A trait method may carry `borrows` clauses, and a method with only clauses is still a
required one. Every implementation takes them (it writes none of its own:
`traits/borrows-clause-impl-own.refused.wy`) and is held to them, and generic code that
calls the method through the trait reads the trait's clauses (`traits/borrows-clause.wy`,
`borrows-past.wy`, and the refusals beside them). `Iterator.next` has none: an iterator
that owns what it gives out (`Vec`'s `IntoIter`, a generator that holds an owner) could
not keep one, so an item of a generic iterator keeps the iterator lent. An implementation
of a trait whose method has no clause may write its own, as `Words` and `Lines` do.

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

