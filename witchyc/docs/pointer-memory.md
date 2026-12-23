# Pointer memory

## Target contract

A live allocation has an identity, a size in bytes, an alignment, and a lifetime. A pointer derived from it designates a byte offset and retains its provenance. Reusing an address creates a fresh allocation identity. These identities and the lifetimes used to reason about them are proof state.

A shared reference permits reads of a valid initialized value throughout its loan. A unique reference also permits mutation and reborrowing. The checker tracks the places from which each reference derives and uses the reference's last use on each control-flow path to end its loan. Across a call, a returned reference must derive from an input loan, including a reference carried by an argument. A signature's lifetimes declare the sources of its result, variant by variant (`Result<&'a T, &'b U>`). The checker verifies the declaration at each return and the caller keeps the corresponding argument borrowed while using the result. Lifetimes have no runtime representation.

Moving a value transfers its ownership. Releasing an allocation, including the old allocation during growth, ends its lifetime and requires all conflicting loans to have ended. A proof can track the identity of a raw pointer after this point, but the pointer needs a live loan of the same allocation before it can be used to access an element.

For a sized element, a box owns one non-null pointer and a reference occupies one target pointer. A borrowed slice carries a data pointer and element count. A vector owns a data pointer, length, and capacity. Its initialized elements occupy the range from zero to its length. Collections with holes can store their own occupancy information. Target-specific layout defines size, alignment, field offsets, and array stride. Zero-sized elements have zero stride. On the 64-bit native targets a slice uses two eight-byte words. On wasm32 its linear-memory address and count each occupy four bytes, including when a record containing a slice is borrowed. The source-level `len()` operation returns a `U64` on both targets.

A raw pointer carries no independent permission to access a place. A read requires a live allocation, a suitably aligned in-bounds range, read permission and a valid initialized value. Initializing spare storage requires writable storage of the right layout. Moving out also consumes the old place's initialization. Releasing storage requires the allocation base, the original layout and unique ownership. Witchy's checker, executable guards and kernel-checked proofs establish the conditions for each operation.

## Relation to Rust

Rust guarantees target-word size and alignment for pointers to sized values and a single pointer for an owning `Box<T>` of a sized value. Rust leaves ordinary record field order open to its compiler. Witchy specifies field offsets for each target and tests the emitted storage layout. Its two-word slice layout is an explicit Witchy guarantee. [Rust type layout](https://doc.rust-lang.org/reference/type-layout.html) and [Rust boxed memory layout](https://doc.rust-lang.org/std/boxed/index.html#memory-layout)

Witchy uses allocation provenance when authorizing raw access. A function can carry a raw address across a call or keep it in a record. Recovering a reference requires evidence about the originating allocation, the intended access and the live loan. The proof and the lifetime carry no bytes in the stored pointer. [Rust pointer provenance](https://doc.rust-lang.org/std/ptr/index.html#provenance)

## Owning box

The compiler provides `Box<T>` as a prelude type. A user-defined type named `Box` follows ordinary name lookup. A successful `memory.try_box` with result type `Result<Box<T>, T>` moves the payload into owned storage. Failure returns the input value. `memory.box_ref` and `memory.box_mut` borrow the payload directly. `memory.unbox` consumes the owner, releases the storage and returns the payload. An optional owner is expressed with `Option<Box<T>>`.

You can omit the result annotation in `let made = memory.try_box(&allocator, value)`.
The type of `value` fixes both arms. A [later use](wasm-generic-functions.md#type-arguments-from-a-later-use)
can supply missing information. An inferred box still carries any
[borrow held by its contents](../tests/fixtures/inference/box-borrow.wy).
For a value that must be constructed in place, use `memory.try_box_with`.

The implementation supports the existing storable element types and the zero-sized unit type `()`. A box of unit owns a non-null, aligned sentinel and consumes zero payload bytes. Separate zero-sized allocations can share that address. Their proof identities remain separate. The native owner points to a separately allocated payload and is charged to the allocator's byte budget. On Wasm the allocator manages extents in linear memory and records their boundaries in private allocator memory. The compiler reserves one byte per allocation quantum plus allocator hints to track extents. Collection initialization is tracked by proofs and by the collection’s own fields. Both targets lower borrowing to a direct payload address and represent an optional box in one pointer-sized word. Zero represents the empty variant. Optional shared and exclusive references to sized data also use one target pointer. Matching an optional value reads only its own bytes.

## Typed raw pointers

`memory.as_ptr(&owner)` derives a `*const T` from a `Box<T>`. With an exclusive loan, `memory.as_mut_ptr(&mut owner)` derives a `*mut T`. Either pointer is copyable and may outlive the box. `memory.ptr_address` returns its address as a `U64`.

To recover a reference, `memory.raw_ref(&owner, pointer)` requires the proof checker to establish that both values designate the same allocation at the same address. `memory.raw_mut(&mut owner, pointer)` additionally requires a mutable raw pointer and an exclusive loan of the live owner. The resulting reference borrows from that loan. Comparing the numerical addresses of a stale pointer and a fresh allocation establishes only the address condition.

A raw pointer can also be formed from a sized data loan or from the base of an `Allocation<T>`. A function can recover a reference using its incoming loan of the same place, including a fixed field of the borrowed value. An allocation can be empty or uninitialized when its pointer is formed. Recovering an array element loan requires a separate witness that the element is initialized. `memory.wrapping_add(pointer, count)` advances a typed raw pointer by `count` elements, wrapping at the target's address width and retaining the original allocation identity. To recover a reference after this operation, the proof must match the pointer's element index to a live element loan. The checker can follow a getter whose body only reborrows that element, including when the index is selected at runtime. A scalar proof at the call site can discharge a leaf getter's numeric preconditions over by-value arguments. The separate storage proof establishes that the indexed cell is in bounds and initialized. A mutable raw access requires an exclusive element loan and a mutable raw pointer.

## Collection storage

`Box<T>`, direct arrays and task stacks pass their element stride and alignment to the Wasm allocator as compiler-generated constants. The allocator checks the requested extent against the heap and uses the alignment for zero-byte allocations. The [Wasm pointer-heap profile](wasm-store-confinement.md) confines the allocation and release helpers to private allocator memory. The compile receipt records `pointee_layouts` and the allocator geometry.

`Allocation<T>` owns contiguous storage for a capacity supplied to `memory.try_allocate`. The owner occupies one target pointer. Empty allocations have an aligned non-null pointer and consume zero payload bytes. `memory.empty_allocation()` makes one directly, with no allocator: its address is the element's alignment, the same sentinel a zero-byte request returns, and releasing it with capacity zero frees nothing. In proofs it is a fresh allocation identity of capacity zero with every cell empty, distinct from every live allocation even though empty allocations of one alignment share an address. A nonempty unit allocation also consumes zero payload bytes. Its elements have the same address and each has independent initialization state in proofs. A unit slice carries its actual element count. On wasm32 that count must fit in one word. The allocation's capacity and each element's initialization state are available in proofs. A proof about an initialized tagged element can track the whole value and its allocation bounds while treating the tag and payload as opaque. Indexing a proved cell uses the base address plus the index times the element stride. Initializing a cell writes the value, taking it reads the value, and moving a range transfers its bytes.

`Vec<T>` stores its data in an `Allocation<T>` and keeps its length and capacity as fields. Its invariant says that exactly the leading `length` elements are initialized. [Growing a vector](wasm-vec-growth.md) transfers the initialized elements to a new logical allocation. The allocator may reuse the numerical address. Pointers derived from the old owner lose their provenance on success. A failed request preserves the original allocation. Explicit release consumes the owner and requires proof of the original capacity and that every element has been moved out or discarded. `Deque<T>` uses the same direct storage with a wrapped initialized range. Its head, length and capacity are `Usize`, giving it four words including the allocation pointer. Closing a deque of Copy elements clears at most two proved ranges before releasing the allocation. Ordinary builds skip payload access entirely. Native checked builds track initialized ranges in a separate diagnostic table keyed by the live payload address. Hash maps store vacancy in their own bucket variants. An occupied bucket owns its entry, and probing a vacant bucket returns a miss.

The thin doubly linked list owns its tail and each predecessor with `Option<Box<Node<T>>>`. Each forward link stores a typed raw pointer. Its insertion proof checks that the link written to the previous tail names the new owner. If allocation fails, the returned node carries the previous tail and the input value, and insertion restores the list before returning the value.

The ordinary cell types own direct, one-element allocations. Filling or extracting a cell changes its initialized state while preserving its address. The composed doubly linked list stores its head and forward links as `*const Node<T>`. Traversing a link requires a live owner and proof that the node belongs to this list. A saved pointer may still be compared after its allocation ends. Proving equality of its address with a replacement node does not establish the allocation identity needed to traverse it.

The vector stores length and capacity as `Usize`. A vector occupies 12 bytes on wasm32 and 24 bytes on 64-bit native targets. `Usize` widens losslessly to `U64` by value. Converting from `U64` uses `Usize.checked(value)`, which requires the value to fit. A proof can discharge that check. The public `Vec.len()` and `Vec.capacity()` methods return `U64` on both backends. A reference to a `Usize` points to a `Usize` field, including on targets where `Usize` and `U64` share a width.

The cursor list also owns its nodes in direct one-element allocations. A saved `Position<T>` stores a copyable, nonzero identity. The allocator issues these identities from a monotonic counter and returns zero on exhaustion. An empty list position uses zero. A cursor move borrows a node's owner, and checks that the node's stored identity matches the requested position. Reusing the node's address never reuses its position identity. The counter occupies one word for the program. The typed position belongs to the list API and carries no access permission.

Use `Allocation<T>` for a contiguous run of raw storage and track its initialized elements in the owning abstraction. A collection with gaps can store an `Option<T>` for each entry. For an independently owned value, use `Box<T>`. Raw pointers into an allocation derive from an owner loan.

## Permission tokens

An `Allocation<T>` is in one of two modes, and its cells are reached only through the mode it is in. In owner mode, the `Allocation<T>` owner is the authority, as described above. In token mode the owner is gone, and access to each cell comes from a permission token. A token is a linear value that the compiler erases: it occupies no memory and code never reads it. The proof knows its allocation identity, the cells it covers and how many of them hold values. Tokens are the second source of authority beside an owner. They are for code that has no owner in reach. Code that holds an owner, `Vec<T>` and the other collections included, keeps proving access from its invariants. (OWNERSHIP-DESIGN §5.)

There are four token types. Each is written in source and named in diagnostics:

| Type | Grants |
|---|---|
| `AllocationToken<T>` | the allocation as a whole: only `from_parts` and `release` consume it, and one exists per allocation in token mode |
| `PointsToRange<T>` | a run of contiguous cells of one allocation |
| `PointsTo<T>` | one cell |
| `GhostPool<T>` | a run of cells lent one at a time through a shared reference: the claimed cells first, each full and parked, then the unclaimed ones, empty |

The operations are in the `memory` namespace:

| Operation | Gives | Requires (proved) |
|---|---|---|
| `memory.into_parts(owner)` | `(*mut T, AllocationToken<T>, PointsToRange<T>)`: the base pointer, the allocation token and a range over every cell | nothing |
| `memory.from_parts(raw, whole, range)` | the `Allocation<T>` again | `raw` is the allocation's base pointer; `range` is of the allocation and covers its whole capacity |
| `memory.release(raw, whole, range, capacity)` | `()`: the storage is freed | as `from_parts`, every cell empty, and `capacity` is the allocation's |
| `memory.split(range, at)` | `(PointsToRange<T>, PointsToRange<T>)`: the cells before `at` and from it | `at <= len` |
| `memory.join(left, right)` | `PointsToRange<T>` | one allocation; `right` starts where `left` ends |
| `memory.cell(range, at)` | `(PointsToRange<T>, PointsTo<T>, PointsToRange<T>)`: the cells before, cell `at`, the cells after | `at < len` |
| `memory.unsplit(before, cell, after)` | `PointsToRange<T>` | one allocation, in order and adjacent |
| `memory.init(pointer, &mut cell, value)` | `()`: the cell holds `value` | `pointer` designates the token's cell, which is empty |
| `memory.take(pointer, &mut cell)` | `T`, moved out; the cell is empty | `pointer` designates the token's cell, which holds a value |
| `memory.borrow(pointer, &cell)` | `&T` | as `take` |
| `memory.borrow_mut(pointer, &mut cell)` | `&mut T` | as `take`, through a `*mut T` |
| `memory.borrow_slice(pointer, &range, length)` | `&[T]` over the range's cells | `pointer` designates the range's first cell, every cell holds a value, and `length` is the range's |
| `memory.borrow_slice_mut(pointer, &mut range, length)` | `&mut [T]` | as `borrow_slice`, through a `*mut T` |
| `memory.pool(range)` | `GhostPool<T>` | every cell of `range` empty |
| `memory.pool_add(&pool, range)` | `()`: the range's cells join the pool's, unclaimed | one allocation; `range` starts where the pool's cells end, and is empty |
| `memory.claim(&pool, pointer, value)` | `&mut T`: the next unclaimed cell, given `value` | `pointer` designates the pool's next unclaimed cell, and one is left |
| `memory.pool_parts(pool)` | `(PointsToRange<T>, PointsToRange<T>)`: the claimed cells, every one full, and the rest, every one empty | nothing |

The positions of `split` and `cell` count from the start of the range. A cell is reached through a raw pointer to it. The pointer `into_parts` gives designates cell 0, and `memory.wrapping_add(raw, i)` designates cell `i` of the same allocation. The reference `borrow` or `borrow_mut` gives borrows the token. It lives as long as the token's loan, so the checker refuses to consume, move or lend the token again while the reference is in use. The slices `borrow_slice` and `borrow_slice_mut` give borrow the range in the same way. Splitting a full range and lending each part gives two unique slices in use together.

A pool is how references are lent through `&self`. `claim` takes the pool lent `&`, so several claims are in use together, each `&mut` to its own cell. The claimed cell's token stays in the pool, full, and the reference lives as long as the pool's loan. `pool_parts` consumes the pool, which no live claim allows, and gives the claimed cells back. A pool lent `&` may change: after a call given `&pool`, or a reference to it kept in a local, the proof knows of it only what the callee's `ensures` says, and a loop's head knows only its invariants. Claims come in order, so the claimed cells are always the first ones.

Every token operation is proved. Each is allowed only in a function with a scalar contract (a function other than `main` that has no `ensures` is given one, as for `memory.raw_ref`), and the function's proof shows each operation's requirements. The checker enforces the rest:

- A token is linear. Naming it moves it, it is never copied, and a function cannot return or end a scope while it still holds one. Only the operations above consume tokens.
- A token is never written in place. An assignment through a reference to a token is refused, as for any owner, and so is `memory.exchange` of tokens.
- A token is never stored in memory. It lives in locals, tuples, sums and record fields: `Option<PointsTo<T>>`, `Result<..>`, a declared sum whose variant holds tokens, and a `&mut` parameter of a tuple that holds tokens are all allowed. It is never an element of a container (`Vec<PointsTo<T>>`, `Vec<Option<PointsTo<T>>>`), an allocation, box, array or slice, and never a generic function's `T`. A sum that holds a token is linear, as the token is.
- A field of a token type is a ghost field. It takes no memory: the record's layout omits it on Wasm and native. A record with a ghost field is linear and is taken apart to give the token back. The field is lent `&mut` only through a `&mut` record, and its token is never moved out from behind a reference. A contract names a ghost field's parts (`memory.token_full(slot.cell)`).
- A token operand is given by name: a local, a field of one, or a reference local.

Contracts name a token's parts with `memory.token_id(t)` (its allocation), `memory.token_start(t)` (its first cell; for a `PointsTo`, the cell), `memory.token_len(t)` (a range's cell count), `memory.token_full(t)` (how many of its cells hold values), `memory.token_capacity(whole)` (an `AllocationToken`'s capacity) and `memory.token_value(cell)` (the number a `PointsTo` cell holds). `memory.raw_index(pointer)` names the cell a raw pointer designates. The pointer's allocation is `memory.box_id(pointer)`. A function can be given tokens and state what it does with them:

```witchy
fn store(pointer: *mut U64, cell: &mut PointsTo<U64>, value: U64):
    requires memory.box_id(pointer) == memory.token_id(cell) && memory.raw_index(pointer) == memory.token_start(cell)
    requires memory.token_full(cell) == 0
    ensures memory.token_full(cell) == 1 && memory.token_value(cell) == value
    memory.init(pointer, cell, value)
```

The proof follows the full cells of a range as a count. It does not know which cells are full, only how many: code keeps full and empty cells in separate ranges (a loop's done part and its remaining part), and a range is lent as a slice only when every cell is full. A split divides the count between the two parts and a join adds the counts. `init` and `take` change one cell, and `release` needs a count of zero. An allocation that `memory.try_allocate` or `memory.empty_allocation` made in a function that holds a token is known to have the requested capacity and no full cell. The proof reads a `PointsTo` cell's value back through `borrow` and `take` when the element is a number. After `take` or `borrow_mut` the value is unknown until the next `init`. A token local reassigned in a loop (`done = memory.unsplit(grown, cell, empty)`, `r = memory.join(a, b)`) holds the assigned token's parts, so a loop invariant can state them: `tests/fixtures/tokens/loop-fill-drain.wy` initializes every cell in one loop and takes every value back in another.

At capacity zero, splitting the empty range at 0 gives two empty ranges, and each one covers the whole capacity. The `AllocationToken` is what makes owner mode return only once: `from_parts` and `release` consume it, and there is only one. In code, an allocation in token mode is still one word. `into_parts` and `from_parts` change only its type, and `release` frees it as `memory.release_allocation` does. Tokens are erased on Wasm and native: a token has no lanes, and a token operation lowers to its pointer operations alone. Checked native builds (`WITCHY_NATIVE_CHECKED`) also check each cell's state at run time, as for an owner's cells.

`Cell<T>` (`library/wasm-interior.wy`, `import interior`) is interior mutability by value: `get` copies the value out and `set` copies one in, through `&Cell<T>`, for a value that is copied and holds no reference. `replace` moves a value in and the one held out, so it takes an owner too: the cell always holds exactly one. No reference into the value is lent, so neither invalidates one. It is built only by `Cell.new`, and no other file names its field. The proof treats what `get` returns as unknown, except in a function that holds an arena's chunks (below).

### An arena's chunks

`GhostChunks<H>` is the ghost state of an [arena](library-arena.md): the permission tokens of every chunk it has made, newest first. It is a token like the four above (linear, erased, never stored in memory). Each chunk is a header allocation of one cell, which holds an `H`, and a slots allocation whose cells are a pool. `H` is a record of four fields, which the compiler checks where a chunk operation is written: the previous chunk's header (`*mut H`, null for the oldest), the slots (`*mut T`), their count (`U64`) and how many of them hold values once the chunk is not the newest (`U64`).

| Operation | Gives | Requires (proved) |
|---|---|---|
| `memory.chunks()` | an empty `GhostChunks<H>` | nothing |
| `memory.chunk_push(&chunks, raw, whole, before, cell, after, slots, pool)` | `()`: a new newest chunk | `raw` is cell 0 of a one-cell header allocation, `cell` is that cell, full, and `before` and `after` are its empty neighbours; the header names the newest chunk's header (null when there is none), the slots' allocation and their count; `slots` and `pool` cover the slots' whole allocation, at least one cell; the newest chunk has as many slots claimed as its header says are in use |
| `memory.chunk_header(&chunks, raw)` | `&H`, the newest chunk's header | there is a chunk, and `raw` designates its header |
| `memory.chunk_claim(&chunks, pointer, value)` | `&mut T`: the newest chunk's next unclaimed slot, given `value` | `pointer` designates that slot, and one is left |
| `memory.chunk_pop(chunks)` | `(rest, whole, before, cell, after, slots, pool)`: the chunks without the newest, and the newest's tokens | there is a chunk |
| `memory.chunks_end(chunks)` | `()` | there is no chunk left |

`chunk_push`, `chunk_header` and `chunk_claim` take the chunks lent `&`, as `pool_add` and `claim` take a pool; a header or a claimed slot lives as long as that loan, and the chunks cannot be popped or ended while one is in use. `chunks_end` is the proof that every allocation the chunks held was given back: each chunk was popped, and its tokens are linear.

The proof knows the newest chunk exactly and the one below it by what its header says. Contracts name them with `memory.chunk_count(c)`, `memory.chunk_address(c)` and `memory.chunk_id(c)` (the newest header's address and allocation), `memory.chunk_slots_id(c)` (the allocation identity of the newest chunk's slots), `memory.chunk_capacity(c)`, `memory.chunk_claimed(c)` and `memory.chunk_used(c)` (its slots, how many are claimed, and what its header says are in use), and `memory.chunk_bound(c)` (the most any older chunk's header says is in use). Every chunk below the newest has as many slots claimed as its header says are in use, so popping a chunk tells the proof what the next one holds. A function that holds chunks also follows `Cell` values: `memory.cell_value(cell)` names one in a contract or invariant, `Cell.new`, `get` and `set` are read as a field's, and a cell is followed only in a local the function owns or through its one parameter that reaches a cell by reference, so no second name for the same cell can change it unseen (`arena/cells-aliased.refused.wy`).

## Task stacks

Wasm tasks own direct allocations for their input, saved locals and stack. The task header records the stack end, so finishing the task releases the original byte extent. A task can only be stepped through its owner, and only a finished task can release its block. Task ownership uses the same pointer allocation as boxes and arrays.

## A counted owner

`Rc<T>` (`library/wasm-counted.wy`, `import counted`) is a value with several owners on one executor. Each handle is a `Box` of the same allocation, which holds the value and how many handles there are. `share` makes a handle, `get` lends the value `&` for as long as the handle is lent, and `end` gives a handle up: the last one gives the value back. `discard` ends a handle and disposes of the value with the last.

Two compiler operations do the counting. `memory.counted_share(&held)` adds one and gives another handle. `memory.counted_end(held)` takes one off and gives the box to the last handle, `Err(())` to any other. No other operation changes the count or makes a second handle, so the count is the number of handles. Only the type's own file may name them, and a function with a contract may not. A handle is an owner as any box is: moved, never copied, and not given up while what it lends is in use. No handle lends `&mut`, so what changes in a shared value is in a `Cell` or a `Shared`. The count is a plain word, so `Rc` is neither `Send` nor `Sync`.

Handles that hold each other are never freed. That is safe, and it is a leak. `T` is `'static` and `Discard`, so nothing in such a cycle borrows, and a group or scope, which must be drained, is not in one.

Only the standard library can make one (`pub sealed fn counted`). A program whose values name each other uses an [arena](library-arena.md) with [ghost cells](library-ghost.md), or a [pool](library-pool.md).

## A box as a word

`memory.box_into_word(owner)` gives up a `Box<T>` for the `U64` of its address, and `memory.box_from_word(word)` takes a `Box<T>` back from one. Inside the standard library, `memory.ask(owner)` pauses the task with a token that names the box to its scheduler. Only library code can convert a box either way, issue a raw scheduler request or forward a pause token: the compiler refuses them anywhere else. Nothing checks that a word names a live box of the type asked for, or that it is taken back once, so the library that uses them is trusted for it, and is reported as holding unchecked operations. They exist for the scheduler, task group and task exchange libraries ([Task groups](wasm-task-groups.md)), where a task and the code stepping it must name the same cell.

