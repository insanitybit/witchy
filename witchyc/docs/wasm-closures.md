# Closures: `fn(n: U64) -> U64: n + by`

```
fn apply(f: fn(U64) -> U64, x: U64) -> U64:
    return f(x)

fn main(console: Console<Write>):
    let by: U64 = 10
    let add = fn(n: U64) -> U64: n + by
    console.print_int(apply(add, 5))                         // 15
    console.print_int(apply(fn(n: U64) -> U64: n * n, 6))    // 36
```

A `fn(params) -> R: expression`, or `fn(params) -> R:` with an indented block ending in
`return` (`closures/blocks.wy`), is a closure (book: tour-functions.md, "Closures"). It
captures the variables it names by value, when it is made: a later change to `by` does not
reach it (`closures/shapes.wy`). A parameter of a function type takes any closure of that
shape, and is called like a function (`closures/basics.wy`: one, two and no arguments,
nested calls, a closure bound to a local and called directly).

`import query` gives `Vec<T>` methods that take one: `values.count_where(fn(n: U64) ->
Bool: n > limit)`, `any` and `all` (`closures/vec.wy`), `map` (which may change the
element type) and `filter` (`closures/map-filter.wy`), and `count_ref` and `any_ref`, which
lend each element (`closures/lent-elements.wy`). They are a module of their
own so that the Vec library's proof does not grow for programs that do not use them.

## What it is

The parser turns closures into ordinary declarations (src/parser/closure.rs), so the
checker, the proof models and the code generator see nothing new:

- each closure is a sealed record holding its captures, and an `impl fn(U64) -> U64`
  whose `call` copies the captures into locals and returns the body;
- `f: fn(U64) -> U64` makes the function generic, `f: F` with `F: fn(U64) -> U64`,
  so each closure passed gets its own copy of the function (no indirect calls);
- `f(x)` is `f.call(x)` where `f` is such a parameter or a local bound to a closure.

A trait method called through a bound takes the trait's arguments from that bound
(`src/compiler/check/inference.rs`, `infer_call`), which is what types `f(f(x))`.

## Call traits: `fn(A) -> R` and `once fn(A) -> R`

| Written | Its method | Meaning |
|---|---|---|
| `fn(A, B) -> R` | `call(self: &Self, a0: A, a1: B) -> R` | Called through a reference, any number of times |
| `once fn(A) -> R` | `call_once(self: Self, a0: A) -> R`, `discard(self: Self)` | Takes over what it holds; run once, or given up |

Each is a trait, one for each number of arguments, with its arguments and result as the
trait's type arguments. It is written in three places:

```
fn apply(f: fn(U64) -> U64, x: U64) -> U64                    // a parameter's type
fn run<R: Any>(work: once fn() -> R) -> R
fn twice<F: fn(U64) -> U64>(f: F, n: U64) -> U64              // a bound
fn start<W: Any + once fn() -> ()>(allocator: &Allocator, work: W) -> Result<Task, U64>
impl<T: Any + Eq> fn(&T) -> Bool for Same<T>:                 // the trait of an impl
impl once fn() -> U64 for Job:
```

- As a parameter's type it makes the function generic over what is given, with that trait
  as the bound. `f: fn(..)` takes a copied value; `f: &fn(..)` is lent, and its type
  parameter is `Any` ("Callbacks that hold authority" below). `work: once fn(..)` is
  handed over, and its type parameter is `Any`, exactly as `<W: Any + once fn() -> R>` with
  `work: W`: work may hold what it took over (`closures/once-parameter.wy`). It is called
  `work()`, which consumes it, or given up with `work.discard()`. It is never lent
  (`once-lent.refused.wy`).
- As a bound it is one of the type parameter's bounds, beside `Any` and others. `W: once
  fn() -> R` without `Any` takes only work that is copied: work that took over an owner or
  a capability is refused there, since it could be copied and run twice
  (`once-copied.refused.wy`). A bound is written where the type parameter must be named: in
  a result (`NotStarted<W>`), in a record's argument, or twice.
- As the trait of an impl it makes a program's own type callable (`closures/call-bound.wy`,
  `callable-record.wy`) or work to run once (`closures/once-impl.wy`): the impl has the
  methods above, and for `once fn()` with no arguments `start_task(self: Self)` too, which
  is what a task runs. A type may have several call impls (`fn(U64) -> U64` beside
  `fn(Bool) -> Bool`, `fn(U64, U64) -> U64` and `fn() -> Bool`): a call picks the impl by
  how many arguments it is given and their types, a bare number taking the type's only
  impl for that many arguments and else being a U64, and the result is what that impl
  gives. Two impls that take the same arguments and give different types leave the result
  to where it is used (`let x: U64 = scale(1)`). Each bound (`F: fn(U64) -> U64`) asks for
  its own impl; `wasm-caps` and the effect rules follow the impl chosen
  (`closures/call-impls*.wy`).
- `nosuspend` after either, in a bound or a parameter's type, says the type parameter's
  methods never pause, as it does after any bound (`F: fn(&mut T) -> R nosuspend`, `work:
  once fn() -> U64 nosuspend`; `closures/spelling-effects.wy`,
  `*-nosuspend.refused.wy`). It bounds a type parameter of an impl block too (`impl<R: Any,
  I: Any + Iterator, F: fn(I.Item) -> R nosuspend> Iterator for Mapped<R, I, F>`), and of a
  `gen fn`, so a method that calls a function value may implement a trait whose method does
  not pause (`closures/impl-nosuspend.wy`). Such a method is reached through its trait from
  code that names no impl, so each instance made of it is held to the bound: a type whose
  `call` may pause is refused where it is given, at the nearest call in code that is not
  generic (`impl-nosuspend-pauses.refused.wy`). After the trait of an impl it is refused:
  an impl's methods say what they do themselves (`call-impl-nosuspend.refused.wy`). `suspends` is a function's own, after its result: what is
  called through a call trait may always pause, so it is not written after one
  (`spelling-suspends*.refused.wy`).
- Elsewhere a call trait is not a type: not a field's (`once-field.refused.wy`), and a
  function returns `fn(..)` only as "a function may return a closure" below, never `once
  fn(..)` (`once-returned.refused.wy`).

The compiler's names for these traits (`src/parser/closure.rs`) are its own. A source file
that writes one is refused and told the spelling, as it is for any name that begins
`Witchy` and a capital letter; a message that names a call trait shows it as written
("`Same<U64>` does not implement `fn(&Bool) -> Bool`").

## What the first version takes

- "Numbers" here include F64 (`f64/closure.wy`); a captured local's type is evident from a
  float literal, as from a declared type.
- A closure's arguments are numbers, Bools or shared references (`fn(w: &String) ->
  Bool`, `closures/lent-elements.wy` with `import query`'s `count_ref` and `any_ref` over
  a `Vec<String>`); its result is any type, a shared reference or a value that holds one
  included, borrowed as [below](#references-a-closure-gives-back) (`returns-reference.wy`,
  `lent-result.refused.wy`). Its
  captures are numbers, Bools, shared references or slices (a closure holding one is a view:
  it keeps the loan while in use and cannot outlive what it borrows,
  `capture-reference*.wy`), a record declared above it in its file, without type
  parameters, whose fields are those (a copied view such as a cursor: it is copied in and
  copied again at each call, used by value or not, `borrowed/closure-copies-view.wy`, `closures/copied-record.wy`; given where `once fn` is asked it is written `once fn`, `copied-record-once.refused.wy`),
  or capabilities (`owner-capture.refused.wy`); a function type in a signature may also name type
  parameters in scope (`fn(T) -> Bool` in a method of `Vec<T>`) and their associated types
  (`fn(I.Item) -> R`). A function value is called with what such a type is given, by value:
  a view, or a value of a type parameter (`closures/call-view.wy`). A
  closure holds no owner, so nothing is closed through one; a reference it holds is a loan the
  checker follows like any view's.
- A closure's result type is any type as it is written, a tuple inside it included:
  `fn() -> Result<(U64, U64), U64>: pair(clock)` (`closures/tuple-result.wy`).
- A closure's result type may be left out when its body shows it, since closures become
  records and traits before checking: a comparison, `!`, `&&`, `||` or a Bool is a Bool;
  arithmetic and bit operations have the type of an operand that is a parameter, a captured
  variable or a decimal number (`fn(n: U64): by * n + 1`); a block that returns nothing gives
  `()`. A bare integer (`fn(): 7`), a call, or a block ending in a value states it
  (`closures/inferred-*.wy`).
- What a closure captures needs no type written. The closure's record has a field of each
  captured variable's type. The parser writes it where the variable's type is written or its
  value determines it, as with a comparison or arithmetic on a typed operand.
  See `closures/captures-inferred.wy` and `captures-calls.wy`.
  An integer such as `let n = 42` leaves its width open. A [closure
  returning `n`](../tests/fixtures/inference/equations-capture.wy)
  as a `U8` can determine it, as can a closure taking it as an
  [argument](../tests/fixtures/inference/equations-input.wy).
  The result can be inferred too. Given `let get = fn(): n`,
  [returning `get()`](../tests/fixtures/inference/capture-result.wy)
  from a function returning `U8` fixes both widths. Passing
  [the closure directly](../tests/fixtures/inference/capture-inline.wy)
  to a helper taking `fn() -> U8` gives the same constraint. All
  [calls of that closure](../tests/fixtures/inference/capture-two-results.refused.wy)
  share the one result. A declared result of `()` stays fixed.
  For unresolved captures the compiler checks the enclosing function
  up to the closure and parses again with the inferred types
  (`src/compiler/mod.rs`, `parsed` and `untyped-capture*.wy`). The first check is
  thrown away and the program is checked whole, so nothing rests on it. Only a program with
  such a closure is read again, once for each closure inside another and for each whose
  captures need an earlier one's result.
- A type no source can write, a brand or what an `impl Trait` result hides, is a type parameter
  of the closure's record, with the bounds that are known of it, settled by the value captured
  (`untyped-capture-opaque.wy`, `untyped-capture-brand.wy`).
- A closure of numbers and shared references is copied, so another closure may capture it
  (`captures-closure.wy`).
- A function type is a parameter's or a result's own type, not inside `&` or another
  type. A function may return a closure (`fn adder(by: U64) -> fn(U64) -> U64`,
  `closures/returned.wy`) when every `return` gives the same closure literal: its result
  is then that closure's record, which callers call or pass on but cannot write or build.
  Returning one of two closures is refused (`returned-two.refused.wy`); each closure is
  its own type.
- Any local holding a closure is called like a function: the checker reads `add10(5)` as
  `add10.call(5)` when `add10` is a local (`src/compiler/check/methods.rs`, `method_call`).
- A closure of another shape is refused where one is expected (`wrong-shape.refused.wy`).
- What is captured is what is in scope where the closure is made: parameters and
  whatever a `let`, `let ... else` (`closures/guard-capture.wy`), `match`, `if let`, `while let`,
  `using`, `brand` or `for` binds (`closures/scopes.wy`, `untyped-capture-bound.wy`,
  `untyped-capture-items.wy`); a name a finished block bound is not.
- A call trait may be implemented by hand for a program's own type, which is then callable
  where a function type is expected, beside closures of the same shape
  (`closures/callable-record.wy`). The type may have type parameters of its own, which
  the impl's trait arguments and bounds name: `impl<T: Any + Eq> fn(&T) -> Bool for
  Same<T>`, `impl<C: Any + Discard, X: Any + Reads<C>> once fn(&X) -> U64 for
  Serving<C, X>` (`closures/callable-generic.wy`; [traits](wasm-traits.md), "An impl with
  type parameters of its own").

A closure's body is the value it returns. One that lends an owner with no name
(`fn() -> U64: fill(lent, 3).len() + 2`) works the value out first and disposes of the
owner before it returns, as a `return` in a function does
([wasm-references.md](wasm-references.md#borrowing-a-value-that-has-no-name);
`borrowed/temporary-leaves.wy`).

A closure literal takes what its call is given, by value: numbers, `&` references, a view
(a record or an `Option` that holds a reference, `fn(o: Option<&U64>) -> U64: ...`), a
record of numbers, an owner it ends. A view keeps what it borrows lent while it lives, as
one given to a function does, and the closure may give it back (`closures/view-parameter.wy`,
`view-parameter-lent.refused.wy`, `view-result.wy`). A function type written as a
parameter's type (`f: fn(&Vec<U64>) -> &U64`) takes and gives numbers, Bools and shared
references; a view goes through a bound (`F: fn(Peek) -> U64`).

A closure has `Discard`. One that took over an owner gives it up exactly once: where it is
run, where `discard()` is called on it, or where its scope ends, alone or held in a tuple,
an `Option` or an adapter that is dropped half stepped; that disposal reads what the owner
borrows, which stays lent until then. One that holds nothing to end is copied and its
`discard` does nothing. So a closure meets a `T: Discard` bound: `map(owning, f)` is given
to `I: Any + Iterator + Discard` code, and a `Guard<F>` whose `discard` is bounded `F:
Discard` is ended by it (`closures/discard-counts.wy`, `discard-*.refused.wy`,
`discard/own-closure.wy`).

A closure that captured a callable lent to its maker (`g: &fn(U64) -> U64`) holds a
reference. It is given by value to `f: F` with `F: fn(U64) -> U64`, or lent on as
`&fn(...)`, a reference to a value that holds one, as any view is lent
(`closures/lent-view-closure.wy`).

## References a closure gives back

A closure, a function type and a written `call` may give back a reference, or a value that
holds one, as a Rust closure may. The result's lifetime is elided by Rust's rules for a
function, read per call:

- **One reference argument** (`fn(p: &Point) -> &U64`, `fn(r: &Vec<U64>) ->
  Option<&Vec<U64>>`): the result borrows what that argument lends, at each call, and no
  more. The caller keeps the argument lent while the result is in use
  (`returns-reference.wy`, `returns-reference-freed.refused.wy`). A closure that gives back
  what it captured there is refused, as rustc refuses it: "this closure gives back what it
  captured, and its result's elided lifetime is its argument's"
  (`returns-captured-elided.refused.wy`).
- **No reference argument** (`fn() -> &U64`, `fn(n: U64) -> &U64`): the result borrows what
  the closure holds, its captures; the caller keeps their sources lent while the result is in
  use, after the closure itself is gone (`returns-captured.wy`,
  `returns-captured-freed.refused.wy`). A closure that holds nothing to borrow from is
  refused: "missing lifetime specifier" (`returns-reference-no-source.refused.wy`).
- **Several reference arguments**: refused, "missing lifetime specifier", as for a function
  (`returns-reference-two-arguments.refused.wy`). A closure declares no lifetimes, so this
  needs a written impl or a function.

A written `call` follows the same rules (`call-impl-elided-self.refused.wy`) and may name a
lifetime of its own type (`impl<'a> fn() -> &'a U64 for Holder<'a>`,
`impl-lifetime-generic-freed.refused.wy`). It does not give back a borrow of `self` itself:
a function value is called through a reference that lasts one call
(`call-impl-borrows-self.refused.wy`).

A function returning a closure gives a compiler-made type, which captures every lifetime of
its parameters, as a Rust 2024 `impl Fn` result does. So the adder is written with no `+ 'a`:

```
fn adder<'a>(by: &'a U64) -> fn(U64) -> U64:
    return fn(n: U64) -> U64: n + *by
```

and the closure, and what it gives, keep `by`'s source lent (`returned-closure-captures.wy`,
`returned-closure-freed.refused.wy`, `returned-closure-result-freed.refused.wy`).

As a bound, a function type's elided result is the call's: `F: fn(&Vec<U64>) -> &U64` is
Rust's `for<'x> Fn(&'x Vec<U64>) -> &'x U64`. Generic code calling `f(v)` gets a result
that borrows `v` and not `f` (`returns-reference-apply.wy`), and the type given for `F`
must give back nothing it holds (`call-lifetime-result-impl.refused.wy`). A bound whose
result is fixed outside the call (`F: fn(&Vec<U64>) -> R`) has the argument free again when
the call returns, so it is given no function value that gives back its argument: "this
function value gives back a reference it is given" (`per-call-result-outer.refused.wy`,
`per-call-result-forwarded.refused.wy`; one that reads a value out of it is given,
`per-call-result-value.wy`), Rust's "implementation is not general enough".


## Closures in generic functions

```
fn start<T: Any + Discard + Measure>(group: &mut TaskGroup<U64>, value: T) -> Bool suspends:
    let held: T = value
    match group.spawn(fn() -> U64: twice(held)):
        ...

fn count_same<T: Any + Eq>(items: &[T], wanted: &T) -> U64:
    return count_where(items, fn(item: &T) -> Bool: item.eq(wanted))
```

A closure in a generic function may name a type or const parameter in a
capture, an argument, a result or the body. Its record is then generic over
the parameters it names, under their own names, and its impl of the call trait carries
their bounds (`sealed type Closure<T>` and `impl<T: Any + Discard + Measure> once fn() -> U64
for Closure<T>`). Each instance of the function has its own instance of the closure, made
when the function's is (src/compiler/instances.rs), as for any generic record and its
methods.

- The parameters a closure names are those of the function it is written in, the impl
  block's included (`impl<T> Shelf<T>` with a method `fn beside<U>`: a closure there may
  name `T`, `U` or both, `closures/generic-method.wy`). It is generic over the ones it
  names and no others, so a closure that names none is the same record it was.
- A parameter named in the bound of one the closure names is named too: a closure that
  names `X` where `X: Extract<C>` is generic over `C` as well.
- Enclosing `where` clauses follow the parameters they mention. Suppose
  `x: &T` and `T: Assoc`. With `where T.Key = U64`, a closure can use
  `fn() -> U64: x.key()`. Without the equality, `T.Key` could be a
  different type. The [capture](../tests/fixtures/closures/where-output-reference.wy)
  can itself have type `&T.Key`.
- In `where for<'a> &'a T: Mark<U>`, using `T` also brings `U` into
  scope. The function still has to supply the right trait input at
  [each call](../tests/fixtures/closures/where-input-false.refused.wy).
  A closure that borrows a local cannot [outlive the local](../tests/fixtures/closures/where-local.refused.wy).
- A [nested closure](../tests/fixtures/closures/where-linked-nested.wy)
  using a length `K` can rely on `K >= M, M >= 21` to establish
  `K >= 21`. The check holds for every permitted pair, even if the
  program only calls the function with one pair.
- A closure made inside another names what the inner one names
  (`closures/generic-nested.wy`).
- Where the closure is made, its record's type arguments are the function's own type
  parameters of the same names (src/compiler/check/resolution.rs, `closure_type`). They
  are given, not inferred, so a closure may name a parameter that is in no captured
  value: `once fn(value: &T) -> U64: weighed(value, k)`, the work of a
  [task that borrows](wasm-borrowed-tasks.md) (`borrowed-tasks/generic.wy`), or
  `fn(n: U64) -> U64: n * T.factor() + by` (`closures/generic-returned.wy`).
- Work that takes over a value of a type parameter gives it up if it is never run, so the
  parameter is bound `Discard` (`closures/generic-no-discard.refused.wy`). Work given to
  `W: once fn() -> R` without `Any` is refused as before
  (`closures/generic-once-copied.refused.wy`).
- `Task.spawn(&allocator, bytes, closure)` takes such a closure: the task's function is
  that instance's own `call_once` (`closures/generic-task.wy`).
- A function that returns a closure naming its type parameters returns that closure's
  record applied to them.
- A parameter lent as a function type (`g: &fn(U64) -> U64`) is captured as any shared
  reference is: the closure is generic over that parameter's hidden type, and holds a
  reference, so it is given to a type parameter not bounded `'static`
  (`closures/captures-callable.wy`); one that captured a capability is refused at the call
  (`captures-callable-not-borrowed.refused.wy`). One taken by value (`f: fn(U64) -> U64`)
  or an `impl Trait` parameter is not captured by a closure.

Fixtures: `closures/generic-once.wy`, `generic-reusable.wy`, `generic-method.wy`,
`generic-nested.wy`, `generic-task.wy`, `generic-returned.wy`, `borrowed-tasks/generic.wy`;
refused: `closures/generic-no-discard.refused.wy`, `generic-once-copied.refused.wy`,
`generic-outside.refused.wy`.

## Work run once: closures that take over what they capture

```
match race(&allocator, 2048, fn() -> (): listen(reader), fn() -> (): nap(clock)):
    Ok(winner): ...
```

A closure whose body moves something it captured (`reader`) takes it over: owners
(a `Socket`, a `Vec`, a record holding them) and capabilities alike are moved into its
record, and it is run once. It implements `once fn() -> R`: `call_once(self)` takes the
record apart into locals of the captured names and runs the body; `discard(self)` gives up
what it took over without running it. Each thing is given up as the end of a scope gives up
a value of its type: a number or a record of numbers needs nothing, an owner has its
`Discard`, and a record that names none is given up field by field (`once-record.wy`).
Where the end of a scope has no way, the type's own method `discard` is called, as `Socket`
has one. A type with neither is not taken over (`once-no-discard.refused.wy`). So what a
closure takes over needs what a declared record of the same fields needs, and no more.
It may hold references too. A `once fn` takes over a `&mut` its body uses, however it uses it:
the caller has what it lends back once the closure is run or given up (`once-mutable*.wy`). A
plain `fn` does not: it is called through `&self`, which gives no `&mut`. Work that may outlive
the call or go to another thread is bounded `'static`, so it holds none. It may take
arguments: `fn(extra: U64) -> U64: total(numbers, extra)` is a `once fn(U64) -> U64`, called
`work.call_once(100)` (`once-argument.wy`); only one with none can be a task's work.
One with no arguments may give back any owned type, not only a number: a
[task group](wasm-task-groups.md)'s work is `fn() -> R` for the group's result type.

- Run as a task's work, such a closure first checks whether its task was told to stop before it
  began (`first_word()`); if so it discards what it took over and runs nothing, so a race given
  up or a shutdown does not start work it only means to stop. The check is in `start_task`,
  the task's function, not in `call_once`: called anywhere else, the closure runs
  (`tasks/cleanup-after-cancel.wy`). A task's work gives nothing back (`once-returns.refused.wy`).
- `Task.spawn(&allocator, bytes, closure)` runs one as a task: the task's function is the
  closure's own `call_once` (`once-task.wy`). If there is no memory, `Err(closure)` gives it
  back, unstarted; `closure.discard()` gives up what it holds.
- A type parameter bounded by `once fn` (`W: Any + once fn() -> ()`, or the parameter
  `work: once fn() -> ()`) is work: it may be
  given authority by value, which its bound shows, and `wasm-caps` reports it through the
  type argument (`race: Clock (in a closure) (through a type argument)`). Generic code may
  start it as a task; each instance runs that closure's own `call_once` (`once-generic.wy`).
- `race` and `both` in the tasks library (docs/wasm-tasks.md) run two such closures as tasks
  and handle a task that cannot be made: `net/timeout-race.wy` is `net/timeout.wy` with the
  31-line racing function down to 8.

- `once fn(...)` is work run once although it takes nothing over: `once fn(world: &Shared<World>)
  -> U64: play(world)`, the work of a [task that borrows](wasm-borrowed-tasks.md). Work may
  take shared references as arguments and give back any owned value, or a shared reference
  an argument lends (`once-parameter-lends.wy`, `view-result-reference.wy`).
- A closure's argument may be a `&mut`, lent for the call (`closures/callable-mut.wy`,
  [`Shared.update`](wasm-shared.md)).

## Callbacks that hold authority

```
fn run_steps(each: &fn(U64) -> (), count: U64):
    for i in 0..count:
        each(i)

fn main(console: Console<Write>):
    let log = fn(n: U64) -> (): console.print_int(n)
    run_steps(&log, 3)
```

A closure may capture a capability that needs no finishing (`Console`, `Dir`, `File<Read>`,
`Clock`, `Rand`, `Env`, `Net`, `Listener`, `Exec`, `SecretStore`): it takes it over, as
a use by value does, and `main` no longer has it (`authority-moved.refused.wy`). Inside the closure
it is reached where it is held, never copied (book: capabilities-narrowing.md, "an
ordinary callback may exercise authority captured by its creator, while exposing only its
narrower callable interface to the receiver"). Design: docs/design-closure-authority.md.

- Such a closure is lent: the receiver takes `&fn(...)` and is given `&log`, so it can call
  the callback but neither copy nor keep it. Handing it over by value to a copied
  parameter (`f: fn(...)`) is refused (`authority-by-value.refused.wy`). A closure's result
  may be `()`.
- Or it is handed over to a type parameter declared `Any` and bounded by a function type
  (`F: Any + fn(U64) -> U64`): the receiver then owns the closure, moved and never copied,
  as work to run once is. `map` and `filter` (`import iter`) take their function this way
  and keep it in the sequence they make (`iterators/adapter-capability.wy`). A closure
  holding a reference to a capability is still refused
  (`views/lent-capability-closure-generic.refused.wy`).
- `wasm-caps` follows it: a generic function holds what its type arguments hold, so
  `run_steps` is reported with `Console<Write> (in a closure) (through a type argument)`,
  and `wasm-caps-diff` lists it as a change for `run_steps` (`closures/authority.wy`; unit
  test `a_callback_carries_its_makers_authority_to_the_receiver`). A trait's method reached
  with a given type reaches that type's own method, so a hand-written callable record is
  followed the same way.
- A `pure fn` takes no lent callback (`authority-pure.refused.wy`) and no function value
  handed over to `F: Any + fn(...)` (`pure/function-value.refused.wy`).
- A `gen fn` may take either; its generator holds the function value and is reported the
  same way (`generators/closure-parameter.wy`; unit test
  `a_generator_holding_a_function_value_reports_its_authority`).
- A `File<Write>` (which must be finished) and owners are not captured
  (`owner-capture.refused.wy`).
