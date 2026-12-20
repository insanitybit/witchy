# `using`

```
fn key(allocator: &Allocator, word: &String) -> Result<String, U64>:
    using mut letters: Vec<U64> = Vec.with_capacity(allocator, word.byte_len())?:
        for index in 0..word.byte_len():
            match letters.push_mut(allocator, word.byte_or_end(index)):
                Ok(done):
                    continue
                Err(back):
                    return Err(1)
        sort(&mut letters)
        using mut made = String.new(allocator)?:
            for letter in &letters:
                made.push(allocator, *letter)?
            return Ok(made)
```

`using name = value:` (or `using mut name = value:`) binds an owner for the
indented block and discards it on every way out of the block: falling off its
end, `return`, a `?` that hands back an error, `break` or `continue` of a loop
outside the block, and the value a `let x = match` takes when the block ends a
path. Before, each of those paths closed each owner by hand; `key` above was
23 lines with three closes and is 13 with none
(`tests/fixtures/programs/anagrams.wy`).

This is Witchy 1's structured resource (rfcs/0167-easy-and-optimized-design.md,
section 8): disposal is asked for, not an invisible destructor, and every exit
performs exactly one disposition. The disposer is `Discard.discard`, which
`String`, `Vec<T>`, `HashMap`, `Heap` and the JSON tree implement.

## The end of a scope does the same, unasked

A `let`, a `let mut`, a `let Ok(name) = value else`, a `let name = value?`, a match
arm's binding and a parameter taken by value are each disposed of where their
scope ends, as a destructor would be: at the end of the block, at a `return`,
at a `?` that hands an error back, and at a `break` or `continue` that leaves
it. Nothing is written for it.

```
fn total(allocator: &Allocator, count: U64) -> Result<U64, U64>:
    let squares = numbers(allocator, count)?
    let name = String.from_str(allocator, "sum")?
    ...
    if sum > 100:
        return Err(3)
    return Ok(sum + name.byte_len())
```

The rules are the ones below for `using`: an owner handed on is not disposed
of, one handed on in only one branch is disposed of at the end of the other,
and a value a `return` reads is worked out before the disposal. The disposal
is `Discard.discard`, made by the language, so the file need not import where
it is declared.

A type need not say how it is discarded. A record with no `Discard` is taken
apart and each field disposed of in turn, the last first; a sum (`Result`,
`Option`, a type of variants) is disposed of by the variant it holds. A tuple
or other anonymous record is disposed of through its `Discard`, which it has
when each of its fields does ([wasm-tuples.md](wasm-tuples.md)). That
is not done for a type another file seals or one with an invariant, which
says how itself. `let _ = value` disposes of what the value owns, and so
does each field a `let Record(a, b) = value` names
(`cleanup/record-and-sum.wy`).

What differs from `using` is what happens when a disposal cannot be made. A
`using` block refuses the type. A scope's end leaves the value to the rule
for owners, and it is refused where it is left: a `Task`, a file being
written and a socket that reports on close are still ended by a call the
program writes (`tasks/unclosed.refused.wy`, `fs/unfinished.refused.wy`).

`Discard` is the language's trait and needs no import; each library type
carries its own way of it, `Vec` included.

A value nobody names is disposed of where its statement ends: a call left
as a statement, a temporary lent with `&`, a method's receiver, and what a
match arm leaves unnamed (`Ok(_):`, or the `_:` arm)
(`cleanup/temporaries.wy`). A field read from an unnamed owner
(`make().field`) is not: bind the owner first.

An owner that also borrows (a record with a `&` field and a `Vec`) keeps what it
borrows lent until its disposal, on every way out, since the disposal may read
it: [wasm-views.md](wasm-views.md#a-view-that-owns-lent-until-it-is-disposed-of).

`using` is still the way to end an owner before its scope does.
(`cleanup/scope-end.wy`, `cleanup/scope-end-moved.wy`.)

## Handing the owner on

Each exit disposes of the owner exactly once. Where every path to an exit has
moved it away (into a container, to a function, or in the exit itself, as
`return Ok(made)`), that exit discards nothing
(`tests/fixtures/using/handed-on.wy`). `programs/diff.wy` reads lines into a
`using` String and moves each into a Vec before `continue`.

## Conditional cleanup

Where the branches of an `if` or the arms of a `match` differ, one handing the
owner on and another still holding it, the owner is disposed of at the end of
each path that still holds it. Every path then reaches the code after the
`if` or `match` without it, and the exits that follow discard nothing
(`conditional-if.wy`, `conditional-match.wy`). Nothing after the join could
have used the owner: a value moved on some path is refused at any later use.
A path that leaves the function is not given this; its own exit disposes of
the owner. A name that held nothing before the `if` and is given an owner on one
path is the same: it is disposed of where that path ends (`given-on-one-path.wy`).

A `break` that leaves a loop with the owner handed on is such a path too. Each
other way out of the loop, its end and any `break` that still holds the owner,
disposes of it there (`break-handed-on.wy`). What the loop last reads has ended
at a branch that leaves the loop, so a reference read in each round does not keep
its owner there (`break-reference-over.wy`, `break-*.refused.wy`).

No runtime flag records which path ran. The disposal is an ordinary
`name.discard()` call, checked as a move where the path ends, with the loans
and ownership state of that path. It is therefore seen by the authority
report, the trap report, the suspension check and the proofs like any other
call, and a double discard is still refused as a second move.

Two shapes are still refused. A loop that hands the owner on in a round that goes
on to another changes what the next round would find (`conditional-loop.refused.wy`). A move
on only one side of `&&` or `||` has no statement on the other side where a
disposal could go (`some-paths.refused.wy`).

## Which owners are disposed of which way

| Class | Finished by | Examples |
|---|---|---|
| Synchronous disposal | `Discard.discard`, which `using` inserts. The release returns nothing, cannot pause (`discard` is not `suspends`), and uses no capability the owner does not hold. | `String`, a `Vec` of values that own nothing, `Box`, `Option` and `Result` of these, numbers and `Text`. |
| Explicit consuming operation | A call the program writes. `using` refuses the type, since it has no `Discard`. | A `Task` (`close` once finished, `cancel` before), a `Scheduler`, a socket or file that reports on close, a `Vec` of owners (`close_all` or taking each out), anything committed or aborted. |
| Draining scope | A disposer that may pause, resolved by `using` only for scope types and checked as a possible pause at every exit. | Task groups ([tasks](wasm-tasks.md)). |

A record with several owners is opened whole, so there are no partial moves
to clean up after: the pattern names every field, and each named owner is
then moved or disposed of by the ordinary rules.

Synchronous disposal cannot fail. Finalization that can fail is a consuming
operation returning a `Result`, and `settle` in `import cleanup` joins it to
the result of the work: `Failed.Primary(e)`, `Failed.Cleanup(value, c)` or
`Failed.Both(e, c)`. The work's failure is never replaced by the cleanup's,
and a value whose cleanup failed is handed back, not dropped
(`tests/fixtures/cleanup/settle.wy`).

## How

`src/compiler/using.rs` rewrites the block before it is checked: a scope holding
`let name = value`, the body with a `Dispose` before each exit, and one at the
end. The checker resolves each `Dispose` from what it knows of the owner at that
point: still held on every path, `name.discard()`; moved on every path,
nothing; otherwise a refusal. At the join of an `if` or `match` the checker
first settles each `using` owner the paths disagree about ("Conditional
cleanup" above), so an exit sees a disagreement only where no path end could
take the disposal. `for` and `?` inside are written out first, so the early return a `?`
makes is one of the exits. A value that leaves, by `return` or as the value of a branch, is
worked out into a hidden name first, then the owners are discarded, then the name leaves. It does not matter how the value reads an owner: by its name or through a name lent from
it (`leaves-through-lent.wy`). A value that still borrows the owner is refused
(`leaves-kept.refused.wy`).

The rewrite only adds `Dispose` statements; the borrow and ownership checker
checks the result like any other code, so a type without `Discard`
(`no-discard.refused.wy`) or a loan still in use is refused there. The one new
checker rule is how a `Dispose` is resolved, which reads the same ownership
state every other rule reads; it is tested, not proved. A mistake there could
leave an owner undiscarded (a leak, which the end-of-scope check also catches)
or refuse a safe program; it cannot discard a value twice, since the discard
is checked as an ordinary move.

Fixtures: `tests/fixtures/using/` (`paths.wy`, `chosen.wy`, `handed-on.wy`,
`conditional-if.wy`, `conditional-match.wy` run; five refusals), `programs/diff.wy`.
Unit tests in `using.rs` fix where the discards go.

## Not yet

- A `using` binding still needs a name.

## Scopes that drain

A type that implements `Drain` (`import tasks`), `fn drain(self: Self) suspends`, is
disposed of by `drain` in place of `discard`. Its `using` block may then pause at every
exit, and is checked as a pause there: refused in `main`, inside `nosuspend:`, in a
function with a contract, and in a `pub` function whose signature does not say `suspends`.
[Task groups](wasm-task-groups.md) and [task exchanges](wasm-task-exchange.md) are such types.
