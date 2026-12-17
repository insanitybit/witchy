# Trusted extern assurance

Status: proposed specification. This document defines the evidence required for package C code.
It does not make C part of the checked Witchy memory model.

## Goal

A `trusted extern fn` is Witchy's explicit unsafe boundary. The compiler cannot establish the
implementation from the declaration, but a release should not treat an unstructured C directory
as adequate trust. Every reached extern must have a precise contract and evidence generated for
the exact package C, target, toolchain and contract that are linked.

Qualification happens when a package is admitted or released, not each time an application uses
it. A production executable carries the same pointer, length and handle ABI and performs no
dynamic borrow tracking, assurance lookup, coverage collection or sanitizer work.

This specification has four goals:

1. State every C function's memory, lifecycle, concurrency and call-boundary obligations.
2. Exercise the implementation with sanitizers, coverage, fuzzing and failure injection.
3. Make incomplete formalization useful and visible without presenting it as a proof.
4. Let applications and release authorities require a minimum assurance level.

## Non-goals

- Trusted C is not safe Witchy. In-process C can violate the process's memory safety.
- A reviewed digest, coverage percentage or clean sanitizer run does not prove correctness.
- A proof of a model does not establish that hand-written C implements the model.
- This mechanism does not add production checks that duplicate statically established loans.
- This mechanism does not qualify arbitrary native libraries discovered on the host.

## Package layout

A package with `trusted extern fn` declarations contains:

```text
c/
  assurance.toml
  *.c                    target implementation
  *.h                    target headers
  flags                  restricted target preprocessor definitions
  contract/
    *.lean               optional model and proof source
  tests/
    *.c                  package tests and fuzz harnesses
    corpus/...
```

The complete tree is part of the package C source identity. Files under `contract/` and `tests/`
are qualification inputs but are not target objects. The target compiler continues to compile
only top-level `c/*.c` files.

`assurance.toml` is a specification and test-plan input. A package-authored success flag or
coverage number is never evidence. The trusted qualification runner emits the evidence record.

## Contract

Every declared symbol has exactly one contract entry. The release checker compares declaration,
target object symbols and contract entries; missing and extra exported functions are refused.

An entry states:

- the Witchy symbol and its complete scalar/slice/directory-handle ABI;
- which input bytes may be read;
- which output bytes may be initialized or modified;
- the bounds relating a result to each output;
- whether a pointer, callback or handle is retained after return;
- ownership transferred in either direction and the operation that ends that ownership;
- valid handle states, generation behavior and stale/forged-handle results;
- global state created, read or modified;
- whether concurrent calls, reentrancy or callbacks are permitted;
- whether the call may block, allocate, start threads or use runtime imports;
- failure results and whether failure leaves each owner and output unchanged, initialized or
  partly initialized;
- that C++ exceptions, `longjmp` and foreign unwinding do not cross the ABI.

The contract must distinguish requirements from evidence. Requirements are normative even when
the current implementation does not yet have a complete proof.

Example shape:

```toml
schema = "witchy.trusted-extern-assurance.v1"

[function.witchy_sqlite3_column_bytes]
declaration = "pub trusted extern fn witchy_sqlite3_column_bytes(U64,U64,&mut [U8])->U64"
reads = ["handle", "column"]
writes = ["out[0..result]"]
ensures = ["result <= out.length"]
retains = []
ownership = "none"
handles = "statement must be current; forged and stale handles return an error"
threading = "serialized"
callbacks = "none"
unwind = "forbidden"
failure = "out is unchanged"
```

The exact TOML vocabulary is to be finalized with the source-contract grammar. Free-form prose
may accompany an entry, but cannot replace machine-readable effects and lifecycle states.

## Assurance levels

Assurance is a lattice of independently reported evidence, with three named policy levels.

### Specified

Required for every development build that reaches package C:

- all extern declarations have contracts;
- symbol and ABI checks pass;
- the contract declares mutation, retention, lifecycle, threading and failure behavior;
- proof sources parse and their admitted obligations are inventoried;
- debug assertions compile and their assertion inventory is present.

`specified` says what must be true. It does not claim that the C implementation establishes it.

### Tested

Required by default for a frozen or locked release:

- all `specified` requirements pass;
- sanitizer, coverage, contract-test and required fuzz jobs pass;
- failures are regenerated for the exact source and toolchain identity;
- no unexplained coverage exclusions or sanitizer suppressions are present;
- the evidence record is issued by an authority the application policy accepts.

`tested` remains an unsafe dependency. It supplies repeatable implementation evidence, not a
formal memory-safety guarantee.

### Verified

Available to an application or release policy that requires it:

- all `tested` requirements pass;
- the proof audit reports no admitted obligations, `sorry`, new axioms or unapproved trusted
  declarations;
- evidence establishes conformance between the proved model and the target C, using an approved
  route such as verified generation, bounded verification of the actual implementation, or a
  separately audited refinement artifact;
- proof dependencies and the conformance toolchain are bound into the evidence record.

A complete proof of a hand-written model without conformance evidence remains `tested`, not
`verified`.

## Incomplete proofs

All C packages should carry the model and theorem they ultimately need, even while obligations
are unfinished. `sorry` is permitted only in `specified` or `tested` evidence and is recorded as
an admitted obligation with:

- the containing declaration and theorem;
- a plain-language statement of the missing fact;
- the contract or implementation paths affected;
- an owner and tracking issue;
- an expiry or next-review condition.

The proof auditor reports the admitted count and the identity of each gap. An admitted theorem:

- cannot raise the package to `verified`;
- cannot be imported as a premise into checked Witchy caller proofs;
- cannot justify an `ensures`, `thread_safe` or other optimization that removes a check;
- remains visible when a release or application policy explicitly accepts `tested` assurance.

This makes an incomplete proof an executable specification and work queue, not ceremonial
evidence.

## Dynamic qualification

Qualification uses the exact target C sources plus separate harnesses. Tests cover package code
owned by the Witchy adapter separately from any large vendored library.

### Sanitizers

For each supported target profile, the qualification matrix runs:

- AddressSanitizer and UndefinedBehaviorSanitizer together;
- leak detection where the platform supports it;
- ThreadSanitizer in a separate job for `serialized`, `reentrant` or `thread_safe` code;
- MemorySanitizer when a supported hermetic toolchain and initialized system libraries are
  available.

Sanitizer settings fail on the first unapproved report. Suppressions name a source location,
reason, upstream reference and review expiry. A broad file, package or error-class suppression is
not acceptable.

### Contract and lifecycle tests

Every exported function is called through its actual Witchy-compatible ABI. The required matrix
includes:

- empty, one-byte/cell, maximum admitted and overflow-adjacent lengths;
- unaligned, null and invalid pointers where the ABI says they must be refused without access;
- initialized, partially initialized and aliased buffers allowed by the contract;
- stale, forged, closed, wrong-kind and exhausted handles;
- every documented failure result and cleanup after each injected OS/allocation failure;
- repeated open/use/close, double-close and use-after-close sequences;
- concurrent and reentrant calls for every contract that permits them;
- confirmation that retained pointers, callbacks and background threads match their declaration.

Harnesses use canaries outside writable spans and check unchanged-on-failure claims.

### Fuzzing

The test plan names structured fuzz targets for ABI arguments and stateful operation sequences.
Fuzz corpora and dictionaries are package inputs. A qualification profile sets the minimum
duration, number of independent seeds and acceptable timeout rate. A job that does not reach an
exported operation or lifecycle transition is not evidence for it.

### Coverage

Coverage is generated from the same contract and lifecycle tests. The default admission profile
requires:

- every exported function reached;
- every documented failure class reached;
- every debug assertion evaluated both true and, when safely inducible, false;
- at least 90% line and 80% branch coverage for package-owned shim C;
- an explicit exclusion for each remaining package-owned line or branch.

Coverage of a large vendored library is reported separately. Its package record identifies the
upstream version, provenance, upstream test/fuzz evidence, local configuration and disabled
features. High aggregate vendor coverage cannot compensate for missing adapter coverage.

Coverage is a test-quality signal only. It does not change the assurance level without the
required sanitizer, contract and fuzz results.

## Assertions

Qualification builds define a fixed `WITCHY_C_DEBUG=1` and enable assertions independent of
`NDEBUG`. Assertions check internal representation invariants, state transitions, generation
tables, ownership transfers and exact writable/readable spans. Tests must cover their evaluation.

Debug assertions may disappear from the production object and therefore cannot protect an
externally reachable requirement. Lengths, indices, handle generations, enum values and input
state controlled by Witchy or the environment must be checked in production whenever the
contract says invalid input is refused.

Assertions must have no state-changing side effects and must not read outside the contract merely
to diagnose a violation.

## Evidence record

The qualification runner produces a canonical record containing at least:

- schema and assurance level;
- package C source identity and contract identity;
- package name and version;
- target architecture, OS and ABI;
- hashes of Clang, linker, SDK, sanitizer runtimes and proof/conformance tools;
- the exact target preprocessor definitions;
- commands as argument arrays, with a cleared environment and bounded outputs;
- sanitizer and suppression inventories;
- coverage summaries plus exclusions;
- fuzz targets, seeds, duration, corpus identity and reached-state summaries;
- proof dependency, axiom and admitted-obligation inventories;
- conformance evidence when `verified` is claimed;
- runner identity, issue time, expiry and revocation identifier.

The record is signed or sealed by the qualification authority. It is addressed by its own digest
and binds the complete package C source identity. Any source, contract, test, toolchain, flag or
target change requires new evidence.

Application builds verify the record and policy requirement without rerunning qualification. A
record issued for one target cannot qualify another. Expired or revoked evidence refuses a
locked/frozen build; it does not silently fall back to a lower level.

## Policy and release behavior

Every reached C package is an unchecked source dependency even at `verified` level. Capabilities
and C assurance are separate decisions: evidence about memory behavior does not grant files,
network, secrets, execution or threads.

The package/release policy can require:

```text
@sqlite3: DIGEST ; c-assurance tested EVIDENCE-DIGEST
```

The exact syntax may be folded into the package lock instead. The semantics are:

- no evidence requirement means the default release minimum, `tested`;
- a development-only package may be explicitly pinned to `specified`;
- a stronger application may require `verified` or an approved evidence issuer;
- an imported but unreachable package does not add C to the executable, but its release still
  needs package-admission evidence before it can be distributed as qualified C.

An incomplete proof never upgrades a line. An administrator may explicitly accept `tested`, but
the evidence continues to display every admitted obligation.

## Compiler and linker enforcement

Independent of assurance level, native construction continues to enforce the structural C
boundary:

- compile only snapshotted package files;
- accept only the restricted target preprocessor-definition grammar;
- reject process initializer, finalizer, interposition and startup metadata by object semantics;
- refuse package entrypoint and runtime-symbol replacement;
- link C only from reached packages and select the runtime entrypoint first;
- use fresh objects in a private build directory rather than trusting shared cache bytes;
- refuse foreign unwind across the non-unwind ABI.

Assurance evidence cannot waive these rules.

## Performance and development constraints

This design deliberately separates qualification cost from application compilation and runtime:

- the application compiler hashes and verifies one evidence record per reached C package;
- ordinary calls retain the existing word/slice/directory-handle ABI;
- no proof terms, sanitizer metadata, coverage probes or shadow ownership state enter a release;
- ordinary source-only programs do no C assurance work;
- package authors can begin with contracts, debug assertions and admitted proof skeletons, then
  add expensive evidence in CI;
- a vendored library is qualified once per exact source/toolchain/target identity and reused by
  every policy that accepts the issuer and level.

## Rollout

1. Require a contract and assertion inventory (`specified`) for every in-tree C package.
2. Build the trusted runner and evidence schema; add ASan/UBSan, coverage and lifecycle jobs for
   SQLite's shim as the reference package.
3. Make signed `tested` evidence the frozen/locked release default.
4. Add admitted-proof inventories and prohibit importing them into caller proofs.
5. Add an application policy minimum and revocation path.
6. Introduce `verified` only after one implementation-to-model conformance route is reproducible.

Until step 3 is enforced, `trusted extern` continues to mean manually trusted unsafe code, not a
qualified package boundary.
