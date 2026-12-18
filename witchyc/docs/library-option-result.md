# `Option` and `Result` methods

`import option` and `import result` give the two types their methods. Both types are the
language's; the modules are library code (`library/wasm-option.wy`, `library/wasm-result.wy`).

```
let port = settings.get(&key).map(fn(text: &String) -> U64: parse(text)).unwrap_or(8080)
let total = read(&path).and_then(fn(bytes: U64) -> Result<U64, U64>: check(bytes))?
```

## Functions as arguments

A method that takes a function takes it by value and calls it at most once. The function is
a closure, written `fn(item: T) -> U: expression`, that holds numbers and shared references
([closures](wasm-closures.md)); nothing is owed for one that is never called. Its parameter
is what the option or result holds, so the value may be an owner and the function takes it
over (`option/combinators.wy`). A function that takes another type is refused, naming what
it was given (`option/map-other-item.refused.wy`).

## `Option<T>`

| Method | Gives |
| --- | --- |
| `is_some()`, `is_none()` | Whether a value is there. Asked of any Option, one that holds a reference included (`option/reference-asked.wy`) |
| `is_some_and(f)`, `is_none_or(f)` | The same, with `f(&value)` asked of a value that is there |
| `unwrap_or(otherwise)` | The value, or `otherwise` (a copied value) |
| `unwrap_or_else(f)` | The value, or `f()` |
| `expect()` | The value; the run stops where there is none (`option/expect-none.traps.wy`) |
| `map(f)` | `Some(f(value))`, or `None` |
| `map_or(otherwise, f)`, `map_or_else(otherwise, f)` | `f(value)`, or `otherwise` (a value, or a function called) |
| `and_then(f)` | `f(value)`, itself an `Option`, or `None` |
| `or(other)`, `or_else(f)` | The option as it is where a value is there, or `other`, or `f()` |
| `xor(other)` | The one that is there, where exactly one is |
| `filter(keep)` | The value where `keep(&value)`; one it says no to is discarded, so `T: Discard` (`option/filter-owner.refused.wy`) |
| `ok_or(error)`, `ok_or_else(f)` | `Ok(value)`, or `Err(error)`, or `Err(f())` |
| `take()`, `replace(next)` | Through `&mut`: the value moved out, with `None` or `next` left |

`or`, `xor` and `unwrap_or` drop one of their arguments, so they are for values that
are copied; the others take owners.

## `Result<T, E>`

| Method | Gives |
| --- | --- |
| `is_ok()`, `is_err()` | Which it is |
| `is_ok_and(f)`, `is_err_and(f)` | The same, with `f` asked of the value or the error |
| `unwrap_or(otherwise)` | The value, or `otherwise` (copied values) |
| `unwrap_or_else(f)` | The value, or `f(error)` |
| `expect()` | The value; the run stops on an error, which is discarded (`result/expect-err.traps.wy`) |
| `map(f)` | `Ok(f(value))`, or the error as it is |
| `map_err(f)` | `Err(f(error))`, or the value as it is |
| `map_or_else(otherwise, f)` | `f(value)`, or `otherwise(error)` |
| `and_then(f)` | `f(value)`, itself a `Result` with the same error type (`result/and-then-other-error.refused.wy`) |
| `or_else(f)` | The value as it is, or `f(error)`, which may give one |
| `ok()` | `Some(value)`, the error discarded (`E: Discard`) |
| `err()` | `Some(error)`, the value discarded (`T: Discard`) |

`?` remains the way to hand an error on ([wasm-results.md](wasm-try.md)); `and_then` and
`map_err` are for a chain that ends in a value (`result/combinators.wy`).
