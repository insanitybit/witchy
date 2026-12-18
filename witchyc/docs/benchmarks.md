# Benchmarks

## Native comparisons

On macOS ARM64, from `witchyc` with the proof environment set, run

```sh
mbx reserve --cpus "$(sysctl -n hw.logicalcpu)" -- \
  python3 benchmarks/run.py --compiler "$WITCHYC" --target macos-arm64 \
    --runs 9 --json /tmp/witchy-native.json
```

These are small development programs for finding regressions. The Go and
Rust programs may use other algorithms and thread counts. To compare the
languages, use the matched suites in the sibling `witchy-bench` directory.
They align algorithms and thread budgets. Its README names the current one.

The default compares Witchy and Go. Add `--rust-backend cranelift` for
[Rust with Cranelift](../benchmarks/rust/README.md). The runner warms
each program once, then rotates and reverses the order of launches. Every
workload must match Go's stdout byte for byte. The JSON includes every
measured launch, the control samples, the output digest and tool identities.
The `warmup` field keeps the first sample of each comparison separate.
An executable may already be warm from an earlier workload or cache hit.

**Native times and ratios exclude Witchy sandbox startup by default.**
The launcher still installs the sandbox. For each Witchy launch, the runner
subtracts the monotonic time spent in `witchy_confine` from that same
launch's wall time before taking the median. The comparison still includes
process loading, grant binding, worker startup, I/O, cleanup and exit.
Go and Rust use their full elapsed times.

The JSON records the scoring rule in `comparison`. The `comparison_ms`
samples drive the table and ratios. `launch_to_exit_ms` retains raw times
and `witchy_sandbox_ns` records the matching confinement intervals in
nanoseconds. Use `--include-sandbox` for full elapsed times or when
testing a compiler that predates the timing option. The default rejects
missing or invalid measurements.

Each round also runs a small program for each language that prints 42.
The Witchy control uses the workload's grants. Input controls leave the
data unread. `startup_control_ms` records full control launches and
`witchy_control_sandbox_ns` records their sandbox times when measured.
Controls help identify runs dominated by process startup. They include
output and shutdown and are never subtracted from the language comparison.
Increase the amount of work in one launch when possible. For example,
`--fasta-size 20000 k-nucleotide reverse-complement regex-redux`
uses a larger common input generated outside the timed region.
The Go reverse-complement reference also complements the middle base of
odd-length records. Check the first four line boundaries with
`(cd benchmarks/go/reverse-complement && go test main.go main_test.go)`.

The [map](../benchmarks/hashmap/README.md) and
[paired compiler](../scripts/native-bench-pair.py) comparisons apply the
same rule to both native compilers. The latter collects whole-process CPU
counters on separate launches. The TOML and foldhash harnesses remove each
Witchy launch's sandbox time before taking the difference between repeated
work and its copy-only or zero-iteration control. They also report raw
elapsed times. All four accept `--include-sandbox` for older compilers.
The HTTP benchmark separates post-readiness rates from server
lifetime and reports a control with the same listener grants. It defaults
to 15 load connections and 15 idle connections on native, leaving one
stream for the fairness or shutdown request. Never deduct a fixed sandbox cost.

Add `--parallel` to select the seven [threaded native programs](../benchmarks/witchy/parallel/).
Omit it for the sequential suite. Most of the Go programs use one thread,
so a ratio from this mode mixes the language with the number of cores.
To select a subset, use the workload names
`fannkuch-redux`, `spectral-norm`, `mandelbrot`, `binary-trees`,
`k-nucleotide`, `reverse-complement` and `regex-redux`.
For example, from witchyc with the usual proof configuration, run

```sh
mbx reserve --cpus "$(sysctl -n hw.logicalcpu)" -- python3 benchmarks/run.py --compiler PATH --target macos-arm64 --parallel --runs 3 mandelbrot binary-trees
```

Fannkuch fixes the last element in each of ten blocks of nine factorial
permutations. Each block has even length, so the signed checksums add
independently. Spectral norm uses one pool for forty passes. Four workers
each compute 250 rows in pairs, preserving the order of each row's sum.
The caller reuses the four output buffers and gathers them in row order.
Mandelbrot assigns twenty horizontal bands to workers. Trees assigns one
depth per worker. Reverse complement moves whole records to workers in
batches of up to eight and writes the results in input order. It also
uses buffered slice output, so its timing includes an I/O change.
The five long nucleotide queries and nine regex counts lend one shared
input slice to a [scoped team](parallel.md). Each worker returns a count.
The caller runs the frequency tables or regex substitutions, collects the
counts in output order and closes the input after the scope. Timings include
worker startup, admission, joins, cleanup and output. These programs permit
inline fallback when workers are unavailable.

The harness covers string construction and scanning, array and numerical loops, tree
allocation, sorting and map probes. The paired sources are under
[`benchmarks/witchy`](../benchmarks/witchy/) and
[`benchmarks/go`](../benchmarks/go/).

For native compile latency, run
[`scripts/bench-native-go.py`](../scripts/bench-native-go.py) with the same
workload on both compilers. Record tool versions, build state, proof cache
state, sample count and per-phase times. Keep cold and warm builds separate.
The scalar program is itself the small control. Each sample separates the
build through publication, the first launch of that output (`launch_run_ms`)
and its immediate second launch (`relaunch_ms`). These two launch diagnostics
retain the full elapsed times, including sandbox startup. Add `--session` to measure
the same edits in a warm Witchy build session. That time includes computing
the source digest and waiting for the compiler's publication reply.

The two Witchy builds of each edit produce identical bytes and alternate
which copy runs first. The second can start much faster. Compare the same
position in `launch_run_ms_by_copy` for both tools. Use an even sample count
for equal group sizes. Each sample's `witchy_copy` gives its position within
that edit. The immediate relaunch of each file is still timed separately.

For a Wasm comparison, pass `--host PATH` to `benchmarks/run.py`. The harness
uses the host's `--time` report for Wasmtime startup and guest execution as
well as launch-through-exit time. Use the trusted proof configuration for both
Witchy targets.

Run `python3 -B benchmarks/test_run.py` to check sample order, grant
selection, per-launch sandbox subtraction, output validation and Rust
artifact reuse without timing a program.

## Development and sequential measurements (2026-12-14)

On an Apple M5 Pro with 15 logical CPUs, macOS 27.2, MBX and warm release
artifacts, local main `99b19fd3` and the candidate alternated after warmup.
The times below are medians. The compiler suite includes the new tests.
The existing Grimoire two-second target and five-second limit still apply.

| Command or edit | Pairs | Before | After |
| --- | ---: | ---: | ---: |
| One exact Rust unit test | 12 | 311 ms | 209 ms |
| Edit the test and run it with `--incremental` | 10 | 3.43 s | 3.13 s |
| Edit a lexer diagnostic and run `t/build --incremental` | 10 | 2.38 s | 2.19 s |
| `t/test rust --lib` | 12 | 761 ms | 520 ms |
| `t/test rust` | 8 | 7.12 s | 4.71 s |
| `t/test python` | 8 | 3.79 s | 3.38 s |
| `t/test` | 7 | 10.93 s | 8.29 s |
| Native scalar edit in a build session | 20 | 50.4 ms | 35.2 ms |
| `generic-proof-stack.wy` edit in a build session | 20 | 56.4 ms | 41.0 ms |

The full command ranged from 10.73 to 11.68 seconds before and 8.08 to
8.79 seconds after. The Grimoire worker alone still took about 3.2 seconds.
Each edit publishes a fresh executable. A one-shot link still uses the
system driver. With `bench-native-go.py --session --samples 9`, clean
proof-free publication took 55.9 ms for Witchy and 1,655 ms for Go 1.27.4
with an empty build cache. Warm edits took 55.6 ms with the ordinary
Witchy command, 42.7 ms in a session and 146.3 ms with Go.

On `pidigits` at 1,000 digits, launch to exit fell from 43.87 to 22.48 ms
over 14 pairs. The corresponding controls took 12.30 and 11.86 ms.
Rust with Cranelift and GMP took 11.08 ms with a 7.63 ms control.
The shared BigNat change also reduced Wasm guest time from 36.62 to
15.41 ms over 12 pairs. At FASTA size 1,000 the native reverse-complement
program and control both took about 11 ms, so use larger inputs to study
the cost of the work.

## Loan-check baseline (2026-12-10)

Measured with `WITCHY_LOAN_TIMES=1` ([what it counts](decisions.md#measuring-the-loan-check-2026-12-10)):
a floor on the loan check's cost, inside the whole body check. Release build of 816baa15
plus the instrumentation, Apple silicon, proof cache warm, each program built 7 times and
the median kept; "adjusted" takes one clock read (16 ns) off per timed span. Whole compile
is `witchyc build` from launch to exit with the variable unset, against the uninstrumented
compiler.

| Set | Programs | Functions checked | Loan ms | Adjusted ms | Body check ms | Adjusted share | Whole compile ms, new / base |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Benchmarks, library, two examples, two fixtures | 31 | 15,527 | 57.4 | 40.7 | 455.7 | 8.9% | 1,251 / 1,240 |
| `examples/` | 101 | 14,410 | 49.9 | 35.8 | 423.7 | 8.5% | 2,221 / 2,154 |
| Fixture corpus (compiled, refused ones too) | 2,673 | 668,151 | 1,652 | 1,119 | 15,049 | 7.4% | 65,545 / 63,429 |

The library is compiled as three programs that import all 73 modules between them:

| Program | Functions | Adjusted ms | Body check ms | Share | Heaviest function |
| --- | ---: | ---: | ---: | ---: | --- |
| library, part 1 | 2,396 | 7.8 | 79.5 | 9.8% | `shortest`, 93 µs |
| library, part 2 | 2,766 | 10.6 | 106.2 | 10.0% | `connection`, 186 µs |
| library, part 3 | 220 | 0.4 | 4.8 | 7.6% | `String.eq`, 14 µs |
| `examples/http/users.wy` | 1,030 | 3.3 | 36.7 | 8.9% | `connection`, 209 µs |
| `benchmarks/toml/bench.wy` | 772 | 1.6 | 22.8 | 7.1% | `Toml.parse_as`, 54 µs |
| `benchmarks/witchy/*.wy` | 233-481 | 0.3-1.0 | 4.8-11.5 | 6.9-8.9% | |

The loan check is 7-10% of body checking, and body checking a quarter to two fifths of a warm
build. The heaviest function seen in the corpus is `HashMap.close_hole`, 1.7 ms of loans
in 11.9 ms of checking. Interleaved runs with the variable unset (21 each) put the
instrumented compiler within noise of the uninstrumented one (-1.0% to +2.6%); the
whole-compile columns above, taken in separate passes, differ by up to 3% for the same
reason. A later loan checker is held to these numbers on the same programs. The raw figures
are kept outside the repository with the measuring script.
