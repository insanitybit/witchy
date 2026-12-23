# Tasks

A task runs a function that may pause, on its own stack, until it finishes. Code that pauses
is ordinary sequential code; whatever steps the task decides when it continues. The design
and its reasons are in docs/design-async.md; this is the reference. `import tasks` (and
`import net` for sockets, listeners and timers, `import scheduler` for the runtime that
steps a program's tasks).

Tasks in a `Runtime` interleave on one thread. On native,
[`Cores`](cores.md) can also run independent suspending tasks in parallel.
A movable child may resume on a different worker at a pause. A pinned
child stays with the scheduler. Wasm runs both kinds locally.

Use [workers](parallel.md) to move CPU work or a blocking operation off
the scheduler thread. `Offload.wait` suspends the calling task while the
scheduler keeps stepping other tasks. `Thread.join` blocks that thread.

## Running a program's tasks

```
fn main(listener: Listener, allocator: Allocator) -> Result<(), U64>:
    let mut runtime = Runtime.new(&allocator)?
    return runtime.block_on(fn() -> Result<(), U64>: serve(listener, allocator))?

fn serve(listener: Listener, allocator: Allocator) -> Result<(), U64> suspends:
    while true:
        let Ok(connection): Socket = listener.accept() else Err(error):
            return Ok(())
        ...
```

`main` is ordinary code that never pauses. It makes a `Runtime` and hands it the program's
work with `block_on`; the work runs as a task, and the runtime steps it and every task
started under it until the work finishes. The runtime owns the wait: a task that would
block on a socket, a listener or a timer pauses with a wait entry for it, and the runtime
asks the host which entries are ready (`poll`). No capability is passed to the runtime; an
entry names only what the program already holds ([Task groups](wasm-task-groups.md) has the
table).

`block_on` gives back what the work gave back, `Ok(value)`, or `Err(RunError)` when the
runtime could not run it. The work is a closure `fn() -> R`, and `R` is any value that can
be discarded (`R: Discard`): `()`, a number, a `Result<(), U64>`, an owner, a tuple of
these. In a function
whose errors are numbers, `?` passes a `RunError` on as its number
(`impl From<RunError> for U64`), so `main` above ends with the runtime's failure or with the work's own. The runtime is borrowed: it
runs the next piece of work handed to it, and its memory is given back when its scope ends
(`net/run-typed.wy`).

## Making and stepping one

| | |
|---|---|
| `Task.spawn(&allocator, bytes, work, input)` | A task that will run `work(input)` with a stack of `bytes` (512 to 1 MiB, a multiple of 16). `work` is a function named there (it may be generic) of one owned input with no references, and no `requires`. `Err(input)` when there is no memory. |
| `task.step()` | Runs it until it finishes, `Ok(())`, or pauses, `Err(token)`. Stepping a finished task traps. |
| `task.resume(word)` | `step`, and the pause it continues from returns `word`. |
| `task.cancel()` | Steps with `CANCELLED` until completion, `Ok(sum)`, or a pending wait, `Err(token)`. A fresh task receives `CANCELLED` as its first word. An already finished task gives `Ok(0)`. |
| `task.finished()` | Whether it has finished. |
| `task.close()` | Gives back a finished task's memory; closing one that has not finished traps. A task must be closed. |
| `tasks.close_all()` | Closes every task in a `Vec<Task>` (all finished), then the Vec. |

A `Task` may be kept anywhere, a `Vec` included: its block never moves. It is not a
capability, though it holds what its input held; generic code can move one but not run it.

Cancellation runs the task's own code. Look at the pauses produced
inside one `cancel()` call. Each consecutive pair of plain waits
counts as one reply that led to another wait. Three plain waits in
a row count as two pairs. A report or an `ALSO` token breaks the
pair and leaves the earlier count intact. On the second pair,
the call returns `Err(token)` with the task still paused. Keep the
task alive. A later cancellation or resume can still reach its cleanup.

A call starts with a count and sum of zero. Each `report(value)`
contributes `value % REPORTED` to this call's sum. Addition traps
on overflow. Only the call that finishes returns its sum. In
[these examples](../tests/fixtures/dynamic/cancel-steps.wy), waits
1 and 2, a report of 3, then waits 4 and 5 return `Err(5)`.
The next call sees the report after cleanup. Its sum excludes
the earlier 3.

In [this handler](../tests/fixtures/dynamic/retry.wy), a suspended
call keeps a mutable receiver, a borrowed request and a cleanup value.
With three pauses a single cancellation finishes. With four, it
returns token 4. The next call finishes and runs cleanup once.

## Inside a task

When execution resumes inside a call, statements before that call do
not run a second time. A [loop](../tests/fixtures/tasks/resume-groups.wy)
can keep a mutable reference across the pause. A [parent](../tests/fixtures/tasks/resume-nested.wy)
that steps a child resumes at its own saved position. A
[cleanup](../tests/fixtures/tasks/resume-cleanup.wy) runs once on either
return path and [holds its loan](../tests/fixtures/tasks/resume-cleanup.refused.wy)
until then.

An index call can [pause while reading an array](../tests/fixtures/tasks/array-index-callback.wy).
The value being indexed survives the pause. For an indexed assignment,
the destination and the old value used in a compound assignment survive
a [pause in the right side](../tests/fixtures/tasks/array-index-steps.wy).
[Cancellation](../tests/fixtures/tasks/array-index-cancel.wy) can begin
inside the index itself.

| | |
|---|---|
| `pause(token)` | Ends this step; the next continues here. |
| `pause_for(token) -> U64` | The same, returning the word the next step hands in (0 from `step`; the ready entry from a runtime; `CANCELLED`). |
| `first_word() -> U64` | Before the first pause: the word the first step handed in, `CANCELLED` when the task was cancelled before it began, so its function can give back its input and return. 0 outside a task. A closure that takes over what it needs and gives nothing back checks it itself: cancelled before it began, it discards what it holds and runs nothing (`tasks/cancel-unstarted-closure.wy`). |
| `report(value)` | Hands `value` to the stepping code, which steps the task again at once (`REPORTED + value`). |
| `pause(ALSO + entry)` | "Also wait for `entry`": the stepping code records it and steps the task again at once; a plain token ends the step. |

A function that may pause says so if it is `pub`: `-> T suspends`. `main` never pauses.
`nosuspend:` blocks and `R: Read nosuspend` bounds refuse a pause where one must not happen.
A function with a contract cannot pause or run a task itself.
`memory.pause` never produces a token in the scheduler's class (`SCHEDULER` up to `REPORTED`):
only `memory.ask` does ([Task groups](wasm-task-groups.md)).
`nosuspend` means only that: no pause. It does not mean no other code runs meanwhile; stepping
a task (`task.step()`, `join`) runs that task's code there, without pausing the caller.

## Several at once

| | |
|---|---|
| `join(&mut tasks)` | Runs up to 32 tasks inside the running one until all finish. Woken with an entry, it steps only the tasks waiting on it. |
| `first(&mut tasks)` | Runs them until one finishes, `Ok(which)`; then tells the rest to stop (one round) and waits until they have finished. |

Cancelled, both tell every unfinished task, wait for them to finish, and return
`Err(CANCELLED)`. A task that never winds down holds them up until the run's limits end it.

| `race(&allocator, bytes, a, b)` | Runs two closures that take over what they need (`fn() -> (): listen(reader)`, docs/wasm-closures.md) as tasks until one finishes, `Ok(0)` or `Ok(1)`; the other is told to stop and waited for. `Err(1)`: no memory, and what was not started was discarded. |
| `both(&allocator, bytes, a, b)` | The same until both finish. |
| `TaskSet.new(&allocator, count, bytes)`, `set.add(closure)`, `set.first()` / `set.join()` | Up to 32 closures started together, all or nothing (a 33rd is discarded and the set fails): `add` never hands work back (work that cannot start is discarded), and `first`/`join` then cancel what did start and give `Err(1)` (`tasks/task-set.wy`). |
| `Task.spawn(&allocator, bytes, closure)` | A task running such a closure; `Err(closure)` gives it back unstarted (`closure.discard()`). |

## Sockets, listeners and timers (`import net`)

| | |
|---|---|
| `socket.read(&mut buffer)`, `socket.write(bytes)` | Pause the task until the socket is ready; `Err(Cancelled)` when cancelled. |
| `listener.accept()` | Pauses the task until a connection is waiting, and gives it; `Err(Cancelled)` when cancelled (`net/accept-task.wy`). Code that is not a task waits with `listener.accept_blocking()`; `listener.try_accept()` never waits. |
| `clock.sleep(ms)` | Pauses the task for `ms` or more; `Err(Cancelled)` when cancelled. |
| `clock.timer(due_ms)`, `clock.end_timer(entry)` | A wait entry ready once the clock reads `due_ms`; only a clock makes one. |
| `allocator.share()`, `clock.share()`, `rand.share()` | Another handle, for a task's input; adds no authority. |
| `poll(&mut entries)` | Waits until one of the wait entries is ready, a timer among them is due, or the run's deadline; marks each (`entry_readable`, `entry_writable`, `entry_closed`) and gives how many are ready. It takes no capability, and a `pure fn` cannot reach it (`pure/poll.refused.wy`). A runtime calls it; a program seldom does. |

A poll entry naming no socket, listener or timer of the program reads as closed, so one task's
bad token cannot stop the others.

## Examples

- `examples/echo/tasks.wy`: an echo server, one sequential function per connection, under a
  runtime.
- `tests/fixtures/tasks/`: stepping, `join`, `first`, cancellation, wake words.
- `tests/fixtures/net/`: `run-task` and `run-typed` (`block_on`), `accept-task`, `join`, `cancel`, `cancel-all`,
  `sleep`, `timer`, `timeout` (a read with a time limit from `first`), `client-tasks`, `fair`.

## Tasks a scope owns

`join`, `race`, `both` and `TaskSet` step tasks from the task that made them. A
[task group](wasm-task-groups.md) instead registers its tasks with the scheduler running the
program, holds their typed results, and drains on every exit of its block. A
[channel](wasm-channel.md) carries values one way between tasks; a
[task exchange](wasm-task-exchange.md) carries owned commands and replies between such
tasks and the code that owns state.

## Not yet

- Cancelling a task that has not started runs its function; one that checks `first_word()` first
  does nothing else, one that does not runs to its first pause and is told there.
- `concurrently:` and `first:` blocks: `race`, `both` and `TaskSet` do what they would, as calls.
