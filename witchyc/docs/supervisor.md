# Connection workers and their supervisor

A program whose `main` takes a `Listener` is one instance. It accepts its own
connections, keeps its state in memory, and is what the
[HTTP server](wasm-http-server.md) is built on. Nothing here applies to it.

A program whose `main` takes a `Socket` is a worker for one connection. Something else
listens, accepts, and runs `main` once for each connection in a new instance. That
something is the supervisor, and it is the host: no Witchy code runs in it. Coven's four
workers (the mirror, the HTTPS mirror, review and CI) are of this kind, because a
request that traps or runs out of fuel must not affect the next.

## Declaring it

The grant document says so, beside the grants an operator reviews:

```toml
[supervisor]
worker = "connection"

[listen]
connection = "127.0.0.1:8443"

[limits]
waiting-connections = 16
connection-deadline-ms = 20000
```

| Entry | Meaning |
| --- | --- |
| `[supervisor]` `worker = "connection"` | The host accepts on the `[listen]` entry bound to `main`'s `Socket`, hands each accepted socket to a new instance of `main`, and runs one at a time. |
| `[limits]` `waiting-connections` | How many accepted connections wait for the worker. |
| `[limits]` `connection-deadline-ms` | How long one worker may run. |
| `[limits]` `*-per-connection` | A worker's share of the run's budgets. |
| every other section | The worker's grants: each instance is given them anew. |

The review of the document (`witchyc grants`, and a native build's launch plan) then
carries a line beginning `supervisor: declared`.

The compiler holds the declaration to the program:

| Document | `main` | Result |
| --- | --- | --- |
| `[supervisor]` | takes a `Socket` | Accepted. |
| `[supervisor]` | takes no `Socket` | Refused: a server that accepts its own connections takes a `Listener` and declares no supervisor. |
| none | takes a `Socket` | Refused, with what to add. |
| `[supervisor]` with another `worker`, or another entry | any | Refused. |

## What the supervisor keeps

The host's contract is the one the socket entry has had. Each line
names where it is tested.

| Contract | Test |
| --- | --- |
| No Witchy code runs in the supervisor; each connection has a new instance and its own accepted socket. | `macos_native_socket_entry_runs_once_per_connection`, `linux_native_serves_a_sandboxed_connection` |
| A worker that traps ends alone, and the next connection is served. | `declared_supervisor_serves_on_after_a_worker_traps_and_one_times_out`, `tests/supervisor/run.py` (macOS and Linux ARM64), `a_trap_in_a_connection_says_where_it_stopped` (Wasmtime) |
| A worker past its deadline ends alone. | the same, `manifest_socket_server_stops_exec_at_connection_deadline`, `macos_worker_setup_bound_and_connection_deadline_rearm_under_seatbelt` |
| Workers run one at a time; accepted connections wait in a bounded queue. | `two_hundred_clients_at_once_are_all_answered` (Wasmtime), `runtime/native/connection_queue.rs` |
| Budgets belong to the run and are shared; per-connection caps sit inside them. | `socket_entry_servers_share_directories_and_budgets_across_connections` |
| `LocalService` is given only to a connection worker. | `native_local_service_retires_a_malformed_reply`, the launch check "a LocalService requires a Socket entry" |
| Each worker has a fresh `TlsSigner` handle; the host keeps the key. | Coven's HTTPS witnesses (`coven/witchy2/tests`) |

## Moving an existing document

Add the two lines. Nothing else changes: the flags the Wasmtime host is given and the
launch plan a native executable embeds are the same with and without them, so a
document can be migrated before the host that runs it is replaced. Coven's six
documents for its four workers and the two native Linux test documents are migrated.

A document for a `Socket` program without `[supervisor]` is refused:

```
[supervisor]: main takes a Socket, so the host accepts connections and runs main once
for each in a new instance, and the document does not say so: declare it, `[supervisor]`
with `worker = "connection"`. A program that accepts its own connections takes a
`Listener` instead
```

## Nothing is inferred

No parameter type selects how a program is run. `main` runs once in its process, with
what its signature asks for handed to it; who starts that process, and how often, is
written down. In a grant document that is `[supervisor]`. In a run by hand with host
flags it is `--instance-per-connection`, without which both hosts refuse a `Socket`
entry. This reverses part of the decision of 2026-11-22 and was signed off on
2026-12-08 (docs/decisions.md, "No implicit supervisor").
