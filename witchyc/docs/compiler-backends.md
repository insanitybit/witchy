# Compiler backend boundary

Witchy source passes through parsing, type and ownership checking, specialization,
and proof admission. A build selects its target explicitly. The parser uses the
selection for `static if` and records the pointer width the checker uses for
`Usize`. The checked logical program describes types, places, ownership transfers,
calls, effects, and capability requests. Native launch review uses the same
source target as native builds. Resident analysis matches source, module
boundaries, and target before reuse.

Both backends use the same proof obligations, reachability selection, and
`nopanic` rules. The trap analysis reads specialized logical bodies. Published
artifacts reflect admitted proof facts. Native and WebAssembly
choose their own frame and storage layouts, calling conventions, runtime checks,
and instruction encodings.

`src/compiler/native/` lowers the logical program through Cranelift and builds
a native object. `src/compiler/wasm/` owns the Wasm IR, storage and linear
memory, task lowering, import indices, module encoding, backtrace labels, and
layout receipts. Each backend owns artifact publication. The Wasm package test
driver owns the test-image format and its runtime adapter. Its lowered
representation is private. A resident Wasm build can overlap proof preparation
and verification with backend lowering and emission. It keeps the resulting
bytes private until proof admission succeeds.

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
| Build and packaging | Source discovery, snapshot checks and policy gates are shared. The target drivers publish their own artifacts. The Wasm package test driver owns its synthetic guest entry and test catalog. Standalone vector objects select native host facts before lowering with Clang. |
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

On macOS ARM64, 606 Rust tests passed and one was ignored. Wasm passed all
2,106 runnable fixtures and eleven guarded-form comparisons with both fresh
and warm proof caches. Native passed 2,019 fixtures in each cache state,
including exact output comparisons, with zero failures or timeouts. The
qualification list accounts for the other 87 expectations specific to this
target. All three independent false-contract controls refused before native
publication. The focused native secret-store lookup-rights test also passed
with the pinned FIPS provider.

After rebasing over the stable-backtrace change, twelve focused fixtures
passed on both targets. Four interpolation fixtures also emitted byte-identical
Wasm modules against local main, including their backtrace labels.

A real-proof resident Wasm session admitted the initial build, reused its
image on an identical request, and refused a false contract with `W0402` while
preserving the prior image. It then checked the changed obligation in Lean and
published an edited image whose execution produced the expected result.

During qualification the split build paths exposed three embedded copies of
all 81 bundled standard modules. The shared static table restores one embedded
copy of each module. The release compiler went from 15,264,096 bytes with the
duplicate data to 13,856,928 bytes. The local-main baseline was 13,839,584 bytes.

Sixteen alternating native scalar runs per workload compared the release
compiler with local main at `2db6c4e`. All executions matched their expected
output. Times are medians in milliseconds, with the sample range in brackets.

| Native scalar workload | Local main | Separated backends |
| --- | ---: | ---: |
| Clean build through publication | 66.7 [60.1–92.9] | 66.8 [61.7–88.9] |
| Warm edit through publication | 69.9 [58.2–88.4] | 71.5 [62.2–91.1] |
| Clean build through verified output | 104.4 [95.3–136.2] | 103.9 [94.8–138.9] |
| Warm edit through verified output | 120.7 [102.3–141.0] | 122.6 [100.8–152.5] |

Four alternating runs timed the MBX-built `suite` profile with four Rust test
threads. Five paired end-to-end runs used six fixtures per target, warm proof
caches and two workers. Medians and sample ranges are in seconds.

| Test workload | Local main | Separated backends |
| --- | ---: | ---: |
| Unit tests | 1.186 [0.870–1.261] | 1.016 [0.903–1.153] |
| Integration tests | 12.969 [12.237–16.449] | 12.700 [12.166–13.262] |
| Native end to end | 1.487 [1.431–1.518] | 1.467 [1.346–1.555] |
| Wasm end to end | 0.290 [0.273–0.365] | 0.281 [0.262–0.337] |

`scripts/bench-native-go.py` compared equivalent scalar programs against Go
1.27.4, using five builds per mode and a fresh Go dependency cache for each
clean build. All outputs matched. Build medians and sample ranges are in
milliseconds. The Go column comes from the run alongside the separated compiler.

| Native scalar build | Local main | Separated backends | Go |
| --- | ---: | ---: | ---: |
| Clean build | 95.5 [95.0–124.0] | 89.1 [85.1–113.0] | 2,999.4 [2,731.2–3,109.8] |
| Warm edit | 78.5 [62.2–93.3] | 82.8 [61.0–92.8] | 193.1 [154.0–224.7] |

Twelve paired edits to `nopanic/proved.wy` measured source edit through native
publication. Each edit invoked Lean once for the changed obligation. All
executions matched their edited output. The build median was 325.3 ms
[304.0–335.2] on local main and 319.6 ms [302.2–336.8] with the separation.
The median paired difference was −0.2 ms, with six runs faster on each side.

### Linux ARM64 qualification

Revision `4c07aec` was qualified on Linux ARM64 with glibc in a network-isolated
container. The guest kernel was Linux 6.8.0-117 with Landlock ABI 4 and Docker's
default seccomp profile. The build used Rust 1.100.1 and MBX 2.0.0. A read-only
Lean 4.36.0 installation on the guest filesystem supplied standalone proofs.

From `witchyc`, run `CARGO_TARGET_DIR=/target mbx build --offline --locked --bin witchyc`.
Copy `tests/native-linux` to `/w` in
the container, set `WITCHY_RUNTIME_RUST_ARCHIVE` to the built runtime archive,
and run `sh /w/manifest-checks.sh`. All 24 checks passed, including `notes-tool`,
refused path escapes, confined broker operations, and child-process cleanup.
The [pinned provider build](../tests/native-linux/build-aws-lc.sh) supplies the
archive for a compiler built with `WITCHY_NATIVE_AWS_LC_ROOT`. The manifest
suite passed all 30 checks in that configuration, including signing under
confinement and refusal of invalid signer grants.

`WITCHY_WASM_TEST_LEAN_ROOT=/lean mbx test --offline --locked --profile suite`
passed 572 Rust tests. The separately selected real Lean audit test also passed.
Focused native fixtures verified exact output in default, checked, and observed
modes for `nopanic/proved.wy`, `thin-links/raw-allocation.wy`, and
`programs/heap-full.wy`.
The `nopanic`, invalid raw address, and stale typed pointer refusal fixtures
left the output path empty.
A resident session switched between Wasm and Linux with the same source,
reused the Wasm image, rejected a stale source key and a false contract, and
published an ELF executable with the expected output after a valid edit.

Linux uses ELF and Landlock plus seccomp. macOS uses Mach-O and Seatbelt.
Both native targets use 64-bit pointers. Wasm uses 32-bit linear memory and
host capability imports. The native ready-binding helper builds on
ARM64 macOS and Linux. Without one, and on x86-64 Linux, proof-bearing builds
use the standalone Lean checker.

Two paired Linux timing runs compared `adb7a39` and `4c07aec` with 16 and 32
samples per workload. The first and second median paired changes were
+0.23 ms and −0.21 ms for native vector object builds, and +0.10 ms and
+0.02 ms for scalar executable builds. The vector objects matched byte for
byte, and the scalar executables all printed the expected output.
