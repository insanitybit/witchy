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
- It lives in locals only. It has no stored form, so it is never a `Vec` or
  `Buffer` element or an array element. A whole view is lent with `&` and
  `&mut` ([design-references-to-views.md](design-references-to-views.md)); a
  part of it that holds a reference is not.
- It is a type argument only for a type parameter declared `Borrowed` (below).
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
3. **A view variable is assigned only a value that borrows from what it
   already borrows.** `rest = halves.tail` is accepted when `halves` came from
   `rest`. The variable's loans therefore never change. That is what makes a
   loop sound without a second pass over its body: what the variable keeps lent
   on the first pass is what it keeps lent on every pass. A view of another
   value needs a new `let`. A reference field is never assigned, and neither is
   a view inside a record or sum.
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
  parameter declared `Any + Borrowed`.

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

Generic code that takes `T: Any + Borrowed` by value disposes of it before it
returns, or returns it: what the argument borrows is lent for the call, and for
a result that holds it, until the caller disposes of that. A closure that takes
over an owner holds no reference, so no closure is such a value.

Before 2026-12-09 these loans ended at the last written use, and a source could
be closed or moved before the disposal read it (`disposal-*.refused.wy`, 31
programs, 22 of them accepted until then).

## A view as a type argument: `Borrowed`

```
gen fn evens(items: &Vec<U64>) -> U64:
    for item in items:
        if *item % 2 == 0:
            yield *item

fn total<I: Borrowed + Step>(source: I) -> U64:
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

`Borrowed` is a kind, written where `Any` is: `T: Borrowed`, `T: Any + Borrowed`,
`I: Borrowed + Step`, and `type Item: Borrowed` or `type Item: Any + Borrowed` on
an associated type. The name is reserved. A reference, or a value that holds
one, is a type argument only for a type parameter or associated type declared
`Borrowed`. Anything else refuses it at the call, on the call's line: "a
reference, or a value that holds one (...), is a type argument only for a type
parameter declared `Borrowed`".

What each kind is given:

- `T: Borrowed`: a value that is copied. A number, a copied record, a `&U`
  whose `U` holds no reference, a `&str` or slice, a view whose other fields
  are copied (`Span`), a generator over a borrowed container, a closure that
  captured a reference, a sum that holds `&` references and is copied
  (`Option<&T>`, `Result<Span, U64>`).
- `T: Any + Borrowed`: those, an owner, and a record or sum that owns one
  thing and borrows another. The value is moved and ended once, as under `Any`.
- Never: a `&mut U` or a value that holds one; a reference to a view (pass
  the view); a capability.

A sum that holds a reference lives in a local, in generic code as anywhere:
it is passed, returned, matched on and wrapped in another sum by value.
Generic code that would point at its type parameter's value (`&T`, `&mut T`,
a method that takes `&self`), or keep it in a record, a tuple, a `Vec`, a
closure or a generator, is refused where it is given such a sum, at the call
written in code that is not generic: "generic code reached from here lends a
value of its type parameter … `match` on it and pass what it holds".

The kind is asked for wherever a type parameter is given a type: a function's,
an impl's (when a bound asks for the impl and when its method is called), an
`impl Trait` parameter (which is never `Borrowed`), a `gen fn`'s, and a type
parameter bound to an associated type (`S: Seq<Item = T>`). A type parameter
declared `Borrowed` is itself a type argument only for another declared
`Borrowed`. A function value taken by value (`f: fn(U64) -> U64`) is `Borrowed`
without saying so, since a closure may have captured a reference; a named
`F: fn(..)` says it. What a function value is called with may hold a reference
too, passed by value: a view, or a value of the caller's `Borrowed` type
parameter (`f(item)` with `item: I.Item`), as a bare reference always could be.
Its result is a separate type parameter that holds none, and the function's own
type asks each of its type parameters for its kind (`closures/call-view.wy`,
`call-view-unbounded.refused.wy`). A record's type parameters have no kinds: `Wrap<T>` given
a view is a view, and a record that stores its parameter (`all: Vec<T>`)
refuses one.

The body is checked once, with a value of `T` held as a view is. So is any
record, tuple, `Option` or `Result` that holds one, and an associated type
declared `Borrowed`:

- It is never a `Vec`, `Buffer`, `Box` or array element, and no field of a
  record that is one. A record field is no `Option` or `Result` of it.
- Rules 1, 2 and 4 hold as written. A variable of type `T` is bound once and
  never assigned, as a reference is; a record that holds a `T` follows rule 3.
- `&T` and `&mut T` are allowed. Through `&mut` the whole value is never
  replaced: `*slot = value` is refused, a field of type `T` is not assigned,
  `memory.exchange` takes none, and the reference is handed on only to code
  whose type parameter is `Borrowed` too. A trait method that takes
  `self: &mut Self`, implemented for a view, is held to the same rule, which is
  what lets generic code step a view through `&mut`.
- Without `Any` the value is copied; with it the value is moved, and must be
  handed on or ended.
- A task's work holds none, and a task scope is lent none. Work run once that
  took over such a value (a closure that moves a view it captured) is given
  only to a parameter that says so, `F: Borrowed + Any + once fn(U64) -> U64`,
  where it is held as a view is until it is run (`once-work*.wy`). A closure
  that moves what it captured is no `fn(..)`: it runs once.
- A `Discard` impl whose type parameter is declared `Borrowed` (with `Any`
  where the value owns) discards a value that owns and borrows. The library's
  impl for `Option<T>` is so declared, so `Option<Wrap<Both>>.discard()` and a
  scope's end both work; a `Result` and a record are disposed of by variant and
  by field (`discard-*.wy`).
- A function with a contract takes none.

Callers write nothing new. What an argument borrows stays lent while the
result is in use, whether the result is the type parameter, a record of it, an
`Option` or `Result` of it, a tuple, or an associated type, and is free after
its last use. A type parameter is a lifetime of its own: a result that holds a
`T` keeps lent the arguments whose types name `T`, and those whose lifetimes the
result names, and no others
([wasm-references.md](wasm-references.md#lifetimes)). So `fn count<T:
Borrowed>(x: T, seen: &mut U64) -> T` frees `seen` at every call
(`mut-beside-result-generic.wy`): the body cannot make a `T` of it.

A loan on a whole view (`&both`, or a value made from one) reaches every field
of it: no field is lent `&mut`, assigned or given to a call that changes it
while that loan lives, and one call is not given `&p` and `&mut p.at`
(`whole-view-*.refused.wy`). Before 2026-12-09 the two loans were compared by
path and never met, and a `Vec` a view owned could be grown under a reference
into it.

Limits:

- Generic code that lends its value (`&x`, a method that takes `&self`), given
  a bare `&U` or `&str`, would point a reference at a reference. That is
  refused when the code is made concrete, on the line of the call that gave
  the reference (or, when generic code gave it, the nearest call written in
  code that is not generic); give a record that holds the reference. A `gen
  fn` copies a parameter of a type parameter's type without `Any` into each
  step and lends none, so one generic over `T: Borrowed` takes a view or a
  bare reference (`generator-view.wy`, `generator-reference.wy`).
- A value read through a `&` to a view is not returned (`fn head<S: Borrowed +
  Seq>(s: &S) -> S.Item` is refused), as in code with no type parameters.
- A `gen fn` yields references and values that hold one
  ([wasm-generators.md](wasm-generators.md#yielding-references)), a parameter of a
  `Borrowed` type parameter's type among them (`generator-yields.wy`).

`fn next(self: &mut Self) -> Option<Self.Item>` with `type Item: Borrowed` is
accepted: the receiver stays lent, uniquely, while the item is in use
(`next-item*.wy`).

Tests: `tests/fixtures/borrowed/` (25 programs run in Wasmtime, 135 refusals) and
`a_borrowed_type_parameter_is_held_as_a_view` in `src/compiler/view_tests.rs`.

## Why the old refusal could go

The borrow fix of 2026-11-14 closed records with references because the
reference test was shallow. Since that fix one predicate, `lends`, walks sums
and records to any depth with a cycle check, and every path uses it: bindings,
calls, matches, returns. Views use those paths unchanged. What was added:

- the type layer admits `&T` fields and refuses `&mut T` ones;
- the finished type graph is checked: no Buffer element or array holds a
  reference, and nothing a reference points at does, including through a
  record that names itself;
- a view's layout is marked as having no stored form, so a frame slot for one
  cannot be planned;
- rule 3, rule 4 and the refusal of `&view.field`;
- an argument that is a reference field is passed on as the value it is.

## Proofs

No proof reads a view. A function with a contract cannot have one as a
parameter, a result or a value, and a type that holds a reference states no
invariant. A view's own claims, such as `from <= to` for `Span`, hold by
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

## Not yet

- `view.reference.field` and `*view.reference`: bind the reference with `let`
  first. The place model reaches through one reference, held in a local.
- A reference to a value of a `Borrowed` type parameter that is itself a bare
  reference (the limits under `Borrowed` above).
- `&mut` fields, which mutable cursors and iterators that change a container
  need (`tests/pending/lifetimes/cursor-field.wy`).
- One set of loans per lifetime of a value held in a local: a `Pair<'a, 'b>` keeps
  what both name lent (`tests/pending/lifetimes/pair.wy`).
- `for item in view`.
