# regex

Regular expressions with the syntax of Rust's [`regex`](https://docs.rs/regex) crate, and its answers but for [a few](#differences-from-rust).

```witchy
import "regex.wy"

let date = Regex.new(&allocator, "(?<year>\\d{4})-(?<month>\\d{2})")?
let mut cache = date.cache(&allocator)?

if let Some(m) = date.find(&mut cache, text):           // m.start, m.end
for m in date.find_iter(&mut cache, text):
if let Some(m) = date.captures(&mut cache, text):       // then cache.group(1)
let swapped = date.replace_all(&mut cache, &allocator, "2026-12", "$month/$year")?
```

A `Regex` never changes once made, so any number of searches can share it. Each search needs a `Cache`, which takes all its memory when it is made. Searching then allocates nothing and cannot fail. Any single search takes time linear in the text: a pattern has no backtracking to blow up. (As in Rust, finding every match of some patterns, such as `.*[^A-Z]|[A-Z]`, can still take quadratic time.)

## What there is

| | |
| --- | --- |
| `Regex.new`, `Regex.with_options` | compile a pattern |
| `Regex.add`, `Regex.finish` | compile several into one; `Match.pattern` says which matched |
| `is_match`, `find`, `captures` | the first match |
| `find_iter`, `captures_iter` | every match. `for` for the first; `while let Some(m) = it.next()` to read `it.group(n)` between |
| `split`, `splitn` | the parts between matches |
| `replace`, `replace_all`, `replacen`, `replace_into` | replace with a template, or add to bytes of your own |
| `is_match_in`, `find_in`, `captures_in`, `iter_in` | search an `Input`: part of a text, anchored or not |
| `group_count`, `group_name`, `group_index` | about groups |
| `RegexSet` | which of several patterns match at all |
| `escape` | a pattern for a plain text |

Searches take bytes (`text.as_bytes()`). Bytes that are not UTF-8 are never an error; they match only what asks for bytes, such as `(?-u:\xFF)` with `Options.utf8` off. An `Error` has a `code`, the byte of the pattern it is `at`, and a `message()`.

`Options` are Rust's builder settings: `case_insensitive`, `multi_line`, `dot_matches_new_line`, `crlf`, `swap_greed`, `ignore_whitespace`, `unicode`, `line_terminator`. `size_limit` counts instructions and not bytes. `cache_size` is the number of entries in each table of a cache.

## Differences from Rust

- Unicode tables are of version 17. Those of `regex` 1.13.2 are of 16.
- With `Options.utf8` off, a byte that is not part of a UTF-8 scalar is no part of a word, as a space is not. So beside such bytes, as everywhere else, `\B` holds where `\b` does not, and none of `\b`, `\B`, `\b{start}`, `\b{end}`, `\b{start-half}` and `\b{end-half}` holds inside a scalar. This is about the Unicode ones; the ASCII ones, such as `(?-u:\B)`, take each byte for itself as in Rust. Rust differs in two ways:
  - Its `\B`, `\b{start-half}` and `\b{end-half}` never hold beside such a byte. In `\xFFabc\xFF` it finds `\babc\b` but not `\b{start-half}abc\b{end-half}`; here both are found. One of its tests, `unicode5-not-noutf8`, expects this, and `tools/suite.py` changes what that one expects.
  - It looks back past stray continuation bytes to a letter that does not reach the place in question, so in `a\x80` it takes the end of the text to follow the `a`. Here it follows the `\x80`.
- No lookaround and no backreferences, as in Rust, and no `shortest_match`.
- `replace` has no closures: loop over `captures_iter`.

## Tests

`grimoire test` runs them all.

- `test.wy`: Rust's `replace`, `misc`, `regression` and `regression_fuzz` tests, and this package's own.
- `suite/cases_*.wy`: Rust's TOML tests, as `tools/suite.py` writes them, with one changed as above. Each runs with the automaton, with the automaton given next to no room, and with the PikeVM alone.
- `suite/programs.wy`: Rust's saved fuzz cases and its `searcher` tests, as `tools/programs.py` writes them.
- `suite/boundaries.wy`: what the assertions about words say at every place of every text of up to four bytes out of eleven, and of every part of those of up to three, against a model that shares no code with the package.
- `fuzz/`: a program that searches with random patterns from `tools/fuzz.py` in all three ways, and prints where they differ.

The Unicode tables (`ucd_*.wy`) are written by `tools/ucd.py`.
