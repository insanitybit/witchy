# Benchmarks

On macOS ARM64, compare native Witchy executables with equivalent Go programs:

```sh
python3 benchmarks/run.py --compiler PATH --target macos-arm64
```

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
