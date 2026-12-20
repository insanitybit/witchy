# Records that hold references

```
sealed type Span<'a>:
    text: &'a String
    from: U64
    to: U64

let mut rest = text.span()
match rest.split(59):
    Ok(halves):
        report(&console, halves.head)
        rest = halves.tail
```

A record field may be a `&` reference. Such a record is a view, and declares the lifetimes
of its references as Rust's types do (`Span<'a>`; [wasm-references.md](wasm-references.md#types)): making, copying,
narrowing and returning one copies no data, and what it points at stays lent
for as long as the view, a copy of it, or anything read out of it is in use.
`library/wasm-span.wy` is part of a `String` this way; a generic `Slice<T>` over
a `Vec<T>` is in `tests/fixtures/views/slice.wy`.

## What a view is

- A named record, generic or not, sealed or not, with one or more `&'a T` fields;
  a record with a field that is a view (`type Halves<'a>: head: Span<'a> ...`); an anonymous record `.{...}` holding
  either. A sum may hold a view, as it may hold a reference.
- A view whose other fields are copied is copied. It is passed and returned by
  value and has methods that take `self` by value. One that owns something
  beside its references is moved and ended as an owner is.
- It is held in locals, records, sums, arrays, boxes and `Vec`s, never in a
  `Buffer`. A whole view is lent with `&` and `&mut`
  ([design-references-to-views.md](design-references-to-views.md)), and a
  reference to one is a value like any other: a record field (`&'a Seen<'a>`), a
  sum's payload (`Option<&'a Node<'a>>`), a type argument. A part of a view that
  holds a reference is read, not lent.
- It is a type argument for any type parameter not bounded `'static` (below).
- Its number and Bool fields are assigned like any record's.

## The rules

1. **A view carries its loans.** Building one keeps lent whatever its reference
   arguments borrow. A copy, a reference read out of it (`let items =
   view.items`), a record or sum built around it, and the result of a call it
   was passed to, each keep the same things lent. The loans end at the last use
   of the last of these, as for a reference bound with `let`. A view that owns
   something beside its references keeps them to where it is disposed of
   ("A view that owns" below).
2. **It is returned only when it borrows from the caller.** The rule for a
   returned reference: every loan the returned value carries must come from a
   parameter whose lifetime the result names (`fn make<'a>(point: &'a Point) ->
   Seen<'a>`, or `Seen` with the lifetime elided).
3. **A `let mut` view variable is given new loans when it is assigned.** In
   the block that declares it, `seen = Seen(&b, 2)` replaces what `seen`
   borrowed, so what it borrowed before is free again once nothing reads the
   old value. In a block inside that one (a branch, a loop body) it keeps its
   old loans as well, and a loop is checked again with what each pass gave it
   until nothing changes ([flow-sensitive loans](wasm-references.md#flow-sensitive-loans)).
   A view whose disposal reads what it borrows, or one in a function with a
   contract, is still assigned only a value that borrows from what it already
   borrows. A field that is a reference, or a view inside a record, is assigned as well; the
   view keeps what it borrowed before.
4. **Opened, each name keeps every loan.** `let Two(a, b) = pair` gives each
   name that holds a reference every loan the opened value carries, kept to that
   name's own last use, as a field read does: longer than needed, never shorter
   (`views/opened.wy`, `opened-lent.refused.wy`). Not with `let mut`: a reference
   is bound once.
5. **`&` only.** A `&mut` field would need loans counted by field.

## A view that owns: lent until it is disposed of

```
type Both<'a>:
    seen: &'a Vec<U64>
    own: Vec<U64>

let b = Both(&numbers, made)
let k = b.own.len()
numbers.close()          // refused: the end of the scope disposes of `b`
```

A value that is moved, not copied, and holds a reference is ended by code: its
`Discard`, or its fields' and variants' in turn ([wasm-using.md](wasm-using.md)).
That code may read what the value borrows. So such a value keeps its loans until
it is disposed of, on every path where a disposal is made, and not only to its
last written use:

- to the end of its scope, and to each `return`, `?`, `break` and `continue`
  that leaves the scope while it is held, as a `using` name's loans last;
- for a `let`, a `let mut` (assigned again or not), a `let ... else`, a `let x =
  match`, a name a `match` arm or a pattern gives, `let _ = value`, and the
  sequence a `for` took;
- for a value lent with no name (`f(&Both(..))`), to the end of its statement,
  through any block the statement holds. One such value may borrow another
  (`both(&fill(..))`): the statement's end disposes of the borrower first
  ([wasm-references.md](wasm-references.md#borrowing-a-value-that-has-no-name));
- whatever holds it: a record, a tuple, an `Option`, a `Result`, a type
  parameter declared `Any`.

A method whose result names the view's lifetime rather than the receiver's
(`fn head<'a>(self: &Both<'a>) -> &'a U64`) gives a result that keeps only what
the view borrows, not the view: the view may be stepped again, dropped, or be a
value with no name (`let h = both(&numbers).head()`), while the result is in use
([wasm-references.md](wasm-references.md#what-was-read-out-of-a-view)).

The loans end sooner only where the value is gone: handed on or discarded on
every path, with no later assignment to its name. Then nothing is left to
dispose of (`disposal-scope-ended.wy`). A value that is copied, or ended by
doing nothing (a `&mut`, an `Option<&mut T>`, a closure that captured a
capability and a reference), keeps the last-use rule: nothing runs for it.

Generic code that takes `T: Any` by value disposes of it before it
returns, or returns it: what the argument borrows is lent for the call, and for
a result that holds it, until the caller disposes of that. A closure that takes
over an owner holds no reference, so no closure is such a value.

Before 2026-12-09 these loans ended at the last written use, and a source could
be closed or moved before the disposal read it (`disposal-*.refused.wy`, 31
programs, 22 of them accepted until then).

## A view as a type argument

```
gen fn evens(items: &Vec<U64>) -> U64:
    for item in items:
        if *item % 2 == 0:
            yield *item

fn total<I: Step>(source: I) -> U64:
    let mut held = source
    let mut sum: U64 = 0
    while true:
        match held.step():
            Ok(n):
                sum += n
            Err(done):
                break
    return sum

console.print_int(total(evens(&numbers)))
```

Any type parameter may be given a reference or a value that holds one, as in Rust: a
number, a copied record, a `&U`, a `&str` or slice, a view (`Span`), a generator over a
borrowed container, a closure that captured a reference, a sum that holds `&` references
(`Option<&T>`, `Result<Span, U64>`). With `Any` it may also be an owner, or a record or sum
that owns one thing and borrows another; the value is moved and ended once, as under `Any`.
A reference to a view is one too (`&Seen`). A `&mut U`, or a value that
holds one, is given for a parameter bounded `Any`, which moves its values, and never for a
plain `T`, which copies them. A capability is never a type argument. Until 2026-12-10 a parameter took one only where it was declared `Borrowed`;
that kind is gone (docs/decisions.md).

`T: 'static` says the type holds no reference that could end: a type parameter so bounded
is given no view, and a caller's own type parameter is given for it only where it is bounded
`'static` too ("the parameter type `U` may not live long enough", `lifetimes/static-bound*`).
Work for a task is so bounded (`W: 'static + Any + once fn() -> ()`): a task may outlive
the function that started it.

The body is checked once, for every type argument. A value of `T` is read as one that
borrows what its caller lent (the parametric reading): a result
that holds a `T` keeps lent the arguments whose types name `T`, and those whose lifetimes the
result names, and no others. So `fn count<T>(x: T, seen: &mut U64) -> T` frees `seen` at
every call (`mut-beside-result-generic.wy`): the body cannot make a `T` of it.

- **Assigned and written through `&mut`.** A variable of type `T` may be assigned; the
  result then borrows what either value did. A `&mut T` (or `&mut Holder<T>`) is written
  through (`*slot = value`), and the caller gives at such a place only what the place
  already borrows: every argument whose type names `T` beside a `&mut` one is invariant, and
  their loans must be the same set ("an invariant position", `lifetimes/invariant-*.refused.wy`);
  a caller's local that holds its references itself joins what is written there instead
  ([references](wasm-references.md#static-bounds-and-mut)).
  Inside a function the same holds of a place written through `&mut` whose type names a
  lifetime or a type parameter: what flows into it, at a call that may write it, borrows only
  what the place's lifetime is known to be outlived by, by the signature (`'b: 'a`), or
  already borrows ("lifetime may not live long enough (an invariant position): ... holds values
  of its own lifetime", `invariant-callee-place-*.refused.wy`, `invariant-trait-method-*`,
  `invariant-places.wy`).
- **Made.** A call that makes a value of the body's own type parameter (`T.from_ref(r)`,
  `x.conv()`, an out-parameter `&mut T`) from an argument holds that argument to what `T` may
  carry by the signature, whatever the argument's type names
  (`lifetimes/made-into-*.refused.wy`).
- **Stored.** Generic code may keep a value of its type parameter in a `Vec`, `Box`, array,
  record or allocation when it is given a view: the container carries the view's loans
  (`borrowed/stored-*.wy`, `stored-vec-outlived.refused.wy`). A copyable parameter excludes unique loans.
- **Lent.** With `T = &U`, `&T` points at the reference slot. The caller can read
  the inner shared reference through it (`borrowed/reference-lent.wy`). See
  [nested references](reference-dispatch.md) for the difference between copying a
  reference and lending its slot.
- **Tasks.** A task's work holds no value of a type parameter not bounded `'static`.
- **Disposal.** A `Discard` impl for any `T` discards a value that owns and borrows; the
  library's impl for `Option<T>` does, so `Option<Wrap<Both>>.discard()` and a scope's end
  both work (`discard-*.wy`).

A function value taken by value (`f: fn(U64) -> U64`) may have captured a reference; what
it is called with may hold one too (`f(item)` with `item: I.Item`), as a bare reference
always could be (`closures/call-view.wy`). Its result may hold one too: a function type's
result parameter (`R` of `F: fn(T) -> R`) carries what `F` and `T` carry, so a result of
work run once that holds a view keeps that view's source lent
(`closures/once-result-view.refused.wy`, [closures](wasm-closures.md#references-a-closure-gives-back)). A type parameter an associated type is bound to
(`R` of `F: Make<T, Out = R>`) carries what `F` and `T` carry (`lifetimes/bound-result.refused.wy`). Work run once that took over a view is given to `F: Any + once
fn(..)`, where it is held as a view is until it is run (`once-work*.wy`).

An associated type that holds a reference names its lifetime in the impl: `impl<'a> Seq for
Holder<'a>: type Item = Seen<'a>`. Written with the lifetime elided it is refused ("missing
lifetime specifier"), as in Rust. A sequence whose items borrow the sequence itself is a
`LendingIterator`, whose `type Item<'a> where Self: 'a` is a generic associated type
([wasm-iteration.md](wasm-iteration.md)): `next` lends the receiver uniquely while the item
is in use (`next-item*.wy`).

An impl's method asks no more of its arguments than the trait's does: one whose signature
asks `'static` of a lifetime the trait leaves free is refused ("impl has stricter
requirements than trait", `lifetimes/impl-static-*.refused.wy`), since generic code calls it
by the trait's signature.

A loan on a whole view (`&both`, or a value made from one) reaches every field
of it: no field is lent `&mut`, assigned or given to a call that changes it
while that loan lives, and one call is not given `&p` and `&mut p.at`
(`whole-view-*.refused.wy`). Before 2026-12-09 the two loans were compared by
path and never met, and a `Vec` a view owned could be grown under a reference
into it.

Limits:

- A value read through a `&` to a view is not returned (`fn head<S: Seq>(s: &S) ->
  S.Item` is refused), as in code with no type parameters.
- A `gen fn` yields references and values that hold one
  ([wasm-generators.md](wasm-generators.md#yielding-references)), a parameter of a type
  parameter's type among them (`generator-yields.wy`).

Tests: `tests/fixtures/borrowed/` and `any_type_parameter_may_be_given_a_view` in
`src/compiler/view_tests.rs`.

## Why the old refusal could go

The borrow fix of 2026-11-14 closed records with references because the
reference test was shallow. Since that fix one predicate, `lends`, walks sums
and records to any depth with a cycle check, and every path uses it: bindings,
calls, matches, returns. Views use those paths unchanged. What was added:

- the type layer admits `&T` fields and refuses `&mut T` ones;
- the finished type graph is checked: no `Buffer` element holds a
  reference, and no element of any container a `&mut` one, including through a
  record that names itself;
- a view's layout is marked as having no stored form, so a frame slot for one
  cannot be planned;
- rule 3, rule 4 and the refusal of `&view.field`;
- an argument that is a reference field is passed on as the value it is.

## Proofs

A proof over numbers follows a view as it does any record: one may be given,
made, copied, taken apart, held in a sum and given back. A clause names its
numbers, and what its references point at: `*view.n`, `view.point.x`,
`*outer.view.n`.

    fn next(view: View) -> U64:
        requires *view.n < 100
        ensures result == old(*view.n) + 1

What is known of `*view.n` is kept under the path from the local that holds the
view. Nothing writes behind an `&` while it is in use, so that stays known until
the local or the field is assigned. Behind a `&mut` field a write in place (`*r.n = v`, `r.point.x += 1`)
is followed, and what is known ends at a reborrow that is kept and at a call given the record or
the field, after which the callee's `ensures` says. Two views of
one place are two paths, and what is known of one is not known of the other. A
number behind a reference to what holds a cell or a pool is not followed.
Fixtures: `views/contract-field*.wy`.

The proofs about an `Allocation` and about a record's buffers follow a view of `&` references
(`views/proof-buffer*.wy`). One that holds a `&mut` is refused there: those proofs keep one value
for each place and would not see a write through a second name. A
type that holds a reference states no invariant. A view's own claims, such as `from <= to` for `Span`, hold by
construction in a sealed type's file and are not checked.

## What is trusted

The rules above are part of the [borrow checker](../src/compiler/check/), including
its [loan flow analysis](../src/compiler/check/loan_flow.rs). They are
tested, not proved: `src/compiler/view_tests.rs` (eight groups),
`tests/fixtures/views/` (two programs run in Wasmtime, nine refusals). The
escapes looked for and refused: changing, closing or moving the source while a
view, a copy, a field read from it, a record or sum around it, or a view
returned by a call is still used; the same inside a `match` arm and across the
passes of a loop; returning a view of a local, directly, through a `let`,
through `?`, inside a `Result` or an anonymous record; a view beside a `&mut`
of its source in one call; assigning a view of another source; storing one;
pointing at one or at part of one; using a name opened from one after its source changed.

Found while testing: opening a view with `let Name(a, b) = view` lost its
loans. It was refused, and since opens with each name keeping every loan (rule 4).

## A reference chosen by `match` or `if`

```
let first = match whole.split(44):
    Ok(halves):
        halves.head
    Err(all):
        all
```

A `let` whose value is a `match` or an `if` may give a reference or a view. Each
path's value depends on some loans; those stay taken when the path ends, and the
name holds all of them, from every path, until its last use, as a plain `let` holds
its value's loans. So the name is treated as borrowing everything any path could
have given it: stricter than needed when the paths differ, never looser.

Two refusals are particular to it. A path may not give a reference into one of its
own locals, the value an arm names included: that local is gone when the path ends.
And two paths may not each take `&mut` of the same value, because the first loan is
still counted when the second is asked for; bind the `&mut` once before the choice.

`tests/fixtures/views/chosen.wy` runs in Wasmtime. Seven `chosen-*.refused.wy` must
not compile: a value assigned or read while the chosen reference may point at it
(`&` and `&mut`), a reference into a path's local and into an arm's value, a String
cleared or closed under a chosen Span, and a Span that may be of either of two
Strings while one of them is cleared.

This rule is in the borrow checker (`src/compiler/check/statements.rs`, `Choose` and `Yield`) and
is tested, not proved.
