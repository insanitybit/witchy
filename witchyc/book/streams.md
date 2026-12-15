# Read records and directory entries

## Borrow a delimited record

Use `import records` and `import fs`. Given a readable file and an allocator, count LF-separated records as follows.

```witchy
fn count(a: &Allocator, input: &File<Read>) -> Result<U64, RecordError>:
    using mut rows: Records = Records.new(a, 4096, 10, 1048576)?:
        let mut total: U64 = 0
        while rows.advance(a, input)?:
            total += 1
        return Ok(total)
```

The arguments after the allocator are buffer capacity, delimiter byte and maximum record length in bytes. Zero capacity returns `EmptyBuffer`. A zero length limit permits empty records. A record exceeding the limit returns `RecordTooLong` before the excess is appended. Allocation failure returns `RecordNoRoom`. Discard or reset the reader after an error. Reads have the same host error behavior as `File.read_some`.

While `advance` returns true, `rows.bytes()` borrows the current record. Consume it before mutating the reader. A record wholly inside one block borrows that block. Records crossing a refill and the unterminated final record use reusable spill storage. The delimiter is excluded. Consecutive delimiters yield empty records. A trailing delimiter adds no extra record. `rows.terminated()` distinguishes a delimited record from the last unterminated one. CR bytes are preserved. Use `rows.reset()` when switching files. It drops prefetched bytes and keeps the allocated storage. The caller owns the file.

For output import `bufio` and `bufio_fs`. Pass a `ByteBuffer` made with `byte_buffer(storage)` to `write_all_file(&mut buffer, &sink, bytes)`. Small slices share space. Large slices can bypass an empty buffer. Zero capacity selects direct writes. A failure reports the accepted prefix of this input in `done`, including queued bytes. A failed flush retains its unsent suffix. Flush with `flush_file` before finishing the file. Closing the buffer releases storage without flushing. Abandon a staged file on unrecoverable failure.

## Read a console stream in pieces

Import `bufio`, `bufio_console`, `console` and `vec`. Give the reader an
initialized vector and keep it for the whole stream. This example copies a
line at a time, splitting long lines and preserving the final fragment at EOF.

```witchy
fn copy_lines(reader: &mut ByteBuffer, input: &Console<Read>, output: &Console<Write>) -> Result<(), StreamError>:
    let mut piece: [U8; 128] = [0; 128]
    while true:
        let n = read_until_console(reader, input, 10, piece.slice_mut())?
        if n == 0:
            break
        output.write_bytes(piece.slice().part(0, n))
    return Ok(())
```

For a borrowed view, use `fill_console`, inspect `reader.readable()` and
then consume the processed prefix. Use a separate buffer for output.
See [buffered I/O](../docs/wasm-bufio.md) for flushing and short reads.

## Walk a native directory

Import `entries` and `fs`. Open `DirectoryEntries.open(&root, &allocator, 4096)` on a readable directory and hold the result with `using mut`. Use a positive byte capacity. Zero returns `TooLarge`. Each `advance(&allocator)` yields `RegularEntry`, `DirectoryEntry` or `EntriesEnd`, or an error. Stop on error. The cursor owns a separate descriptor and a runtime handle until discarded, including after EOF. Budget both when recursing.

`name()` borrows a single component until the next mutation. Names may contain newlines and non-UTF-8 bytes where supported. The cursor skips dot and parent entries, symbolic links, special files and names excluded by the grant. For sorted UTF-8 text use the existing `list_plain` API. Enumeration order and membership can change during a walk. There is no snapshot.

Open a name with `root.open_child(cursor.name())` or `root.child_dir(cursor.name())`. Both reject empty names, dot, parent, slash and NUL. The original directory descriptor anchors lookup even after a rename. The host checks the grant, type and link policy again. A name can disappear or refer to a different object by then. Handle the result and close each opened child. See the [complete file and directory example](../tests/fixtures/bufio/stream.wy).

## Interpret bytes as text

`import utf` provides `valid_utf8`, `valid_utf8_prefix`, `decode_utf8` and `previous_utf8`. Offsets and sizes count bytes. Validation skips ASCII runs. An incomplete final sequence ends the valid prefix at its lead byte. Retain an incomplete suffix across chunk boundaries before decoding. A malformed sequence or out-of-range decode returns `Utf8Scalar(INVALID_SCALAR, 1)`. The sentinel is 1114112. A reverse step from a scalar boundary consumes one scalar or one invalid byte. At zero it stays at zero. Beyond the end it returns the length.

`import unicode` provides Unicode 17.0.0 general categories, whitespace and locale-independent simple case folding. `unicode_properties(c)` returns the category, folded value and major Unicode age together. `general_category(c)` packs the two ASCII letters into a number, high byte first. For example, Lu is 19573. Values above 1114111 have category Cn, age zero and fold to themselves. Surrogates have category Cs and cannot decode from UTF-8. `simple_fold` maps one code point to one code point. Full case expansion, normalization and locale tailoring are separate operations.

Regenerate the tables with `python3 scripts/unicode-data.py` from the compiler directory on a machine with Unicode 17 ICU. An optional argument supplies a library with unversioned ICU symbols. The program uses only embedded data at runtime. See library/UNICODE-LICENSE.txt.

## Scan a borrowed record

With `import text`, a delimiter search can operate directly on the record. For an unquoted numeric field ending at comma, CR, LF or the end of the record, use the following helper.

```witchy
fn first_number(bytes: &[U8]) -> Result<U64, U64>:
    let end = find_three_from(bytes, 44, 13, 10, 0)
    return parse_decimal_bytes(bytes.part(0, end))
```

`find_byte_from`, `find_either_from` and `find_three_from` return byte offsets. Their last argument is the first offset to inspect. A miss or starting offset past the end returns the length. No UTF-8 validation is needed. For a pattern use `find_bytes(bytes, pattern, from)`, which returns the first match as `Ok(offset)` or `Err(1)`. An empty pattern matches at any starting position through the end inclusive. Searches allocate no storage. For long sequences of partial matches the pattern search switches to the linear Two-Way algorithm.

For a single delimiter, `find_byte_from` proves the returned offset is at most the length. Given a valid start, it also proves the offset is at least the start. Use both bounds to borrow a field in a `nopanic` function. This example treats a missing comma as the end of the record.

```witchy
nopanic fn field_from(bytes: &[U8], from: U64) -> &[U8]:
    ensures true
    proof:
        auto
    if from > bytes.len():
        return bytes.part_proved(0, 0)
    let end = find_byte_from(bytes, 44, from)
    return bytes.part_proved(from, end)
```

`parse_decimal_bytes`, `String.parse_u64` and `Span.parse_u64` accept ASCII decimal digits including leading zeros. Empty input, signs, whitespace and non-digits give `Err(1)`. Overflow gives `Err(2)`. The first error in byte order wins. For output, `line.push_decimal(allocator, value)` appends directly to a String. Clear a reusable line to retain capacity between records.

## Reuse an ASCII check

Use `import string`. `Ascii.of(byte)` checks the seven-bit bound. Its `lower()` and `upper()` methods change only English letters. `AsciiStr.from_str(text)` checks the high bits of an existing string. `AsciiStr.from_bytes(bytes)` validates UTF-8 first and then checks those high bits. Each constructor rejects non-ASCII input with `Err(2)`, including malformed byte input. NUL is valid ASCII.

```witchy
fn repeat_label(line: &mut String, a: &Allocator, bytes: &[U8]) -> Result<(), U64>:
    let label = AsciiStr.from_bytes(bytes)?
    line.push_text(a, label.as_str())?
    return line.push_text(a, label.as_str())
```

The view keeps the source borrowed. Each `as_str()` reuses that borrow without scanning or copying. The two appends each copy the label once and can grow the destination. If the second append fails, the first label remains. When only UTF-8 is required, use `str.from_utf8_bytes` directly.

To fill an empty string with an ASCII byte in reserved storage, `line.fill_ascii_spare(byte, count)` returns `Err(2)` for a high byte or `Err(1)` for a nonempty destination or insufficient space. Failure preserves the contents. For a growing string or a Unicode scalar, use `line.push_repeated(a, scalar, count)` from `text`.
