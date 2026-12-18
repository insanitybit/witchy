# HTTP server

An HTTP/1.1 server over a granted `Listener`. `import http_server`. `serve` is a function
that pauses: it runs in a task of the program's [runtime](wasm-task-groups.md), beside
whatever other tasks the program has. One piece of state is owned by the code that calls
`serve`. Each connection is a task that reads a request, makes an owned command from it,
hands the command over, and writes the owned reply it gets back. The state is never lent
to a connection's task. The owner applies one command at a time. Working programs include
[`examples/pengi/pengi.wy`](../examples/pengi/pengi.wy) and
[`examples/http/users.wy`](../examples/http/users.wy). The `User` type of the second is in
[`examples/http/user.wy`](../examples/http/user.wy), shared with the
[client example](wasm-http-client.md).

```
type Command:
    Show(U64)
    Add(NewUser)

impl Extract<Command> for Routes:            // in the connection's task
    fn extract(self: &Routes, request: &Request, allocator: &Allocator) -> Result<Command, Direct>:
        if (*self).show.matches(request):
            let id: U64 = request.param(&(*self).show, "id", allocator)?
            return Ok(Show(id))
        if (*self).add.matches(request):
            let new: NewUser = request.json(allocator)?
            return Ok(Add(new))
        return Err(not_found())

impl Apply<Command> for Store:               // in `serve`'s task, with the state lent
    fn apply(self: &mut Store, command: Command, reply: &mut Reply, allocator: &Allocator):
        match command:
            Show(id):
                match find(&(*self).users, id):      // Result<&User, NotFound>
                    Ok(user):
                        reply.json(user)             // copied while the loan lasts
                    Err(missing):
                        reply.send(missing)
            ...

// The server's task: it owns the routes and the state, and lends them to `serve`.
fn run(console: Console<Write>, listener: Listener, allocator: Allocator, clock: Clock) -> Result<(), U64> suspends:
    ...
    let mut state = Store.new(&allocator)?               // made once
    let served = serve(&listener, &allocator, &clock, &routes, &mut state, limits())
    ...

fn main(console: Console<Write>, listener: Listener, allocator: Allocator, clock: Clock) -> Result<(), U64>:
    let mut runtime = Runtime.with_limits(&allocator, 65, 65536)?
    return runtime.block_on(fn() -> Result<(), U64>: run(console, listener, allocator, clock))?
```

## Running it

```
pub fn serve<C: Any + Discard, X: Any + Extract<C>, S: Any + Apply<C>>(listener: &Listener, allocator: &Allocator, clock: &Clock, routes: &X, state: &mut S, limits: Limits) -> Result<Served, ServeError> suspends
```

`main` makes the runtime and hands it the program's work with `block_on`; the work calls
`serve`, or starts a task that does and others beside it
([`http-server/under-runtime.wy`](../tests/fixtures/http-server/under-runtime.wy) runs a
server and its client as two tasks of one runtime). `serve` borrows everything it is
given. The listener, the allocator, the clock, the routes and the state belong to the task
that calls it, are in use until it returns, and are that task's again afterwards: the
examples print from the state once the server has stopped. A closure handed to `block_on`
takes over what it uses and borrows nothing of `main`, so what the server uses is moved
into the work, or made there.

`Runtime.new` reserves 65 task slots, one for the root and 64 for the
default connection limit. It requests a 16 KiB root stack. Use explicit
limits for additional tasks or a larger root stack as shown above. On Wasm,
[size the heap](#limits) for the number of simultaneous connections.

- **Tasks.** Each connection is a task of the runtime, and `serve` runs in one. Make the
  runtime with `Runtime.with_limits(&allocator, tasks, stack_bytes)`, where `tasks` is
  `limits.connections`, plus one for the task that calls `serve`, plus the program's other
  tasks. `serve` asks the runtime how many more tasks it can step before it accepts
  anything, and returns `Err(RuntimeTooSmall)` when that is fewer than
  `limits.connections`. Reserve one task for `serve`. This leaves at most 4095
  connections on native and 1999 on Wasm. Other tasks also take places.
  A connection that arrives when the runtime is full receives 503.
- **Stack.** `apply` runs in the task that calls `serve`, on its stack. When that task is
  the runtime's work, its stack is the runtime's `stack_bytes`; the examples give it
  64 KiB. A connection's task has `Limits.stack_bytes` (32 KiB), which `extract` runs on.

| `ServeError` | |
| --- | --- |
| `BadLimits` | A limit is zero, `connections` reaches `scheduler_task_limit()`, `queue` is past 4096, or `head_bytes` is under 64. |
| `ServeNoRuntime` | Nothing stepping the calling task is a runtime. |
| `RuntimeTooSmall` | The runtime has room for fewer tasks than `limits.connections`. |
| `ServeNoMemory` | No memory to start. |

`Served` and `ServeError` implement `Discard`, so either can be what a runtime's work
gives back.

## The three phases of an exchange

1. **Read and extract, in the connection's task.** The task reads what the socket has
   without blocking, pauses until there is more, and feeds the bytes to the incremental
   request framing of [HTTP](wasm-http.md). When a request is whole, `extract` makes an
   owned command from it. `Err(Direct)` is an answer given on the spot: a refusal (400,
   404, 405) or a route that needs no state. Such a request never reaches the state.
2. **Apply, in `serve`'s task.** `serve` takes commands one at a time, in the order they
   were handed over, and calls `apply` with exclusive access to its state.
   The compiler rejects an implementation that pauses. Other workers can
   keep running. `apply` has no socket. Its `Reply` is owned text with a byte limit.
3. **Write, in the connection's task.** The task writes the reply, pausing while the
   socket takes no more.

A client that is slow to send or slow to read holds up its own task and nothing else.

## Independent connections

When each connection has its own state, accept the socket yourself and
move it into a child of [`Cores`](cores.md). Call
`serve_connection(socket, &heap, &clock, &routes, &mut state, bounds)`
there. The task reads, applies and writes in order. Different connections
can run on different workers. [A complete example](../tests/fixtures/cores/http.wy)
serves two clients with separate counters.

This call consumes the socket and closes it on every return. On success it
returns the number of answers, including direct responses. It uses the
same HTTP framing, byte limits and exchange deadline as `serve`. An
`exchange_ms` of zero or a `head_bytes` below 64 returns `Err(BadLimits)`.
The caller bounds admission and chooses the stack size. The `connections`,
`queue` and `stack_bytes` fields have no effect on an accepted socket.
`reply.stop_server()` and the `requests` command limit close this connection
after its last reply. The listener stays with the caller. To serialize
updates to one shared state, use `serve`.

## Requests

`Route.get("/users/{id}")`, `.post`, `.put`, `.delete`, or `Route.new(method, pattern)`
makes a route. A `{name}` stands for one whole segment. A pattern is checked when the
route is made (`RouteError`), and `check_routes(&[Route])` refuses two routes that some
request would match both, naming their places: call it once at startup.

`route.matches(&request)` compares the method and the path's segments. The query is not
part of the path. Dispatch is the `if` chain in `extract`, in the order written: it is
ordinary code, statically dispatched, and the compiler checks that every route's command
is handled by `apply`'s `match`.

| Call | Gives |
| --- | --- |
| `request.param(&route, "id", allocator)` | The segment at `{id}`, percent-decoded and converted by `PathParam`. `Err`: a 400 `Direct`. |
| `request.json(allocator)` | The body, parsed and converted by `FromJson` ([JSON](wasm-json.md)). `Err`: a 400 `Direct`, or 503 with no memory. |
| `request.method()`, `target()`, `path()`, `query()`, `header(name)`, `body()` | Spans of the request, valid while `extract` runs. |

`PathParam` is implemented for `U64` (decimal digits only, no overflow) and `String`
(UTF-8). A program implements it for its own types: `from_segment(segment, allocator) ->
Result<Self, ()>`. A percent sign not followed by two hex digits is a 400.

A command is owned: it holds nothing of the request's buffers. It implements `Discard`,
which runs when a command is withdrawn before it is applied.

For a type implementing `ReadJson` and `Discard`, use
`request.json_direct(&allocator)` to decode a UTF-8 body in source order.
It uses the same error mapping as `request.json`. See
[direct typed decoding](wasm-json.md#direct-typed-decoding).

## Replies

`apply` writes its answer into `reply`:

| Call | Effect |
| --- | --- |
| `reply.text(&str)`, `reply.string(&String)`, `reply.number(U64)` | Appends to the body. |
| `reply.json(&value)` | Appends the value's JSON by `ToJson`, and sets `application/json`. |
| `reply.send(value)` | Answers with an owned value by `Respond`. |
| `reply.set_status(code)`, `reply.set_kind(text)` | The status (200 unless set) and content type. |
| `reply.stop_server()` | `serve` returns once this reply is on its way. |
| `reply.ok()`, `reply.len()`, `reply.status()` | What it holds so far. |

`Respond` is implemented for `Text`, `String`, `Direct`, `JsonBody<T>`, `NotFound`,
`BadRequest`, `Conflict`, `Created<T>` and `Result<T, E>`, which answers by whichever arm
it holds. A program implements it for its own types.

`Respond`, `ToJson` and `Display` ([console](wasm-console.md)) are three traits. A type
chooses each on its own: how it prints is not its JSON, and neither is its HTTP answer.

**Borrowed results.** A function may return a reference into the state, such as
`Result<&User, NotFound>`. `reply.json(user)` copies it into the reply while the loan
lasts. Nothing borrowed leaves `apply`: the borrow checker ends the loan with the
`match`, and a `Reply` holds only owned bytes.

**The byte limit.** A reply holds at most `Limits.reply_bytes`. The limit is enforced as
the value is converted, not afterwards: a write that would pass it is not made, the reply
becomes a 500 with an empty body, and later writes do nothing. A string is the one value
written before it is measured, since its escaped length is not known beforehand; it is
taken back if it passed the limit. No memory for the reply is a 503.

## Limits

`limits()` gives the defaults; set fields to change them.

| Field | Default | Meaning |
| --- | --- | --- |
| `connections` | 64 | Connections served at once, each a task of the runtime. One more is answered 503 and closed. |
| `queue` | 16 | Commands waiting for the state. One more waits in its task. |
| `head_bytes` | 8192 | Longest request head (431 past it). |
| `body_bytes` | 65536 | Longest request body (413 past it). |
| `reply_bytes` | 65536 | Longest reply body (500 past it). |
| `exchange_ms` | 10000 | Time to send a request and take its answer, and the idle time between requests. |
| `stack_bytes` | 32768 | Each connection task's stack. |
| `requests` | 0 | Stop after this many commands; 0 for no such limit. |

A connection holds `stack_bytes + head_bytes + body_bytes` while it is open, and its
reply while one is being written. A Wasm module's heap is fixed when it is built
(`--heap-pages=N`, 64 KiB each; the default of three holds one default connection), so
size it for `connections` times that. A connection with no memory for its buffers is
answered 503 and closed.

What a connection is answered without `extract`:

| Status | When |
| --- | --- |
| 400 | The request is malformed, or the other side closed in the middle of it. |
| 408 | The request was begun and not finished within `exchange_ms`. |
| 413, 431 | The body or the head passed its limit. |
| 417, 501 | An `Expect` or a transfer coding the framing does not support. |
| 421 | The `Host` is not the address the connection was accepted on. |
| 503 | Past `connections`, no memory, no room in the runtime, or the server is stopping. |

HTTP/1.1 connections are kept open between requests unless either side says `close`;
requests sent together on one connection are answered in order.

The server keeps at most one idle set of request and response buffers
between connections. Only configurations with at most 64 KiB for the
request head and 128 KiB for the body can retain a set. Each active
connection owns its own buffers. A decoder exposes only the bytes of the
current message. Connections keep pipelined input in their own read buffer.
Short response bodies can share one write with the head. Larger bodies
remain separate. An empty `Reply` can take the JSON writer's completed
buffer. Later writes append within the remaining byte limit. Leaving
the server releases the spare set.

## Requests, cancellation and stopping

A command in the queue is a slot and a generation of the [task exchange](wasm-task-exchange.md).
A connection that ends while its command waits withdraws it: the command is discarded
when `serve` reaches it and is not applied. Once `apply` has run, a reply whose
connection has gone is discarded. A late reply never reaches a later request in the same
slot.

`serve` returns when `apply` calls `reply.stop_server()`, `Limits.requests` is
reached, or its task is told to stop. No more commands are taken; a connection with no request begun (idle between
requests, or silent since it was accepted) is closed at once; requests in flight are
answered 503; connections have the rest of `exchange_ms` to finish writing, and are then
cancelled. A `serve` whose own task was told to stop gives them no such time. Every task
has ended and every buffer is returned before `serve` returns `Served`: commands applied,
connections accepted and refused, and requests answered.

`serve` holds no scheduler and registers no task itself. Its connections are the tasks of
one scope ([tasks that borrow](wasm-borrowed-tasks.md)), a [task group](wasm-task-groups.md)
of `limits.connections` places that the runtime stepping `serve`'s own task steps. Each
connection's work is a `Serving<C, X>`: the socket, the connection's port of the exchange,
an allocator, a clock and the limits, which it takes over. `scope.spawn(routes, work)`
lends it the routes, a `&X`, by the scope's rules: the routes stay lent, where the caller
keeps them, until the scope is left, and the scope is left only when every task has ended.
The work gives back how many requests it answered, which `serve` adds to `Served.answered`
when it takes the task's place back. A task told to stop before its first step runs
nothing: its work is discarded, which closes the socket and the port.

`serve`'s own task pauses on three things at once: the listener's wait entry, the
exchange's entry for a command, and the scope's entry for a task that has finished
(a waiter for `scope.wait_key()`). Stepped, it takes back the places of the tasks that have ended
(`scope.try_next()`), accepts every connection that is waiting (`listener.try_accept`),
applies every command that waits, and pauses again. Before it begins it asks how many more
tasks the runtime has room for (`runtime_room`): fewer than `limits.connections` is
`RuntimeTooSmall`, and no runtime stepping the task is `ServeNoRuntime`. A connection whose
task cannot be started, for want of memory, is answered 503: `spawn` hands the work back
unstarted, and `serve` takes the socket out of it.

The [native runtime](native-backend.md#endpoint-scoped-networking) allocates
socket slots as connections arrive. Size the process descriptor limit for
the listener, sockets, kernel event queue and other open files. Each task
also needs a guarded stack, head and body buffers. Other schedulers and
directly spawned tasks share the native process limit of 16,384 live tasks.
Each native scheduler can run up to 4,096 tasks at once.

A refusal is written and the connection closed without reading what the client has still
to send. A client that sends on can have the connection reset and lose the answer: a body
past `body_bytes` is refused from its `Content-Length`, before the body is read.

## What is not here

- **A route table of handlers.** The design sketches `.get(path, handler)`. A list of
  handlers of different types needs trait impls over type-level lists, which the trait
  system does not have. Routes are values and dispatch is written in `extract`.
- **State that holds a capability.** A type argument cannot hold a capability, so a
  state type cannot hold an `Allocator`; `apply` is given one.
- **Streaming bodies, chunked replies and TLS.** A reply is whole before it is written.
  TLS serving is [`wasm-tls`](wasm-tls.md).

## Tests

`tests/http_server/run.py [--native]` drives both examples over loopback on Wasmtime or
as a native executable: one client stalled in the middle of a request, one that does not
read a multi-megabyte answer, and a third served meanwhile that sees the shared state;
typed path and JSON extraction; refusals that never reach the state; the reply limit.
`tests/fixtures/http-server/` covers route checks, bounded replies, and the refusal of an
`apply` that pauses.
