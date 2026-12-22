# regex

A Witchy regular expression engine tested against Rust's [`regex`](https://docs.rs/regex/1.13.2/regex/) crate.
See [differences from Rust](#differences-from-rust) and the [coverage report](tests/COVERAGE.md).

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

## Patterns in constants

A pattern known when the program is built can be compiled then. The program holds the finished
`Regex`, starts without compiling it, and has no pattern error left to handle. A wrong pattern
stops the build, which names the byte.

```witchy
const DATE: &'static Regex = static(allocator):
    match Regex.new(&allocator, "(?<year>\\d{4})-(?<month>\\d{2})"):
        Ok(regex):
            return regex.freeze()
        Err(problem):
            static error problem.mistake()
```

Use it as any other: `DATE.cache(&allocator)`, then `DATE.find(&mut cache, text)`. A `RegexSet`
works the same way. The [limits of constants](../../docs/wasm-constants.md#what-can-run) apply to a
very large pattern.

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

`Options` includes `case_insensitive`, `multi_line`, `dot_matches_new_line`, `crlf`,
`swap_greed`, `ignore_whitespace`, `unicode` and `line_terminator`.
`cache_size` is the number of entries in each table of a cache.

## Differences from Rust

- Witchy uses Unicode 17 tables. The reference crate uses Unicode 16.
- Witchy's `size_limit` counts instructions. Rust limits compiled size in bytes.
  With the defaults, Witchy accepts `\w{1000}` and
  [Rust rejects it](https://github.com/rust-lang/regex/blob/1.13.2/src/regex/string.rs#L219-L230).
- With `Options.utf8` off, Unicode word assertions treat invalid bytes as non-word characters.
  Outside a scalar, `\B` holds wherever `\b` fails. No Unicode word assertion holds inside a scalar.
  ASCII assertions such as `(?-u:\B)` inspect individual bytes as in Rust.
  - In `\xFFabc\xFF`, both engines find `\babc\b`. Only Witchy finds `\b{start-half}abc\b{end-half}`.
    Rust's `\B` and half-boundaries fail next to an invalid byte. The suite records the one
    [different expectation](tests/COVERAGE.md#one-intentional-difference).
  - In `a\x80b`, Witchy finds a word start before `b`. Rust looks past the invalid byte to `a`.
    See `invalid_byte_breaks_word_context` in [test.wy](test.wy).
- The package has no `shortest_match`, overlapping span iterator or bounded `RegexSet` search.
  A set returns the IDs of matching patterns across the whole text.
- Compiled patterns and sets have no source accessor or static `regex!` equivalent. Options have no
  octal switch or configurable nesting limit. Both libraries reject lookaround and backreferences.
- A group that can never take part still counts, as in `(b)(a){0}`, which has three groups with the
  whole match. Rust keeps such a group in `(a){0}(b)` but drops it when it comes last.
- Use `group_count` and `group` for captures. There is no `static_captures_len` or fixed-size
  `extract`. For computed replacements, loop over `captures_iter` since templates cannot call a closure.

## How it is built

A pattern becomes a tree (`syntax.wy`), then a program for a machine that follows all ways to match
at once (`program.wy`). Four things can run a search, the cheapest that can answer first:

| File | What it does |
| --- | --- |
| `prefilter.wy` | looks for bytes that every match holds, many at a time |
| `states.wy`, `loops.wy`, `rear.wy`, `dfa.wy` | an automaton made as the text asks for it: its states, the loops over its table, what reads backward, and the searches |
| `pike.wy` | runs the program itself, in little memory. It takes over when the automaton's table fills too often |
| `regex.wy` | picks among them |

How common bytes are and what each step costs are guesses. They only decide what is tried first: a
prefilter that keeps stopping for nothing is dropped during the search.

## Tests

Run `grimoire test .` here or `t/test native -k witchyc/packages/regex` at the repository root.
The default native suite includes this package. The fixtures are checked in, so Grimoire can
run the Witchy tests offline without Rust's source or Python.

The [coverage report](tests/COVERAGE.md) lists every table in Rust's `regex` 1.13.2 suite,
the cases where only match existence is checked, and the gaps in the standalone tests.
Each table runs with the normal cache, a small cache and the PikeVM alone. Sets are
searched in the same three ways. Each table is one native test. A failed assertion points to the generated line
with the original case name. Look up that name in the corresponding upstream TOML file.

```sh
grimoire test . --list
grimoire test . --filter '*::rust_word_boundary' --fresh
grimoire test . --filter '*::rust_fuzz_*'
```

[An independent model](tests/boundaries.wy) checks 861,330 searches per engine. It covers
all texts of up to four bytes over an eleven-byte alphabet and every subrange of texts
up to three bytes long.

The tests in `test.wy` and `tests/api.wy` exercise the public API. The tests in
`tests/errors.wy` check error codes and byte offsets. The saved fuzz inputs and searcher
cases run as individual tests in `tests/programs.wy`. To compare Witchy's engines on
random patterns and texts, with options, bounds, sets and broken patterns among them, run the
separate driver with a seed and case count.

```sh
work=$(mktemp -d)
witchyc build fuzz/main.wy -o "$work/fuzz" --target=native
python3 tools/fuzz.py 1218 5000 > "$work/cases"
"$work/fuzz" --output --allocator --input-stdin < "$work/cases" | tail -1
```

The last line reports how many cases differed. Omit `| tail -1` to see all the spans and
captures. This driver compares Witchy configurations. It does not run a Rust implementation.

### Updating the reference cases

Use Python 3.11 or later and a checkout of [the source tag](https://github.com/rust-lang/regex/tree/1.13.2).
The crates.io archive omits the saved fuzz inputs.

```sh
python3 -B tools/suite.py /path/to/regex --check
```

Omit `--check` to regenerate the fixtures and report. Review changed case names, expected
results and API differences, then run `grimoire test . --fresh`. The checker maps handwritten
standalone tests by name. When updating the Rust version, review their assertions and
refresh the saved fuzz outcomes in `tools/programs.py` using Rust's `find_iter`.
The Unicode data has a separate generator in `tools/ucd.py`.

To verify the inventory, compare all four public runners and 70 standalone tests
against a verbose run of the crate on stable Rust. This includes its normally ignored
fuzz regression. The other 11 searcher examples need nightly Rust upstream and run
as ordinary native cases in Witchy. Use one Rust test thread to keep the log readable.

```sh
ref=/path/to/regex
work=$(mktemp -d)
REGEX_TEST_VERBOSE=1 mise exec -- mbx test --release --manifest-path "$ref/Cargo.toml" \
    -p regex --lib --test integration -- --include-ignored --nocapture --test-threads=1 > "$work/regex.log"
python3 -B tools/suite.py "$ref" --check --rust-log "$work/regex.log"
```
