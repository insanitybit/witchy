# JSON

Use `import json` to parse JSON from a `String` and send events to a sink the
program supplies. The parser uses the allocator passed alongside the input.
The event parser and tree API run on Wasm and macOS ARM64.
[Event fixture](../tests/fixtures/json/events.wy) ·
[Round-trip fixture](../tests/fixtures/json/roundtrip.wy)

```
trait JsonSink:
    fn null(self: &mut Self)
    fn boolean(self: &mut Self, value: Bool)
    fn number(self: &mut Self, source: &String, start: U64, end: U64)
    fn string(self: &mut Self, text: &String)
    fn key(self: &mut Self, text: &String)
    fn begin_array(self: &mut Self)   fn end_array(self: &mut Self)
    fn begin_object(self: &mut Self)  fn end_object(self: &mut Self)

json_parse(&input, &mut sink, &allocator)   // Result<(), U64>
```

The parser accepts the JSON grammar: whitespace, `null`, `true`, `false`,
numbers with sign, fraction and exponent, strings with every escape including
`\uXXXX` and surrogate pairs, arrays and objects, to a depth of 32. Strings and
keys are decoded into a `String` that the sink sees by reference and the parser
closes. A number is handed over as its span in the input, so a reader chooses how to
read it; `json_u64` reads a span of plain digits.

Errors are codes: 1 input ended early, 2 unexpected byte, 3 bad escape,
4 nested too deeply, 5 allocation refused, 6 text after the value. On any error
every `String` the parser made has been closed.

It is plain Witchy code on `String`'s public functions, generic over the sink
through a trait: no proofs, nothing unchecked. `tests/fixtures/json/events.wy`
tallies ten inputs, six of them malformed.

`String.scalar_at(index)` is new: the scalar that starts at a byte index and
its width, for walking a `String` scalar by scalar.

## The tree

Use `import json_tree` to build an owned document.

```
type Json:
    Null
    Boolean(Bool)
    Whole(U64)          // plain digits that fit U64
    Decimal(String)     // any other number, as written
    Str(String)
    Array(Vec<Json>)
    Object(Vec<Member>)

type Member:
    key: String
    value: Json

json_tree(&input, &allocator)   // Result<Json, U64>
document.discard()
```

`Json` holds itself inside `Vec`, which `docs/wasm-sums.md` describes. The
builder is recursive descent over the same scanning functions as the event
parser, with the same error codes; on an error every part already built is
closed. `tests/fixtures/json/tree.wy` parses five inputs, three malformed, and
takes each document apart.

`Json` implements `Show`: `document.show(out, &allocator)` appends compact
JSON text, reading the document through a reference and escaping strings as
JSON requires. `tests/fixtures/json/roundtrip.wy` and `roundtrip-escapes.wy`
parse text, write the document back twice, and compare with the expected text.

## Writing strings

Use `import json_strings` and
`append_json_string(&mut output, &allocator, &text, encoding)` to append
one quoted string. Select `JsonUtf8` to keep valid non-ASCII UTF-8 or
`JsonAscii` to escape it. Both modes escape quotes, backslashes, and
control bytes. ASCII mode writes non-BMP scalars as pairs of Unicode
escapes and escapes DEL. If writing fails, the output retains its
original bytes.

`Json.show` uses UTF-8 mode. Coven uses ASCII mode for release receipts
and keeps its signature-specific key ordering and number rules in
the package.

## Unique object keys

Use `import json_sorted` and `json_sorted_tree(&input, &allocator)` for
documents whose object keys must be unambiguous. It rejects duplicate
decoded keys at any depth, including different spellings such as `"a"`
and `"\u0061"`. Error 11 means a duplicate key. Other errors match
`json_tree`.

Object keys are sorted by UTF-8 byte order and array order is preserved.
Use the ordinary `json_tree` when the source member order matters.
The sorted parser leaves number representation and output escaping to
the serializer. Coven uses it before producing its protocol-specific
signature bytes.

## Typed values

`import json_typed` converts a program's own types to and from JSON through two traits.

```
impl ToJson for User:
    fn to_json(self: &User, out: &mut JsonWriter):
        out.begin_object()
        out.field("id")
        out.u64((*self).id)
        out.field("name")
        out.string(&(*self).name)
        out.end_object()

impl FromJson for User:
    fn from_json(value: &Json, allocator: &Allocator) -> Result<User, JsonError>:
        let id = field_u64(value, "id")?
        let name = field_string(value, "name", allocator)?
        return Ok(User(id, name))

let text = to_json_text(&user, &allocator, 4096)?          // Result<String, JsonWriteError>
let back: Result<User, JsonError> = from_json_text(&text, &allocator)
```

A `JsonWriter` is bounded: `JsonWriter.new(&allocator, limit)` holds at most `limit`
bytes. A write that would pass the limit is not made and marks the writer; `finish()`
then gives `Err(WriteTooLarge)` and no partial text (`WriteNoMemory` when the allocator
refused). Its calls are `null`, `boolean`, `u64`, `f64`, `string`, `text`, `begin_object`,
`field`, `end_object`, `begin_array`, `element`, `end_array`, and `value(&T)` for a
nested `ToJson`. Commas are placed by `field` and `element`. `f64` writes the shortest
text that reads back as the number, with no fraction when it is whole, and `null` for
infinity and NaN.

`from_json` reads a parsed `Json` tree. `field`, `field_u64`, `field_f64`, `field_bool`
and `field_string` read an object's members. `JsonError` tells apart text that is not JSON
(`Malformed(code)`), a missing member (`Missing(name)`), a member of another kind
(`WrongKind(name)`) and no memory (`ReadNoMemory`). `U64`, `F64`, `Bool` and `String` implement
both traits, and so does a `Vec` of what does. Fixtures: `json/typed.wy`,
`json/typed-numbers.wy`. The [HTTP server](wasm-http-server.md) uses these
for request bodies and replies.

## Direct typed decoding

Import `json_reader` and `json_typed` to read a borrowed `String` into an owned
value in one traversal. `from_json_direct<T>(&text, &allocator)` requires
`ReadJson` and `Discard`. It builds no intermediate `Json` tree. A type
implementing `FromJson` can continue to use `from_json_text`, for example
when it needs random access to several parts of the document.

### Derive record readers and writers

```witchy
import json_reader
import json_typed
import string
import vec

type Point derive(Discard, ReadJson(array), ToJson(array)):
    x: F64
    y: F64

type Track<T> derive(Discard, ReadJson, ToJson):
    label: String
    samples: Vec<T>
```

A `Track<Point>` reads and writes objects such as
`{"label":"walk","samples":[[1,2],[3,4]]}`. Pass it to `to_json_text` to set
an output byte limit. Read it with a typed result such as
`let result: Result<Track<Point>, JsonError> = from_json_direct(&text, &allocator)`.

* `ReadJson` requires every field. Keys can occur in any order. The first
  occurrence supplies the value, including when a key uses a Unicode
  escape. Unknown and repeated values still undergo JSON syntax checks.
  An absent field produces `Missing` in declaration order.
* `ToJson` emits escaped names and values in declaration order. Deriving
  either trait is independent of deriving the other.
* The `array` form reads or writes one element per field in declaration
  order. A short array gives `Missing` with the next field name and a
  surplus element gives `WrongKind`.
* These derives apply to named records without lifetime parameters.
  Type parameters for reading require `ReadJson` and `Discard`. Those for
  writing require `ToJson`. The compiler checks the generated methods
  like handwritten implementations, including invariants and cleanup
  of partially decoded owners. A local derive recipe of the same name
  continues to resolve to that recipe.

See the [derived record example](../tests/fixtures/json/derived.wy)
for nested owners, invalid inputs and exact output limits.

### Customize a reader

For optional fields, defaults, a different wire name or a different
duplicate policy, write the reader explicitly.

```witchy
type Counts derive(Discard):
    visits: U64

impl ReadJson for Counts:
    fn read_json(reader: &mut JsonReader, allocator: &Allocator) -> Result<Counts, JsonError>:
        reader.begin_object()?
        let mut visits: Option<U64> = None
        while reader.next_field()?:
            if reader.field_is("visits"):
                visits = Some(reader.u64()?)
            else:
                reader.skip_value()?
        let Some(n) = visits else None:
            return Err(Missing("visits"))
        return Ok(Counts(n))
```

Each implementation consumes one value. The example accepts repeated
`visits` fields and keeps the last value. Choose the duplicate policy in the
decoder. `next_field` checks the entire name and the colon. `field_is` compares
the name with a literal, including Unicode escapes, without allocating.
Use `next_key(allocator)` for dynamic names and close each returned `String`.
Both iteration methods consume the closing brace when the object ends.

After `begin_array()`, call `next_element()?` before each element. A false result
consumes the closing bracket. Use `string(allocator)`, `boolean()`, `u64()`,
`f64()` or another `ReadJson.read_json(reader, allocator)` to consume a pending
value. `take_null()` consumes a null and otherwise leaves the value pending.
`skip_value()` validates unknown values including escapes and nested members.
The reader accepts up to 32 open containers and requires exactly one complete
document. A typed decoder may return a type error before it reaches a later
syntax error.

Scalars, strings and vectors have built-in implementations. On failure,
release any owned fields already read. The vector decoder discards partial
elements. The outer reader discards a successfully built value if unconsumed
input or trailing text remains. See the [nested example](../tests/fixtures/json/direct.wy)
and [boundary cases](../tests/fixtures/json/direct-limits.wy).
