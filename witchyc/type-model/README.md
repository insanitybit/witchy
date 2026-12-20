# Offline projection comparison

Run `witchyc/type-model/compare` from the checkout. It uses the pinned Lean
toolchain and a focused MBX Rust test. Neither executable runs in a normal
Witchy build. The Rust test reflects checked declarations and also checks
the bodies. Both programs independently describe the same small examples.

Each `projection-v1` line belongs to one example. A premise gives the receiver,
trait, one input, item and output. A path line omits the input for a trait
of arity zero. A parameter `pS.I` denotes slot I of scope S. Each example
renumbers its one function to scope zero. The result and key lines name the
resolved output. Other lines give refusal categories. This restricted format
admits only the test's simple identifiers and scalar and parameter atoms.
It is not a general certificate format.

`resolve_sound` proves membership and uniqueness for successful lookup.
`walk_sound` proves that a successful walk follows a path of supplied
equations. `distinctScopes` distinguishes parameters of different scopes.
The definitions assume the environment and omit source elaboration, impl
selection, lifetimes, ownership, effects and code generation.
