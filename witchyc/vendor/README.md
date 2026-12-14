# Patched dependencies

Released crates with local changes applied through `[patch.crates-io]` in
`../Cargo.toml`. Replace a copy with the new release and reapply any changes still needed
when upgrading Cranelift.

Cranelift's build scripts named their output directory in compiled code. MBX
then keyed both crates, and every crate that depends on them, to the checkout,
so each new worktree recompiled Cranelift. These copies reach generated
sources through `OUT_DIR`, which MBX shares between checkouts.

- `cranelift-codegen` 0.136.3: `include!` ISLE output from `OUT_DIR` unless
  `ISLE_SOURCE_DIR` is set, in `build.rs`, `src/lib.rs`, `src/opts/generated_code.rs`
  and each `src/isa/*/lower/isle/generated_code.rs`. `build.rs` also records
  the package version alone, as the released crate does, instead of the
  enclosing Git commit.
  In `src/egraph/elaborate.rs`, restore the parent’s loop stack after each
  dominator subtree so visiting a loop exit first preserves invariant code
  motion in the body. Check `src/compiler/native/loop_tests.rs` in Witchy
  when upgrading.
- `cranelift-assembler-x64` 0.136.7: list generated files by name in
  `build.rs` and join them to `OUT_DIR` in `src/main.rs`.
