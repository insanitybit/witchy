# Qualification of the language, runtime and HTTP designs

This records how the work for DESIGN.md and HTTP-DESIGN.md (in the design repository)
was qualified: the thresholds, set before anything was measured, then the measurements
and the platforms they were taken on.

## Thresholds

Set on 2026-12-08, before any measurement below was taken. The existing implementation
is `main` at `8e270ea`, built in its own worktree with the same toolchain, on the same
machine, in the same session. Each figure is the median of five runs unless it says
otherwise. A threshold missed is recorded as missed, with the figure.

### Against the existing implementation

| # | Measure | Threshold |
| --- | --- | --- |
| T1 | Clean compilation (empty proof cache) of `examples/echo/server.wy`, `examples/echo/tasks.wy` and `examples/https-server.wy`, to Wasm and to native macOS ARM64 | at most 1.10 times the existing compiler, each |
| T2 | Warm compilation (proof cache filled) of the same | at most 1.10 times, each |
| T3 | Wall time of the fixtures both trees hold, Wasm corpus | at most 1.10 times |
| T4 | Wall time of `t/test rust` and of `t/test python`, new tests included | at most 1.15 times, each |
| T5 | Concurrent echo, task server (`scripts/bench-echo-concurrent.py`, its four cases), Wasmtime: round trips per second | at least 0.95 times, each case |
| T6 | The same: p99 latency | at most 1.15 times, each case |
| T7 | The same: the task server against the event loop, both from the new compiler | no case more than 15% behind (the 2026-11-17 figure was 5 to 14%) |

### New workloads

These have no predecessor, so each is held to the echo task server measured in the same
session on the same host, or to the server's own configured bounds.

| # | Measure | Threshold |
| --- | --- | --- |
| T8 | `examples/http/users.wy`, `GET /users/1` on 32 keep-alive connections over loopback: requests per second | at least 0.40 times the echo task server's 32-connection, 64-byte round trips per second, on Wasmtime and on native macOS ARM64 |
| T9 | The same: p99 latency | at most 4 times the echo task server's p99 in that case |
| T10 | Memory for an idle keep-alive connection: growth in resident memory from 0 to 48 open idle connections, divided by 48, native macOS ARM64 | at most 64 KiB (a 32 KiB stack, an 8 KiB head limit, and records) |
| T11 | Resident memory of the idle server with no connection, native macOS ARM64 | at most 32 MiB |
| T12 | Shutdown: from `POST /stop` answered to process exit, with 32 idle keep-alive connections open | at most 500 ms |
| T13 | Cancellation: a connection that sends half a request head is closed within its `exchange_ms` (2000 ms in the example) plus | 250 ms |
| T14 | Fairness: with one connection held open and silent, the other 31 complete their requests | all complete; p99 within T9 |

### Fixtures and end-to-end tests

Every acceptance fixture runs and every refusal fixture is refused with its message, on
each backend that implements the feature. A backend that does not implement one says so
at build time, and the line is recorded here as unsupported and not as a pass.

## Results

Measured on 2026-12-08 on one machine (Apple silicon, 15 cores, macOS 27.2), after the
thresholds above were committed. Nothing else was building while a figure was taken.

### Against the existing implementation

| # | Result | Verdict |
| --- | --- | --- |
| T1 | Clean, new over existing: `echo/server.wy` 0.99 (Wasm) and 0.95 (native); `echo/tasks.wy` 0.90 and 0.99; `https-server.wy` 0.87 (Wasm). Absolute: 0.71 to 0.87 s. | met |
| T2 | Warm: 1.06 and 0.96; 0.91 and 1.02; 1.01. Absolute: 0.03 to 0.10 s. | met |
| T3 | 2,104 fixtures both trees hold, six jobs: 18.96 s against 21.46 s, 0.88. | met |
| T4 | `t/test rust`: 23.91 s against 23.05 s, 1.04 (one run each; 636 tests against 634). `t/test python`: 4.49 s against 4.29 s, 1.05 (median of three). | met |
| T5 | Task server, new over existing, two runs of five repetitions: 1.00, 0.99, 1.00, 0.97 and 0.98, 1.02, 1.01, 0.97. | met |
| T6 | p99, the same runs: 1.06, 0.98, **1.19**, 1.05 and 1.03, 1.05, 1.09, 1.05. | missed once: see below |
| T7 | Task server against the event loop: +1.4%, -2.5%, +0.3%, -1.3%; second run -0.2%, -3.2%, -3.1%, -4.0%. | met |

`https-server.wy` has no native figure: both compilers refuse it without a launch plan
(`TlsSigner has no native launch grant`).

T6, 128 connections x 250 x 64 bytes: 1,948 us against 1,641 us in the first run, 2,126 us
against 1,943 us in the second. The existing implementation alone moved from 1,641 to
1,943 us between the runs (1.18), and the Go server's p99 moved from 1,472 to 1,714 us in
the first run's pair. This case takes 250 round trips on each connection and its p99 is not
stable to 15% on this machine; the threshold as set was missed in one run of two. The
round trips per second of the same case were 1.00 and 1.01.

Echo, round trips per second and p99 in us, first run (existing, then new):

| Case | Event loop | Tasks | Event loop | Tasks |
| --- | --- | --- | --- | --- |
| 1 x 4000 x 64 B | 24,866 / 107 | 24,979 / 102 | 24,685 / 107 | 25,027 / 108 |
| 32 x 1000 x 64 B | 102,794 / 696 | 101,798 / 756 | 103,776 / 745 | 101,130 / 740 |
| 128 x 250 x 64 B | 109,194 / 1,507 | 105,903 / 1,641 | 105,775 / 2,025 | 106,109 / 1,948 |
| 32 x 250 x 4096 B | 88,804 / 851 | 84,159 / 901 | 82,601 / 929 | 81,493 / 942 |

### New workloads

`scripts/bench-http.py`, five repetitions.

| # | Wasmtime (32 connections) | Native macOS ARM64 (15 connections) | Verdict |
| --- | --- | --- | --- |
| T8 | 51,035 requests/s; echo 108,786; 0.47 | 15,764; echo 23,355; 0.67 | met on Wasmtime; native not as specified |
| T9 | p99 952 us; echo 558; 1.71 | 1,222 us; echo 1,212; 1.01 | the same |
| T10 | not measured (the host's memory, not the program's) | 42.7 KiB for each idle connection, 15 of them | met at 15, not at 48 |
| T11 | | 5.1 MiB | met |
| T12 | 9 ms, 32 idle connections | 4 ms, 15 idle connections | met |
| T13 | closed at 2,001 ms | closed at 2,002 ms | met |
| T14 | all complete; p99 918 us, 1.65 times echo | all complete; 1,181 us, 0.97 | met |

These historical native figures used 15 connections because that runtime
held 16 streams. The [current native runtime](native-backend.md#endpoint-scoped-networking)
grows its socket table on demand. The HTTP benchmark now defaults to the
original 32 load connections and 48 idle connections on native too.

T12 was 2,043 ms when first measured: a stopping server waited out the time limit of
every idle connection. `serve` now closes a connection with no request begun as soon as it
stops (`Port.is_shut`, `Port.shut_key`), and the end-to-end test holds an idle and a
silent connection across a stop.

The server's heap bounds how many connections it holds: built with `--heap-pages=64`
(4 MiB), the example answered 503 from the thirtieth connection. The benchmark builds
it with 256 pages.

## Platforms

| Backend | Fixtures | End to end | |
| --- | --- | --- | --- |
| Wasmtime, macOS ARM64 host | whole corpus, 2,156 | HTTP server (`tests/http_server/run.py`), HTTPS client, `t/test rust`, `t/test python` | qualified |
| Native, macOS ARM64 | borrowed tasks, shared cell, task groups, closures, effects, exchanges, HTTP server: 108, each built three ways by `scripts/native-checked.py` | HTTP server `--native`, HTTPS client, the native Rust tests | qualified |
| Native, Linux ARM64 | 19 directories this work touches, 310 fixtures: 292 pass, 3 unsupported, 13 trap fixtures not run, 2 fail (below); the changed directories again after the last library change, 90 pass | HTTP server `--native` | qualified, with the two exceptions |
| Native, Linux x86-64 | all 7 of `static-eval`, and a sample of 243 of the rest: 235 pass, 5 unsupported, 2 skipped, 1 fails (below) | Coven and Grimoire's release and build witnesses, in an emulated machine (below) | partly qualified |

Linux ARM64 ran in a container on the same machine (Debian 12, glibc, kernel with
Landlock and seccomp, `--security-opt seccomp=unconfined` so the program can install its
own filter), with the compiler built there and fresh Lean 4.36.0 checks
(`scripts/native-qualify.py`).

- Unsupported there: `http-client/requests.wy`, `net/https-origin-refusals.wy` and
  `tls/record.wy` need a compiler built with `WITCHY_NATIVE_AWS_LC_ROOT`. The typed HTTPS
  client is therefore not qualified on Linux.
- `net/greet-server.wy` ended at the launcher's deadline. The macOS list skips it for the
  same reason: whether `accept` gives up first varies from run to run.
- `tls/key-schedule.wy` exits 0 and prints nothing. The existing compiler built in the same
  container does the same, so this is not from this work; it is not explained here.
- The whole corpus was not run on Linux: with fresh checks and no proof cache it is about
  five hours. Of the first 48 fixtures, in `arithmetic`, two failed
  (`array-index-order.wy`, `array-large-frame.refused.wy`), which docs/native-backend.md
  covers: "Native Linux currently implements a smaller subset."

### Build inputs and static evaluation

On 2026-12-22, on `269fc5a9`, in the same kind of container with four CPUs and Lean 4.37.0:
both installers complete, and against the programs they installed the staging, build script,
pack, embedded release and C review witnesses pass as an ordinary user. All 7 `static-eval`
fixtures pass, and of the 243-fixture sample used for x86-64 (below) 236 pass, 5 are
unsupported (launch flags) and 2 have no expected output.

Building there is slow: 4 min 30 s for the compiler, about 18 minutes for Coven and 1 min 40 s
for Grimoire. The ready proof checker is built only on macOS, so on Linux each build starts
Lean afresh and proves the library again, and `WITCHY_PROOF_CACHE` is not used, since its
entries are tied to a ready checker. `web_publish_native.wy` took 27 to 29 s there whether or
not it had been built before, against 0.2 s on the Mac with the ready checker and 9 to 10 s
without it. (Other checks were running in the container at the time.)

Later that day the ready checker was built for arm64 Linux, and Coven's installer stopped
compiling SQLite once for each program. In the same container Coven then took 36 s and Grimoire
2 s, with an empty proof cache. Before that comes one build of the compiler with the library's
proofs, about 4 minutes, and one of the checker, about 2. All 138 tests of the regex package and
the 10 `static-eval` fixtures pass there.

All 4,482 fixtures were then run in that container, at `57ed806b`, with three jobs: 26 minutes,
no failure, and the same outcomes as on the Mac. After a small edit of the compiler,
packaging it again there takes 4 to 5 minutes, nearly all of it rustc on the compiler's own
crate. `t/build --incremental` takes about one.

### After the supervisor was removed

The supervisor of connection workers is gone (`docs/decisions.md`, "No supervisor"). On the
commit that deletes it from both hosts, on macOS ARM64: the Rust suite (one failure, which
also fails on `main`), the host's tests, 2,156 Wasm fixtures, 285 Python tests, the HTTP
server and socket harnesses on Wasmtime and native, the HTTPS client harness on Wasmtime,
Coven's 162 tests and its HTTPS witness. A `LocalService` exchange for each accepted
connection was driven end to end on both. On Linux ARM64, in a container: the compiler and
runtime build, the library tests pass, and 54 of 55 `wasm_cli` tests pass, all 26
`native_linux` tests among them; the one failure needs clang, which the image lacks. The
HTTP server harness passes there natively, and of the 105 fixtures in `net`, `http-server`
and `host`, 53 pass, 7 are unsupported (one needs a compiler built with AWS-LC, six a secret
launch grant that native has not got), 44 trap fixtures are not run, and one fails:
`net/greet-server.wy`, at the launcher's deadline, as before. The rest of the corpus was
not rerun on Linux.

`scripts/bench-http.py` again on that commit, five repetitions, macOS ARM64. On Wasmtime at
32 connections: 50,919 requests/s against echo's 107,238 (0.47), p99 935 us against 569
(1.64), fairness p99 928 us, stop 9 ms, half a head closed at 2,001 ms. Native at 15
connections: 16,627 against 25,871 (0.64), p99 1,056 us against 1,092 (0.97), fairness p99
1,083 us, 5.1 MiB idle, 42.7 KiB for each idle connection, stop 4 ms, half a head closed
at 2,009 ms. Every verdict in the table above stands. The HTTPS client harness passes on
native macOS with a compiler built with AWS-LC. T1 to T7, which compare against the
existing compiler, were not rerun.

### After the runtime took the wait

`Runtime.block_on`, the poll that takes no capability, `From<E>` for `?`, and `serve` run
under the program's runtime (`docs/decisions.md`, "The runtime owns the wait"). On macOS
ARM64: the Rust suite (the one failure that also fails on `main`), the host's tests, 2,172
Wasm fixtures, 285 Python tests, the HTTP server and socket harnesses on Wasmtime and
native, the HTTPS client harness on Wasmtime, Coven's 162 tests and its HTTPS witness. On
Linux ARM64, in a container: the build, the HTTP server harness natively, and the
fixtures of `net`, `http-server`, `task-groups`, `task-exchange`, `borrowed-tasks`,
`shared`, `try`, `tuples` and `discard`: 102 pass, one is unsupported without AWS-LC, and
`net/greet-server.wy` fails at the launcher's deadline as before.

`scripts/bench-http.py`, five repetitions. On Wasmtime at 32 connections: 50,838
requests/s against echo's 107,868 (0.47), p99 711 us against 359 (1.98), fairness p99
662 us, stop 11 ms, half a head closed at 2,002 ms. Native at 15 connections: 17,305
against 26,502 (0.65), p99 1,074 us against 656 (1.64), fairness p99 1,009 us, 5.1 MiB
idle, 42.7 KiB for each idle connection, stop 5 ms, half a head closed at 2,008 ms. T8 to
T14 are met as before. Against the server before this change, measured in interleaved
pairs on Wasmtime, the rate is within 1%, p99 is lower, and the median latency is about
8% higher (576 to 622 us); that rise was not explained.

### Linux x86-64

#### Under user-mode emulation

The compiler builds a native program only for its own host (`W0401: linux-x86-64 requires
witchyc built for that host`), so an x86-64 build needs x86-64 execution. The only kind on
this machine is user-mode emulation in a container, and two things stop there:

1. The Lean checker has a fixed 10-second deadline, and under emulation it does not meet
   it: every fixture with obligations was refused with `standalone Lean proof checker
   exceeded its 10-second deadline` (`borrowed-tasks/scope.wy` after 56 s). The 23 running
   fixtures of the seven directories tried were all refused this way. (The limit has since
   become 10 seconds of CPU time with a 60-second elapsed ceiling. This was not tried again.)
2. A program without obligations builds (`examples/native-scalar.wy`, 0.4 s) and then
   refuses to start: `native sandbox Landlock ABI query: Function not implemented`. The
   emulator does not implement Landlock, and the launcher fails closed.

What was done: the compiler cross-builds for `x86_64-unknown-linux-gnu`; that compiler,
emulated, refuses all 25 refusal fixtures of those directories with the expected messages.
Those are limits of user-mode emulation, not of the target.

#### In an emulated machine

QEMU's full-system emulation (`qemu-system-x86_64`, TCG) boots a real x86-64 kernel, which
has Landlock and seccomp: Debian's 6.12.117, Landlock ABI 6, with a Debian 12 userland. The
compiler was cross-built with proof limits 300 (CPU) and 100 (elapsed) times longer, since Lean
exceeds 10 seconds of CPU time on the larger programs under emulation. It compiled the tools
under user-mode emulation, except Coven's SQLite workers, whose C needs the compiler's own
sandbox and so was compiled in the machine. There:

- `static-eval/embed.wy` built in about two minutes and gave the expected output. The
  compiler with its normal limits also builds it, under user-mode emulation.
- `native_review_c_witness.py`, `native_build_script_witness.py`, `native_stage_witness.py`
  (with the prepared builder), `native_pack_witness.py` and
  `native_embedded_release_witness.py` passed as an ordinary user, with their own timeouts 60
  times longer. The last one packs, signs, seals, publishes,
  fetches, locks, reviews, builds and runs a library with an embedded file and C code.

This found one defect, since fixed: the filter for programs with package C code allowed
`readlinkat`, `faccessat` and `unlinkat` but not `readlink`, `access` and `unlink`, which
glibc still calls on x86-64, so `@sqlite3` could not open a database there.

The fixtures were run there by `scripts/native-qualify.py`: `static-eval` whole, and every
eighteenth of the others that are not trap fixtures. The five unsupported ones ask for launch
flags native programs do not take. The one failure was a refusal whose expected message was
out of date on every host, since corrected. `grimoire/install-native` also completed there,
and so did `coven/install-native` with its SQLite workers (2 h 25 min under emulation, with a
stand-in for `mbx` that supplied one cross-built helper).

Testing on x86-64 stopped there on 2026-12-22: emulation is too slow, and deployment is
assumed to be on ARM64. The witnesses above used tools built one by one, not the installed
ones. The rest of the corpus and the HTTP harnesses have not run on x86-64, and nothing here
measures speed. Finishing needs an x86-64 machine; the commands are those used for ARM64.
