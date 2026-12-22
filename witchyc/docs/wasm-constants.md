# Module constants

A module-level `const` or `let` requires a value during compilation. A failed
initializer stops the build. The programmer can use the same function with
runtime arguments.

```witchy
const fn count_digits(input: &str) -> U64:
    let bytes = input.as_bytes()
    let mut count: U64 = 0
    for i in 0..bytes.len():
        if bytes[i] >= 48 && bytes[i] <= 57:
            count += 1
    return count

const DIGITS = count_digits("a1b2")

fn count_from_input(input: &str) -> U64:
    return count_digits(input)
```

`DIGITS` is two. The caller of `count_from_input` supplies its own text.

## Scope and types

Ordinary module privacy applies. Use `pub const` to export a constant or
`pub const fn` to offer a function. Declare an inferred constant before its
uses. A local, field, parameter, loop variable, pattern or function cannot
reuse a constant's name in its scope.

```witchy
let WIDTH = 16
const CELLS: U64 = WIDTH * WIDTH
const DEBUG: Bool = false
```

Simple `U64` and `Bool` expressions are available to the parser as literals.
An earlier integer constant can supply an array length or repetition count,
as in `let values: [U8; WIDTH] = [0; WIDTH]`. A numeric literal can stand
where a narrower unsigned number is expected if its value fits. For early
substitution a `const fn` must be a single scalar return expression using
parameters and earlier scalar functions in the same file. The parser limits
these expressions to 4,096 evaluation steps and 64 levels of nesting.

The checker handles larger computations after resolving types. A result
annotation gives constructors and numeric expressions their expected type.
These checked computations can use local mutation, loops, matching, calls,
arrays, records, sums, borrows and the ordinary checked integer operations.
They cannot determine a type's layout. Arithmetic uses the selected target's
widths, including a 32-bit `Usize` on Wasm. Only executed expressions can
trap. All ordinary branches must be well-typed and statically eligible.

## Temporary allocation

A `static(allocator):` initializer binds a fresh allocator for the duration
of the block. Pass `&allocator` to an ordinary `const fn`. This grants no
runtime authority. The block may return a scalar, a fixed value, a shared
static slice or a record of such values.

```witchy
import vec

const TABLE: &'static [U8] = static(allocator):
    let mut bytes: Vec<U8> = Vec.new()
    for i in 0..300:
        if let Err(item) = bytes.push_mut(&allocator, U8.truncate(i * 73 + 11)):
            static error "cannot allocate byte table"
    return bytes.freeze()
```

`push_mut` returns the item on allocation failure and preserves the vector.
An initializer can recover from a library error or stop the build with
`static error "expected a digit", offset`. The offset is a zero-based byte
index in decoded UTF-8. A diagnostic can also be an ordinary Copy record
with fields `message: &'static str` and `offset: U64`, in that order. Use
`static error problem` to report it.

`freeze()` consumes a standard `Vec<T>` in the initializer and gives a
`&'static [T]`. Any other owned value gives a `&'static` reference to all of
it ([below](#values-that-own-storage)). It requires ownership and the end of any loan that prevents a move. Only the initialized
elements are published. A plain `as_slice()` still borrows the vector.
Dispose of remaining owners on every successful path. An aborted initializer
loses its private storage and publishes nothing.

An element may contain integers, floating-point numbers, booleans, arrays,
records and sums, vectors and what holds them, and references to what is
frozen already. Interior mutation such as `Cell`, boxes, pointers and
capabilities are refused, and so is a reference to anything that ends with the
initializer. Separate frozen vectors may be fields of one returned record.
The native backend emits aligned read-only data. Wasm puts the UTF-8 text
segment just above the stack. If a program uses frozen bytes, a second
active data segment extends down from the top of the reserved region in
units of eight bytes. The first segment can be empty in that case. Both
segments together fit in 64,512 bytes, or 31,744 bytes with a guest heap.
Use the host built with this compiler for Wasm modules with frozen data.
It validates the segments and rejects host writes to the reserved region.
Witchy exposes only shared access.

## Values that own storage

`freeze()` on a record or sum keeps the whole value, with every vector it owns
at any depth, and gives a shared static reference to it. Its methods that take
`&self` work on it as on any other value.

Type arguments work the same way inside an initializer. For example,
[this table](../tests/fixtures/static-eval/inputs-inferred.wy) uses
`Rows<E: Entry, V = E.Data>` to store a `Vec<V>`. Calling `len()`
before the first push is fine. The push and the table type determine
the element type together. After freezing the table, a reader can
[borrow an element](../tests/fixtures/static-eval/inputs-borrowed.wy)
through the shared reference. Declaring the binding `let mut` still
leaves the table itself read-only.

A [deque](../tests/fixtures/static-eval/sparse.wy) can hold values on
both sides of an unused region. In a constant initializer, use
`Deque.new` to reserve space and `push_front_mut`, `push_back_mut`,
`pop_front_mut` or `pop_back_mut` to work within that capacity. You
can use `len`, `capacity`, `at` and `get` before or after freezing.
An initialized zero stays a value. Empty slots stay empty. An
[empty range](../tests/fixtures/static-eval/empty-tail.wy) may start at
the capacity, which still gives no permission to read a cell there.

```witchy
import vec

type Node:
    weight: F64
    kids: Vec<Node>

const TREE: &'static Node = static(allocator):
    let mut root = Node(1.5, Vec.new())
    if let Err(node) = root.kids.push_mut(&allocator, Node(0.5, Vec.new())):
        static error "no room"
    return root.freeze()

const LEAVES: U64 = TREE.kids.len()
```

Nothing frozen is ever changed, moved out of or discarded: only a shared
reference to it exists. In an initializer `freeze` always means this, even for
a type with a method of that name. A frozen vector keeps the capacity it says it had, but
only its elements are in the program. What one constant froze can be used by
another. A value frozen once is one object, however many frozen values refer
to it. Two values cannot refer to each other, so store such edges as indices.

The Wasm build of a program that only reads frozen storage needs no allocator.

A compiled [regular expression](../packages/regex/README.md#patterns-in-constants)
is such a value.

## Embedded files

`embed NAME = "path"` makes a file's text a private `&'static str` constant.
A `const fn` can then parse it during compilation.

```witchy
import vec
embed SCHEMA = "schema/user.fields"

const fn count_lines(text: &str) -> U64:
    let bytes = text.as_bytes()
    let mut count: U64 = 0
    for i in 0..bytes.len():
        if bytes[i] == 10:
            count += 1
    return count

const FIELDS: U64 = count_lines(SCHEMA)
```

Put embeds after the file's imports and before its declarations. The path is
relative to the file that has the line. The file is a regular UTF-8 file, not
a symbolic link, and a package can embed only files in its own directory.
Embedded text counts towards the 1 MiB limit on a program's source.

The file is part of the build's input. Editing it rebuilds the program, and
a package's policy digest covers what its files embed. To offer the text to
other modules, write `pub const TEXT: &'static str = NAME`.

A constant is data. To generate types or functions from a file, use a
[build script](../../grimoire/docs/build-scripts.md).

## What can run

Only `const fn` calls and supported primitive operations may participate,
including selected methods and disposal. A generic `const fn` may serve
different types in each phase. A static call requires the selected trait
implementations to be eligible, including calls on untaken branches. Runtime
code can still discard a `Vec<String>` when `String.discard` is runtime-only.
The same ownership and proof obligations apply in both phases.

Only the initializer can request a static allocator, freeze a vector or
issue a static error. Host operations, tasks, foreign calls and packed
operations are unavailable during evaluation. A method that `derive` writes
can run there if all it calls can. Floating-point arithmetic is IEEE 754
binary64, as it is at run time. Early `static if`
selection still controls which source is checked.

Scalar operations use the same checked widths in a loop as in a single
expression. In `static-eval/scalar-frame.wy`, the first iteration skips
division by zero because the left side of `||` is true. Each executed
operand counts toward the step limit, including a local read or a literal.

The compiler limits each checked initializer to 50,000,000 steps, 64 calls on the
stack, 8 MiB of live allocation storage, 262,144 live cells, 65,536 allocation
identities, 16 MiB allocated cumulatively and 4 MiB of frozen output.
Together the retained constant values have a 32 MiB limit per program.
A limit failure is a compiler diagnostic. The Wasm data region also limits the
combined program data after linking. A size error identifies the offending
table, its byte count and the space remaining.

A compiler session can reuse a successful result when the checked computation,
input, layouts and target settings still match. It rechecks proof obligations
separately. A failed edit leaves the last published program intact.

See the [digit parser](../tests/fixtures/static-eval/digits.wy), its
[shared implementation](../tests/fixtures/static-eval/parts/digits.wy)
and the [bounded regex example](../tests/fixtures/static-eval/classes.wy).
The latter supports ASCII ranges and `+`. It compares the same matcher
with precomputed transition masks and with a compact runtime program.
The [layout fixture](../tests/fixtures/static-eval/layout.wy) reads frozen
records, sum variants and an empty slice without a runtime allocator. The
[nested fixture](../tests/fixtures/static-eval/nested.wy) reads a tree, rows of
different lengths and records that hold text.
