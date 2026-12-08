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
