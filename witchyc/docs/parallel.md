# Tasks, threads and parallel work

Use [tasks](wasm-tasks.md) to wait for several things on one thread.
Use [`Cores`](cores.md) for suspending tasks that may resume on different workers.
Use a worker when an operation needs another core or must block without
stopping that thread. Each worker runs ordinary Witchy code with its own
owned input. A team can also lend a slice for a checked interval.

| What the caller needs | Operation | Progress and ownership |
|---|---|---|
| Several suspending computations | [`TaskGroup.spawn`](wasm-task-groups.md) or [`Scope.spawn`](wasm-borrowed-tasks.md) | Cooperative, local to one scheduler. Leaving the group drains its children. |
| Independent suspending tasks | [`Spawner.spawn` and `spawn_pinned`](cores.md) | One group drains both kinds of task. Movable work can resume on a different worker. |
| An owned FIFO across threads | [`ThreadChannel.new`](cores.md#sending-values-between-threads) | One receiver, shared senders and bounded storage. |
| One independently running computation | `Thread.try_start` from `import thread` | Success starts a dedicated OS thread. Failure returns the uncalled closure. Consume every successful handle with `join`. |
| Owned work that can run here | `Thread.spawn` or `Thread.inline` | `spawn` can finish the whole call before returning. `inline` always does. Both return a join handle. |
| Concurrent readers or disjoint updates | `Parallel.new` and `team` from `import parallel` | Bounded native workers with an inline fallback. The caller joins synchronously. |
| Repeated passes over shared data | `Parallel.map_shared` | Reuse workers and owned results. All jobs join before the next pass. |
| A task waiting for owned worker output | `Offload.new` and `submit` from `import parallel` | Admission never runs work inline. `wait` suspends the task. The queue retains ownership until collection or drain. |

A successful independent start gives the worker a thread of its own.
A pooled job may wait behind earlier jobs. Neither promises a completion
time. An inline-capable callback must be able to finish without any
further action from its caller. Two jobs in a bounded queue must never
require one another to start. Use `try_start` for a blocking handshake
and handle refusal before waiting for the other side.

## Reusing workers across passes

Call `pool.map_shared(input, &mut items, work)` directly on a mutable
`Parallel<R>`. The callback takes the same shared slice, the item's
zero-based index and ownership of one `R`. It gives back an `R` for
that position. Items can own reusable buffers. The input must permit
sharing, and items and callback captures must permit transfer to workers.
The callback cannot suspend or depend on another job being scheduled.

Each pass submits from the last index to the first. Completion order is
unspecified. The pool replaces the entries in index order, joining all
jobs before releasing the loan. The caller can then modify the input,
start another pass, convert the pool into a team or discard it.
Wasm, zero workers and rejected worker submissions run the work inline.

Empty input to the callback is allowed. An empty item vector makes no
calls. An item count greater than the pool capacity returns
`Err(InvalidLimits)`, and a call inside a task returns `Err(InsideTask)`.
Both checks precede any transfer. The pool uses the existing queue and
the vector's vacant slots, so it needs no new result storage per pass.
The [reuse tests](../tests/fixtures/thread/map-shared.wy) exercise owned
buffers, inline execution and rejection.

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
* `group.join_next()` returns `None` on an empty team. Otherwise it waits
  for any one job and returns `Some(result)`. Include an identifier in the
  result if you need to associate it with an input. Ready slots are scanned
  in rotation. A result collected this way invalidates its ticket. The
  team retains all its slice loans until scope exit. Use this operation
  to replenish a bounded set of jobs as soon as one finishes, even when
  an earlier submission takes longer. See the [completion tests](../tests/fixtures/thread/completions.wy).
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

A blocking worker starts outside the launching task. `first_word()` reads zero
and `memory.in_task()` is false. An inline entry saves and restores the
parent, including a cancellation word, while retaining its stack limits.
A nested inline entry cannot inherit a pooled worker's stop bit. A worker
can drive a separate task, which then observes its own words. Local
tasks stay with their scheduler. A [movable task](cores.md#what-can-move)
keeps its stack and suspension words when it changes workers.

`Thread.try_start(&allocator, work)` returns `StartFailure` with
`NoThreads` on Wasm or `Unavailable` on native launch failure. The
closure has not run. `Thread.spawn` runs it inline in either case.
`independent()` distinguishes a real dedicated thread from a stored
inline result. `Thread.join` consumes the handle and returns the value.
No dedicated thread detaches. See [a strict launch](../tests/fixtures/thread/strict.wy).

## Bounds and publication

A blocking team reserves one 64-bit wait entry per slot during creation.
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

Each pool has a FIFO per worker and one condition variable. Idle workers can
take half another worker's pending jobs. The first job in an empty pool
wakes one worker. If more than one job is waiting when that worker wakes,
it signals the next worker before running its own job. Up to the pool's
width, jobs can all start before any one finishes. Closing the pool wakes
all remaining sleepers.

Collectors and timed polls register under the same mutex before sleeping.
A completion wakes all registered waiters. A result stays ready until
collection even if there was no one to wake.

For inputs and results up to 64 bytes the runtime uses storage in the
reserved job slot. The 1024 slots together reserve 64 KiB of static
address space for these buffers. Larger transfers use the heap. Both
paths pay the same logical charge until collection.

## Native event I/O

Use `listener.accept()`, `net.connect_async(address)`, `socket.read(buffer)`
and `socket.write(bytes)` inside a task. Use `try_accept`, `try_read` and
`try_write` to drive an explicit loop. A readiness indication means the
caller should retry. Reads can return fewer bytes than requested, including
zero at EOF. Use `read_exact_async` to wait for a full buffer.

Native `only`, `connect` and `connect_async` each pass the whole address
to the runtime in one call. Concurrent users of grants for the same
endpoint cannot mix their addresses. Each dial checks the endpoint against
the `Net` grant, including any narrowing by `only`.

`connect_async` is native-only. It tries the numeric
answers prepared at launch in order. A pending TCP connection waits for
writability or failure, with a five-second timeout per answer. Only the
owner consumes the socket error. A cancelled task closes the pending
descriptor and returns `Err(Cancelled)`. See [the dial and cancellation
example](../tests/event-io/connect.wy). Synchronous `connect` and blocking
library protocols can still occupy the calling thread.

The [event driver](../runtime/native/net_reactor.rs) uses level-triggered
kqueue on macOS and epoll on Linux. It merges duplicate interests, keeps
registrations across waits and reports results in the original entry slots.
An unchanged set of established sockets needs one validation pass and
updates only the ready entries. While the poller sleeps, a change to a
socket generation, dial attempt or group wakes it to recheck the set. The public array API still takes
work proportional to the number of entries. Overlapping waits own separate
kernel queues. One idle queue is retained for reuse.

The scheduler uses the earliest timer or pending dial deadline to limit
the wait. With sockets and worker jobs together, it registers a wake handle
and rechecks job completion under the publication mutex before sleeping.
A completing worker signals the queue through a user event on Darwin or
an eventfd on Linux. Worker-only waits use a condition variable. The
scheduler releases the network lock while sleeping and rechecks handles
after waking. Transfers reserve the socket and release its table lock
before entering the kernel. Under descriptor pressure the driver can fall back to
`poll`, rechecking concurrent activity at most 10 ms apart when threaded.
The ordinary path needs no periodic worker polling.

## File work from tasks

Import `async_fs`, `fs`, `parallel` and `tasks`. Create a `FilePool` in
a suspending function and keep it in a `using mut` scope. A pool reuses
the workers and limits of `Offload`. Regular file operations may sleep
in the OS. The worker owns the operation while the
scheduler continues to step other tasks.

```witchy
import async_fs
import fs
import parallel
import tasks
import vec

type CopyError:
    PoolFailed(PoolError)
    CopyFailed(AsyncFsError)

fn copy(heap: &Allocator, input: &Dir<Read>, output: &Dir<Write>) -> Result<U64, CopyError> suspends:
    let Ok(made) = FilePool.new(heap, 2, 4, 1048576) else Err(why):
        return Err(PoolFailed(why))
    using mut files = made:
        let Ok(data) = files.read(input, "in", 200000) else Err(why):
            return Err(CopyFailed(why))
        let result = files.write(output, "out", data.as_slice())
        data.close()
        let Ok(count) = result else Err(why):
            return Err(CopyFailed(why))
        return Ok(count)
```

| Operation | Contract |
|---|---|
| `FilePool.new(heap, workers, capacity, budget)` | Returns a pool or `PoolError`. The limits and `stats()` fields match `Offload`. With zero workers, including Wasm, a valid request from a running task returns `FileRefused(NoWorker)`. |
| `read(dir, path, limit)` | Suspends until EOF. Returns an owned `Vec<U8>` or `FileError(TooLarge)` if more than `limit` bytes were available. Close the returned vector. |
| `write(dir, path, bytes)` | Suspends through staged replacement and returns the number of bytes written. Preserves the directory capability's publication rules. |
| `start_read`, `start_write` | Use the same arguments and return a `Job`. Submit several requests before waiting to overlap them. A submitted request owns its path, a handle with the same directory rights and a copy of any source bytes. |
| `wait_entry(job)`, `try_take(job)`, `wait(job)` | Use the entry with `pause_for` or `ALSO`. Polling preserves the result. Collect once with `try_take` or suspending `wait`. Results are `FileBytes(bytes)` or `FileWritten(count)`. |
| `cancel(job)` | Requests cooperative stop. The job still belongs to the pool until collection or drain. |

Budget for the path, the entire read limit or write payload, and the
closure and result layouts. Admission can also fail for lack of memory
or directory handles. A worker keeps its charge until collection. A read
allocates the requested limit on the worker. Submission copies write
data on the caller, so bound individual requests as well as the queue.

A worker checks for stop between chunks. It abandons an unpublished
write when it observes stop. Once publication has started, cancellation
cannot undo it. `FileStopped` means the operation observed stop.
`FileWait(Cancelled)` means the waiting task was cancelled and the
operation may still complete. A stale receipt gives `FileWait(Stale)`.
Leaving the scope drains outstanding work and disposes of uncollected
results. Drain may have to wait for an OS operation to return.

See [the file tests](../tests/event-io/files.wy) for overlapping requests,
refusal, cancellation and ownership. Native console streams have separate
locks. The runtime serializes namespace changes and complete appends.
Concurrent writes can arrive in either order.

## Exercising the contract

From `witchyc/`, with the compiler, Wasmtime host and normal proof
configuration available, run the following commands.

```sh
python3 scripts/check-parallel.py "$WITCHYC" "$WASM_HOST" --stress 5
python3 scripts/check-parallel.py "$WITCHYC" --native-only
python3 scripts/check-event-io.py "$WITCHYC" "$WASM_HOST" --stress 3
```

The event I/O check exercises kernel readiness on the current host,
mixed timers and completions, file publication, and target-specific refusals.
The first command compares both targets, checks admission diagnostics
and effects, and runs native pipe, socket and fatal-trap subprocess tests.
The socket peer waits for timers before connecting and sending each byte.
That exercises blocking accept, descriptor poll and receive while the
scheduler watches a job, a timer and the listener together. `--checked`
and `--off` select native diagnostics. The second command is for a native
builder without a Wasm host. The Rust `worker_runtime` tests cover
capacity, partial creation, cancellation, generation reuse and shutdown.


To measure native loopback I/O, run
`python3 scripts/bench-native-io.py "$WITCHYC" --output results.json`.
The [driver](../scripts/bench-native-io.py) reserves the host through MBX
and needs Go for its load generator and reference server. It compares
the explicit event loop and the task server at up to 2,048 connections,
including an eight-active case. The client checks the connection and
round in each reply. Client latency and throughput start after a readiness
probe. Server CPU time includes launch, accept and teardown. A separate
measurement wakes a scheduler waiting for both a listener and a worker.
