# Boxes, raw pointers, and linked lists

## Owning a box

`Box<T>` owns one initialized value. `memory.try_box(&allocator, value)` returns
`Result<Box<T>, T>`. On success, borrow the value with `memory.box_ref` or
`memory.box_mut`. Consuming the owner with `memory.unbox` returns the value.
Use `Option<Box<T>>` for an optional owner. Both types occupy one target word.
[Box example](../tests/fixtures/thin-links/owned-box.wy) · [Pointer memory](pointer-memory.md)

## Following a raw pointer

A list can store a `*const Node<T>` after the originating loan ends.
`memory.raw_ref` needs a live shared loan and proof that the pointer has the
same address and allocation identity. `memory.raw_mut` requires an exclusive
loan and a mutable raw pointer. [Raw pointer example](../tests/fixtures/thin-links/raw-allocation.wy)

The proof uses both address and allocation identity. An allocator can reuse an
address, and equality under `memory.ptr_address` leaves the allocation identity
unproved. [Raw pointer stored in a record](../tests/fixtures/thin-links/weak.wy) ·
[Same-address control](../tests/fixtures/thin-links/same-address.refused.wy)

## Owning a linked list with boxes

`import pointer_list` provides a doubly linked list whose tail and predecessor
links are optional boxes. It stores forward links as raw pointers. Insertion
checks the forward link's allocation identity and restores the old tail on
allocation failure. [Boxed list traversal and removal](../tests/fixtures/thin-links/owned-list.wy) ·
[Failed insertion with a live tail](../examples/node-links/thin-exhaustion.wy)

## Moving a cursor

`import list` provides a list with a cursor between two nodes. Each side owns
its chain in direct allocations. `position()`, `first_position()`, and
`last_position()` return copyable `Position<T>` values. Positions can be
compared with `.same()` after removal. A replacement node receives a fresh
identity even when it reuses the same address. `current()` borrows from the
current node's owner. [Cursor example](../tests/fixtures/node-links/ends.wy)

## Walking a linked list

`import cell_list` provides a `DoublyLinkedList<T>` that owns its nodes.
`list.push_back(&allocator, item)` returns `None` on success and `Some(item)`
with the original item on allocation failure. `list.close()` consumes the
list and discards its remaining items when `T` supports `Discard`.
`list.close_empty()` consumes an empty list and returns the original owner on
failure.

`list.front()` yields `Option<&Node<T>>`. In its `Some` arm, the
`member_of` postcondition establishes that the node belongs to that list.
`list.next(node)` requires this fact and establishes it for the next node
when present. Call `node.item()` to borrow the payload. Finish using node
loans before removing nodes or closing the list.

Passing a node borrowed from another list to `next` fails the membership
proof, even if both lists have the same element type. The proof derives
membership from the borrowed nodes. An API can also use a
[`brand` opening](design-brands.md) to give related values a shared type
identity. [Traversal and removal example](../examples/node-links/composed-forward.wy) ·
[Foreign node refused](../tests/fixtures/composed-links/foreign-member.refused.wy) ·
[Guarded contracts](wasm-spec-predicates.md)

The same list operations run on Wasm and macOS ARM64. [Native target guide](native-backend.md#supported-operations-and-trust-boundary)
