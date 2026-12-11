# `import arena`: values that live as long as their arena

`Arena<T>` holds values of type `T` for as long as the arena lives. `alloc` puts a
value in and lends it back `&mut`, borrowing the arena only `&`: many results are in
use at once, and none outlives the arena. Nothing is freed one at a time. Consuming
the arena disposes of every value in it, newest first, and then gives back every
allocation it made. Use an arena for values that are made in a burst and die
together (a parse tree, one request's scratch records). Use a
[pool](library-pool.md) when values come and go and are kept by id.
[Library](../library/wasm-arena.wy) ·
[Fixtures](../tests/fixtures/arena/)

```witchy
import console
import arena

type Node derive(Discard):
    value: U64

fn total(allocator: &Allocator) -> U64:
    using arena: Arena<Node> = Arena.new():
        let Ok(first): &mut Node = arena.alloc(allocator, Node(1)) else Err(back):
            return 0
        let Ok(second): &mut Node = arena.alloc(allocator, Node(2)) else Err(back):
            return 0
        first.value += second.value
        let sum = first.value
        return sum

fn main(console: Console<Write>, allocator: Allocator):
    console.print_int(total(&allocator))
```

## Operations

| Operation | Gives |
|---|---|
| `Arena.new()` | an empty arena. It takes no allocator and cannot fail: nothing is allocated until the first `alloc` |
| `arena.alloc(&allocator, value)` | `Result<&'a mut T, T>`: the value, lent for the arena's loan `'a`; `Err(value)` when there is no memory, with the arena as it was |
| `arena.discard()` | `()`: every value's `discard`, newest first, then every allocation given back |

An arena owns what it holds, so it is consumed by `discard` on every way out of the
scope that made it. Binding it with `using`, as above, does that on every way out,
the early `return`s included. Consuming it while a result of `alloc` is in use is
refused: "this value is lent" (`arena/consumed-while-lent.refused.wy`). So read what
a result holds into a local before the scope ends (`let sum = first.value`).
The values need `Discard` only for `discard`; a record takes it with `derive(Discard)`.

## How it is laid out

An arena is three cells (`Cell`, [interior mutability](language.md)): the newest
chunk's header (null before the first `alloc`), the first free slot in that chunk,
and how many slots it has. A chunk is two allocations. One is a header of one cell,
which names the chunk before it, the slots, their count and how many of them hold
values. The other is the slots. The first chunk has 8 slots and each later one
twice as many as the one before it. A chunk never moves, so a value's address is
good for as long as the arena lives: the first value is still in use after the
arena has grown (`arena/first-live-across-growth.wy`).

`discard` works in two passes. The first goes from the newest chunk to the oldest.
It disposes of each chunk's values, the last first, and turns each header round to
name the chunk after it. The slots past the last value were never given one and are
not touched. The second pass goes from the oldest chunk to the newest and gives back
each chunk's slots and header. So no value's storage is given back while another
value may still be disposed of (`arena/teardown-sizes.wy` fills 0, 1, 8, 9, 24 and
25 values, each owning a box).

## Why it is sound

Nothing in `library/wasm-arena.wy` is trusted. The arena keeps a ghost field,
`chunks: GhostChunks<ChunkHeader<T>>`: the [permission tokens](pointer-memory.md#an-arenas-chunks)
for every chunk, which take no memory. Each chunk's slots are a pool whose claimed
slots are the values handed out, so `alloc` lends a slot `&mut` through `&self` as a
`GhostPool` does. Every operation's requirements are proved where it is written: the
type's invariant ties the three cells to the newest chunk, `alloc` claims the next
free slot of the newest chunk, and `discard` ends the chunks only when every one has
been taken off, which is the proof that each allocation was given back once.

## What it does not do yet

- **Values that hold references.** `alloc` gives `&'a mut T`, and a reference to a
  value that holds a reference is not a type yet (record and sum fields hold at most
  one level of loans, [references to views](design-references-to-views.md)). So
  `Arena<T>` is used with `T` that holds no reference: a node holding
  `&'a Node`, or `Option<&'a Node>`, is refused where `alloc` is called. The pending
  fixtures `tests/pending/arena/derived-node.wy` and
  `tests/pending/ghost/doubly-linked.wy` wait for that.
- **A `discard` that reads a reference into the arena.** Disposing of the values one
  by one is safe only while no value's `discard` reads another value through a
  reference. With no value holding a reference this cannot happen, so the check
  OWNERSHIP-DESIGN §7 describes (naming the path to the `discard` that reads) has
  nothing to refuse yet; it comes with the item above
  (`tests/pending/arena/discard-reads-element*.refused.wy`).
- **A `discard` that prints.** A capability is never held in a container or a type
  argument, so a value in an arena cannot hold a `Console`.
  `tests/pending/arena/teardown-reverse.wy` waits for values that can hold a
  reference to a log.
