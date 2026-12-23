# `import ghost`: one token for many shared cells

`GhostToken<G>` and `GhostCell<G, T>` let a structure whose parts are shared
freely, by many holders and in both directions, be changed in place with no
run-time check. A cell is reached through `&GhostCell<G, T>`, which is copied
anywhere; its value is read with the brand's token lent `&` and changed with
the token lent `&mut`. There is one token per brand, so the borrow checker's
ordinary rules for that one value decide when any cell of the brand can change.
This is the GhostCell paper's API (Yanovski et al., ICFP 2021), with Witchy's
brands in place of closures over lifetimes (OWNERSHIP-DESIGN §6).
[Library](../library/wasm-ghost.wy) · [Fixtures](../tests/fixtures/ghost/)

```witchy
import console
import ghost

fn add<G: Brand>(token: &mut GhostToken<G>, cell: &GhostCell<G, U64>, by: U64):
    let value = cell.borrow_mut(token)
    *value += by

fn main(console: Console<Write>):
    brand GhostToken.new() as mut token:
        let a = GhostCell.new(&token, 1)
        let b = GhostCell.new(&token, 2)
        add(&mut token, &a, 10)
        let x = *a.borrow(&token)
        let y = *b.borrow(&token)
        console.print_int(x + y)          // 13
```

## Operations

| Operation | Meaning |
|---|---|
| `brand GhostToken.new() as mut token:` | The token of a brand new at this opening. Only an opening makes one. |
| `GhostCell.new(&token, value)` | A cell of the token's brand holding `value`. The token is read for its brand alone. |
| `cell.borrow(&token) -> &T` | The value, for as long as both the cell and the token are lent. |
| `cell.borrow_mut(&mut token) -> &mut T` | The value, unique, for as long as both are lent. |
| `a.borrow_both(&b, &mut token) -> Option<(&mut T, &mut T)>` | Two cells' values, both unique, or `None` when `a` and `b` are one cell. |
| `a.swap(&b, &mut token)` | Exchanges two cells' values. One cell with itself is left as it was. |
| `cell.into_inner() -> T` | The value, the cell given up. |
| `cell.discard()` | For `T: Discard`: disposes of the value. |

`T` is any storable type (`Any`), owners included (`ghost/owners.wy`).
Helpers take the brand as a type parameter, `G: Brand`, as for any branded
value; the brand cannot be named outside generic code.

## The rules

- **One token per brand.** `GhostToken.new()` has a `Fresh` type parameter,
  so only a `brand` opening calls it, and each opening is a brand of its own
  ([brands](design-brands.md)). The library declares [`impl !Copy`](language.md#owners)
  for both `GhostToken` and `GhostCell`. A token can be moved, lent and
  dropped. Once dropped, it can no longer lend any cells. A token
  of one brand does not fit a cell of another (`other-brand-token`,
  `cells-of-two-brands`), and neither leaves the opening's block
  (`brand-escape`, `token-escape`).
- **Reading lends the token `&`, writing lends it `&mut`.** So a cell's value
  cannot change while a reference read from any cell of the brand is in use
  (`borrow-mut-while-borrowed`), and two cells are lent `&mut` together only
  through `borrow_both` (`two-borrow-mut`), which keeps the token and both
  cells lent (`borrow-both-token-lent`, `borrow-both-cell-moved`).
- **A reference lives no longer than the cell or the token.** Every result's
  lifetime is both the cell's loan and the token's, as in the paper. If it were
  the token's alone, a token from an outer scope could carry a reference out of
  a scope whose cell has ended (`borrow-outlives-cell`,
  `borrow-mut-outlives-cell`, `borrow-both-outlives-cells`). The cell cannot
  be moved while a reference into it is in use, through a function that passes
  the reference on too (`cell-moved-while-lent`, `borrow-mut-through-call`).
- **A cell is never copied, and its field is reached only in its own file.** A
  copy, or a field read, would read the value without the token, while a
  `&mut` lent from the token may be writing it (`field-outside`).
  `memory.ghost_mut`, which lends the value `&mut` through `&`, is refused
  outside `GhostCell`'s own methods (`primitive-outside`).

## Two cells at once, and the one compare

```witchy
let Some(both) = a.borrow_both(&b, &mut token) else None:
    return
let (x, y) = both
*x += *y
```

The design states the distinct cells as a proof obligation at the call.
Nothing in today's proofs knows the addresses of two references, so the
library compares the two addresses instead, once per call, and gives `None`
for one cell twice (`ghost/borrow-both.wy`). `swap` makes the same compare.
That is the type's one run-time check; `borrow` and `borrow_mut` have none.

## Proofs

A proof knows nothing of a cell's value: the field is not named outside the
library, and `borrow` and `borrow_mut` give references whose contents are
unknown. The token's loans say when a value can change, so what a live `&`
read from a cell shows stays true while it is live.

## At run time

A `GhostCell<G, T>` is laid out as `T`, and `borrow_mut` is its address. The
brand is erased. A `GhostToken` is one byte in its owner's frame, and a
reference to it is passed as any reference is; nothing reads it.

## Cells that point at each other

A node may hold `Option<&'a GhostCell<G, Node<'a, G>>>`, as a doubly linked list does
(`ghost/doubly-linked.wy`). Linking writes a reference to one cell into another through the
token (`left.borrow_mut(token).next = Some(right)`); a `GhostCell` is changed through `&`, so
its lifetimes are invariant, and at the call that links them each cell takes on a loan of
the other, and of everything the cells it reaches borrow. The cells then live as long as one
another: one declared in an inner block cannot be linked into one outside it ("`b` is
declared in a block that ends here, and `a` ... still holds a reference into it"). Reading
through the token, `node.next` carries what the node holds, not the token's loan, so a walk
along the links may take the token `&mut` again at each step. A brand names no loans.

## Not built

- The proof obligation for `borrow_both`'s distinct cells, in place of the
  compare.
- Several tokens for one structure, which the paper leaves open too.
