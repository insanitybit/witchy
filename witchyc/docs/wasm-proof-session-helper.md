# Reproducible diagnostic proof helper

The packaged helper retains only the fixed imported SDK context. Every supplied
program declaration, inline tactic, theorem, unused lemma, expected type and axiom
audit is checked afresh. It is an `UNSEALED_DIAGNOSTIC` backend, not portable
admission. Without an explicit ready binding, publication uses strict one-shot full SDK A/B checks.
The body-interface builder also emits the trusted operator record for
[production builds](wasm-production-build.md).

`tools/proof-session/Resident.lean` is the working plain native helper source;
the builder copies it unchanged and performs no bootstrap-prefix generation.
The helper validates/removes only the exact fixed import header, then processes
the entire remaining module in a fresh command state. No selected program proof
or fixed tactic is cached. The earlier fixed-prelude bootstrap experiment is
parked: matched results did not establish a material practical improvement.

`src/compiler/proof_prelude.lean.in` remains the Rust generator's authoritative prefix,
included byte-for-byte. It does not become a prechecked helper environment and
does not change generated proof-module bytes or any model/audit identity.

`t/bootstrap --proofs` builds the body-interface checker every worktree shares. The plain
helper is for diagnostics. Build the compiler and the builder through the project's normal MBX
workflow, then from the repository's root:

```
witchyc/target/release/proof-checker plain /absolute/new-directory \
    /absolute/compiler /absolute/private-selected-sdk
```

`new` in place of `plain` builds a body-interface checker with a runtime and a binding of its own,
and `shared` keeps one in a directory and builds it again only when an input changed. The source is
`tools/dev/src/proof_checker.rs`. It runs on ARM64 macOS and Linux.

The directory must be new and outside the SDK and the source tree. A build that fails says which
command failed and what it printed, and leaves no directory. No package installation, network,
global SDK selection or privilege is used, and the SDK is only read. For low-latency generation
mode, prepare a fresh distinct-inode private readonly copy of the SDK, close its writers, and keep
it unchanged throughout the build and the session.

The builder compiles `Resident.lean` to C with the SDK's Lean (trust 0, one thread, 2048 MB),
compiles the Rust adapter through MBX, and links both with the SDK's `leanc`, the SDK's private
library path and `/usr/bin/clang`, or on Linux the SDK's own Clang. Each command has a cleared environment and 120 seconds. The
adapter requires the Lean 4.37 object layout for 64-bit ARM, so the builder refuses another version or
other runtime headers. It reads the SDK's identity and the compiler's and sources' digests before
and after, and refuses if one changed. A finished build has not been qualified: check it with the
script below before use.

The packed imports hold addresses in the libraries the helper runs with, so they are good for
exactly those. `tools/proof-session/system.rs` names the system's: on macOS the shared cache's UUID,
and on Linux the build IDs of glibc's `libc`, loader and `libm`. The helper compares all of it before
it reads an image. The compiler does so when it reads the binding, but for `libm`, which it may not
have loaded. After a system update an installed compiler goes back to the SDK, and a checker named by
`WITCHY_WASM_READY_BINDING` is refused until it is built again. Linux needs glibc 2.34 or later, where
the other libraries Lean names are empty.

`witchyc wasm-toolchain-id /absolute/sdk` prints an SDK's identity. It grants no proof, selection or
immutability authority.

`scripts/test-proof-helper-abi.py` checks accepted and rejected proofs through
the plain helper and through each supplied body-interface binding. It also checks
that rejection preserves the prior output. Pass the compiler, plain helper, SDK,
and one or more `--binding` paths. The plain helper can be built with Rust ASan
and Lean's generated C with Clang ASan and UBSan for the same focused check.
That UBSan instrumentation covers generated C, while the Rust adapter has ASan
instrumentation. Lean's prebuilt libraries are outside this instrumentation.
For example, with `LEAN_SDK`, `HELPER_BUILD`, `COMPILER`, and `BODY_BINDING`
set to absolute paths, and `mbx` on PATH:

```sh
mbx exec "$(rustup which --toolchain nightly rustc)" \
  -Zsanitizer=address --edition=2024 --crate-type=lib --emit=obj \
  -Copt-level=1 -Cpanic=abort tools/proof-session/native.rs -o /tmp/witchy-helper-asan.o
LEAN_CC="$(brew --prefix llvm)/bin/clang" "$LEAN_SDK/bin/leanc" \
  -O1 -g -leanshared -fsanitize=address,undefined -fno-sanitize-recover=all \
  "-Wl,-rpath,$LEAN_SDK/lib/lean" -L "$LEAN_SDK/lib" \
  -o /tmp/witchy-helper-sanitized "$HELPER_BUILD/Resident.c" /tmp/witchy-helper-asan.o
ASAN_OPTIONS=detect_leaks=0 python3 scripts/test-proof-helper-abi.py \
  --compiler "$COMPILER" --plain-helper /tmp/witchy-helper-sanitized \
  --sdk "$LEAN_SDK" --binding "$BODY_BINDING"
```

The SDK and plain helper build must come from the pinned Lean version. Leak
detection is disabled for Lean's retained runtime objects in this check.

After qualification, set existing operator configuration and keep this process's
stdin open across edits (source hash must match the exact current file each time):

```
export WITCHY_WASM_LEAN_ROOT=/absolute/private-selected-sdk
export WITCHY_WASM_NATIVE_HELPER=/absolute/fresh-helper-output/proof-session-helper
/absolute/compiler wasm-session-trusted-generation-diagnostic /absolute/program.wy EXPECTED_SDK_SHA256
check edit1 EXPECTED_SOURCE_SHA256
```

Edit in another terminal, compute the new source SHA and send another check line.
EOF closes/reaps; restart after at most8 proof requests. Do not raise request,
10s,2GiB or64KiB bounds. Records contain Wasm SHA only; no Wasm/artifact publication.
`wasm-session-diagnostic FILE` instead retains full SDK scans per proof request.
The exact helper's historical A/B comment describes that route; Rust's explicit
selected-generation policy controls the opt-in route, not the helper itself.

Selected-generation mode assumes
`selected_readonly_generation_no_concurrent_mutation`, reports
`verified_immutable:false`/`sdk_path_currentness:false`, and selects one version
until exit. Original SDK path updates select the next session, not an in-place
refresh. Helper/compiler/source identity checks and full fresh proof/audit remain.
No kernel seal, adversarial-owner protection or production policy approval is
claimed. A mutable mapped backing still matters if the owner breaks that promise.
