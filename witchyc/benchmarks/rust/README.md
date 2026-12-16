# Benchmarks Game Rust baselines

Source snapshots from the Benchmarks Game, under the [3-Clause BSD license](LICENSE).

| Workload | Rust submission | Local input |
|---|---|---:|
| fannkuch-redux | [Rust #2](https://benchmarksgame-team.pages.debian.net/benchmarksgame/program/fannkuchredux-rust-2.html) | 10 |
| fasta | [Rust #3](https://benchmarksgame-team.pages.debian.net/benchmarksgame/program/fasta-rust-3.html) | 250000 |
| mandel | [Rust #1](https://benchmarksgame-team.pages.debian.net/benchmarksgame/program/mandelbrot-rust-1.html) | 2000 |
| nbody | [Rust #1](https://benchmarksgame-team.pages.debian.net/benchmarksgame/program/nbody-rust-1.html) | 1000000 |
| spectral | [Rust #1](https://benchmarksgame-team.pages.debian.net/benchmarksgame/program/spectralnorm-rust-1.html) | 1000 |
| binary-trees | [Rust #5](https://benchmarksgame-team.pages.debian.net/benchmarksgame/program/binarytrees-rust-5.html) | 16 |
| k-nucleotide | [Rust #1](https://benchmarksgame-team.pages.debian.net/benchmarksgame/program/knucleotide-rust-1.html) | FASTA 1000 |
| pidigits | [Rust #4](https://benchmarksgame-team.pages.debian.net/benchmarksgame/program/pidigits-rust-4.html) | 1000 |
| regex-redux | [Rust #1](https://benchmarksgame-team.pages.debian.net/benchmarksgame/program/regexredux-rust-1.html) | FASTA 1000 |
| reverse-complement | [Rust #2](https://benchmarksgame-team.pages.debian.net/benchmarksgame/program/revcomp-rust-2.html) | FASTA 1000 |

Run from the compiler directory with MBX on PATH and the usual Witchy proof
environment. To use Cranelift, select a nightly toolchain with the
`rustc-codegen-cranelift-preview` component. For example, with the
nightly used for the local comparison,

```sh
export RUSTUP_TOOLCHAIN=nightly-2026-11-28
export RUSTC="$(rustup which rustc)"
export PATH="$(dirname "$RUSTC"):$PATH"
mbx reserve --cpus "$(sysctl -n hw.logicalcpu)" -- \
  python3 benchmarks/run.py --compiler "$WITCHYC" --target macos-arm64 \
    --rust-backend cranelift --rust-cache ~/Library/Caches/witchy-rust-baselines \
    --json /tmp/witchy-comparison.json
```

Use `--rust-backend llvm` for LLVM. Supplying only the cache path also
selects LLVM. Both modes build the target dependencies with the selected
backend. Cargo build scripts still run on the host. The optional cache
stores executables, compiler identity, flags and original build durations.
Every invocation measures current workload and control times, including on
a cache hit. Without a cache path the builds live in a temporary directory.

These are local input sizes. The upstream submissions and Witchy ports may use
different algorithms and thread counts. The runner checks stdout byte for byte
on every launch. FASTA input generation is outside the timed runs.
The [native comparison](../../docs/benchmarks.md) excludes the measured
Witchy sandbox setup interval and keeps all other launch costs by default.

Before the first offline build of the Cargo-based submissions, fetch the locked
dependencies with `mbx exec cargo fetch --locked --manifest-path benchmarks/rust/Cargo.toml`.
Pidigits uses system GMP through Rug. On Apple Silicon with Homebrew GMP,
set `CPATH=/opt/homebrew/include` and `LIBRARY_PATH=/opt/homebrew/lib`.
