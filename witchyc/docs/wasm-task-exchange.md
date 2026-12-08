# Task exchange

A bounded, typed exchange between tasks and the code that owns some state.
`import task_exchange`. A task hands over an owned command and waits for an owned reply.
The owner takes commands one at a time, in the order they were handed over, applies each
to its state, and answers. Nothing is shared: there is no reference to the state in any
task. The tasks are those of a [task group](wasm-task-groups.md). (The language's `<->`
exchange of two places is unrelated: [exchange](wasm-exchange.md).)

```
fn serve(own: &Allocator) -> Result<(), U64> suspends:
    var world = World.new()
    using var desk: Exchange<Command, Reply> = Exchange.new(own, 16)?:
        using var group: TaskGroup<U64> = TaskGroup.new(own, 64, 8192)?:
            let port = desk.port(own)?
            let started = group.spawn(fn() -> U64: connection(move port, ...))
            ...
            let (ticket, command) = desk.next()?
            let reply = apply(&mut world, move command)     // synchronous: nothing else runs
            desk.reply(ticket, move reply)

fn connection(port: Port<Command, Reply>, ...) -> U64 suspends:
    var mine = move port
    let reply = mine.call(Command.Move(step))
    ...
    mine.close()
```

Open the exchange before the group whose tasks hold its ports. The group's block is then
inside the exchange's, and has drained before the exchange does.

## The owner's end

| | |
|---|---|
| `Exchange.new(&allocator, capacity)` | An exchange that holds up to `capacity` requests (1 to 4096). All its memory is taken here. `Err`: no memory. |
| `desk.port(&allocator)` | A port, to move into a task's work. |
| `desk.next()` | Waits for the next command and takes it: `(Ticket, C)`. `Err(Stopped)`: the task waiting was told to stop. |
| `desk.try_next()` | The same without waiting: `None` when no command waits. |
| `desk.entry()` | What to pause on for a command, along with other waits: `pause(ALSO + other)` then `pause_for(desk.entry())`, then `try_next`. |
| `desk.reply(ticket, reply)` | Answers the request the ticket names. |
| `desk.shut()` | Stops taking commands. |
| `desk.len()`, `desk.capacity()`, `desk.ports()` | Requests held, the most it holds, and ports open. |
| `desk.close()` | Gives back an exchange that has shut, with no port open and no request held; `Err(the exchange)` otherwise. |

### An owner that is not a task

`desk.next`, `reply` and `shut` are for an owner that is itself a task of the scheduler.
An owner that steps the scheduler from outside, as `main` or the
[HTTP server](wasm-http-server.md) does, uses the forms that take it:

| | |
| --- | --- |
| `desk.try_next_on(&mut scheduler, &allocator)` | The next command, or `None`. Wakes a task that waited for room. |
| `desk.reply_on(&mut scheduler, &allocator, ticket, reply)` | Answers, and wakes the task that asked. |
| `desk.shut_on(&mut scheduler, &allocator)` | Stops taking commands, and wakes every task that waits. |
| `port.is_shut()`, `port.shut_entry()` | Whether the exchange has shut, and the entry a task with no request of its own adds to its wait (`pause(ALSO + port.shut_entry())`) to be stepped when it does. |

Between two of these calls no task runs: the owner decides when tasks step
(`scheduler.step_ready`), so applying a command to its state is synchronous by
construction.

## A task's end

| | |
|---|---|
| `port.call(command)` | Hands the command over and waits for the reply. One request at a time: the call borrows the port until it returns. |
| `port.close()` | Closes the port. A port that is dropped (`Discard`) closes too, so work holding one can be disposed of unstarted. |

`CallError<C>`: `Cancelled(C)`, `Closed(C)`, `NoScheduler(C)` give the command back, never
handed over. `Withdrawn`, `Abandoned` and `Dropped` do not: the owner has it.

## What takes effect

A command takes effect when the owner applies it. Handing it over does not apply it, and
delivering the reply does not confirm it. An applied command is never undone.

| Where the request is when its task is told to stop | Who owns what | What happens |
|---|---|---|
| Waiting for room (the exchange is full) | The task owns the command. | `call` returns `Cancelled(command)`. The state is unchanged. A full exchange holds callers back and never drops a command. |
| Handed over, not yet taken | The owner owns the command. | `call` returns `Withdrawn`. The owner disposes of the command when it reaches it, without applying it. The state is unchanged. |
| Taken, not yet answered | The owner has consumed the command. | `call` returns `Abandoned`. Whatever the owner did stands. The reply is disposed of where it is given. |
| Answered | The task owns the reply. | `call` returns it; the task disposes of it as it winds down. |

- A request is named by its slot and the slot's generation. A ticket kept past its request
  answers nothing: the reply given with it is disposed of, and the request that holds the
  slot now is untouched.
- Each command and each reply is consumed or disposed of exactly once. Both types are
  disposable (`Discard`), so a reply that carries a resource releases it when undelivered.
- `shut` disposes of every command still waiting, unapplied (`Dropped`), fails every later
  call (`Closed`, with the command), and leaves a request already taken unanswered
  (`Dropped`). Leaving the exchange's `using` block shuts it and waits until every port has
  closed.
- A task that sees no reply cannot tell whether its command was applied (`Abandoned`). An
  application that needs to know carries a key in the command, or reads the state back.
  Nothing is retried.

`task-exchange/basic.wy` shows the order and the bound; `task-exchange/cancel.wy` shows
each row above, a ticket outliving its request, and shutting with requests waiting.
