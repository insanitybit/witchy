# Compiler backend boundary

Witchy source passes through parsing, type and ownership checking, specialization,
and proof admission. A build selects its target explicitly. The parser uses the
selection for `static if` and records the pointer width the checker uses for
`Usize`. The checked logical program describes types, places, ownership transfers,
calls, effects, and capability requests. Native launch review uses the same
source target as native builds. Resident analysis matches source, module
boundaries, and target before reuse.

Both backends use the same proof obligations, reachability selection, and
`nopanic` rules. The trap analysis reads specialized logical bodies. A build can
use proof facts to discharge traps after proof admission. Native and WebAssembly
choose their own frame and storage layouts, calling conventions, runtime checks,
and instruction encodings.

`src/compiler/native/` lowers the logical program through Cranelift and builds
a native object. `src/compiler/wasm/` owns the Wasm IR, storage and linear memory,
task lowering, import indices, module encoding, and layout receipts. Each
backend owns artifact publication. The Wasm package test driver owns the
test-image format and its runtime adapter. Its lowered representation is
private. A resident Wasm build can overlap proof preparation with backend
lowering.

## Deliberate target differences

- Wasm uses a 32-bit linear memory address. Native ARM64 uses the 64-bit host
  address width. `Usize` follows that width, and `static if` can select source
  for the requested backend or operating system.
- The Wasm backend owns linear memory, frame limits, imports and fixed import
  signatures. The native backend owns machine frames, object linking and the
  native launch runtime. Runtime capability support is checked by the selected
  backend.
- Checked host operations carry authority and typed arguments. Wasm adds any
  padding its import signatures require when it emits a call.
- The Wasm package test driver publishes guest images and its test catalog.
  Package discovery, ownership checks and proof admission are shared compiler
  services.
- Wasm images are reusable only for the matching heap configuration and target.
  A cache hit still goes through proof admission for the current source.

## Boundary audit

| Area | What to verify |
| --- | --- |
| Source target selection | Static branches and pointer-width types agree with the selected target in normal builds, packages, diagnostics, and resident requests. |
| Shared checking and proof evidence | Source complexity limits and capability semantics apply independently of target ABI or runtime. Proof reachability and cache identities agree with fresh checking. |
| Host calls and entry grants | Typed operations and grant identities cross the boundary. Each backend owns its import or runtime ABI, slot encoding, and support decisions. |
| Build and packaging | Source loading and policy gates are shared. Target drivers own publication and runtime configuration. Package discovery and test adapter semantics remain independent of an artifact format. |
| Resident state | Cache entries identify all inputs that affect checked source or emitted bytes. Backend images carry no proof admission. Native requests cannot reuse Wasm state. |
| Qualification | Check exact fixture output and intended refusals on both targets. Compare cold and warm edits and test turnaround with matched builds under the shared benchmark reservation. |
