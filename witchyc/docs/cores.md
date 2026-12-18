# Running suspending tasks on several cores

Use `import cores` for independent pieces of work which can pause. A
[local runtime](wasm-task-groups.md) is usually a good fit when every step
needs the previous step's answer. For a blocking call, see
[offload](parallel.md#offloading-from-a-task).

```witchy
import console
import cores
import scheduler
import task_group

fn add_one(n: U64) -> U64 suspends:
    pass()
    return n + 1

fn run(all: &mut Spawner<U64>) -> Result<U64, U64> suspends:
    for n in [19, 21]:
        let input: U64 = *n
        let Ok(handle): Handle = all.spawn(once fn() -> U64: add_one(input)) else Err(refused):
            return Err(1)
    let mut total: U64 = 0
    while all.len() > 0:
        let Ok(pair): (Handle, Ended<U64>) = all.next() else Err(why):
            return Err(2)
        let (handle, ended) = pair
        let Completed(value) = ended else Unstarted:
            return Err(3)
        total += value
    return Ok(total)

fn main(out: Console<Write>, heap: Allocator) -> Result<(), U64>:
    let mut cores: Cores<U64> = Cores.new(&heap, 4)?
    let result: Result<U64, U64> = cores.block_on(once fn(all: &mut Spawner<U64>) -> Result<U64, U64>: run(all))?
    out.print_int(result?)
    return Ok(())
```

The program prints `42` with `--output --allocator`. A suspending function
is called directly. Its signature and the checks on `nosuspend` work just
as they do in a local task.

## Choosing a group

`Cores<R>` uses the same disposable, stored child result type `R` as
`TaskGroup<R>`. The root may return a different type, including `()`.
Each `block_on` creates a new group and waits for its cleanup. Calling
`block_on` from inside a task returns `InsideTask`.

| Call | Where the work runs |
|---|---|
| `all.spawn(work)` | A movable child can resume on another worker at any pause. |
| `all.spawn_pinned(work)` | A child stays on the calling thread with the root and scheduler. It can create a local channel, a `Shared` owner or a borrowing scope. |
| `with_children(&heap, capacity, bytes, work)` | A task opens a group within the current run. It returns to the scheduler thread before entering the group and stays there through its drain. The group's children can run on the team. |

A [nested example](../tests/fixtures/cores/tree.wy) uses both kinds of
parent. The group and its spawner stay local. Only its admitted children
share the team. Within a plain `Runtime`, the same operation runs locally.
Count the parent and all live descendants when sizing the outer runtime.
Use [a borrowing scope](wasm-borrowed-tasks.md) inside pinned code for a
loan that must live until a child finishes.

Both spawn calls return `Result<Handle, NotStarted<W>>`. Refusal gives
back the original closure. A handle belongs to one admission. Use
`finished`, `join`, `try_next`, `next`, `cancel` and `cancel_all` as for a
[task group](wasm-task-groups.md). Completion order is unspecified.
`Unstarted` means that cancellation reached a child before its first
call. The child may otherwise finish and return a value after cancellation.
Leaving the group requests cancellation of outstanding work, waits for the
last step of every child and discards uncollected results. This also happens
on an [early return through `?`](../tests/fixtures/cores/exit.wy).

Cancellation is cooperative. A loop that never pauses, a blocking system
call, or a child that ignores cancellation can keep the whole run open.
A run with no possible local progress returns `Stalled` after cleanup.
An uncollected worker ticket is a real dependency. A native channel
wait counts each team up to its worker count. Jobs queued behind
blocked workers cannot wake them. An independent thread also counts.
A thread waiting for a join cannot send, nor can a scheduler asleep on
internal events. Waking a scheduler makes it a possible producer again,
even before it returns from its wait. See [two runtimes waiting on each
other](../tests/fixtures/cores/quiescent.wy). The check is conservative
when an unrelated thread is busy or blocked on the host.

## What can move

Both forms of spawn move an owned, `'static` closure and result. The
compiler checks their specialized types, including fields behind generic
records, boxes, sums and allocations. For movable work it also checks
the live values in every calling frame at a pause. That includes the
arguments of a suspending expression, loop back edges, implicit cleanup,
trait implementations and recursive calls. A reference inside a movable
task can point to transferable data it owns. The stack stays at the same
address throughout the run.

A local channel, `TaskGroup`, `Shared` value, raw pointer or permission
token cannot cross a pause on a movable stack. An operand evaluated in
the same expression as a pause is checked conservatively. Move local
work into a non-suspending helper, or construct the local value inside
`spawn_pinned`. See the [accepted local values](../tests/fixtures/cores/steps.wy)
and a [refused cleanup](../tests/fixtures/cores/drain.refused.wy).

For HTTP with per-connection state, a movable child can own an accepted
socket and call [`serve_connection`](wasm-http-server.md#independent-connections).
Use `serve` inside a pinned task for a shared state owner.

## Sending values between threads

Use `import thread_channel` and `import channel` for the error types.

```witchy
let made: ThreadChannel<U64> = ThreadChannel.new(&heap, 16)?
let ThreadChannel(sender, receiver) = made
let another = sender.share()
let mut input = receiver
```

A sender can be shared. The receiver has one owner. The capacity is
positive and fixed at creation. The payload must be transferable,
`'static` and disposable even when neither end is passed to a worker.
Each successful send moves one value into the FIFO. A failed send
returns its value to the caller. `len()` on either end is a snapshot.

| Operation | When it cannot proceed |
|---|---|
| `sender.send(value)` | Waits for room. Returns `Closed(value)` or `Cancelled(value)` on close or cancellation. |
| `sender.try_send(value)` | Returns `Full(value)` or `Closed(value)` immediately. |
| `input.receive()` | Waits for data. Returns `Ended` after the last sender leaves and the queue empties, or `Stopped` on cancellation. |
| `input.try_receive()` | Returns `Ok(None)` while empty and open, or `Err(Ended)` after the last sender leaves an empty queue. |

Discarding the receiver closes admission, wakes writers and disposes of
queued values. A writer that already has a slot checks again when it
publishes. If the receiver has closed, the writer recovers its value.
Cleanup runs after unlocking. See [a relay](../tests/fixtures/cores/pipe.wy),
[close and cancellation](../tests/fixtures/cores/ownership.wy) and
[separate runtimes](../tests/fixtures/cores/thread.wy).

## Limits and scheduling

`Cores.new(&heap, width)` uses 64 child slots and 16,384 requested stack
bytes. `Cores.with_limits(&heap, width, capacity, bytes)` accepts a width
of 1 to 32, a capacity of 1 to 4,095 on native or 1 to 1,999 on Wasm,
and a stack size of 512 bytes to 1 MiB in multiples of 16. The root gets
one extra slot. Native stacks have a 64 KiB minimum. A large Wasm group
may need a larger heap. Invalid limits return `BadLimits`.

Width one runs locally. Larger native widths request that many pooled
workers in addition to the calling thread. Failure to start the whole
team returns `NoMemory` and releases partially started workers.
Wasm and [task order tests](../../grimoire/docs/package-tests.md#task-order)
use the calling thread at every width with the same transfer rules.

The scheduler owns all host wait registrations and polls between finite
batches of ready work. Each movable step normally returns to the worker
that last ran it. On `pass()`, a worker puts the task behind the work
already queued on that worker. It can do the same for a single
`ThreadChannel` wait if the channel has already changed. Socket, timer,
key and multiple waits go back to the scheduler.

An idle worker takes half a neighbour's backlog. A worker about to
resume the same task can also take queued work from a neighbour first.
It tries this up to four times per 64 local yields to limit how often
a spare job changes hands. Every 64 yields it checks one other queue
even if its own stays busy, visiting the team in turn. This lets it
pick up jobs queued behind a blocked worker. Tasks on different workers
can run concurrently and have no global turn order.

A busy stack has one outstanding ticket across these turns. Cancellation
marks the ticket. A worker that sees the request returns the paused stack
to the scheduler before the next resume. A running step must still pause
or finish before anyone can collect or reclaim its stack. The
coordinator can run a step itself under [pool pressure](parallel.md#bounds-and-publication)
or to finish a multi-entry wait. Every worker is joined before `block_on`
returns. `submitted()` counts worker steps, including local requeues.
`steals()` counts queued steps taken by other workers. `reported()` sums
task reports. A local run submits and steals zero steps.

The native process shares 16,384 task slots, 16,384 timers and 4,096
thread-channel gates. A scheduler has at most 4,096 native tasks. Each
channel has one mutex, two rings of slot addresses and one preallocated
box per slot. A sender takes an empty slot, writes its value and publishes
the slot. The receiver takes a published slot, moves the value out and
returns the empty slot. Until the first native thread starts, only one
caller can access the rings. From the first launch onward the mutex
protects slot ownership and wake registration, including for channels
created earlier. Moving values, allocation, disposal, signalling and
waiting happen outside it. A waiter registers a numeric epoch.
Publication changes the epoch before signalling. A late poll detects
the change even after gate reuse. Wasm uses a local wait list.

## Checking changes

Run `t/test multicore` after setting up the proof tools. For stress,
`t/test multicore --repeat 100` builds each native program once and
executes it 100 times. The runner checks the answer and that no guest
bytes remain allocated at exit. Add `--pressure` to fill and reuse all
4,096 native channel gates and 4,095 child slots twice, and to check
per-sender ordering with 16 simultaneous senders on both backends. These
extra programs run once each, regardless of `--repeat`.
On a native builder with a release compiler
and no Wasm host, run `python3 scripts/test-multicore.py --native-only`
from `witchyc`. The [Loom suite](../tools/native-loom/src/lib.rs)
uses the production task slots, run queues, handoff, channel queues,
wake epochs and sleeper counts with small tables. It checks that a worker
stealing a task during a yield sees the updated packet. It models the
guest boxes and the operating system's waits.
Set `WITCHY_LOOM_FULL=1` for the longer FIFO search. These models cover
bounded cases. The native tests separately force a real guarded stack to
resume on a different OS thread.
