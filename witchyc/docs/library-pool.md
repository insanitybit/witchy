# `import pool`: values reached by storable ids

`Pool<G, T>` holds values of type `T`, each at an `Id<G>`. An id is a plain
copied value: it can be kept in a `Vec`, a record or another pool, for as long
as the program likes, with no lifetime and no loan. It is the answer for
long-lived, changing, possibly cyclic state (a game world, a graph whose nodes
come and go): records refer to each other by id, and the pool owns them all.
[Library](../library/wasm-pool.wy) ·
[Fixtures](../tests/fixtures/pool/)

```witchy
import pool

type Player:
    score: U64

fn main(console: Console<Write>, allocator: Allocator):
    brand Id.pool<Player>() as opened:
        let mut players = opened
        let Ok(id) = players.insert(&allocator, Player(10)) else Err(back):
            players.close()
            return
        if let Some(player) = players.get_mut(id):
            player.score += 5
        let _ = players.remove(id)
        match players.get(id):
            Some(player):
                console.print_int(player.score)
            None:
                console.line("removed")
        players.close()
```

## Two checks: a brand and a generation

- **Which pool.** `Id.pool<T>()` has a `Fresh` type parameter, so each `brand`
  opening gives its pool a brand of its own ([brands](design-brands.md)). An
  `Id<G>` carries it: an id of one pool given to another is refused at
  compile time, even when both hold the same type of value
  (`pool/other-pool.refused.wy`). Branded values stay inside the opening's
  block, so the pool is disposed of there.
- **Which occupant.** A brand names an opening, not a slot's occupant: within
  one opening it cannot tell a slot's old value from the one put there after
  it was removed. Each slot keeps a 32-bit generation that `remove` advances,
  and each id carries the generation it was issued with. An id whose
  generation is not its slot's finds nothing (`pool/stale-id.wy`,
  `pool/reused-slot.wy`). This is the one runtime check the type has: one
  compare per `get`, `get_mut`, `remove` and `contains`.
- **Wrapping.** After 2^32 removals from one slot, its generation comes round
  and a 2^32-removals-old id matches again: it finds the slot's current value.
  That is a wrong answer, never a memory error; every value it can reach is a
  live value of the right type.

## Operations

| Operation | Meaning |
|---|---|
| `Id.pool<T>()` | An empty pool of `T`, opened with `brand Id.pool<Player>() as opened:`. No allocator; cannot fail. |
| `insert(&mut self, allocator, value) -> Result<Id<G>, T>` | Puts the value in a free slot, or a new one. `Err` hands the value back and leaves the pool as it was (`pool/no-room.wy`). |
| `get(&self, id) -> Option<&T>` | The value, or `None` if it was removed. |
| `get_mut(&mut self, id) -> Option<&mut T>` | As `get`, to change it in place. |
| `remove(&mut self, id) -> Option<T>` | Takes the value out and advances the slot's generation; `None` if it was removed already. Needs no allocator. |
| `contains(&self, id) -> Bool`, `len(&self) -> U64` | Whether the id's value is there; how many values there are. |
| `ids(&self)` | The ids of the values present, in slot order, for `for id in pool.ids():`. |
| `discard()` | For `T: Discard`: discards every value still present, the last slot first, and gives the memory back (`pool/disposal.wy`). |
| `close()` | For values that are copied: gives the memory back. |

`T` is any storable type (`Any`): owners too. A capability, or a value that
holds one, is not a type argument, as for every generic container. A removed
slot is reused by the next `insert`.
`insert` keeps room in the free list for every slot, which is why `remove`
needs no allocator.

## How it is built

An ordinary library module, on brands alone: no compiler support beyond what
[`import graph`](design-brands.md#the-graph-library) uses. `Pool<G, T>` is a
sealed record of three vectors, `values: Vec<Option<T>>`,
`generations: Vec<U32>` and `free: Vec<U64>`, and a count; only this file
makes an `Id<G>`. It has no invariant clauses and no proofs: the bookkeeping
between the vectors is not memory safety, since every access goes through
`Vec`'s checked operations. The two arms that only a broken bookkeeping could
reach (a free slot found full, a push into reserved room failing) end in
`unreachable`, a defined trap.

## Spelling

The design (`brand Pool.new() as mut pool:`) is spelled differently with what
brands allow today, and nothing in the compiler was changed for it:

- An opening binds an immutable name, so the pool is moved into a `let mut`
  binding inside the block: `let mut players = opened`.
- Nothing fixes `T` at `Pool.new()`, and a call that writes type arguments
  writes all of them, the impl's included, while a `Fresh` one cannot be
  written. So the opener is a method of `Id<G>`'s impl, whose one parameter is
  the `Fresh` one, with `T` its own: `Id.pool<Player>()`. A refusal for an id
  used with another pool therefore says it comes from another opening of `Id`.
- The brand cannot be named outside generic code, so a `Vec` of ids is built
  in a helper that names it (`fn sign_up<G: Brand>(players: &mut Pool<G,
  Player>, ...) -> Vec<Id<G>>`, `pool/stored-ids.wy`).
