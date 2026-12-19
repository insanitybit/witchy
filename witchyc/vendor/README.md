# Patched dependencies

Released crates with local changes applied through `[patch.crates-io]` in
`../Cargo.toml`. Replace a copy with the new release and reapply any changes still needed
when upgrading Cranelift.

Cranelift's build scripts named their output directory in compiled code. MBX
then keyed both crates, and every crate that depends on them, to the checkout,
so each new worktree recompiled Cranelift. These copies reach generated
sources through `OUT_DIR`, which MBX shares between checkouts.

- `cranelift-codegen` 0.138.1: `include!` ISLE output from `OUT_DIR` unless
  `ISLE_SOURCE_DIR` is set, in `build.rs`, `src/lib.rs`, `src/opts/generated_code.rs`
  and each `src/isa/*/lower/isle/generated_code.rs`. `build.rs` also records
  the package version alone, as the released crate does, instead of the
  enclosing Git commit. In `src/opts/vector.isle`, forward scalar values
  from splats and lane inserts when the extracted lane is known. This
  eliminates packing and unpacking inlined two-word products. In
  `src/isa/aarch64/lower.isle`, use the zero register for the upper half of
  a zero-extended right operand of a 128-bit add or subtract. Broadcast
  a lane directly from a vector register when the source and destination
  have the same 128-bit shape. For an integer select testing the
  same two operands as a comparison in one arm, use one ARM64
  comparison to supply both conditions. In `src/isa/aarch64/lower.rs`
  and `lower/carries.rs`, keep the carry in flags between unsigned wide
  operations, including across a back edge when every predecessor
  supplies the same flag. The hook in `src/machinst/lower.rs` runs
  after operand alias resolution and before register allocation.
  `src/machinst/vcode.rs` elides pure instructions and their operands
  without shifting branch, stack map or debug positions. The hook is
  requested only by unsigned 128-bit arithmetic with overflow results.
  In `src/isa/aarch64/inst.isle`,
  test the reduced bits of a vector directly when a consumer only needs
  to know whether any lane is nonzero. In `src/egraph/elaborate.rs`,
  elaborate the continuing child of a two-child loop header before the
  exit. The exit can then use an expression hoisted for the loop body.
  Give scalar integer and floating-point literals marked for local
  rematerialization the outermost available loop scope. Consumers can
  then move as far as their varying operands permit. The existing
  rematerialization logic places a local copy at each use. Keep the
  normal dominator scope and loop membership rules for other values.
- `cranelift-assembler-x64` 0.138.1: list generated files by name in
  `build.rs` and join them to `OUT_DIR` in `src/main.rs`.

Other changes to carry forward in `cranelift-codegen` include the following.

- In `src/ir/dfg.rs` and `src/ir/layout.rs`, allow small graph lookups and
  instruction iterators to inline into Witchy. Test the packed alias tag
  directly. Keep the bounded walk for alias chains and cycle detection.
- In `src/opts/extends.isle` and `src/opts/shifts.isle`, simplify equal-width
  scalar bitcast round trips and discard extensions when a left shift
  removes every added bit. In `src/egraph/elaborate.rs`, keep cheap repeated
  byte constants local to loops with calls.
- In `src/isa/aarch64`, keep high-product carries in flags when the next
  addition cannot overflow. Support ordered vector multiplication by a
  selected lane, pack double pairs directly, and combine mask lanes for
  comparisons. Use a shift and high-bit test for checked unsigned scaling
  by powers of two. Reuse the zeroed high bits of narrow integer loads
  without moving the load. These rules span `inst.isle`, `lower.isle`,
  `inst/`, `lower.rs`, `lower/carries.rs` and the operand update in
  `src/machinst/vcode.rs`.

The upstream optimizer handles loop exits during dominator traversal.
Keep the loop and lane regressions in
`../src/compiler/native/cranelift_tests.rs` passing when upgrading.

- In `src/isa/aarch64/inst.isle` and `lower.isle`, let 32-bit and
  64-bit signed addition and signed or unsigned subtraction feed
  overflow tests directly. Preserve a separately consumed boolean
  and reuse the low result only when the existing definition and
  use checks allow it. In `src/egraph/elaborate.rs`, prefer the
  original integer reduction when a wide result is already available
  in this block and recomputing a narrow arithmetic expression would
  duplicate work. Both choices must belong to the same union.
- In `src/context.rs` keep the fresh control-flow graph and dominator
  tree computed by `src/verifier/mod.rs` for an unchanged input. Check
  cached graphs against the function, compare the complete edge sets
  before building diagnostic sets and recheck after edits. When branch
  folding invalidates both graphs, keep the pair reconstructed by the
  verifier from the final function for instruction selection. Preserve
  pruning of unreachable blocks and unused tables. The constant phi
  pass reports whether it edited the function. In `src/ir/dfg.rs`
  use the bounded alias walker for nonrecursive definition lookup.
  Keep the stale graph, bad return, table and phi regressions in
  `../src/compiler/native/cranelift_tests.rs` when upgrading.
