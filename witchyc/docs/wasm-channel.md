# Channel

A bounded channel between tasks of one thread. `import channel`. Values go in at a `Sender`
and come out at the `Receiver` in the order they were sent. (A [task exchange](wasm-task-exchange.md)
is for a command that is answered.)

For a movable task or two independent threads, use
[`ThreadChannel`](cores.md#sending-values-between-threads). Its ends can
cross a thread boundary and its payload must be transferable. A local
`Channel` has no channel mutex.

```
let made: Channel<U64> = Channel.new(&allocator, 16)?
let Channel(sender, receiver) = made

// one task
if let Err(why) = sender.send(value):
    return

// another
while let Ok(value) = receiver.receive():
    use(value)
```

| | |
|---|---|
| `Channel.new(&allocator, capacity)` | A channel that holds up to `capacity` values, 1 or more. All its memory is taken here. `Err(1)`: no memory; `Err(2)`: a capacity of 0. |
| `sender.send(value)` | Sends, waiting while the channel is full. |
| `sender.try_send(value)` | Sends if there is room now; `Err(Full(value))` otherwise. |
| `sender.share()` | Another sender for the same channel, to move into another task. |
| `receiver.receive()` | The next value, waiting while there is none. `Err(Ended)`: every sender has closed and nothing is left. `Err(Stopped)`: the task was told to stop. |
| `receiver.try_receive()` | `Ok(None)` when no value waits now. |
| `sender.len()`, `receiver.len()` | Values waiting to be received. |

An end closes when its scope ends (`Discard`), so work holding one can be given up unstarted.
When the last sender closes, the receiver gets what is left and then `Ended`. When the receiver
closes, the values left are disposed of and every `send`, waiting or later, gives its value back
as `Closed`. A task told to stop while it waits in `send` gets its value back as `Cancelled`. So
each value is received, given back or disposed of, once (`tests/fixtures/channel/ends.wy`).

Values are `'static` (`channel/borrowed.refused.wy`) and disposable. Neither end is `Send`: both
stay on the thread that made them.

## Memory

Both ends hold a [counted owner](pointer-memory.md) of one allocation: the ring of values, the
waiting tasks and the count of open senders. The last end to close frees it. The library names
none of it by address, so the ownership rules that check a program check the channel too.

The ring is `capacity` cells, each empty or holding a value, and `Channel.new` writes every one.
Making a channel therefore takes time in proportion to its capacity. A send or a receive does not.

## Waiting

The channel holds two lists of waiting tasks, for room and for a value
([wait lists](wasm-scheduler-waiters.md#wait-lists)). A send wakes the task that has waited
longest for a value, a receive the one that has waited longest for room, and neither pauses to
do it. A woken task looks again: another may have taken the room first, and then it waits again,
last. One told to stop after it was woken wakes the next in its place.

A sender attempts to enqueue its value once per wake. A full queue hands
the value back before the sender registers for room. These operations run
on the same executor without a pause in between. On cancellation the sender
still owns that value and passes any newly available room to the next waiter.

A task that always finds room, or a value, does not pause, and `send` and `receive` do not make
it: the capacity bounds how long that can last.
