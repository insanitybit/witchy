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
| `Arena.with_capacity(&allocator, count)` | `Result<Arena<T>, U64>` for `T: Discard`. Reserves the first chunk of `count` slots without constructing elements. Zero requests the same lazy allocation as `new`. Insufficient space or a request above the chunk limit of 2^41 slots gives `Err(1)`. |
| `arena.alloc(&allocator, value)` | `Result<&'a mut T, T>`: the value, lent for the arena's loan `'a`; `Err(value)` when there is no memory, with the arena as it was |
| `arena.discard()` | `()`: every value's `discard`, newest first, then every allocation given back |

An arena owns what it holds, so it is consumed by `discard` on every way out of the
scope that made it. Binding it with `using`, as above, does that on every way out,
the early `return`s included. Consuming it while a result of `alloc` is in use is
refused: "this value is lent" (`arena/consumed-while-lent.refused.wy`). So read what
a result holds into a local before the scope ends (`let sum = first.value`).
Both `with_capacity` and `discard` require `T: Discard`. A record can derive it with `derive(Discard)`.

## How it is laid out

An arena keeps four cells of [interior mutable state](language.md). They hold
the newest chunk's header, its slots pointer, the next free index and the
number of slots. Both pointers start null. Keeping the slot address in the
arena saves a read through the header on each allocation. Growth updates the
two pointers together before the next value can be claimed.

A chunk is two allocations. One is a header of one cell,
which names the chunk before it, the slots, their count and how many of them hold
values. The other is the slots. The first chunk defaults to 8 slots. Each later one has
twice as many slots as its predecessor. A chunk never moves, so a value's address is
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
type's invariant ties all four cells to the newest chunk, `alloc` claims the next
free slot of the newest chunk, and `discard` ends the chunks only when every one has
been taken off, which is the proof that each allocation was given back once.

## What it does not do yet

- **A `discard` that holds a capability.** A capability is never held in a container or a
  type argument, so a value in an arena cannot hold a `Console`. It may hold a reference
  to a log outside the arena and write there (`arena/teardown-reverse.wy`).
- **Disposal through generic code.** Generic code that holds an `Arena<T>` whose values
  point into it cannot see `T`'s disposal, so it is refused there (below); the check on the
  concrete type is made where the arena is disposed of, not where `Arena<Holder<Link>>` is
  named.

## Values that point at each other

The values in an arena may hold references, to each other too: `alloc` gives `&'a mut T`,
and `Node<'a>` may hold `Option<&'a Node<'a>>` (`arena/derived-node.wy`). The arena holds
what its values borrow: the memory its `GhostChunks` stands for holds them, as an
allocation holds its element. `alloc` takes the arena `&`, and an `Arena` is changed
through `&` (its own file's `alloc` claims chunk memory through `&self`: `Types::interior`), so `alloc`'s `value` is written into the
arena: the arena takes on what the value borrows, and a value that points at another of
the arena's values makes the arena hold a loan on itself. Cycles go through `GhostCell`s:
the arena holds `GhostCell<G, Node<'a, G>>` and each node's link is set through the brand's
token after both ends are made (`arena/ghost-ring.wy`).

**Disposal.** The arena disposes of its values one by one, newest first, so a disposal that
follows a reference into the arena could read a value already disposed of. Where the arena
holds a loan on itself, its disposal (the end of `using`, `arena.discard()`) is checked
transitively over what `T`'s disposal runs (`Types::disposal_follows`):

- a `discard` written by hand in the program, at any depth: inside a record whose own
  disposal is derived, or reached through a type parameter's `Discard` bound
  (`impl<T: Discard> Discard for Holder<T>` calling `T`'s), followed on the concrete type;
- a closure's or a generator's disposal, which reads what their captures borrow;
- a value of a type parameter, whose disposal generic code cannot see.

Derived disposal, and the library's (`Vec`, `GhostCell`, `Arena` itself, which dispose
value by value and hold no lifetime of their own), never follow a reference. A disposal
that may is refused, naming the path from the arena's type to the `discard` that may
read (`arena/discard-reads-element.refused.wy`, `...-generic.refused.wy`). One that may not
is accepted: the arena's loans on itself end with it. Moving an arena that holds a loan on
itself is refused as moving any lent value is. An arena whose values' disposal reads a
reference to something outside it (`teardown-reverse.wy`'s log) holds that loan until it
is disposed of, so the log outlives it.
