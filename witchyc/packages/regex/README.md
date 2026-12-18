# regex

Regular expressions with the syntax and the answers of Rust's [`regex`](https://docs.rs/regex) crate.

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
- With `Options.utf8` off, a Unicode `\b` or `\B` beside a stray continuation byte can differ. Rust looks back past such bytes to a letter that does not reach the place in question, so in `a\x80` it takes the end of the text to follow the `a`. Here it follows an invalid byte, which is no part of a word.
- No lookaround and no backreferences, as in Rust, and no `shortest_match`.
- `replace` has no closures: loop over `captures_iter`.

## Tests

`grimoire test` runs them all.

- `test.wy`: Rust's `replace`, `misc`, `regression` and `regression_fuzz` tests, and this package's own.
- `suite/`: Rust's TOML tests, as `tools/suite.py` writes them. Each runs with the automaton, with the automaton given next to no room, and with the PikeVM alone.
- `suite/programs.wy`: Rust's saved fuzz cases and its `searcher` tests, as `tools/programs.py` writes them.
- `fuzz/`: a program that searches with random patterns from `tools/fuzz.py` in all three ways, and prints where they differ.

The Unicode tables (`ucd_*.wy`) are written by `tools/ucd.py`.
