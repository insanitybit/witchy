# Memory sizes, fuel and the allocator

## Choosing sizes

| Compiler flag | Default | Range | Meaning |
|---|---|---|---|
| `--heap-pages=N` | 3 | 3 to 16384 | Pages of program memory. The heap starts at byte 98304. |
| `--stack-bytes=N` | 16384 | Multiples of 8, 1024 to 65536 | Call frame bytes below byte 66560. |

Grimoire reads `heap-pages` and `stack-bytes` from `[run]` and passes them with
the grant review. Compiler sessions use `prepare-grants INPUT DOCUMENT TEXT
[PAGES STACK]` and apply the reviewed sizes when publishing the module.

Allocations return an error when the requested extent cannot fit. Boxes and
collections own pointers into program memory. The allocator tracks extents
in private memory using 64 bytes of state and one byte per 32-byte quantum
of heap. The host's memory grant includes both memories. The compiler receipt
records the exact sizes. [Pointer memory](pointer-memory.md)

## Runtime limits

A run is granted what it may use. Defaults match the default build.

| Runtime flag (`witchy-wasmtime-host`) | Default |
|---|---|
| `--fuel=N` (or `--budget=N`) | 1,000,000 instructions |
| `--memory-pages=N` | 4 pages over both memories |
| `--module-bytes=N` | 65,536 |
| `--deadline-ms=N` | 1000, compilation included |
| `--output-bytes=N` | 65,536 bytes of console output (up to 256 MiB), kept until the run ends; up to 1 TiB with `--stream-output` |
| `--stream-output` | off: output is committed when the run finishes. On: passed on a line at a time, and shown whatever ends the run |
| `--fs-entries=N` | 256 files and directories made in a run (up to 1,000,000); each one made or moved also costs 256 of `--fs-bytes` |
| `--dir-id=DEV:INO`, `--data-only` | off; the granted directory must be that very one, and holds no hidden entry and no name a build reads (decisions, 2026-11-22) |
| `--plain-output` | off; with `--stream-output`, control and text-reordering characters are written out and lines beginning `witchy:` or `grimoire:`, as every line of the engine's and the launcher's does, are marked `\| ` |
| `--net-bytes=N`, `--fs-bytes=N` | 1,048,576 bytes each (up to 1 TiB); the first refusal is said once on standard error |
| `--lifeline=fd:N` | the engine ends with status 125 when the launcher's pipe closes, including runs with a deadline |
| `--deadline-ms=none` | no deadline; requires a lifeline |
| `--fuel-per-accept=N` | off; with `--listen`, the count is set to N at each accepted connection and after each whole wait for one |
| `--limit-name=FLAG=TEXT` | off; what a launcher calls one of the limits (`--limit-name=--fuel=[run] fuel`), used in the line said when it is reached |
| `--unmetered` | off |

`--unmetered` runs without the instruction count. The run is then bounded by the
deadline (the engine process exits with status 124), the memory grant and the
1 MiB stack, and not by a number of instructions; it cannot be combined with
`--fuel`. Counting costs about a quarter of the run time: 1,000,000 pushes and
20,000,000 `Vec.get` take 0.15 s counted and 0.11 s uncounted
(`tests/fixtures/scale/unmetered.wy` runs this way; a loop that never ends is
stopped by a 300 ms deadline with status 124). The default is unchanged: every
run is counted unless the caller asks otherwise.

A module larger than its grant is refused before it runs; running out of fuel
is a trap, and nothing is printed. The engine names the trap after the backtrace
(`trap: wasm trap: all fuel consumed by WebAssembly`), and for the instruction
budget says how to raise it; before, a run out of budget showed only a backtrace. `scripts/run-fixtures.py` reads both sets of
flags from an optional `FIXTURE.flags` file (`tests/fixtures/scale/big.flags`).

## Module limits

The engine still grants a module 64 KiB unless told otherwise, so a larger
module runs with `--module-bytes=N` (at most 16 MiB). The engine's limit on
instructions per module follows that grant, as before.

For an artifact supplied with a separate SHA-384 pin, pass
`--module-pin=sha384:HEX` with 96 lowercase hex digits. The host reads a
bounded regular file without following a symlink at the final name. It
checks the digest of the same in-memory bytes it admits and compiles.
A launcher can use `--module-fd=N` in place of the module path. This
mode requires the pin and an inherited, readable regular file. The host
reads from byte zero, even when the launcher already unlinked the file or
read through the inherited descriptor. The host claims each inherited
descriptor at most once. A module descriptor cannot refer to a secret's
file, even through a separate descriptor.

`tests/fixtures/scale/many-functions.wy`: 300 functions, 74 KiB of source, a
module over 64 KiB; its expected output was computed separately. By hand: 700
functions, a 208 KiB module, 0.09 s to compile with the debug compiler and
0.39 s to run including engine start.
