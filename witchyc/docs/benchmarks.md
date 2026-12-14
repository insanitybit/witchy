# Benchmarks

On macOS ARM64, compare native Witchy executables with equivalent Go programs:

```sh
python3 benchmarks/run.py --compiler PATH --target macos-arm64
```

Add `--parallel` to select the five [threaded native programs](../benchmarks/witchy/parallel/).
Omit it for the sequential suite. To select a subset, use the workload names
`mandelbrot`, `binary-trees`, `k-nucleotide`, `reverse-complement` and `regex-redux`.
For example, from witchyc with the usual proof configuration, run

```sh
mbx reserve --cpus "$(sysctl -n hw.logicalcpu)" -- python3 benchmarks/run.py --compiler PATH --target macos-arm64 --parallel --runs 3 mandelbrot binary-trees
```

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

The harness checks exact stdout before measuring launch-through-exit time.
It covers string construction and scanning, array and numerical loops, tree
allocation, sorting and map probes. The paired sources are under
[`benchmarks/witchy`](../benchmarks/witchy/) and
[`benchmarks/go`](../benchmarks/go/).

For native compile latency, run
[`scripts/bench-native-go.py`](../scripts/bench-native-go.py) with the same
workload on both compilers. Record tool versions, build state, proof cache
state, sample count and per-phase times. Keep cold and warm builds separate.

For a Wasm comparison, pass `--host PATH` to `benchmarks/run.py`. The harness
uses the host's `--time` report for Wasmtime startup and guest execution as
well as launch-through-exit time. Use the trusted proof configuration for both
Witchy targets.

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
