# Const parameters

A function, a method, a type, a trait or an impl can take a whole number
(`const N: U64`) or a Boolean (`const ON: Bool`) after the type parameters.

```
fn total<const N: U64>(items: &[U64; N]) -> U64:
    let mut sum: U64 = 0
    for i in 0..N:
        sum += items[i]
    return sum

type Ring<const N: U64>:
    slots: [U64; N]
    next: U64

impl<const N: U64> Ring<N>:
    fn new() -> Ring<N>:
        return Ring<N>(slots: [0; N], next: 0)

    fn push(self: &mut Ring<N>, value: U64):
        self.slots[self.next % N] = value
        self.next += 1
```

In the declaration the parameter is a number: a value (`0..N`, `self.next % N`), an array's
length (`[U64; N]`) and a const argument of another declaration (`Ring<N>`,
`total<N>(&self.slots)`).

## Writing arguments

```
let three: [U64; 3] = [4, 5, 6]
console.print_int(total<3>(&three))
let mut ring = Ring<3>.new()
let wide = Ring<WIDE>.new()
```

A const argument is a whole number, a Boolean, a module constant (`let WIDE = 6`) or a const
parameter of the declaration the use is in. An array argument can determine an omitted
length. In the example above, `total(&three)` supplies 3. Direct local
array annotations, repeated arrays and array literals can supply lengths.
For `&[U64; 2 * N + 1]`, length 5 determines `N = 2`. Length 4 fails.
Independent equations from multiple arguments can determine several
lengths. A generic caller can leave the numbers open as well. If the
caller supplies `&[U64; 2 * M + 3]` to a function expecting
`&[U64; 2 * N + 1]`, inference finds `N = M + 1`. The caller must
guarantee every bound on this argument. See
[array-affine.wy](../tests/fixtures/const-generics/array-affine.wy)
and [array-simultaneous.wy](../tests/fixtures/const-generics/array-simultaneous.wy).

In [columns](../tests/fixtures/const-generics/parts/columns.wy),
the two operands have types `&[[U64; M]; R]` and `&[[U64; N]; R]`.
The result has type `[[U64; M + N]; R]`. Two rows of width two and
two rows of width three [give two rows of width five](../tests/fixtures/const-generics/matrix-match.wy).
Every dimension counts. A different number of rows in the second
operand [prevents a solution](../tests/fixtures/const-generics/matrix-conflict.refused.wy).
A [later use](../tests/fixtures/const-generics/matrix-hint-arg.wy)
can determine both lengths of an array returned from a call.

A caller can establish equal dimensions by a `where` clause or within
the [selected arm](../tests/fixtures/const-generics/matrix-guard.wy)
of `static if`. That equality preserves the element type, the
permission of a reference and [the original loan](../tests/fixtures/const-generics/matrix-result-lent.refused.wy).

Write the numbers explicitly if the equations do not determine
a unique integer solution or the argument's length is unavailable here.
A type name still needs all required arguments.

For a use like `Ring<N + 1>`, the declaration
must rule out overflow of `N + 1`.

## Linear sizes

For example, `fn fill<const N: U64>() -> [U64; 2 * (N + 1)] where N <= 31:`
can return `[7; (N + 1) * 2]`. The caller may choose any `N` up to 31.
The compiler checks every operation over the allowed range, including
intermediate results in array lengths, repetitions and const arguments.
An unused declaration with length `N + 1 - 1` and unconstrained `N`
fails at the addition. `N - N + 1` is safe and gives length one.

A size comparison may relate several parameters. For example,
`where N <= 18446744073709551615 - M` makes `N + M` safe. Check each
premise using the bounds already in scope. A comparison cannot justify
overflowing arithmetic within its own operands. At a call the supplied
lengths must satisfy every premise. An equality such as `N == M` also
contributes an equation when inferring lengths.
If the signature [fixes a parameter](../tests/fixtures/const-generics/domain-fixed.wy)
to one value, a caller can omit it even when the call takes no operands.
An [interval with two possible values](../tests/fixtures/const-generics/domain-range.refused.wy)
requires another equation or an explicit argument.

Multiplication requires a fixed factor. Final array layout must still
fit the target. If the checker cannot establish a bound within its
arithmetic budget, give simpler bounds or split the expression.
See `affine.wy`, `relations.wy` and `intermediate.refused.wy`.

With type parameters the type arguments come first, `Grid<U64, 3, 2>`. A function's type
arguments are inferred as they are elsewhere, so a call may write the numbers alone, and
a record is made so: `Pair<2>(left: [true, false], right: [false, false])` for a
`Pair<Bool, 2>`.

## Selecting an arm

```witchy
fn span<const N: U64>() -> U64:
    return N

fn distance<const N: U64>() -> U64:
    static if N >= 4:
        return span<N - 4>()
    else:
        return span<4 - N>()
```

Both subtractions are valid. Each is checked only for lengths that
can reach its arm. A Boolean parameter can also be the condition.
In `static if N <= M`, the first arm can use `M - N` and the other
arm can use `N - M`. Equality is possible in the first arm, so
`M - N - 1` there would need a stronger guard.
Target conditions are selected first. The compiler checks size
operations under the assumptions of each possible arm, even when
no caller selects that arm. Only the selected arm runs.

## Defaults

A type, trait or function can supply trailing const defaults.
`type Panel<const W: U64 = 3, const H: U64 = W>` makes `Panel` the same
type as `Panel<3, 3>`. For `Panel<4>` the second argument is 4. Defaults
can name an earlier const parameter of the same kind. Forward references
and required parameters following a default are errors.

Use `true` and `false` for a Boolean parameter. Even when an argument
has a default, writing an argument of the wrong kind is an error.
See `const-generics/flags.wy` and `const-generics/default-width.wy`.

Type and scalar defaults can form one trailing list. In
[`Panel<T = U64, const W: U64 = 3, const H: U64 = W>`](../tests/fixtures/defaults/mixed-panel.wy),
`Panel` means `Panel<U64, 3, 3>`. Writing `Panel<U64, 4>` changes both
dimensions to 4. The formal `W` takes precedence over a
[module constant](../tests/fixtures/defaults/mixed-earlier.wy) of the
same name. Write all type inputs before giving the first scalar.
Omitting a type in [`Width<4>`](../tests/fixtures/defaults/mixed-hole.refused.wy)
would skip a slot and is an error. A default must meet the same
[size requirements](../tests/fixtures/defaults/mixed-bounds.wy) as a
written argument when used.

## Scalar arguments

The checker uses one generic body for all choices of the scalar
parameters, including when a parameter determines an array length. For example, `pick<2>(40)` and `pick<99, false>(42)`
in [scalar.wy](../tests/fixtures/const-generics/scalar.wy) share a
definition. Each argument has its own kind and value in the instance
key. A caller in another module can omit a trailing default.

Forward a parameter, a linear expression or a Boolean to another
scalar function. The callee's bounds must hold for every possible
argument in the current branch. A default can repeat an argument
that is still symbolic. In [nested-linear.wy](../tests/fixtures/const-generics/nested-linear.wy),
`select<X>()` supplies the same argument twice. Comparisons such as
`static if 2 * (N + 1) <= M + LIMIT` use the checked size arithmetic.
An ordinary `if` still traps on an overflowing operation at runtime.

The compiler checks these bodies even without callers. A static arm
excluded by the declared premises can be omitted. Both possible arms
must type check and respect the declared effects, even if all current
calls select just one. Emission keeps only the selected statements and
any reachable continuation, including disposal on that path.

A bound can relate two inputs. For example, `gap` requires its first
argument to be no larger than its second.

```witchy
fn gap<const L: U64, const H: U64>() -> U64 where L <= H:
    return H - L

fn distance<const N: U64, const M: U64>() -> U64:
    static if N <= M:
        return gap<N, M>()
    else:
        return gap<M, N>()
```

The first arm establishes `N <= M`. In the second arm, `M < N`
justifies passing the arguments in reverse order. Each arm starts
with the enclosing bounds. Neither assumption survives the branch.
A relation can also establish an interval for a difference. In
[transfer-shift.wy](../tests/fixtures/const-generics/transfer-shift.wy)
the premises imply `0 <= B - A <= 42` even though B may exceed 42.

## Method parameters

```
trait Meter:
    fn scale<const N: U64>(self: &Self) -> U64
    fn count<const W: U64, const FAST: Bool>(self: &Self) -> U64:
        static if FAST:
            return self.scale<W>()
        else:
            return 1
```

A method can declare a scalar argument after its own type parameters.
Write `meter.scale<3>()` or forward a value from your generic function.
A caller of `delegate<T: Meter, const N: U64>(x: &T)` can write
`delegate<MeterA, 6>(&a)` or let the receiver determine the type with
`delegate<6>(&a)`. An impl may rename the binder. Its kind, bounds
and position must match. The receiver selects the method, so a second
type with a method of the same name cannot make an ordinary type
argument accept a number. See [method-forward.wy](../tests/fixtures/const-generics/method-forward.wy).

A lower or upper bound on an argument travels with it. For example,
`where M >= 6` is sufficient to forward `M` to a method requiring at
least 4. Without the bound this fails even if all existing calls give 6.

An argument can combine the enclosing parameters. For example,
`self.scale<2 * (W + 1)>()` satisfies `W <= 42` on the callee's argument
when the caller guarantees `W <= 20`. At 21, the largest result is
44. That declaration fails even without a call. Each branch of
`static if` can use its own bounds. See
[method-arithmetic.wy](../tests/fixtures/const-generics/method-arithmetic.wy).
The method and its enclosing impl must use different parameter names.
The selected method determines the relation on its arguments. See
[transfer-method.wy](../tests/fixtures/const-generics/transfer-method.wy),
where the two methods named `gap` require opposite orders. The
implementation of a trait method must match the declared requirements
even if it renames the parameters.

## Arrays in generic bodies

A function or generic method can use its own sizes in parameter
types, results and repeated values. The checker uses equality of
lengths under the declared bounds and the current branch condition.
A proof about lengths leaves element types and borrowing permissions
unchanged. The concrete layout and its limits apply when each length
becomes known. Open arrays need copyable elements.

```witchy
fn at<const N: U64>(a: &[U64; N], i: U64) -> U64:
    requires i < N
    ensures true
    return a[i]
```

The proof of a generic function covers all permitted arguments.
The caller proves the requirement for its own length, including a
symbolic length such as `2 * M + 1`. A generic body can use the
relations in its `where` clause to show that arithmetic is safe.
See [array-contract-forward.wy](../tests/fixtures/const-generics/array-contract-forward.wy)
and [array-contract-relation.wy](../tests/fixtures/const-generics/array-contract-relation.wy).
An implementation must also prove a trait method's contract when
it renames a const parameter.

## Records, sums and aliases

A scalar argument is part of the type. A body that promises `Packet<N>`
cannot always return a `Packet<4>`, even if its only caller supplies 4.
The same rule applies when checking the length of an array field.
A scalar parameter cannot fill an ordinary type slot.

```
type Small<const N: U64> where N <= 42:
    value: U64

fn read<const M: U64>(x: &Small<M>) -> U64:
    ensures result <= 42
    return M
```

To form `Small<K>` show `K <= 42` under the declaration's bounds
or inside the matching static arm. An argument of type `&Small<M>`
already carries that guarantee. The rule also applies to fields of
an unused generic record and to an alias before expanding its name.

The checker can infer a length through the arguments of a named
type. In [data-slot-nested.wy](../tests/fixtures/const-generics/data-slot-nested.wy)
a parameter `&Fixed<2 * M + 1>` receives a `&Fixed<2 * K + 3>`, so
`M` is `K + 1`. This requires a unique solution and a valid range.
In [data-arm-nested.wy](../tests/fixtures/const-generics/data-arm-nested.wy)
the outer test excludes zero before computing `K - 1`. A discarded
arm contributes no local storage to an instance.

## Scalar trait inputs

A trait parameter can bind a size, including one inferred from another
type parameter's bound. For example, `T: Capacity<N>` with
`const N: U64` lets a caller infer N when exactly one applicable
implementation determines it. A second possible input needs a bound
that selects one. See [input-deduce.wy](../tests/fixtures/const-generics/input-deduce.wy)
and [input-collision.refused.wy](../tests/fixtures/const-generics/input-collision.refused.wy).

An implementation can take some arguments from each side.
`impl<const M: U64, const K: U64> Shift<K> for Frame<M>`
binds M from the receiver and K from the requested trait. Reversing
the binders preserves their roles. Repeated names require equal
values. Put each binder directly in at least one argument position.
The checker compares whole headers with independent scopes.
`Grid<W, 1>` and `Grid<2, W>` overlap at `Grid<2, 1>`.
It checks this even if the program constructs no grid.

## Preconditions of an impl

`impl<const N: U64> Tiny for Bucket<N> where N <= 42` provides
Tiny at most through size 42. A bigger Bucket remains usable without
Tiny. A caller must meet the limit before invoking its methods,
relying on the bound, or forming a type whose declaration requires
it. The same rule applies to an inherent method or implicit disposal.
The bound is available to proofs inside the implementation.

[An example with two sizes](../tests/fixtures/const-generics/conditional-relation.wy)
uses `M >= N` to justify subtraction. A caller that only establishes
the reverse inequality fails. A diagnostic can give a pair of operands
permitted by the caller that fails the required comparison.

Headers can contain scalar literals and parameters after arithmetic
checks and normalization. An open equation such as `Capacity<N + 1>`
cannot select an implementation. Nor may two declarations use
disjoint conditions to claim the same header. See
[conditional-overlap.refused.wy](../tests/fixtures/const-generics/conditional-overlap.refused.wy).

## Generators

```
gen fn each<const N: U64>(x: &[U64; N]) -> U64:
    for i in 0..N:
        yield x[i]
```

The length is available in the body and in the saved state. A call
like `each(&xs)` can infer it from the array. If the length is
`N + 1`, the same check can solve for N and check the generator's
`where` clause. A caller that forwards another parameter must
establish the bound for every value it accepts.

A generator undergoes checking even when unused. Each possible
`static if` arm must yield values of the declared type. A saved
borrow stays tied to the input across steps. See
[an inferred length](../tests/fixtures/generators/const-offset.wy),
[a bad yield](../tests/fixtures/generators/const-one-arm.refused.wy),
[mutable elements](../tests/fixtures/generators/const-loan.wy) and
[an overlapping write](../tests/fixtures/generators/const-loan.refused.wy).

## Impls

```
impl<const N: U64> Sized for Ring<N>:
    fn size(self: &Ring<N>) -> U64:
        return N * 8 + 8

impl Tiny for Ring<2>:
    fn tiny(self: &Ring<2>) -> Bool:
        return true
```

An impl for every size of a generic type uses the same scalar slots
as the receiver. Its methods are checked before choosing a concrete
size, including a method with its own const parameters. In
[receiver-inherent.wy](../tests/fixtures/const-generics/receiver-inherent.wy)
`Ring<N>.new()` supplies the inherited parameter and `x.scale<5>()`
supplies the method's own parameter.

An associated constant can read a scalar parameter of the selected
impl. [receiver-projection.wy](../tests/fixtures/const-generics/receiver-projection.wy)
shows why the bounds on the caller must imply the required range.
[receiver-projection-array.wy](../tests/fixtures/const-generics/receiver-projection-array.wy)
uses this constant as the length of the array the method returns.

An impl's const parameter belongs in the arguments of its type or
its trait. An unbound parameter is refused
(`impl-unbound.refused.wy`). An impl may fix some of the numbers and
leave others (`impl<const W: U64> Square for Grid<W, 1>`). An impl that
fixes them all is an ordinary impl of that one type. `Ring<3>` has no
`tiny` in `impl-other-number.refused.wy`.

An impl can also take its parameters from a named type behind a reference.
For example, the trait below applies to a shared reference to a parcel.
The caller gives `read` a reference to that reference.

```witchy
trait Mark:
    fn number(self: &Self) -> U64

type Parcel<const K: U64>:
    tag: Bool

impl<const N: U64> Mark for &Parcel<N>:
    fn number(self: &&Parcel<N>) -> U64:
        return N

fn read<T: Mark>(value: &T) -> U64:
    return value.number()
```

With `let p = Parcel<42>(true)` and `let q = &p`, `read(&q)`
returns 42. A different nominal type with the same fields cannot
use this impl. An impl for `&mut Parcel<N>` is separate. A
[repeated dimension](../tests/fixtures/associated-constants/pointee-same.wy)
must take the same value everywhere it occurs. A
[fixed dimension](../tests/fixtures/associated-constants/pointee-separate.wy)
distinguishes two disjoint impls. A `where` clause restricts
applications of the selected impl. It cannot choose between
[overlapping impls](../tests/fixtures/associated-constants/pointee-narrow.refused.wy).

Generic code takes the uses as the types they are: `fn measure<S: Sized>(value: &S)` takes
a `&Ring<3>` and a `&Ring<6>`.

## Limits

- Const parameters require matching kinds (`not-u64.refused.wy`) and follow the type
  parameters (`before-type.refused.wy`).
- Method-local const parameters support scalar values, linear arguments,
  array lengths and linear static conditions. They cannot yet have
  defaults. Generic methods require static dispatch.
- A parameter of an impl must appear as an argument of its receiver
  or trait. A bound alone leaves it undetermined. To implement a
  trait for many lengths of an array, wrap it in a named type that
  takes the length as an argument.
- Two declarations with const parameters cannot share a name, in one
  file or in two (`two-named.refused.wy`). The compiler looks up the
  scalar parameters by declaration name before type checking.

`const-generics/basic.wy` and `mixed.wy` run each form.

## Trait inputs in defaults and contracts

A trait such as `Frame<const N: U64 = 2>` can declare
`const WIDTH: U64 = N`. The input default determines N for an
application that omits it. The associated default then determines
WIDTH only if the chosen implementation leaves it out.
[An encoder](../tests/fixtures/associated-constants/parameter-default.wy)
uses the resulting array length. Another
[example](../tests/fixtures/associated-constants/parameter-shadow.wy)
reads an overridden value through a second default.

A method can promise `ensures result == N`. The implementation
must establish the promise for the supplied N. Renaming the
implementation's own parameters does not change the promise.
A generic method can use both its own arguments and the trait's
in one contract. See [parameter-method.wy](../tests/fixtures/associated-constants/parameter-method.wy)
and [the wrong sum](../tests/fixtures/associated-constants/parameter-method.refused.wy).
