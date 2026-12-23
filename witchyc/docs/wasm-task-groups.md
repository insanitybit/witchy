# Task groups and the runtime

A task group is a scope that owns the tasks started in it. The runtime steps every such
task, so a task advances while the one that owns its group waits on something else.
`import scheduler` and `import task_group`. Tasks themselves are in
[Tasks](wasm-tasks.md); the typed exchange between a task and the code that owns state is
in [Task exchange](wasm-task-exchange.md).

For a group of movable and pinned children, see [`Cores`](cores.md).
Keep a `TaskGroup` on one thread. A movable parent opens a nested group
with `with_children`.

For a bounded pool of independent workers, see [offloading from a task](parallel.md#offloading-from-a-task).
The queue owns a job even if a task stops waiting. Leaving its `using` block
waits for actual completion.

```
fn fetch_both(own: &Allocator, one: Source, two: Source) -> Result<U64, U64> suspends:
    using mut group: TaskGroup<U64> = TaskGroup.new(own, 2, 4096)?:
        let Ok(first): Handle = group.spawn(fn() -> U64: fetch(one)) else Err(refused):
            return Err(1)
        let Ok(second): Handle = group.spawn(fn() -> U64: fetch(two)) else Err(refused):
            return Err(1)
        let Ok(a): Ended<U64> = group.join(first) else Err(why):
            return Err(2)
        ...

fn main(listener: Listener, allocator: Allocator) -> Result<(), U64>:
    let mut runtime = Runtime.new(&allocator)?
    return runtime.block_on(fn() -> Result<(), U64>: serve(listener, allocator))?
```

## Running a program's tasks

`main` never pauses. It makes a runtime and hands it its work, which the runtime runs as the
first task; it steps that task and every task registered since, until the work has finished.
The runtime takes no `Listener` and no `Net`: what the tasks wait on reaches it as wait
entries, which it polls together.

| | |
|---|---|
| `Runtime.new(&allocator)` | A runtime for up to 65 tasks at once (the root and 64 children), whose work runs on a stack of 16 KiB. `Err(NoMemory)`. |
| `Runtime.with_limits(&allocator, tasks, stack_bytes)` | Accepts 1 to `scheduler_task_limit()` tasks including the work, with a stack of 512 bytes to 1 MiB in multiples of 16. `Err(BadLimits)` otherwise. |
| `runtime.block_on(work)` | Runs `work`, a closure `fn() -> R` that takes over what it uses, until it finishes: `Ok(what it gave back)`. `R` is any value that can be discarded (`R: Discard`): `()`, a number, a `Result<(), U64>`, an owner. It waits on the sockets, listeners, timers and worker jobs the tasks pause on. When every task waits and nothing of the host's is waited for, nothing can wake one: every task is told to stop and stepped until it has, what the work gave back is discarded, and the result is `Err(Stalled)`. The runtime is borrowed (`&mut`), and runs the next piece of work as it ran this one (`net/run-typed.wy`). From code that is not a task: `Err(InsideTask)` otherwise, the work discarded (`net/run-task-inside.wy`). |
| `runtime.reported()` | The sum of what the tasks of every `block_on` so far reported (`report(value)`). |
| `RunError` | `NoMemory`, `InsideTask`, `Stalled`, `BadLimits`. `impl From<RunError> for U64` gives a number for each (1 to 4), which `?` calls in a function whose errors are numbers: `Runtime.new(&allocator)?` in a `main` that returns `Result<(), U64>`. |
| `Discard` | A runtime's memory is given back when its scope ends. No task is left then: a runtime waits in `block_on` and nowhere else. |
| `pass()` | Yields to the tasks already queued in this runtime. A movable [`Cores`](cores.md) task goes to the back of its worker’s queue. |
| `wait(key)`, `waiter(key)` | Waits for `key`, a number below 2^48 (an address the waiter owns, by convention), to be raised: the wait is a `Waiter` in the task's own frame ([the wait queue](wasm-scheduler-waiters.md)). |
| `Asker.new(&allocator)` | What a task asks its scheduler through: an owner, given back when its scope ends. `asker.key()` is a number no other live asker has. |
| `raise(&asker, key)` | Steps every task waiting on `key`. A key raised while nobody waits is remembered for the waits that begin among the steps it was raised in. |
| `runtime_room(&allocator)` | (`import task_group`) How many more tasks the scheduler stepping this task can step. The requests that name a task's core by its address (`ask`, `core`, `core_fill`, `core_finished`, `core_end`) are `pub sealed fn`: the standard library's task groups make them, and no program can ([sealed functions](wasm-modules.md#functions-a-package-keeps-to-itself)). |

Rules the scheduler keeps:

- A task is registered under a slot and the slot's generation. A step queued for a
  registration that has ended is dropped, whoever holds the slot now.
- A round steps what is queued when it begins. It reclaims consumed entries even if more work is always ready. When those steps raised a signal, it
  steps what they queued as well, and once more after that, before it waits on the host
  again: a task woken by another's signal goes on, and the one it wakes in turn, with no
  poll between (a request read, applied by the task that owns the state, and answered).
  What is queued after that waits for the next round, so tasks that wake each other
  without end do not keep the host from being asked.
- When [two host entries are ready](../tests/fixtures/cores/winner.wy)
  in one poll, the first ready entry in registration order wins. Other
  answers from that wait expire before the task starts its next step.
  A join can still have a key wake for a different child in the queue.
- A wakeup carries no meaning of its own. Every wait in these libraries reads the state it
  waits for after waking and waits again if it has not changed.
- A task being cancelled is handed `CANCELLED` on every resume until it finishes.
  Ordinary key waits made during cancellation queue the task for another turn.
  Drains still wait for actual completion, as do explicit host waits during cleanup.
- A task that reports 1024 times in one turn is queued behind the others, and keeps what
  it already waits on (`net/parked-keeps-waits.wy`). A wakeup queued for it before it was
  parked is handed to the pause that ends its step, not to the report it goes on from
  (`waiters/join-parked.wy`).
- `scheduler_task_limit()` returns 4096 on native and 2000 on Wasm. A native
  process shares its 16,384 live task slots across all schedulers and direct spawns.
- A host poll takes at most 8193 entries on native and 4096 on Wasm, including
  one reserved scheduler entry. After reclaiming spent entries, a wait that
  would exceed the limit resumes as if its entry had closed.

A runtime is made of a `Scheduler`: the table of tasks, what each waits for, and the queue
of those to step. Code that steps tasks itself, a round at a time, holds one:

| | |
|---|---|
| `Scheduler.new(&allocator, limit)` | A scheduler for up to `limit` tasks at once (1 to 4096 on native, 1 to 2000 on Wasm). |
| `scheduler.start(&allocator, task)` | Takes a task over and queues its first step. `Err(task)`: no memory, or at the limit. |
| `scheduler.step_ready(&allocator)` | One round: waits until something a task waits for is ready, or the run's deadline, and steps every task that is ready or queued. While tasks are queued it does not wait. With nothing of the host's to wait for it does not ask the host: tasks that wait only on each other are stepped without a poll. |
| `scheduler.idle()` | Whether nothing can happen: no task is queued and nothing of the host's is waited for. |
| `scheduler.len()`, `scheduler.finished()`, `scheduler.reported()` | Tasks not yet finished; tasks of its own that have; the sum of what tasks reported. |
| `scheduler.cancel_all(&allocator)` | Tells every task to stop, as a shutdown does. |
| `scheduler.close()` | Gives back its memory. `Err(the scheduler)` while a task has not finished. |

A task reaches the scheduler with `memory.ask`, a pause whose token names a request by the
address of a box the task gives up for the call. No other pause can produce a token of that
class: one that tries loses a bit and is read as a wait on an entry no host has
(`task-groups/forged-token.wy`). `join`, `first`, `race`, `both` and `TaskSet`
step their tasks themselves and are not schedulers: a task they step that asks is left
unanswered, and a group in it starts nothing (`NoScheduler`).

## A group

| | |
|---|---|
| `TaskGroup.new(&allocator, capacity, bytes)` | A group for up to `capacity` tasks at once, each with a stack of `bytes`. `Err`: no memory. |
| `group.spawn(work)` | Starts `work`, a closure `fn() -> R` that takes over what it uses. `Ok(Handle)`, or `Err(NotStarted)`: a record of `why` (`Full`, `NoMemory`, `NoScheduler`, `AtLimit`) and `work`, the closure unstarted. |
| `group.join(handle)` | Waits until that task has finished and takes its result: `Completed(R)`, or `Unstarted` when it was told to stop before it began. `Err(Stale)`: the result was already taken. `Err(Cancelled)`: the task waiting was told to stop. |
| `group.next()` | Waits until some task has finished and takes its result, with its handle. Both collection methods scan in rotation. `Err(Empty)`: the group holds none. |
| `group.try_next()` | Takes the result of a task that has finished, with its handle, without waiting. `None`: none has finished since the last was taken. |
| `group.wait_key()` | The key raised when a task of the group finishes: for an owner that waits for other things too (`let mut node = waiter(group.wait_key())`, `node.also()`) and looks with `try_next` when it is stepped. |
| `group.finished(handle)` | Whether `join` would not wait. |
| `group.cancel(handle)`, `group.cancel_all()` | Tells a task to stop: its pauses return `CANCELLED` from then on. It stays in the group until it finishes, and its result is still taken. |
| `group.len()`, `group.capacity()` | Tasks held (running, or finished with a result not yet taken), and the most it holds. |
| `group.close()` | Gives back a group that holds no task; `Err(the group)` otherwise. |
| `runtime_room(&allocator)` | How many more tasks the runtime stepping this task has room for: what code that will hold a known number of tasks at once checks before it begins, as the [HTTP server](wasm-http-server.md) does. `Err(NoScheduler)`: nothing stepping this task is a runtime. `Err(NoMemory)`. |

The result type is disposable (`R: Discard`). A result is taken once: by `join`, by
`next`, or by the exit of the block, which disposes of it. A handle is a slot and a fresh generation unique across groups. A foreign handle is stale. The slot is used again only after its result was taken, under a new
generation, so a handle kept past that names nothing (`Stale`), and a task that finished
before anyone waited is still found by a later `join`.

## Leaving the block

A group is opened with `using`, and cannot be dropped any other way: the block's exit
drains it. Every task still running is told to stop, the exit waits until each has
finished, and the results nobody took are disposed of. Nothing of the group is released
while one of its tasks can still run. This holds for every exit: the end of the block,
`return`, `?`, `break` and `continue`.

The wait may pause, so each exit of the block is a place the function may pause, and the
checks for a pause apply there:

| Where the block is | Result |
|---|---|
| In a function that says `suspends` | Accepted. |
| In a `pub` function that does not | Refused: its signature must say so (`task-groups/exit-unsaid.refused.wy`). |
| Inside `nosuspend:` | Refused (`exit-in-nosuspend.refused.wy`). |
| In a function with a contract | Refused: other tasks run during the wait, and a contract says nothing of them (`exit-in-contract.refused.wy`). |
| In `main` | Refused: `main` never pauses (`exit-in-main.refused.wy`). |

What is alive across the exit is checked as across any pause. A type is drained this way
when it implements `Drain` (`import tasks`): `fn drain(self: Self) suspends`. `using`
calls `drain` in place of `discard` for such a type.

A task that never stops when told holds the exit up until the run's limits end it. A task
that opens a group of its own drains it before it finishes, so an outer exit returns only
when everything below it has (`task-groups/nested.wy`).

## What is unchecked

Two operations turn a box into the word of its address and back, `memory.box_into_word`
and `memory.box_from_word`, and `memory.ask` gives one up as a pause token. The scheduler
and the group use them to share a task's core and a request between the task and the code
stepping it, and the result cell of a task that may move between threads. The result cell of
any other task has a counted owner, which the ownership rules check. The two operations are trusted as raw pointers are: nothing checks that a
word names a live box of the type asked for. So the compiler refuses them outside the
standard library.

## Borrowing from the caller

Use a [scope](wasm-borrowed-tasks.md) to lend data to a child or to distinguish
the handles of different openings at compile time. Its `start` also accepts owned work.
