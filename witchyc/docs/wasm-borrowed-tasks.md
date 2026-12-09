# Tasks that borrow

A scope whose tasks are lent a reference by the function that opened it.
`import task_group`. Working programs:
[`borrowed-tasks/scope.wy`](../tests/fixtures/borrowed-tasks/scope.wy),
[`borrowed-tasks/late-acknowledge.wy`](../tests/fixtures/borrowed-tasks/late-acknowledge.wy).

```
fn serve(own: &Allocator, world: &Shared<World>) -> Result<U64, U64> suspends:
    let group: TaskGroup<U64> = TaskGroup.new(own, 16, 8192)?
    brand borrowing(group) as opened:
        using mut scope = opened:
            let child = scope.spawn(world, once fn(world: &Shared<World>) -> U64: play(world))
            ...
    // Here every task has ended, and `world` is lent to none.
```

A [task group](wasm-task-groups.md) owns its tasks, and their work owns what it uses. A
`Scope<G, R>` is a group whose tasks may also be lent one `&T` each. The value lent
stays where it is, in the opening function's frame or behind something it holds; the
task reads it there while the opening function is paused.

## The interface

| Call | Effect |
| --- | --- |
| `brand borrowing(group) as name:` | Makes the group the scope of this opening. |
| `scope.spawn(lent, work)` | Starts `work`, a `once fn(x: &T) -> R`, as a task and lends it `lent`, a named `&T`. `Err(NotStarted)` gives the work back. |
| `scope.start(work)` | Starts work that borrows nothing, as `TaskGroup.spawn`. |
| `scope.join(child)`, `scope.next()` | Wait for a task, or for any, and take its result. |
| `scope.try_next()`, `scope.wait_entry()` | Take the result of a task that has finished without waiting, and the entry to pause on for one, as for a group. |
| `scope.cancel(child)`, `scope.cancel_all()` | Tell tasks to stop. They still end through their own code. |
| `scope.finished(child)`, `scope.len()`, `scope.capacity()` | As for a group. |
| leaving the `using` block | Every task is told to stop and waited for, as for a group. |

`once fn(...)` is a closure that is work run once although it takes nothing over with
`move`. What it captures is a number, a Bool, or an owner or capability it moves in.
It does not capture a reference: the one reference a task holds is the one it is lent.
A task that needs two things is lent a record of both.

The opening function may be generic, and the work may name its type parameters: `once
fn(value: &T) -> U64: weighed(value, k)` in a function over `T`, or work that is lent an
`&X` and takes over a `C` where `X: Reads<C>`
([`borrowed-tasks/generic.wy`](../tests/fixtures/borrowed-tasks/generic.wy);
[closures](wasm-closures.md), "Closures in generic functions"). Work may also be a
program's own type that implements `WitchyOnce1<&T, R>`, with type parameters of its own:
the [HTTP server](wasm-http-server.md)'s connections are such work, lent the routes.

## What is checked

The rules are the compiler's. `Scope.spawn` declares `keeps lent`, and every function
that does is held to them at each call.

| Rule | Refused example |
| --- | --- |
| What is lent stays lent, by a shared loan, until the scope is consumed. It is not written, moved, or lent `&mut` meanwhile. | [`write-while-lent`](../tests/fixtures/borrowed-tasks/write-while-lent.refused.wy), [`mutable-loan-while-lent`](../tests/fixtures/borrowed-tasks/mutable-loan-while-lent.refused.wy), [`late-reuse`](../tests/fixtures/borrowed-tasks/late-reuse.refused.wy) |
| A loan taken on one branch holds after the branches meet. | [`write-after-branch`](../tests/fixtures/borrowed-tasks/write-after-branch.refused.wy) |
| What is lent outlives the scope: a value that would go out of scope while the scope is open is refused. | [`lent-inside-scope`](../tests/fixtures/borrowed-tasks/lent-inside-scope.refused.wy) |
| A scope that has lent something is consumed only by its own drain. It is not moved. | [`scope-moved`](../tests/fixtures/borrowed-tasks/scope-moved.refused.wy) |
| What is lent is a named reference, whose loans the compiler already follows. | [`unnamed-loan`](../tests/fixtures/borrowed-tasks/unnamed-loan.refused.wy) |
| In a loop the scope was opened outside of, that reference is bound before the loop, so the value is lent for all of it. | [`loop-binds-inside`](../tests/fixtures/borrowed-tasks/loop-binds-inside.refused.wy) |
| The scope is a variable of the function that calls `spawn`. A helper given `&mut Scope` may call it only if the helper says `keeps` of the same parameter, so its own caller is held to the rules. | [`through-reference`](../tests/fixtures/borrowed-tasks/through-reference.refused.wy) |
| A scope and its handles do not leave their opening, and a handle of one opening fits no other scope. | [`scope-escapes`](../tests/fixtures/borrowed-tasks/scope-escapes.refused.wy), [`handle-escapes`](../tests/fixtures/borrowed-tasks/handle-escapes.refused.wy), [`other-scope-handle`](../tests/fixtures/borrowed-tasks/other-scope-handle.refused.wy) |
| Leaving the block may pause: every rule of a group's draining exit applies. | [task groups](wasm-task-groups.md) |

Accepted, in `scope.wy`: three tasks lent one cell across pauses; a handle used twice
(`Stale`, by the slot's generation); a block left with a task still waiting, and the
value changed by the parent afterwards; a scope inside a scope; one opening run three
times; a helper that says `keeps`.

### `keeps`

```
pub fn spawn<T: Any, W: Any + WitchyOnce1<&T, R>>(scope: &mut Scope<G, R>, lent: &T, work: W) -> ... suspends:
    keeps lent
```

`keeps a, b` in a function's head says that its first parameter, a `&mut`, keeps what
the named `&` parameters lend. At a call, the variable the first argument names takes
on those loans. They end when that variable is consumed, on every path, and not before:
a loan is recorded once and no branch or loop drops it. Any function may say `keeps`;
it only binds its callers further.

## Why it is sound, and what is trusted

**Frames.** A task has a stack of its own, and a paused task's stack is not moved or
reused. A value in the opening function's frame is therefore at one address for as long
as the function has not returned, paused or not. The compiler's rules keep the function
from returning, and the value from ending, while the scope is open.

**Draining.** The scope's drain is a group's: it tells every task to stop and returns
only when each has ended. Cancellation is a request. A task that is slow to stop, or an
operation that must wait for a device to acknowledge, holds the drain, and with it the
loan, for as long as it takes (`late-acknowledge.wy`). Nothing is taken back to meet a
deadline; a task that never stops holds the exit until the run's limits end the program.

**Trusted code.** Two things are not checked by the compiler and are the library's to
get right. They are the trust boundary of this feature.

- `child_lent` in `library/wasm-task-group.wy` makes the `&T` again from an address
  inside the task. Its claim is that the address is live and the value unchanged except
  through itself. The `keeps` rules above are what make the claim true.
- `Scope` must not give up its group without draining it. It has one consuming function,
  `drain`.

The brand closes the remaining gap. Two scopes of one type could be swapped through
`&mut`, which would move tasks into a scope that outlives what they borrow. Scopes of
different openings have different types, and one opening makes one scope.

## Limits

- A task is lent one reference, shared. A task that must change what it is lent is lent
  a [shared cell](wasm-shared.md).
- `T` is a storable value: it holds no capability.
- A reference bound before a `?` in the same block stays lent to the end of that block,
  whatever its last use. Bind the reference after the `?`.
- No contract is stated across a scope: a function with `requires` or `ensures` does not
  open one.
