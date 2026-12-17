# Shared cells

One value that several tasks of one thread reach through `&Shared<T>`. `import shared`.
Working program: [`shared/cell.wy`](../tests/fixtures/shared/cell.wy).

```
let moved = world.update(fn(w: &mut World) -> U64: w.step(by))
```

| Call | Effect |
| --- | --- |
| `Shared.new(&allocator, value)` | A cell holding the value. `Err(value)`: no memory. |
| `cell.update(f)` | Lends the value, `&mut`, to `f` for one call and gives `Ok(what f gives)`. `Err(Busy)`: the value is already lent; `f` was not run. |
| `cell.busy()` | Whether the value is lent now. |
| `cell.into_inner()` | Ends the cell and gives the value back. |

`f` is a closure `fn(&mut T) -> R`. It gives a number or a Bool.

## Access is synchronous

`update`'s function is bounded `nosuspend`: a function that may pause is refused where
it is passed ([`update-pauses`](../tests/fixtures/shared/update-pauses.refused.wy)).
All tasks that can reach this cell run on the same thread and switch only at a
pause. No other task can enter the cell while the value is lent. A task that
then writes a response, and may pause there, holds nothing of the cell.
Use a [thread channel](cores.md#sending-values-between-threads) to pass an
owned value to a task on another thread.

## Reentry

The one way to reach the cell while its value is lent is from inside the function it is
lent to, directly or through what that function calls. That is decided when it happens,
not by the compiler: the inner `update` gives `Err(Busy)` without running its function,
and the outer one goes on. The value is never lent twice. `cell.wy` shows the inner
call refused, the outer completing, and the next `update` running.

## Borrowing a cell

A cell is lent like any value. While a reference to it is in use it is not ended
([`moved-while-lent`](../tests/fixtures/shared/moved-while-lent.refused.wy)). A task
of a [scope](wasm-borrowed-tasks.md) is lent `&Shared<T>` and the scope keeps the cell
lent until it drains.

## What is trusted

`update` reaches the value through a shared reference to the cell. The compiler does
not check that: the library's `lent` word does, set before the function has the value
and cleared after. That at most one `&mut` to the value exists at a time rests on those
few lines of `library/wasm-shared.wy` and on `nosuspend`, which the compiler checks.

## Limits

- `T` is a storable value: it holds no capability. State that needs a capability is
  held by the server instead ([HTTP server](wasm-http-server.md)).
- The function gives a number or a Bool. A larger answer is left in the value and read
  with another `update`, or the cell holds a record with a place for it.
- One thread. A cell is not shared between threads.
