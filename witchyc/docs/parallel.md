# Tasks, threads and parallel work

Use [tasks](wasm-tasks.md) to wait for several things on one thread.
Use a worker when an operation needs another core or must block without
stopping that thread. Each worker runs ordinary Witchy code with its own
owned input. A team can also lend a slice for a checked interval.

| What the caller needs | Operation | Progress and ownership |
|---|---|---|
| Several suspending computations | [`TaskGroup.spawn`](wasm-task-groups.md) or [`Scope.spawn`](wasm-borrowed-tasks.md) | Cooperative, local to one scheduler. Leaving the group drains its children. |
| One independently running computation | `Thread.try_start` from `import thread` | Success starts a dedicated OS thread. Failure returns the uncalled closure. Consume every successful handle with `join`. |
| Owned work that can run here | `Thread.spawn` or `Thread.inline` | `spawn` can finish the whole call before returning. `inline` always does. Both return a join handle. |
| Concurrent readers or disjoint updates | `Parallel.new` and `team` from `import parallel` | Bounded native workers with an inline fallback. The caller joins synchronously. |
| A task waiting for owned worker output | `Offload.new` and `submit` from `import parallel` | Admission never runs work inline. `wait` suspends the task. The queue retains ownership until collection or drain. |

A successful independent start gives the worker a thread of its own.
A pooled job may wait behind earlier jobs. Neither promises a completion
time. An inline-capable callback must be able to finish without any
further action from its caller. Two jobs in a bounded queue must never
require one another to start. Use `try_start` for a blocking handshake
and handle refusal before waiting for the other side.

## A scoped sum

```witchy
import parallel

fn sum(data: &[U64]) -> U64:
    let mut total: U64 = 0
    for i in 0..data.len():
        total += data[i]
    return total

fn main(out: Console<Write>, allocator: Allocator):
    let values: [U64; 5] = [8; 5]
    let input = values.slice()
    let left = input.part(0, 2)
    let Ok(batch): Parallel<U64> = Parallel.new(&allocator, 2, 2, 4096) else Err(why):
        out.print_int(sum(input))
        return
    brand team(batch) as opened:
        using mut group = opened:
            let Ok(key) = group.spawn(left, once fn(x: &[U64]) -> U64: sum(x)) else Err(back):
                back.work.discard()
                out.print_int(sum(input))
                return
            let right = sum(input.part(2, input.len()))
            let Some(first) = group.join(key) else None:
                unreachable
            out.print_int(first + right)
```

Declare the input before opening the team. `left` is a view of the first
two elements. The team keeps a shared loan of the underlying storage through
its whole lifetime. A branch that might have started a job counts.
Individual joins and refusals do not shorten the static loan. In a loop
with an outer team, bind the reference before the loop. Helpers can
forward the loan using `keeps` on the same named input and a first
parameter of type `&mut Team<G, R>`. See [two fields and a loop](../tests/fixtures/thread/scoped.wy)
and [a helper in a complete program](../benchmarks/witchy/parallel/k-nucleotide.wy).

### Blocking teams

`Parallel<R>.new` takes an allocator, worker count, capacity and transfer
byte budget. It returns `InvalidLimits` for invalid arguments, `NoMemory`
if result storage cannot be reserved, and `InsideTask` from a running task.
Opening a fresh brand ties `Ticket<G>` to this particular team. Use
`parallel.Ticket<G>` when `task_exchange` also supplies a `Ticket`. `using`
runs the team's `Discard` on scope exit. It requests stop, joins every
outstanding worker, discards each untaken result once, releases storage
and closes the pool. This applies on normal fallthrough, `return`, `?`,
`break` and `continue`. A trap terminates execution.

* `group.start(work)` moves a once-only closure in. `group.spawn(input, work)`
  supplies one additional shared slice parameter. Either returns a ticket,
  or `Rejected` with the original work and `Full` or `WrongContext`.
  Once a result slot is available, failed native dispatch computes the
  result inline. `group.len()` includes those results.
* `group.join(ticket)` blocks until publication, removes the result and
  returns `Some(result)`. A copied ticket cannot collect twice. After
  collection a stale join returns `None`, even after slot reuse.
  `group.cancel(ticket)` requests cooperative stop for a live job.
* `group.split(data, at, left, right)` takes a unique slice, checks the
  boundary and uses `split_at_mut`. The callbacks can run concurrently.
  They return an ordered pair. Either half can be empty. An invalid split
  returns both callbacks uncalled with `InvalidRange`. A running task
  receives `WrongContext`.
* `group.chunks(data, size, work)` calls a repeatable function with each
  disjoint mutable chunk and its starting element index. Empty input
  runs no callback. The final chunk may be short. Zero size gives
  `InvalidLimits` and use from a task gives `InsideTask`. The library
  partitions contiguous runs of chunks among at most the available
  workers and the caller. Stack depth depends on width, independent of
  input length. Both update operations join before returning. See
  [the split and chunk tests](../tests/fixtures/thread/chunks.wy).

Run blocking teams outside cooperative tasks. A synchronous `join`
blocks the caller's OS thread, including its scheduler if it has one.
Even an owned handle moved into a task retains this behavior.

## Offloading from a task

Create an `Offload<R>` with the same four arguments. Put it in
`using mut queue = created:` inside a `suspends` function. The queue
implements [`Drain`](wasm-task-groups.md), which can itself pause.
Run the function under `Runtime.block_on` or another stepper that handles
its readiness entries.

1. `queue.submit(retained, work)` returns `Ok(job)` only after native
   admission. On refusal `back.work` is still yours. `WrongContext`
   means no running task, `Stopping` means the current task word requests
   cancellation, `Full` means every result slot is occupied, and `NoWorker`
   covers unavailable workers or exhausted runtime resources. Choose
   whether to retry, dispose of the work or propagate the error. Running
   blocking work on the scheduler as a fallback can stop every task.
2. `queue.try_take(job)` returns `Ok(None)` while pending. A completed
   value is returned as `Ok(Some(value))` exactly once. `queue.wait(job)`
   suspends until it can return `Ok(value)` or observes task cancellation.
   A stale or wrong-queue receipt gives `Err(Stale)`.
3. `queue.wait_entry(job)` gives a host poll entry for `pause_for` or
   `ALSO`. Treat the word as opaque. Readiness stays set until collection.
   A wake grants no ownership. Check again with `try_take` or `wait`.
   A collected entry reads as closed. See [waiting with a timer](../tests/fixtures/thread/readiness.wy).
4. `queue.cancel(job)` sets a cooperative stop request. The job still
   runs once and returns one result. Workers can check `stop_requested()`
   at useful boundaries and release their own resources. A completed
   result observed by `wait` wins over cancellation. If cancellation is
   observed while pending, `wait` signals stop and returns `Err(Cancelled)`.
   The queue still owns the job.
5. On exit the queue signals all pending jobs before waiting for any
   of them. It waits for actual completion even during cancellation,
   discards untaken results and closes the pool. A callback that never
   finishes can prevent shutdown indefinitely. A stop request cannot
   interrupt a blocking system call. Use finite operations or arrange
   for a peer to unblock them.

See [admission and reuse](../tests/fixtures/thread/offload.wy),
[cancellation under a task group](../tests/fixtures/thread/cancel.wy),
[a blocked input worker alongside a timer](../tests/worker-progress/read.wy)
and [cancellation during an unfinished read](../tests/worker-progress/drain.wy).
A fatal worker trap terminates the native program. Represent recoverable
failures in the result type.

## What may cross a worker boundary

A worker callback must be `nosuspend`. Its closure owns its captures.
The compiler checks concrete captures and results after specialization,
including fields, array elements, sum arms, boxed contents and allocation
elements. Ordinary references, raw pointers, permission tokens, task
stacks and raw join handles cannot travel this way. The typed slice
parameter above is the scoped exception. A borrowed result cannot escape.
The same checks apply to forced inline execution and Wasm.

| Declaration in the defining file | Meaning |
|---|---|
| `impl !Move for Node` | The value requires a stable address. The owner of a `Box<Node>` can move while its payload stays put. |
| `impl !Send for Local` | This family belongs on one thread. An owner, wrapper or closure containing it also fails transfer. |
| `impl !Sync for Cell` | A shared worker loan would permit simultaneous access. Exclusive transfer remains possible if the contents allow it. |

`!Send` and `!Sync` apply to the entire named record or sum, including
generic instances. They are negative declarations. There is no positive
annotation that can override a failed structural check. The library
marks scheduler links, task groups, local exchanges, shared cells and
other thread-local owners accordingly. `!Move` alone gives no thread
affinity. See [exclusive cell transfer and an immovable payload](../tests/fixtures/thread/transfer.wy).

Both slice operations require movable, copyable elements. Shared readers
additionally need plain inline data with no interior mutation, capabilities
or owning allocation. Mutable chunks obtain exclusivity from checked
splits. Owned vectors can travel as owned work. Transferable capabilities
can be handed to workers under their usual ownership rules. Authority
to share a console comes from `share`, and thread creation grants no new
file, network or allocator authority. Pooled results must satisfy
`'static + Any + Discard` and the library's ordinary vector storage rules.

Code reachable from worker entries cannot call a trusted foreign function
without a thread-safety contract. The current compiler admits no such
external contracts. It also rejects user code that turns boxes into words
or reconstructs boxes from words in worker call graphs. The standard
library's private address protocols and native runtime remain trusted.
Unchecked foreign code outside the worker can still violate its contracts.

### Worker context

Every entry starts outside the launching task. `first_word()` reads zero
and `memory.in_task()` is false. An inline entry saves and restores the
parent, including a cancellation word, while retaining its stack limits.
A nested inline entry cannot inherit a pooled worker's stop bit. A worker
can drive a separate task, which then observes its own words. Suspended
tasks stay on their original thread.

`Thread.try_start(&allocator, work)` returns `StartFailure` with
`NoThreads` on Wasm or `Unavailable` on native launch failure. The
closure has not run. `Thread.spawn` runs it inline in either case.
`independent()` distinguishes a real dedicated thread from a stored
inline result. `Thread.join` consumes the handle and returns the value.
No dedicated thread detaches. See [a strict launch](../tests/fixtures/thread/strict.wy).

## Bounds and publication

A pool takes 0–32 workers, 1–1024 slots and 1–67,108,864 bytes.
Zero width gives a serial team or an offload queue that refuses work.
Wasm has the same behavior. Native creation can also fall back this way
when the runtime cannot reserve all requested workers. Partially created
pools join their workers before returning. A pooled worker cannot open a
second native pool. Dedicated `Thread` starts are separate from pool limits.

The native process admits up to 32 pooled workers across 32 pools,
1024 live jobs and 64 MiB of charged transfers. Queued, running and
completed but uncollected jobs all count. Each charge covers the larger
of the packed input, the result and one byte, plus the caller's `retained`
estimate on offload. Include additional allocations that a job keeps live
when supplying that estimate. This accounting does not inspect the heap
or cap worker allocations, stacks, result vectors or total process memory.

`stats()` reports native worker count, outstanding jobs, current bytes,
peak bytes, peak queued jobs and submissions. Inline results occupy
library slots only. The runtime initializes the transfer buffer before
queueing and publishes completion under a mutex after the result write.
Collection observes publication before reading or freeing storage.
Generations prevent stale receipts from claiming a reused slot. The
runtime never executes guest work or joins an OS thread while holding
the queue mutex.

The scheduler rechecks completion under the same mutex before sleeping.
With socket waits present it requests at most one millisecond of worker
sleep before checking descriptors again. Native console streams have separate
locks. Blocking socket operations reserve their slot and release the
shared runtime lock during the wait. Concurrent writes can arrive in
either order. Operations on the same stream can still block one another.
This model gives no general nonblocking guarantee for arbitrary host calls.

## Exercising the contract

From `witchyc/`, with the compiler, Wasmtime host and normal proof
configuration available, run the following commands.

```sh
python3 scripts/check-parallel.py "$WITCHYC" "$WASM_HOST" --stress 5
python3 scripts/check-parallel.py "$WITCHYC" --native-only
```

The first command compares both targets, checks admission diagnostics
and effects, and runs native pipe, socket and fatal-trap subprocess tests.
The socket peer waits for timers before connecting and sending each byte.
That exercises blocking accept, descriptor poll and receive while the
scheduler watches a job, a timer and the listener together. `--checked`
and `--off` select native diagnostics. The second command is for a native
builder without a Wasm host. The Rust `worker_runtime` tests cover
capacity, partial creation, cancellation, generation reuse and shutdown.
