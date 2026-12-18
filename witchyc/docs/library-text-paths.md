# Text helpers, paths and network addresses

Three sets of pure functions on text. None of them reads a file or reaches the network: a
path names nothing until a `Dir` opens it, and an address reaches nothing until a `Net`
connects to it.

## Text (`import span`, `import string`)

A `Span` is a view of bytes in a `String` or a literal ([String](wasm-string.md)); each method
here gives views of the same bytes and copies nothing.

| `Span` method | Gives |
| --- | --- |
| `trim_start`, `trim_end` | Without the spaces at one end. |
| `trim_blank` | Without the spaces, tabs and newlines at either end. |
| `strip_prefix(text)`, `strip_suffix(text)` | `Option<Span>`: what is left, where the Span starts or ends with the literal. |
| `fields(byte)` | Each part between one `byte` and the next, the empty ones too: `for cell in line.fields(44):`. |
| `find_last_byte(byte)` | `Result<U64, U64>`: where it last appears. |
| `split_last(byte)` | The parts before and after the last `byte`. |
| `count_text(needle)` | How many times the literal appears, without overlap. |

| `String` method | Gives |
| --- | --- |
| `is_empty` | Whether it holds no bytes. |
| `ends_with_text(text)`, `contains_text(text)` | |
| `trimmed()` | The text without the blanks at either end, as a Span of it. |
| `lines()`, `words()`, `fields(byte)` | Spans of the text, each in turn. |

A Span borrows the text it is a view of: it does not outlive the String, and the String is
not changed while one is in use (`span-helpers/field-outlives.refused.wy`,
`span-helpers/changed-while-split.refused.wy`).

## Paths (`import path`)

A `Path` is a view of text read as names with `/` between. `Path.of(bytes)` makes one of a
literal's bytes, `Path.from_span(span)` of a Span, and `text.path()` of a `String`.

| Method | Gives |
| --- | --- |
| `is_absolute`, `is_relative`, `is_empty` | Whether it starts at `/`. |
| `file_name()` | `Option<Span>`: the last name. `None` for the root, an empty path and one that ends in `..`. |
| `parent()` | `Option<Path>`: the path without its last name; `None` for the root and the empty path. |
| `extension()`, `file_stem()` | `Option<Span>`: what follows the last name's last `.`, and what comes before it. `.profile` has no extension. |
| `components()` | Each name in turn, without the empty ones and `.`. |
| `starts_with(base)` | Whether the first names are `base`'s, whole: `logs/a` starts with `logs` and not with `log`. |
| `join(&allocator, more)` | A new `String`: this path, `/`, and `more`; `more` alone where it is absolute. |
| `with_extension(&allocator, extension)` | A new `String` with the last name's extension changed, added, or taken away by `""`. `Err(1)`: no last name. |
| `normalize(&allocator)` | A new `String` without `.` and empty names, and with each `name/..` taken out. |
| `span()` | The path's text. |

`normalize` reads nothing, so a `..` through a link is resolved as written and not as the
file system would. It is for showing and comparing paths. What a path reaches is decided
where it is opened: a `Dir` refuses a path that climbs out of it whatever its spelling
([files](wasm-files.md)), and takes text, not a `Path` (`path/open-path.refused.wy`).

## Addresses (`import address`)

| Type | Is |
| --- | --- |
| `Ipv4Addr` | Four bytes. `Ipv4Addr.new(127, 0, 0, 1)`, `octets()`. |
| `Ipv6Addr` | Sixteen bytes. `Ipv6Addr.new(groups)`, `segments()`. |
| `IpAddr` | `V4(Ipv4Addr)` or `V6(Ipv6Addr)`. |
| `SocketAddr` | The public fields `ip` and `port`. |

Each has `parse(text)`, which gives a `Result` with an `AddressError` (`Empty`, `BadDigit`,
`OutOfRange`, `BadShape`, `MissingPort`), and `push_to(&mut text, &allocator)`, which
appends the address as it is written. Each implements `FromStr`
([conversions](library-convert.md)) and `Eq`.

- An IPv4 address is four numbers of 0 to 255, each written one way: `01` is refused.
- An IPv6 address is eight groups of hex digits, one run of zero groups as `::`, and the
  last two groups as an IPv4 address where wanted (`::ffff:192.0.2.1`). No zone and no
  brackets. It is written back as RFC 5952 has it: lower case, no leading zeros, the
  longest run of zero groups as `::`.
- A `SocketAddr` is `192.0.2.1:80` or `[2001:db8::1]:443`.

The kinds are asked by method: `is_loopback`, `is_unspecified`, `is_multicast` on each;
`is_private`, `is_link_local`, `is_broadcast` and `to_ipv6_mapped` on an `Ipv4Addr`;
`is_link_local`, `is_unique_local` and `to_ipv4_mapped` on an `Ipv6Addr`.

Reading an address grants nothing. A `Net` connects to text it was granted, exactly as it
was granted ([network grants](wasm-capabilities.md)), and does not take an address value
(`address/connect-value.refused.wy`): a program that could turn any text into a connection
would have the whole network.

Fixtures: `span-helpers/`, `path/`, `address/`.
