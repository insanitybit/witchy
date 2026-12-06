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

| Area | Production path and boundary checks |
| --- | --- |
| Source targets | The parser selects static branches before method expansion. The checked program carries the pointer width. Native build and launch review select the same operating-system target. The manifest CLI test exercises a source whose native and Wasm entry parameters differ. |
| Shared language rules | Specialization checks reference containment and whether brands appear as runtime values. Ownership, effects, proof reachability and `nopanic` read the checked language representation. None of these checks needs an emitted module or target layout. |
| Proof admission | Both backends select obligations from the specialized instance plan. Reuse of a Wasm image still admits current proofs. Tests cover proof refusals, changed dependencies, and a native function with a frame that exceeds Wasm's default stack. |
| Host operations | Shared checking resolves capability rights, implicit arguments, and entry slot identities. Wasm encodes its imports, tags, and padding. The native backend encodes modes for its own runtime and links the object. Native lowering has no dependency on Wasm lowering, layout, or emission. |
| Build and packaging | Source discovery, snapshot checks and policy gates are shared. The target drivers publish their own artifacts. The Wasm package test driver owns its synthetic guest entry and test catalog. |
| Resident state and diagnostics | Checked analysis is keyed by source, file boundaries, and target. Wasm image reuse also checks heap configuration. The session dispatches Wasm diagnostics and builds explicitly. The existing Wasm tool commands and standard-library filenames remain stable for callers. |

## Qualification

Use matching release compiler configurations for the native and Wasm fixture
runs. Use a fresh proof cache for the cold run and the same cache for the warm
run. Check exact output and expected refusals, and include the resident-session
and cache tests from the Rust suite. Compare clean builds, warm source edits, and
test turnaround with local main using MBX and the shared benchmark reservation.

The MBX Rust suite exercises mixed-target analysis, proof cache invalidation,
publication guards, and native manifest selection. The focused fixture pass uses
a private proof cache and covers `nopanic` admission and refusal, escaping
borrows, erased brands, the two-buffer proof, directory traversal, and TCP
cancellation on both targets. A differential check against local main produced
byte-identical Wasm for directory traversal, bulk file I/O, secret-store file
descriptors, and TCP cancellation.

On macOS ARM64, 605 Rust tests passed and one was ignored. The fresh-cache Wasm
qualification passed all 2,106 runnable fixtures and eleven guarded-form
comparisons. The focused native secret-store lookup-rights test also passed
with the pinned FIPS provider.
