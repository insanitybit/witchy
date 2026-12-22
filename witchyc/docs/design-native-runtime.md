# Design: a single-process, cap-std-style native runtime

Status: accepted 2026-12-11; recorded in docs/decisions.md ("A native program is one process
that calls the kernel itself"). Working copy:
https://claude.ai/artifact/NfQN1VLBRjorHQut6PUuY7

## Summary

Witchy native executables will run as one process that makes system calls directly, as a Rust program using `cap-std` and `cap-net` does. The runtime drops every broker, supervisor and helper process, every pre-entry snapshot, and every byte, heap and deadline budget. Constant-time sandbox setup at launch (Landlock, seccomp, Seatbelt) stays.

The reason is cost. In the wgrep benchmark against Blood bgrep 0.1.7, automatic-worker full-tree searches run 2.43–3.82× slower than Blood. Profiles show more time waiting in the file broker than reading in the program, and a run uses up to 17 processes. None of that cost buys safety that the type system does not already provide.

## Principles

The runtime does what a Rust program would do, and nothing more. Four assumptions make that safe enough:

- **Witchy is memory-safe.** Compiled Witchy code cannot forge a capability or read memory it was not given. The runtime does not defend against a subverted program.
- **Capabilities confine dependencies.** A malicious package can only use the capability values passed to it. That is enforced by the type checker, not by a process boundary.
- **Constant-time sandbox setup is allowed.** Installing Landlock rules, a seccomp filter or a Seatbelt profile once at launch costs the same however much I/O follows. Landlock and seccomp stay as defense in depth. Seatbelt costs milliseconds for each launch, so by default it is for programs with C code. A program granted `Exec` installs none: the programs it starts would inherit it, and macOS refuses a second profile. Like a Rust program, it is confined by its capabilities, and each Witchy program it starts installs its own sandbox.
- **No per-operation mediation.** Nothing sits between the program and the kernel on the I/O path: no request channel, no copy, no counter.

Runtime processes are never spawned. A process exists only when the program explicitly runs another program through `Exec`.

## Current runtime inventory

About 17,000 of the roughly 23,000 lines in `witchyc/runtime/native/` do work a Rust program would not. Line counts are approximate, from `wc -l` on 2026-12-11.

| Subsystem | Files | Lines | What it does today | Decision |
| --- | --- | ---: | --- | --- |
| I/O brokers | `broker_*.rs`, `local_service.rs`, `file_reader.rs`, `file_writer.rs`, `net_guest.rs`, `socket_primitives.rs` | 5,666 | A second process performs file, network and listener operations for the program over a private socket | Remove; the program calls the kernel directly |
| Exec supervision | `exec_*.rs` | 4,564 | Runner processes, private copies of granted programs, supervision, capture and cleanup | Replace with a thin `posix_spawn` wrapper |
| Launch plan | `launch_*.rs`, `policy_grants.rs` | 4,084 | Parses and validates grant manifests and flags, walks launch paths, locks granted directories | Shrink to opening grant handles and calling `main` |
| SQLite | `sqlite_*.rs`, `runtime/sqlite/` | 1,742+ | Forks a one-shot SQLite broker with per-table read rules | Removed; `@sqlite3` package (done) |
| Sandbox | `seatbelt*.rs`, `linux_sandbox.rs` | 1,069 | Seatbelt, Landlock and seccomp profiles | Keep; simplify once there is no broker |
| Snapshots | `file_snapshot.rs`, `input_stream.rs` | 501 | Copies granted files (up to 1 MiB) and all of stdin before `main` | Remove; stream from descriptors |
| Budgets | `io_budget.rs`, `budget.rs`, `deadline.rs` | 442 | Byte quotas for files, input and output; a wall-clock kill | Remove |

Other parts also differ from Rust and need smaller decisions:

- **Heap allocator** (`heap.rs`): custom allocator ABI with a per-program limit. Replace with a swappable general-purpose allocator; see Allocation.
- **Shadow heap checker** (`heap_checked.rs`): re-checks proved array operations. Keep as a test-only build.
- **Cooperative tasks** (`tasks.rs`, `task_switch.rs`, `timers.rs`) and **one-thread state** (`global.rs`): these assume one OS thread. See Open questions.
- **Workers**: wgrep's local `read-workers` patch launches one sandboxed process and broker per worker. Replace with threads.

## Target design

A capability is an owned descriptor plus the rights its type names, held in the program's own process. Every operation is a direct system call on that descriptor.

```
Today                                  Target

Launcher and supervisor                +- One process --------------------+
  starts and watches processes         |  Launcher                        |
        |                              |    opens grants, installs sandbox|
        v                              |        | passes capabilities     |
Program process                        |        v                         |
  sandboxed, one per worker            |  main(capabilities)              |
        | request over a socket        |    direct system calls           |
        v                              +--------|-------------------------+
Broker process                                  | system call
  one per program process                       v
        | system call                         Kernel
        v
      Kernel
```

Today each program process sends its I/O through a broker process; in the target, `main` calls the kernel itself.

| Capability | Today | Target |
| --- | --- | --- |
| `Dir<Read>`, `Dir<Write>` | Broker holds the root and opens files for the program | Program holds the root descriptor. Opens walk components with `openat` and `O_NOFOLLOW`, refusing `..`, absolute paths and symlinks, as `cap-std` does. Linux can use `openat2` with `RESOLVE_BENEATH` |
| `File<Read>` | Up to 1 MiB copied before `main` | An open descriptor; `read` and `pread` as asked |
| `File<Write>` | Buffered up to 1 MiB, committed by the broker with a rename | An open descriptor; `write` as asked. Atomic replace becomes a library function |
| Stdin | Read whole before `main` | Descriptor 0, read as asked |
| Console and stdout | Charged against an output budget | Descriptor 1 behind a library buffer, like Rust's `BufWriter` |
| `Net`, `Listener` | Broker dials, binds and accepts | Program calls `connect`, `bind` and `accept`. The granted endpoint list is checked in-process at connect, like `cap-net`'s pool |
| `Exec` | Supervisor runs a private copy of the program | `posix_spawn` of any program, with the streams and descriptors the caller passes |

**Launch.** The launcher reads the grant manifest, opens each granted handle, installs the sandbox, then calls `main` with the capabilities. Launcher and program are one process; nothing else runs beside it. Policy checks such as the one-link rule become `fstat` calls at open time.

**Sandbox.** Landlock limits filesystem access to the granted roots and network access to granted ports. Seccomp allows the system calls the runtime uses. All of it is installed once, before `main`. On macOS, a program with a package's C code gets a Seatbelt profile that allows the same paths and endpoints. A program of checked Witchy code alone gets none, and the manifest can choose either way (`[launch] seatbelt`, decision of 2026-12-21). A root of the paths its user names (`policy = "user-paths"`) lets the program read anywhere until it calls `Dir.confine`, which on Linux adds a Landlock layer that reads only beneath the directories it then holds (decision of 2026-12-21, "Main opens the paths its user names").

**Concurrency.** Programs get OS threads. Capabilities may move between threads, and parallel readers share one heap and one set of descriptors. Implemented as `Thread.spawn` and `join` (`import thread`); see "Threads: `Thread.spawn` over a runtime lock" in `docs/decisions.md`.

## Removals

These features leave the runtime and the manifest format entirely, with no opt-in to keep them:

- **Brokers and helper processes:** the file, network, local-service and SQLite brokers, Exec runners and supervisors, and per-worker program processes.
- **Snapshots:** pre-entry copies of `File<Read>` and stdin, and buffered `File<Write>` commits.
- **Budgets:** the `[limits]` section, `fs-bytes`, `input-bytes`, `output-bytes`, `heap-bytes`, `read-workers` and `--deadline-ms`. Operators who need limits use ulimits, cgroups or containers.
- **Grant types that only existed for brokers:** the `[sqlite]` grant and its per-table rules. (`LocalService` was to go too; it stays, served in the program's own process, because Coven depends on it.)
- **Runtime services:** anything a library can do runs as a library. Signing and TLS already run in-process. They stay in the runtime for now, linked from AWS-LC, and moving them to packages is later work (see Later work).

The launch-plan code shrinks to manifest parsing and handle opening. The `[dirs]`, `[input]`, `[stderr]`, `[args]` and network grant sections keep their meaning.

## SQLite and other C libraries

SQLite becomes a third-party package that links SQLite's C code into the program, as Go's `mattn/go-sqlite3` and Rust's `rusqlite` do. The runtime knows nothing about it.

- **API:** connections, prepared statements, transactions and row iteration, not today's single bounded transaction.
- **File access:** a custom SQLite VFS opens the database, journal and WAL files through the `Dir` capability the caller passes in. SQLite cannot reach any other path.
- **Access rules:** per-table read rules leave the grant format. An application that wants them enforces them in its own code or with SQLite's authorizer callback.

Packages bind C code with `trusted extern fn` declarations, compiled from the package's `c/` directory (`docs/c-bindings.md`), so reviewers can find every trust boundary. `@sqlite3` (`packages/sqlite3`) is the first such package. Coven's staging workers use it through Coven's own `sqlite_transaction.wy`, which runs their checked plans in the worker's process; the runtime's SQLite engine, the `[sqlite]` grant, the `Sqlite` type and the Wasm host's `sqlite_run` import are gone. On Linux, a program that links package C code gets the few extra system calls a C library such as SQLite makes (`fchmod`, `faccessat`, `readlinkat`, `geteuid` and similar); Landlock still bounds the files it reaches.

## Allocation

Witchy has no allocator of its own. The only thing special about allocation is that it is explicit: code allocates only through an `Allocator` capability it was given.

- **Backing:** `Allocator` is a thin handle over a general-purpose allocator. The default is the system `malloc`/`free`. A program can pick another (jemalloc, mimalloc) at build time, as Rust's `#[global_allocator]` allows.
- **No runtime rules:** no heap byte budget (`heap_limit.rs`, `heap-bytes`), no allocation slots, and no restriction to one thread.
- **Shadow checker:** `heap_checked.rs` wraps whichever allocator is chosen, in test builds only.
- **Proof library:** contracts that rely on the current allocator's behavior, such as `Vec` growth borrowing a placeholder slot, are rewritten so proofs model allocation abstractly.

The Wasm target backs `Allocator` with an allocator in linear memory, behind the same interface.

## Migration plan

The work goes in seven steps, ordered so the read path that wgrep measures lands first. Each step keeps `t/test` green and reruns the wgrep suite against bgrep 0.1.7.

1. **Record the decision** in `witchyc/docs/decisions.md`, superseding the broker model in the 2026-11-23 launch-plan entry.
2. **Direct reads:** `Dir<Read>`, `File<Read>`, stdin and console call the kernel in-process. Delete `file_snapshot.rs`, `input_stream.rs` and the read side of `broker_directory.rs`.
3. **Threads:** replace one-thread globals (`global.rs`) with thread-safe state and offer OS threads. Rebuild wgrep's parallel search on threads and drop the `read-workers` patch.
4. **Direct writes and network:** `File<Write>`, `Dir<Write>`, `Net` and `Listener` go in-process. Delete the remaining brokers and narrow the Seatbelt, Landlock and seccomp profiles to direct system calls.
5. **Exec:** replace runners and supervision with a `posix_spawn` wrapper.
6. **C bindings, then packages:** add trusted C bindings for packages, publish SQLite with a `Dir`-backed VFS, port Coven's workers to it, and remove the `[sqlite]` grant. Signing and TLS stay in the runtime for now (Later work).
7. **Budgets and launch plan:** remove `[limits]`, the deadline kill and the custom heap (backing `Allocator` with the system allocator), shrink the launch plan, and update `native-backend.md` and `native-trusted-executables.md`.

## Implementation status (2026-12-12)

Steps 1 to 7 are done on macOS and Linux. The inventory above keeps the old file names; the files that survived were renamed for what they now do:

| Old file | Now | What it does |
|---|---|---|
| `broker_directory.rs` | `dir_access.rs` | Directory and file grants, opened with `openat` under the granted roots |
| `broker_path.rs` | `grant_path.rs` | Path policy for directory grants |
| `broker_socket.rs` | `net_access.rs` | Opens the launch's grants and sockets before entry |
| `broker_loop.rs` | `io_state.rs` | The program's file, directory, network and Exec state |
| `broker_transport.rs` | `io_calls.rs` | The I/O entry points, each a direct call |
| `broker_endpoint.rs` | `endpoint_resolve.rs` | Resolves endpoints before confinement |
| `exec_broker.rs` | `exec_spawn.rs` | `posix_spawn` of granted programs |
| `exec_guest.rs` | `exec_handles.rs` | Exec capabilities and run handles |
| `budget.rs` | `plan_number.rs` | Number syntax for launch-plan values |

- `input_stream.rs` stays: it no longer copies stdin, and reads it directly as the program asks, which is what step 2 wanted.
- `Dir.snapshot` stays as a language API: it opens a file at a known length and reads it directly. Nothing is copied.
- A program granted `Exec` installs no OS sandbox, so the programs it starts can install their own (decision of 2026-12-12).
- Every Linux launch uses the in-process seccomp filter, which allows threads and `getrandom` (decision of 2026-12-12).
- Signing and TLS stay built into the runtime, in-process with AWS-LC (decision of 2026-12-12). Go's standard library does the same. Nothing here blocks a later move to packages, which stays under Later work.

## Later work

- **Signing and TLS as packages:** AWS-LC stays linked into the runtime, in-process, behind `Secret`, `Signer`, `TlsSigner` and the TLS grants. Moving them to packages that bind AWS-LC through `trusted extern fn`, as `@sqlite3` binds SQLite, is deferred: it touches the secret-handling grants and the FIPS build, and nothing in the single-process model depends on it.

## Open questions and risks

- **Cooperative tasks and threads:** `tasks.rs` runs tasks on one thread with stack switching. Should Witchy keep this as a library executor on top of threads, like Tokio, or replace it with plain threads?
- **Wasm host parity:** the Wasmtime host applies its own grants and limits. Should it follow the same rules, or stay a separate, stricter target?
- **What a compiler or runtime bug exposes:** without a broker, a miscompile can reach anything the sandbox allows. On Linux, Landlock still bounds it to granted roots and endpoints. On macOS, Seatbelt does so only for a program with C code or one whose manifest asks for it. Any other can reach what its user can.
- **Proofs that mention removed features:** contracts and tests that depend on budgets, snapshots or broker behavior must be found and rewritten.
- **C bindings:** how a trusted binding states its contract, and how Grimoire packages and reviews C sources, need their own design.
