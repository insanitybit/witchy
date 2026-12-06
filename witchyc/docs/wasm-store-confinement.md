# Wasm store confinement

A module that uses the pointer heap has two fixed-size Wasm memories. The host
counts both memories against the run's page grant.

| Memory | Contents | Functions with load or store access |
| --- | --- | --- |
| 0 | Call frames, literals and payloads | Program functions |
| 1 | The extent map, free-extent hint and position counter | The allocation and release helpers |

In the `witchy.pointer-heap.v1` profile, the allocator helpers are the last
two defined functions. The host's profile parser and Wasmtime operator scan
enforce the memory index of each load and store on the bytes they admit. Wasm
encodes that index in the instruction. The closed operator profile excludes
alternate memory access mechanisms such as bulk memory operations. The host
uses only the exported program memory for guest I/O and checks the ranges it
receives. Allocator memory has no export.

The allocator checks requests against the heap and the layout's stride and
alignment. Release checks the base and extent in the private map before making
the quanta available again. Program code computes a proved element address
from its payload pointer and index. Provenance and initialization follow from
the checked program and its proofs. The host's scan establishes memory
separation. It trusts the compiler to generate the two allocator helpers and
to enforce program-memory access rules.

[Pointer memory](pointer-memory.md) · [Memory sizing](wasm-memory-sizes.md)
