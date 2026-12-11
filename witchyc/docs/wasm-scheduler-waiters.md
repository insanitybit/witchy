# The scheduler's wait queue

A task that waits for something another task does (a task of its group to finish, room in an
exchange, a reply) waits for a *key*, a number, and the other task *raises* the key. The wait
is a `Waiter` in the waiting task's own frame; the scheduler (library/wasm-scheduler.wy) links
every waiter into one doubly-linked list by its address, and unlinks it when its key is
raised. `Waiter` is `!Move` ([values that never move](wasm-references.md#values-that-never-move-move)),
so the address the list holds is where the waiter is until its scope ends.

| | |
|---|---|
| `wait(key)` | In a task: waits until `key` is raised. Returns what the step that continues the task handed it, `CANCELLED` when the task is told to stop. |
| `waiter(key)` | A wait for `key`, to keep in a local: `let node = waiter(key)`. |
| `node.wait()` | Ends the step until the key is raised, as `wait(key)` does. |
| `node.also()` | Waits for the key as well as for what the next pause waits on: `node.also()` then `pause_for(listener_entry)`, for one. |
| `node.entry()` | The entry the waiter's pauses name: a step continued because its key was raised is handed this plus 4. |
| `raise(request, key)` | Steps every task waiting for `key`. A key raised while nobody waits is remembered for the waits that begin among the steps it was raised in. |
| `group.wait_key()`, `scope.wait_key()` | The key raised when a task of the group finishes. |
| `exchange.key()`, `port.shut_key()` | The key raised when a command comes, and when the exchange shuts. |

```witchy
// Waits for a connection, a command or a task's end, whichever comes first.
let ended = waiter(scope.wait_key())
let commanded = waiter(desk.key())
pause(ALSO + listener.wait_entry())
ended.also()
if commanded.wait() == CANCELLED:
    stopping = true
```

The state decides, never the wakeup: a task reads the state it waits for, and waits only if
it is not there yet; one woken for nothing reads it and waits again.

## How the list is kept

The list's head is a waiter of the scheduler's own, in a box. A waiter's entry is its address
in a class of entries of its own (slots 2^50 to 2^51). When a task pauses on one, the scheduler
links the waiter last, and notes the task's slot in it; a raise walks the list and unlinks
and queues every waiter of the key. A task stepped for anything else waits for nothing until
it says so again, so the scheduler unlinks its waiters then (finished, told to stop, woken by
the host or by another waiter). A waiter that leaves its scope still linked (a step that went
on past it, a task parked after 1024 reports) unlinks itself in its `discard`, which runs in
place: the list never holds the address of a waiter that is gone. A linked waiter is in the
frame of a task the scheduler steps, and every task finishes before the scheduler is closed.

What is unchecked, and why it holds:

- The scheduler reads a waiter's address as a box (`memory.box_from_word`), writes its links
  and gives the word back, as it does a request (`Ask`). Only the scheduler and a waiter's own
  `discard` write links; `Waiter` and `Links` are sealed, so no other file makes one or writes
  its fields.
- Only `node.wait()` and `node.also()` pause with a waiter's entry, through
  `memory.pause_forwarded`. Every other pause (`pause`, `pause_for`) clears the class bit of
  an entry a program made up, so the scheduler never writes where a number says
  (`tests/fixtures/waiters/forged.wy`). `join` hands up what the tasks it steps paused with
  unchanged: those came from their own pauses.

## Cost

A raise walks the whole list, as the list of signal pairs it replaces did; a wait links in
constant time, and the list takes no memory of the scheduler's (the old one grew a `Vec` and
compacted it every round). Fixtures: `tests/fixtures/waiters/` (many waiters, waking, told to
stop while queued, a waiter that leaves while linked, a forged entry).
