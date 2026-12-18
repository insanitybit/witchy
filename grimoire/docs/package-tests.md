# Package tests

Run `grimoire test .` in a package with a `test.wy`. Import other test members from `tests/`. Only a `test fn` is a case. An ordinary helper stays private unless exported. A test member can call a private function in an explicitly imported module of its resolved package. Sealing, borrowing, capability ceilings and proofs apply to the test build. The production entry is checked separately when declared.

```sh
grimoire test examples/package-tests --list
grimoire test examples/package-tests --filter '*::adds'
```

A case can select a fixture with `using` and a local or import-qualified function name. The compiler reads the case’s checked parameter labels, types and borrow modes. The provider returns a record with a field for each parameter. Owned fields can be lent to the case and borrowed fields can be passed through. When a case takes ownership, the adapter opens the fixture once and moves its fields into the call. Normal sealing and loan checks apply. An incompatible field fails at the case declaration during compilation.

```witchy
import "values.wy"
import "tests/fixtures.wy"
import testing

using fixtures.example
test fn adds(pair: &Operands, expected: U64) -> Result<(), Failure>:
    return testing.eq_u64(values.sum((*pair).left, (*pair).right), expected)
```

The example provider constructs `Example(Operands(19, 23), 42)` entirely in Witchy. It takes no external inputs, so the default runner binds this case with an empty grant. Moving the case leaves the provider and its values in place. [Runnable case](../examples/package-tests/test.wy) · [Fixture types and provider](../examples/package-tests/tests/fixtures.wy)

## What a case may take

A case's parameters, or those of the fixture function it names with `using`, come from the test host. These are all it can supply:

| Parameter | What the case gets |
| --- | --- |
| `&Allocator` (in a fixture function also `Allocator`, to keep in the record it returns) | a heap of the case's own: every case runs in a fresh store with the default three-page program memory and private allocator memory, so it starts empty, a case cannot exhaust another's, and running out is an ordinary `Err`, not a trap |
| `U64` | a word the runner passes (`--word`) |
| `&Console<Read>` | bytes the runner passes (`--bytes`) |
| `&Clock` | a pinned clock of the case's own (`--clock`, [below](#time)) |
| `&Rand` | real randomness, as a release executable draws it |
| `&Dir<Read>`, `&Dir<Write>` | a directory the runner binds (`--read-dir`, `--write-dir`, `--fixture`) |

So code that uses `Vec`, `String` or `HashMap` is tested natively:

```witchy
test fn totals(allocator: &Allocator) -> Result<(), Failure>:
    return testing.eq_u64(notes.total(allocator, 4), 8)
```

Anything else (an `Env`, a `Listener`, a record of your own) is refused when the suite is checked, at the case's file and line, naming this list: `test.wy:7:9: W0401 ...: this case takes `env: &Env`, which the test host cannot supply. ...`. Build such a value in a fixture function from the types above. A fixture function must not be named after a standard module (`memory`, `vec`, ...).

Diagnostics name your files (`tests/samples.wy:12:5`), not the staged copy the suite is checked from.

## One command, and the time a case gets

The runner can start up to four consecutive cases together when it knows all
their dependencies and they take no inputs beyond a private allocator. Each
has its own process. The runner reports results and records passes in suite
order, stopping at the first failure. Cases with other inputs, `always` cases,
calls into package C code and runs with `--task-order` execute one at a time.

`grimoire test .` runs the native cases and then each executable the manifest declares with `[[test]]` (name, project, exact stdout, and optionally `stdin`: the text given as its standard input when its grant document grants `[input] ... = { stdin = true }`; empty otherwise), and fails if either fails. With a selecting flag (`--case`, `--filter`, `--list`) it runs the native cases only; `--projects` runs only the declared executables.

A case may run for 100 ms. That is the time the host measures inside the case: the host's own start and the module's compilation, which the first case of a run triggers, are not charged to it. Set another limit, from 25 to 4000 ms, for a run with `--case-deadline-ms N` or for the package in its manifest:

```toml
[tests]
case-deadline-ms = 250
```

## Time

A case that takes `&Clock` gets a clock that starts at 2026-01-01T00:00:00Z (`1767225600000`) and stands still while the case runs. When every task waits and only timers are left, the clock moves to the soonest one at once, so a test of an hour's timeout takes no time:

```witchy
import net
import scheduler
import tasks
import testing

fn nap(clock: Clock, ms: U64) -> U64 suspends:
    let slept = clock.sleep(ms)
    return clock.now_ms()

test fn expires(clock: &Clock, allocator: &Allocator) -> Result<(), Failure>:
    let started = clock.now_ms()
    let Ok(mut runtime): Runtime = Runtime.new(allocator) else Err(why):
        return testing.ok(false)
    let own = clock.share()
    let Ok(woke): U64 = runtime.block_on(fn() -> U64: nap(own, 3600000)) else Err(why):
        return testing.ok(false)
    return testing.eq_u64(woke - started, 3600000)
```

Start a case at another instant with `--clock 'test.wy::expires:clock=1893456000000'`, in milliseconds since the Unix epoch. The type is the ordinary `Clock`, so the code under test needs no change. A release executable always has the real clock: no grant document can ask for a pinned one.

- `testing.advance(clock, ms)` moves the clock on, and `testing.set_time(clock, ms)` puts it anywhere, earlier included, as a corrected wall clock may be. The compiler refuses both outside a package test.
- While a worker is running, the clock stands still. A timeout never overtakes an answer that is on its way, so a test that expects the timeout to win against a worker that never finishes meets its case deadline instead.
- Code that reads the clock in a loop without waiting sees no time pass, and is stopped at the case deadline, which is real time.
- A case has one clock. Use `clock.share()` for another handle to it.

## Task order

Use `grimoire test . --task-order 2:20` to run each selected package case
with 20 consecutive scheduler seeds starting at 2. A failing case prints
the seed that failed. Replay just that run with, for example,
`grimoire test . --case 'test.wy::needs_a_wake' --task-order 3`.
The seed is a positive 64-bit unsigned integer. The optional count is 1
to 10,000 and the last seed must fit in 64 bits.

For a small deterministic case, `--task-order all:100` tries every
permutation within each ready batch. It follows later choices as they
arise, even when an earlier choice changes how many tasks can run. The
number after `all:` is a required limit of 1 to 10,000 runs per case.
A run can make at most 64 choices between two or more ready tasks.
Exceeding either limit fails the search as incomplete.

A failure can print `--task-order path:3.2`. Replay this to run the
third ready task at the first choice and the second at the next choice.
Other choices take the first task. Positions count distinct registrations
in queue order, starting at one. A path that asks for an unavailable
choice fails.

The test runner reuses the compiled case and starts a fresh process for
each order. It bypasses cached results. Each order gets the usual case
deadline. Use this with an executing package suite. Listing, proof and
rejection checks, `--slowest` and `--explain-changes` are separate modes.

Both modes preserve each registration's own wake order.
[`Cores`](../../witchyc/docs/cores.md) uses one local worker during this
test. With the same ready events and program, the same seed
or path replays the order. Sockets, OS threads and external inputs can change
which events are ready. Use a pinned clock and controlled inputs when
testing a suspected ordering bug. Ordinary executables ignore task ordering.

## Running only what changed

The installed `grimoire test` keeps the native cases that passed in `target/test-results`, and skips a case until something it depends on changes. It prints `ok test.wy::adds (cached)` for one it skips. A case depends on:

- every function it can reach, with the trait methods, closures, constants and types those use. Code it does not reach, comments, and moving a function change nothing.
- the words, bytes, fixtures and clock start it is given, and the contents of a directory you bind with `--read-dir`.
- the compiler, its options and the case deadline.

`--explain-changes` says which cases would run and why, then runs them all. `--fresh` runs them all. Going back to code that passed is also a skip: the last eight passing versions of each case are kept.

```sh
grimoire test . --explain-changes
grimoire test . --fresh
```

Randomness, thread order and addresses are not dependencies: a test that takes them claims to pass whatever they are. Such a test can hide a rare failure once it has passed, so run `--fresh` regularly, in CI for instance. A failure is never kept.

Write `always test fn` for a case that should run every time, such as one that tries random inputs. It goes after a `using` line:

```witchy
always test fn round_trips(random: &Rand) -> Result<(), Failure>:
    let n = random.next_u64()
    return testing.eq_u64(values.decode(values.encode(n)), n)
```

These also always run: a case given a real directory to write to (`--write-dir`), a case that calls a package's C code, and the executables declared with `[[test]]`. Delete `target` to forget every result.

When nothing at all has changed, `grimoire test` does not check or prove the program again either. After a run in which every selected case passed and could be skipped, it keeps the list of files that run read in `target/test-runs`, including those it looked for and did not find, with a hash of each. If you ask for the same thing again and every answer is the same, it prints the same cases as `(cached)`. Change any of those files, the options, the compiler or the Lean executable and the suite is checked as usual. Use `--fresh` to check, prove and run everything regardless.

This applies when no `always` test is selected and no `--write-dir` is given. Executables declared with `[[test]]` are still built and started every time. A suite with registry dependencies always asks the registry, so that a withdrawn release is noticed. A kept run belongs to the directory it was made in, so a copied or cloned `target` does not count. It never affects `grimoire build`, which checks and proves what it builds.

### Proofs after an edit

The installed `grimoire test` also keeps the proofs Lean has accepted, so an edit proves only what it changed. They are in `witchy/proofs` under `$XDG_CACHE_HOME`, `~/Library/Caches` or `~/.cache`, and all your projects share them. Each is tied to its exact statement, proof script and Lean installation.

Anyone who can write to that directory could make a test run accept a false proof. `grimoire test` uses it only if you own it and nobody else can write to it, and otherwise prints a note and proves everything. `grimoire build` and `grimoire run` never read it, and neither does `--fresh`. Use `--fresh` in CI, or where you rely on the proofs themselves.

Set `WITCHY_TEST_PROOF_CACHE` to an absolute path to put the directory elsewhere, or to nothing to keep no proofs. If `WITCHY_PROOF_CACHE` is set, test runs use that directory instead. You can delete the directory at any time.

## Slow tests

The installed `grimoire test` measures each native case it runs, inside the test process: the time to start the process and its sandbox is not counted. A case that passes but used more than half of its limit gets a note on standard error:

```text
note: test test.wy::parses_large took 84.12 ms of its 100 ms limit
```

`--slowest N` lists the N slowest native cases after a run in which all of them passed. A case that was skipped is listed with the time it took when it last ran with the same code and inputs:

```sh
$ grimoire test . --slowest 2
ok test.wy::adds (cached)
ok test.wy::parses_large
slowest tests:
    84.12 ms  test.wy::parses_large
     0.01 ms  test.wy::adds (cached)
```

The latest times are kept in `target/test-times`. They never decide whether a case runs or passes. Executables declared with `[[test]]` and the Wasm runner are not included.

## Supplying resources

A case whose parameters need a value names it on the command line, after the project path:

| Flag | Supplies |
| --- | --- |
| `--word CASE:SLOT=DECIMAL` | a `U64` |
| `--bytes CASE:SLOT=HEX` | a `&Console<Read>` |
| `--fixture CASE:SLOT=NAME:HEX` | a private temporary directory holding one file |
| `--read-dir CASE:SLOT=PATH`, `--write-dir CASE:SLOT=PATH` | a directory of yours, with that right |
| `--clock CASE:SLOT=MS` | where a pinned clock starts |

A directory's path must resolve without a symbolic link. A slot left without a value blocks its case, and the run fails. An unselected case opens nothing.

## Virtual directories in native tests

Use `testing.directory(allocator)` to exercise ordinary file code without granting a
host path. The test owns the controller. Pass `files.reader()` or `files.writer()`
to the function under test as an ordinary `&Dir<Read>` or `&Dir<Write>`.
The [frozen publisher tests](../native/test.wy) use the same operation with a
real write grant and a virtual one in a single case.

```witchy
import fs
import testing

test fn publication_retries(allocator: &Allocator) -> Result<(), Failure>:
    let files = testing.directory(allocator)
    files.seed("main", "old".as_bytes())
    files.seed("stage/program", "new".as_bytes())
    files.fail_rename(1)
    if let Ok(_) = files.writer().rename("stage/program", "main"):
        return testing.ok(false)
    testing.eq_u64(files.rename_count(), 1)?
    testing.ok(files.rename_was("stage/program", "main"))?
    testing.eq_u64(files.rename_result(), 5)?
    if let Err(why) = files.writer().rename("stage/program", "main"):
        return testing.ok(false)
    files.close()
    return Ok(())
```

Seeding creates missing parent directories. A fault names a one-based rename
attempt on this root. An invalid path consumes no attempt. The selected attempt
reports `Io` before either name changes. A second pending fault, a past attempt,
or a fault left unused fails the case. The controller retains the paths and
numeric status of the latest valid attempt. Check the count before interpreting
a zero status. Fixtures and fault arguments are ordinary checked code. The
runner tracks their dependencies, supplied inputs and compiler version when
deciding whether to reuse a result.

The model supports regular files, probes, creating and removing directories,
removing files, file renames, ordinary readers, snapshots, and staged writes
including append, exclusive creation and abandon. A reader keeps the bytes it
opened across replacement. Use a real grant for listings, child directory
handles, directory renames, links and host-specific behavior. An unsupported
operation fails the case without accessing disk.

Each case starts empty. It can create four independent roots. Each has 16 nodes
including parents, 4,096 bytes per file, eight simultaneous file handles, and
128 opens over the case. Close a file to reuse its storage. A stale handle
cannot reach the next file. Exceeding the simulator limits fails the test.
Guest allocations retain their ordinary limits. The test adapter is unavailable
to release programs and Wasm tests.

## Scripted streams in native tests

Use `testing.stream(clock)` for a connected peer in a test that takes a
pinned clock. Hand the ordinary `&Socket` to client code, or move the socket
into a task with `peer.into_socket()`. The peer opens no network connection.

```witchy
import net
import testing
import time

test fn response(clock: &Clock) -> Result<(), Failure>:
    let mut peer = testing.stream(clock)
    let at = clock.now_ms() + 10
    peer.deliver_at(at, "A".as_bytes())
    peer.eof_at(at)
    let client = peer.socket()
    let mut entries: [U64; 1] = [net.wait_entry(client.raw_handle(), true, false)]
    testing.eq_u64(net.poll(entries.slice_mut()), 1)?
    testing.eq_u64(clock.now_ms(), at)?
    let Ok(byte) = client.next_byte() else Err(why):
        return testing.ok(false)
    testing.eq_u64(U8.to_u64(byte), 65)?
    peer.close()
    return Ok(())
```

Schedule nonempty byte slices at nondecreasing absolute times in milliseconds.
Reads can span deliveries. End the script with `eof_at` to close the peer's
write half or `reset_at` to fail the connection. Without either event an empty
stream stalls. Use `try_read` for `WouldBlock`, or the suspending read methods
for a wait. A synchronous read with nothing available returns a timeout.
Use `write_limit(n)` to cap each successful write at a positive byte count.
`sent(output)` copies the full history of accepted bytes into a sufficiently
large buffer and returns its length.

Poll and the task runtime see the same readiness, including ties with timers.
A pending real socket or busy worker still prevents time from skipping ahead.
Use `--task-order all:32` to explore ready tasks. Each case can create eight
streams with 16 events and 4,096 bytes in each direction per stream. A closed
handle stays closed. Use live tests for dialing, listeners and socket groups.

## Properties and proofs

Import `prop` for deterministic trials, record derives, custom strategies and shrinking in Witchy.

`grimoire test PROJECT --proof DECLARATION` reports a declaration's obligations and runs no case. For an isolated ordinary consumer under `tests/reject/`, pass `--reject tests/reject/upper.wy --expect W0402@2:13 --lemma upper`. A matching expected refusal publishes nothing and runs nothing. The failure of an unrelated obligation or a missing checker cannot satisfy this expectation.

A registry release contains production source only, so a dependency's tests do not run from one. For local dependencies, a test entry can add package roots in `test.packages` under the reviewed `test.policy`. The production entry's package list and policy still govern ordinary source.

## The `testing` library

`import testing` gives a test what it returns. Every check takes the call's own source site by default, so a failure names its line.

| Function | Passes when | `reason` | What `grimoire test` prints |
| --- | --- | --- | --- |
| `testing.eq_u64(actual: U64, expected: U64)` | equal | 1 `u64_mismatch` | `eq_u64: got 42, expected 43` |
| `testing.eq_bool(actual: Bool, expected: Bool)` | equal | 2 `bool_mismatch` | `eq_bool: got true, expected false` |
| `testing.ok(condition: Bool)` | true | 3 `condition` | `ok: the condition was false` |
| `testing.eq_i64(actual: I64, expected: I64)` | equal | 4 `i64_mismatch` | `eq_i64: got -3, expected 5` |
| `testing.eq_bytes(actual: &[U8], expected: &[U8])` | same bytes | 5 `byte_mismatch`, 6 `length_mismatch` | `eq_bytes: the byte at index 2 is not the expected 65 (0x41)`; `eq_bytes: got 3 bytes, expected 6; ...` |
| `testing.set_up(made: Result<T, U64>) -> Result<T, Failure>` | `Ok` (and gives the value: `let items = testing.set_up(Vec.with_capacity(allocator, 4))?`) | 7 `set_up_failed` | `set_up: the step answered Err(1)` |

Each check returns `Result<(), Failure>` (but `set_up`). `Failure` has four `U64` fields: `reason` (which check, as above), `site` (where it was called), `actual` and `expected`. A failed case prints one line: `assertion test.wy::doubles u64_mismatch {... 'line': 5, 'column': 12 ...} eq_u64: got 42, expected 43`. Checks compose with `?` in a test that returns `Result<(), Failure>`.
