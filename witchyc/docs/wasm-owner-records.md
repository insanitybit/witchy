# Records with owners

A record can own a `Box<T>` or an `Allocation<T>`. Moving a record moves
its owners. A generic containing record has the ownership properties of its
fields. A vector is a sealed example that stores an allocation alongside its
length and capacity.

Extraction from an owned record consumes the wrapper. A borrowed field
remains borrowed from the record or the input loan from which it was reached.
An earlier unique root loan prevents a later argument from reading the same
root while the call is evaluated. Compute such scalar arguments before
taking the loan.

A layout receipt names concrete instantiated records and their field
offsets. It also records ownership for linear aggregates. Allocation layout
identity comes from the concrete pointee type. Equal byte widths alone do
not establish type identity.

[Pointer memory](pointer-memory.md) · [Records](wasm-records.md) ·
[References](wasm-references.md)
