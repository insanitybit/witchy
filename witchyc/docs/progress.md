# Compiler status

Witchy emits native ARM64 executables on macOS and Linux, and WebAssembly
for the Wasmtime host. The compiler checks selected definitions, including
unused selected bodies. The checked program's `main` determines which
capabilities the host must supply.

- [Language guide](language.md) lists the supported language features and
  links to runnable fixtures.
- [Pointer memory](pointer-memory.md) defines ownership, loans, layout,
  initialization and raw pointer provenance.
- [Proofs](wasm-proofs.md) explains proof admission and the trusted boundary.
  [Proof-required memory](wasm-proof-memory.md) describes the checks for
  allocation operations and collection invariants.
- [Native backend](native-backend.md) describes native targets, runtime
  grants and test coverage.
- [Wasm production builds](wasm-production-build.md) describes the host
  profile, resource limits and deployment.
- [Benchmarks](benchmarks.md) describes the native and Wasm comparison tools.
