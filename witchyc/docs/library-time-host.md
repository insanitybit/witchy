# Elapsed time, file positions, environment names and datagrams

Four additions that reach the host, each through the capability that already stood for it:
a `Clock` for the time, a `Dir` and its `File`s for the file system, `Env` for the
environment, `Net` for the network. A program that was not handed the capability cannot ask.

## Durations to the nanosecond, and `Instant` (`import time`)

A `Duration` is whole nanoseconds in a `U64`, some 584 years at most. A literal names its
units, largest first, each once: `250ms`, `30s`, `1m30s`, `2h`, `1d`, `1w`, `500us`, `40ns`,
`1ms500us`.

| Method | Gives |
| --- | --- |
| `Duration.from_nanos(n)`, `from_micros`, `from_ms`, `from_secs`, `zero()` | One of a count. A count past what a Duration holds gives the longest there is. |
| `nanos()`, `micros()`, `ms()`, `seconds()` | The whole of it in that unit, rounded down. |
| `subsec_nanos()` | What is left after the whole seconds. |
| `is_zero()` | |
| `a + b`, `a - b`, `d * 4`, `times(n)` | Past either end stops the program, as for a `U64`. |
| `checked_add`, `checked_sub` | `Option<Duration>`. |
| `saturating_sub` | The difference, or no time. |
| `<`, `==`, `"${d}"` | Shown with each unit that is not zero: `1m30s`, `1ms500us`. |

`clock.now_ms()` is the time of day, which the machine's owner may set back. An `Instant` is
a reading of the clock that only goes forward:

```
let start = Instant.now(&clock)
work()
let took = start.elapsed(&clock)
```

| Method | Gives |
| --- | --- |
| `Instant.now(&clock)` | The reading now. |
| `elapsed(&clock)` | The Duration from the reading to now. |
| `since(earlier)`, `later - earlier` | The Duration between; none where `earlier` is the later. |
| `checked_since(earlier)` | `Option<Duration>`: `None` where `earlier` is the later. |
| `start + 5s` | An Instant, for a deadline. |
| `checked_add(d)`, `checked_sub(d)` | `Option<Instant>`. |
| `<`, `==` | |

An Instant has no number of its own and is not made from one: it says nothing about the
time of day, and two readings from different runs do not compare
(`time/instant-made.refused.wy`, `time/instant-number.refused.wy`).

Under a package test's pinned clock ([development](development.md)) an Instant reads the pinned
time, so `testing.advance(clock, 90)` moves an elapsed time by exactly 90 ms; setting the
wall clock back with `testing.set_time` does not take an Instant back
(`package-clock/pinned/test.wy`).

The host: the Wasm host supplies `clock_monotonic_ns`, imported by a module that reads an
Instant and admitted only with `--clock`; natively the runtime reads the operating system's
monotonic clock.

## Positions in a file, and metadata (`import fs`)

| `File<Read>` method | Gives |
| --- | --- |
| `seek(offset)` | Puts the reader `offset` bytes from the start: `Ok(length)`, the file's length. Past the end is the end. |
| `rewind()` | `seek(0)`. |
| `seek_from_end(back)` | Puts the reader `back` bytes before the end, or at the start of a shorter file: where it was put. |

`Err(WrongKind)`: the file is not one that is positioned; on a native target that is a file
opened with `open_snapshot`. A file being written is written from its start to its end and
has no `seek` (`fs/seek-write.refused.wy`).

`dir.metadata(path)` says what is at a path: `Ok(FileMetadata)` with `is_file()`, `is_dir()`
and `len()`, a file's length in bytes, or `Err(NotFound)`. It needs a directory that may be
read (`fs/metadata-write-only.refused.wy`). A file's length is learnt by opening it, so a
file the run may not open has no metadata; under the Wasm host, which reads a file when it
is opened, the file's bytes count against what the run may read (`--fs-bytes`). Times of
change, owners and permissions are not offered.

The host: the Wasm host supplies `fs_seek`, imported by a module that positions a file;
natively `seek` is the operating system's.

## The environment's names (`import env`)

`env.get(&allocator, "NAME")` reads a variable the run granted. `env.names(&allocator)`
gives the names of the granted variables that are set, as a `Vec<String>` in the order of
the names' bytes, and `env.count()` how many there are:

```
let names = env.names(&allocator)?
for index in 0..names.len():
    console.write_string(&names[index])
names.discard()
```

Only what the launch granted (`--env=NAME`, `--env=NAME=VALUE`) is named: the rest of the
machine's environment is not there to be listed, as it is not there to be read
(`host/env-names.wy`).

The host: `env_name_at` under the Wasm host and `witchy_env_name_at` natively, each over the
launch's own table of grants.

## Datagrams (`import net`)

`net.datagram(address)` makes a UDP socket for one address the `Net` reaches, written
`host:port` exactly as granted:

```
let socket = net.datagram("192.0.2.7:5353")?
socket.send(query.as_slice())?
let count = socket.receive(buffer.slice_mut())?
socket.close()
```

| `Datagram` method | Does |
| --- | --- |
| `send(bytes)` | Sends `bytes` as one datagram, all or none. `Err(TooLarge)`: longer than 65507 bytes, or than the run may still send. `Err(Refused)`: the peer answered an earlier datagram by saying nothing listens there. |
| `receive(&mut buffer)` | Takes the next datagram from the peer: how many bytes. What does not fit the buffer is lost. `Err(TimedOut)`: none came in the two seconds the host waits. |
| `close()` | Gives the socket back. |

The socket is connected to its address: what it sends goes there, and the operating system
hands it nothing that another address sent. A datagram may be lost, repeated or arrive out
of turn, and nothing is sent to make the socket, so making one does not say a peer is
there. Bytes sent and received count against the run's network budget (`--net-bytes`).

A `Datagram` is not a connection, and a connection is not made into one
(`net/datagram-stream.refused.wy`, `net/datagram-forged.refused.wy`).

Both targets make datagram sockets. Under the Wasm host the host makes the socket; a native
executable makes it itself, for an address its launch granted (`--net=HOST:PORT`), and its
sandbox admits UDP sockets only when some address is granted. On Linux the sandbox limits
the ports a TCP socket connects to and has no such rule for UDP, so there the granted
address is the runtime's check alone. Receiving on a granted port, the server's side, is
not offered on either target.

`tests/udp/run.py` exchanges datagrams with a loopback peer, with a stray datagram from
another port that the program must not see:

```
WITCHYC=... WITCHY_WASMTIME_HOST=... python3 tests/udp/run.py
```

Fixtures: `arithmetic/durations*.wy`, `time/`, `fs/seek*.wy`, `fs/metadata*.wy`,
`host/env-names*.wy`, `net/datagram*.wy`.
