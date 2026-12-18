# Integer helpers and float mathematics

`import int` gives `U64` and `I64` the checked, saturating and bit-counting methods, and
`import math` gives `F64` the elementary functions. Both are Witchy code: nothing here asks
the host for anything, and the same bits come out on the Wasm host and natively.

## Integers (`import int`)

Arithmetic on an integer stops the program where the result does not fit
([language](language.md)). These say so in their result where a program wants to go
on.

| `U64` method | Gives |
| --- | --- |
| `checked_add`, `checked_sub`, `checked_mul`, `checked_div`, `checked_rem` | `Option<U64>`: `None` past either end, and for division by zero. |
| `checked_pow(power)` | `Option<U64>`. |
| `saturating_add`, `saturating_sub`, `saturating_mul` | The result, or the nearest end of the range. |
| `abs_diff(other)` | The distance between the two. |
| `div_ceil(other)` | The quotient rounded up. Division by zero stops the program, as `/` does. |
| `next_multiple_of(of)` | `Option<U64>`: the first multiple of `of` that is not below it. |
| `count_zeros`, `leading_zeros` | Bit counts, with the built-in `U64.count_ones(x)` and `U64.trailing_zeros(x)`. |
| `rotate_left(by)`, `rotate_right(by)`, `swap_bytes` | The bits moved round, and the eight bytes reversed. |
| `is_power_of_two`, `next_power_of_two` | The second is `None` past 2^63. |
| `ilog2`, `ilog10` | `Option<U64>`: the logarithm rounded down; `None` for 0. |
| `isqrt` | The square root rounded down, exact for every `U64`. |
| `gcd(other)`, `lcm(other)` | The second is `Option<U64>`. |
| `min`, `max`, `clamp(low, high)`, `digit_count` | |

The wrapping forms are built in, as functions of the type: `U64.wrapping_add(a, b)`,
`wrapping_sub`, `wrapping_mul` and `mul_high`.

| `I64` method | Gives |
| --- | --- |
| `checked_add` … `checked_neg` | `Result<I64, U64>`: `Err(1)` out of range. |
| `checked_abs`, `checked_pow(power)` | `Option<I64>`. |
| `unsigned_abs` | The size as a `U64`: the least `I64` has one. |
| `abs_diff(other)` | A `U64`. |
| `signum`, `is_negative`, `is_positive` | |
| `rem_euclid(other)`, `div_euclid(other)` | The remainder that is never negative, and the quotient that goes with it. |
| `min`, `max`, `clamp(low, high)` | |

A `U64` and an `I64` are different types, and an `Option` is not a number: each is taken
apart or converted by name (`int-helpers/option-as-number.refused.wy`,
`int-helpers/signed-unsigned.refused.wy`).

## Floats (`import math`)

`F64` has `+ - * /`, the comparisons, `-x`, and `F64.sqrt`, `abs` and `floor` built in
([F64](wasm-f64.md)). `import math` adds methods on a value:

| Method | Gives |
| --- | --- |
| `F64.pi()`, `F64.e()`, `F64.infinity()`, `F64.nan()` | The constants. |
| `is_nan`, `is_finite`, `is_infinite`, `signum` | |
| `ceil`, `trunc`, `round`, `fract` | `round` takes a half away from zero. |
| `clamp(low, high)` | |
| `exp`, `ln`, `log2`, `log10` | |
| `powi(power)`, `pow(power)`, `cbrt`, `hypot(other)` | `powi` takes an `I64` and multiplies; `pow` takes an `F64`. |
| `sin`, `cos`, `tan` | Radians. |
| `asin`, `acos`, `atan`, `atan2(other)` | `y.atan2(x)` is the angle of the point `(x, y)`. |
| `sinh`, `cosh`, `tanh` | |
| `to_degrees`, `to_radians` | |

The edge cases are IEEE 754's: `ln` of a negative number and `asin` of a number past 1 are
NaN, `ln(0)` is negative infinity, and a NaN in gives a NaN out. The functions are computed
from series after the argument is brought into a small range; `math/accuracy.wy` holds 342
values of them against a reference to within 4 parts in 10^15. They are not promised to
round the last bit correctly, and a result that must be the same to the bit across languages
should not be taken from them.

An `F64` is not an integer: `powi` takes an `I64`, and neither is converted without being
asked (`math/integer.refused.wy`).

Fixtures: `int-helpers/`, `math/`.
