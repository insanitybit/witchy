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

## Walk a native directory

Import `entries` and `fs`. Open `DirectoryEntries.open(&root, &allocator, 4096)` on a readable directory and hold the result with `using mut`. Use a positive byte capacity. Zero returns `TooLarge`. Each `advance(&allocator)` yields `RegularEntry`, `DirectoryEntry` or `EntriesEnd`, or an error. Stop on error. The cursor owns a separate descriptor and a runtime handle until discarded, including after EOF. Budget both when recursing.

`name()` borrows a single component until the next mutation. Names may contain newlines and non-UTF-8 bytes where supported. The cursor skips dot and parent entries, symbolic links, special files and names excluded by the grant. For sorted UTF-8 text use the existing `list_plain` API. Enumeration order and membership can change during a walk. There is no snapshot.

Open a name with `root.open_child(cursor.name())` or `root.child_dir(cursor.name())`. Both reject empty names, dot, parent, slash and NUL. The original directory descriptor anchors lookup even after a rename. The host checks the grant, type and link policy again. A name can disappear or refer to a different object by then. Handle the result and close each opened child. See the [complete file and directory example](../tests/fixtures/bufio/stream.wy).

## Interpret bytes as text

`import utf` provides `valid_utf8`, `valid_utf8_prefix`, `decode_utf8` and `previous_utf8`. Offsets and sizes count bytes. Validation skips ASCII runs. An incomplete final sequence ends the valid prefix at its lead byte. Retain an incomplete suffix across chunk boundaries before decoding. A malformed sequence or out-of-range decode returns `Utf8Scalar(INVALID_SCALAR, 1)`. The sentinel is 1114112. A reverse step from a scalar boundary consumes one scalar or one invalid byte. At zero it stays at zero. Beyond the end it returns the length.

`import unicode` provides Unicode 17.0.0 general categories, whitespace and locale-independent simple case folding. `unicode_properties(c)` returns the category, folded value and major Unicode age together. `general_category(c)` packs the two ASCII letters into a number, high byte first. For example, Lu is 19573. Values above 1114111 have category Cn, age zero and fold to themselves. Surrogates have category Cs and cannot decode from UTF-8. `simple_fold` maps one code point to one code point. Full case expansion, normalization and locale tailoring are separate operations.

Regenerate the tables with `python3 scripts/unicode-data.py` from the compiler directory on a machine with Unicode 17 ICU. An optional argument supplies a library with unversioned ICU symbols. The program uses only embedded data at runtime. See library/UNICODE-LICENSE.txt.
