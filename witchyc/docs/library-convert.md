# `convert`: default values, copies and conversions

`import convert` declares four traits and implements them for the language's types
(`library/wasm-convert.wy`). They are for generic code (`T: Default`, `T: FromStr`) and for
a program's own types to implement.

```
pub trait Default:
    fn default() -> Self

pub trait Clone:
    fn clone(self: &Self, allocator: &Allocator) -> Result<Self, U64>

pub trait TryFrom<T>:
    type Error: Any
    fn try_from(value: T) -> Result<Self, Self.Error>

pub trait FromStr:
    type Error: Any
    fn from_str(text: &str) -> Result<Self, Self.Error>
```

## `Default`

The value a type has when nothing says otherwise: `0` for the numbers, `false`, an empty
`Vec`, `None`. A default allocates nothing, so a type that needs an allocator to exist has
none: `String` does not implement it (`convert/default-allocates.refused.wy`). A program's
type writes its own, usually from its fields' (`Settings.default()`), and generic code
makes one with `T.default()`.

## `Clone`

A second value equal to the first. Witchy passes allocators explicitly and an allocation
may be refused, so `clone` takes the allocator and answers with a `Result`; `Err` is the
allocator's code. A number's or a `Bool`'s copy cannot fail and ignores the allocator.
`String` copies its bytes. `Vec<T>` copies each element in order, for elements that are
`Clone + Discard`: where one fails, those made so far are discarded. `Option<T>` copies
the value it holds. A type without the impl has no `clone`
(`convert/clone-not-implemented.refused.wy`).

## `TryFrom<T>`

A value made from a `T` where not every `T` gives one. The language's `From<T>`, which `?`
uses ([wasm-results.md](wasm-results.md)), is for a making that cannot fail.

| Impl | `Err` |
| --- | --- |
| `U8`, `U16`, `U32` from `U64`; `U8`, `U16` from `U32`; `U8` from `U16` | the value, where it does not fit |
| `I64` from `U64` | the value, where it is above the largest `I64` |
| `U64` from `I64` | the value, where it is below zero |

A type has one impl for each type it is made from; a value of another type is refused
with the impls there are (`convert/try-from-other.refused.wy`). The widenings need no
trait: `U8.to_u64(byte)`.

## `FromStr`

A value read from text: `U64.from_str("1234")`. The numbers read decimal digits with
nothing before or after them, `I64` with a `-` before them for a number below zero, and
`Bool` reads `true` or `false`. Their `Error` is `ParseError`: `Empty`, `NotDigit` (a byte
that is no digit, or text that is neither `true` nor `false`) or `OutOfRange` (digits that
name a number the type does not hold). `F64` is read by `float`'s `parse_f64`.

Generic code names the error through the associated type, and a `where` clause says what
it needs of it:

```
fn read<T: Any + Default + FromStr>(text: &str) -> T where T.Error: Discard:
    match T.from_str(text):
        Ok(value):
            return value
        Err(error):
            error.discard()
            return T.default()
```

`convert/basics.wy` runs each impl.
