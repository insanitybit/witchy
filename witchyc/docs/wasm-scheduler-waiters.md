# The scheduler's wait queue

A task that waits for something another task does (a task of its group to finish, room in an
exchange, a reply) waits for a *key*, a number, and the other task *raises* the key. The wait
is a `Waiter` in the waiting task's own frame; the scheduler (library/wasm-scheduler.wy) links
every waiter into a doubly-linked list by its address, one of 256 chosen by its key, and
unlinks it when its key is raised. `Waiter` is `!Move` ([values that never move](wasm-references.md#values-that-never-move-move)),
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

## How the lists are kept

A key's hash picks its list. A list's head is a waiter of the scheduler's own, in a box, made
when a task first waits there; if there is no memory for one, the list is the first list from
then on. The keys raised since the last poll are chained by the same hash, so that a wait
looks only at those that share its list. A waiter's entry is its address
in a class of entries of its own (slots 2^50 to 2^51). When a task pauses on one, the scheduler
links the waiter last (one linked already stays where it is), and notes the task's slot in it;
a raise walks its key's list and unlinks and queues every waiter of the key. A waiter stays linked
until its key is raised or its scope ends, even when its task is stepped for something else:
a task that steps others (`join`) hands their waits up again only after stepping the one that
was woken, which may report more than 1024 times and be parked meanwhile, and a key raised in
between still finds the other waits (`waiters/join-parked.wy`). A wakeup for a waiter its task
has since stopped waiting on is a wakeup for nothing, which the state absorbs. A waiter that
leaves its scope still linked unlinks itself in its `discard`, which runs in place; when a
task finishes, any waiter still linked for it (one in a box it gave away, say) is unlinked
then, so no list holds the address of a waiter that is gone, and the scheduler is
closed with each head alone (`waiters/outlives-runtime.wy`).

A task parked after 1024 reports is queued to go on from the report it paused at, which takes
no word. A wakeup queued for it before that is put behind it, and handed to the pause that
ends the task's step.

## Wait lists

A key is for state that many kinds of task may wait on. What is waited for at one place (the
room in a [channel](wasm-channel.md), its values) has a list of its own instead, whose head is a
`Waiter` in the owner's box. `park` links a waiter in it and pauses; `wake_first` takes the first
out. No key is hashed, no list searched, and the waking task does not pause: a waiter's `home`
names the head of its scheduler's *woken* list, `wake_first` moves it there, and the scheduler
queues what is in that list when the step ends. These are `pub sealed fn`: lists are named by
address, so only the library uses them.

- `park` makes the waiter in its own frame, which it leaves only by taking the waiter out of
  whichever list holds it (`discard`). So a waiter found in a list belongs to a live task, and
  the scheduler that steps it, whose list `home` names, is open.
- Until the scheduler has the wait, `home` is `UNSEEN`: a task stepped by `join` may be woken by
  another that `join` steps before either wait is handed up. It is then marked `WOKEN`, and the
  scheduler queues its task when the wait comes.
- No wake is lost between reading the state and parking, because no other task runs between.

## What is unchecked, and why it holds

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

A raise walks one list, about 1 in 256 of the tasks waiting, and a wait links in constant time
after looking for its key among those raised this pass. (One list for every key made each message
between tasks cost a walk over all that waited: 1,000 tasks in a chain took 8.4 s where they now
take 0.18 s.) The lists' heads take 4 KB and a box for each list used. A task that linked a
waiter walks all the lists once, when it finishes. Fixtures: `tests/fixtures/waiters/` (many
waiters, waking, told to stop while queued, a waiter that leaves while linked, a forged entry,
a raise while a joining task is parked, a boxed waiter handed over, one that outlives its
runtime).
