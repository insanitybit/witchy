# The scheduler's wait queue

A task that waits for something another task does (a task of its group to finish, room in an
exchange, a reply) waits for a *key*, a number, and the other task *raises* the key. The wait
is a `Waiter` in the waiting task's own frame; the scheduler (library/wasm-scheduler.wy) links
every waiter into one doubly-linked list by its address, and unlinks it when its key is
raised. `Waiter` is `!Move` ([values that never move](wasm-references.md#values-that-never-move-move)),
so the address the list holds is where the waiter is until its scope ends, and a task waits on
one through `&mut`, so a waiter is one task's: two tasks lent one by a shared reference cannot
both wait on it (`waiters/shared.refused.wy`). A boxed one handed to another task becomes that
task's when it waits on it (`waiters/handed-over.wy`).

| | |
|---|---|
| `wait(key)` | In a task: waits until `key` is raised. Returns what the step that continues the task handed it, `CANCELLED` when the task is told to stop. |
| `waiter(key)` | A wait for `key`, to keep in a local: `let mut node = waiter(key)`. |
| `node.wait()` | Ends the step until the key is raised, as `wait(key)` does. Through `&mut`: `node` is a `let mut`. |
| `node.also()` | Waits for the key as well as for what the next pause waits on: `node.also()` then `pause_for(listener_entry)`, for one. |
| `Asker.new(&allocator)` | What a task raises keys through: an owner, given back when its scope ends. |
| `raise(&asker, key)` | Steps every task waiting for `key`. A key raised while nobody waits is remembered for the waits that begin among the steps it was raised in. |
| `group.wait_key()`, `scope.wait_key()` | The key raised when a task of the group finishes. |
| `exchange.key()`, `port.shut_key()` | The key raised when a command comes, and when the exchange shuts. |

```witchy
// Waits for a connection, a command or a task's end, whichever comes first.
let mut ended = waiter(scope.wait_key())
let mut commanded = waiter(desk.key())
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
links the waiter last (one linked already stays where it is), and notes the task's slot in it;
a raise walks the list and unlinks and queues every waiter of the key. A waiter stays linked
until its key is raised or its scope ends, even when its task is stepped for something else:
a task that steps others (`join`) hands their waits up again only after stepping the one that
was woken, which may report more than 1024 times and be parked meanwhile, and a key raised in
between still finds the other waits (`waiters/join-parked.wy`). A wakeup for a waiter its task
has since stopped waiting on is a wakeup for nothing, which the state absorbs. A waiter that
leaves its scope still linked unlinks itself in its `discard`, which runs in place; when a
task finishes, any waiter still linked for it (one in a box it gave away, say) is unlinked
then, so the list never holds the address of a waiter that is gone, and the scheduler is
closed with its head alone (`waiters/outlives-runtime.wy`).

A task parked after 1024 reports is queued to go on from the report it paused at, which takes
no word. A wakeup queued for it before that is put behind it, and handed to the pause that
ends the task's step.

What is unchecked, and why it holds:

- The scheduler reads a waiter's address as a box (`memory.box_from_word`), writes its links
  and gives the word back, as it does a request (`Ask`). Only the scheduler and a waiter's own
  `discard` write links; `Waiter` and `Links` are sealed, so no other file makes one or writes
  its fields, and no function gives a program a waiter's entry.
- A request is named by an `Asker` the task owns (sealed, holding the request's box), never by
  a number: `raise(&asker, key)`. The requests that name a task's core by its address (`ask`,
  `core`, `core_fill`, `core_finished`, `core_end`) are `pub sealed fn`, which only the standard
  library's files call (`waiters/sealed-core.refused.wy`, `waiters/sealed-ask.refused.wy`,
  `waiters/raise-number.refused.wy`).
- Only `node.wait()` and `node.also()` pause with a waiter's entry, through
  `memory.pause_forwarded`. Every other pause (`pause`, `pause_for`) clears the class bit of
  an entry a program made up, so the scheduler never writes where a number says
  (`tests/fixtures/waiters/forged.wy`). `join` hands up what the tasks it steps paused with
  unchanged: those came from their own pauses.

## Cost

A raise walks the whole list, as the list of signal pairs it replaces did; a wait links in
constant time, and the list takes no memory of the scheduler's (the old one grew a `Vec` and
compacted it every round). A task's step no longer walks the list to unlink its waiters; a
task that linked one walks it once, when it finishes. Fixtures: `tests/fixtures/waiters/` (many
waiters, waking, told to stop while queued, a waiter that leaves while linked, a forged entry,
a raise while a joining task is parked, a boxed waiter handed over, one that outlives its
runtime).
