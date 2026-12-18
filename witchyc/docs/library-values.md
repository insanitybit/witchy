# Float mathematics, paths, addresses and time: library reference

Generated from the library source by `scripts/library-reference.py`; each line is a public
function as declared, with the first sentence of its comment. `self: &String` is called as
`text.name(...)`; a function with no `self` is called as `name(...)`.

## `import math` (library/wasm-math.wy)

| Function | Signature | What it does |
| --- | --- | --- |
| `F64.pi` | `() -> F64` | The circle's constant, and the base of the natural logarithm. |
| `F64.e` | `() -> F64` |  |
| `F64.infinity` | `() -> F64` |  |
| `F64.nan` | `() -> F64` |  |
| `F64.is_nan` | `(self: F64) -> Bool` |  |
| `F64.is_finite` | `(self: F64) -> Bool` | Neither an infinity nor a NaN. |
| `F64.is_infinite` | `(self: F64) -> Bool` |  |
| `F64.signum` | `(self: F64) -> F64` | 1.0, -1.0 or the zero or NaN it was given. |
| `F64.ceil` | `(self: F64) -> F64` | The least whole number not below it. |
| `F64.trunc` | `(self: F64) -> F64` | The whole number towards zero. |
| `F64.fract` | `(self: F64) -> F64` | What is left after the whole number towards zero, with the sign of the value. |
| `F64.round` | `(self: F64) -> F64` | The nearest whole number, a half going away from zero. |
| `F64.clamp` | `(self: F64, low: F64, high: F64) -> F64` | `low` if below it and `high` if above it, for `low` not above `high`; a NaN stays one. |
| `F64.powi` | `(self: F64, power: I64) -> F64` | The value to a whole power, by repeated squaring. |
| `F64.exp` | `(self: F64) -> F64` | e to the value. |
| `F64.ln` | `(self: F64) -> F64` | The natural logarithm: a NaN below zero, minus infinity at zero. |
| `F64.log2` | `(self: F64) -> F64` |  |
| `F64.log10` | `(self: F64) -> F64` |  |
| `F64.pow` | `(self: F64, power: F64) -> F64` | The value to any power. |
| `F64.cbrt` | `(self: F64) -> F64` | The cube root. |
| `F64.hypot` | `(self: F64, other: F64) -> F64` | The length of the side across a right angle from sides `self` and `other`, without overflow on the way. |
| `F64.sin` | `(self: F64) -> F64` | The sine and cosine of an angle in radians. |
| `F64.cos` | `(self: F64) -> F64` |  |
| `F64.tan` | `(self: F64) -> F64` |  |
| `F64.atan` | `(self: F64) -> F64` | The angle whose tangent is the value, from minus a quarter turn to a quarter turn. |
| `F64.atan2` | `(self: F64, other: F64) -> F64` | The angle of the point (`other`, `self`) from the positive x axis: `y.atan2(x)`, from minus a half turn to a half turn. |
| `F64.asin` | `(self: F64) -> F64` | The angle whose sine is the value, and whose cosine: NaN outside -1.0 to 1.0. |
| `F64.acos` | `(self: F64) -> F64` |  |
| `F64.sinh` | `(self: F64) -> F64` |  |
| `F64.cosh` | `(self: F64) -> F64` |  |
| `F64.tanh` | `(self: F64) -> F64` |  |
| `F64.to_degrees` | `(self: F64) -> F64` | Degrees for radians, and radians for degrees. |
| `F64.to_radians` | `(self: F64) -> F64` |  |

## `import path` (library/wasm-path.wy)

| Function | Signature | What it does |
| --- | --- | --- |
| `Components<'t>.next` | `(self: &mut Components<'t>) -> Option<Span<'t>>` |  |
| `String.path` | `(self: &String) -> Path` | The text as a path. |
| `Path.of` | `(bytes: &[U8]) -> Path` | A path of a literal or of bytes: `Path.of("logs/today.txt".as_bytes())`. |
| `Path.from_span` | `(text: Span) -> Path` |  |
| `Path.span` | `(self: Path) -> Span` | The path's text. |
| `Path.is_empty` | `(self: Path) -> Bool` |  |
| `Path.is_absolute` | `(self: Path) -> Bool` | Whether it starts at the root, `/`. |
| `Path.is_relative` | `(self: Path) -> Bool` |  |
| `Path.file_name` | `(self: Path) -> Option<Span>` | The last name: `today.txt` of `logs/today.txt`. |
| `Path.parent` | `(self: Path) -> Option<Path>` | The path without its last name: `logs` of `logs/today.txt`, `/` of `/etc`, and an empty path of `today.txt`. |
| `Path.extension` | `(self: Path) -> Option<Span>` | What follows the last `.` of the last name: `txt` of `today.txt`, `gz` of `a.tar.gz`. |
| `Path.file_stem` | `(self: Path) -> Option<Span>` | The last name without its extension: `today` of `today.txt`, `.profile` of `.profile`. |
| `Path.components` | `(self: Path) -> Components` | Each name in turn, without the empty ones and `.`. |
| `Path.starts_with` | `(self: Path, base: Path) -> Bool` | Whether the path's first names are `base`'s names, all of them: `logs/a` starts with `logs` and not with `log`. |
| `Path.join` | `(self: Path, allocator: &Allocator, more: Path) -> Result<String, U64>` | This path and then `more`, with one `/` between: a new String. |
| `Path.with_extension` | `(self: Path, allocator: &Allocator, extension: &str) -> Result<String, U64>` | The path with its last name's extension changed to `extension`, or given one: a new String. |
| `Path.normalize` | `(self: Path, allocator: &Allocator) -> Result<String, U64>` | The path with `.` and empty names dropped and each `name/..` taken out: a new String. |

## `import address` (library/wasm-address.wy)

| Function | Signature | What it does |
| --- | --- | --- |
| `Ipv4Addr.new` | `(a: U8, b: U8, c: U8, d: U8) -> Ipv4Addr` |  |
| `Ipv4Addr.parse` | `(text: &str) -> Result<Ipv4Addr, AddressError>` | `127.0.0.1`: four numbers of 0 to 255, each written without leading zeros. |
| `Ipv4Addr.octets` | `(self: Ipv4Addr) -> [U8; 4]` |  |
| `Ipv4Addr.is_loopback` | `(self: Ipv4Addr) -> Bool` | 127.0.0.0/8, the machine itself. |
| `Ipv4Addr.is_unspecified` | `(self: Ipv4Addr) -> Bool` | 0.0.0.0. |
| `Ipv4Addr.is_private` | `(self: Ipv4Addr) -> Bool` | 10.0.0.0/8, 172.16.0.0/12 and 192.168.0.0/16: addresses of a private network. |
| `Ipv4Addr.is_link_local` | `(self: Ipv4Addr) -> Bool` | 169.254.0.0/16, addresses a link gives itself. |
| `Ipv4Addr.is_multicast` | `(self: Ipv4Addr) -> Bool` | 224.0.0.0/4. |
| `Ipv4Addr.is_broadcast` | `(self: Ipv4Addr) -> Bool` |  |
| `Ipv4Addr.to_ipv6_mapped` | `(self: Ipv4Addr) -> Ipv6Addr` | The address inside IPv6, `::ffff:a.b.c.d`. |
| `Ipv4Addr.push_to` | `(self: Ipv4Addr, text: &mut String, allocator: &Allocator) -> Result<(), U64>` | Appends the address as it is written. |
| `Ipv6Addr.new` | `(groups: [U16; 8]) -> Ipv6Addr` | From its eight groups of sixteen bits, the first in the high bits of each. |
| `Ipv6Addr.segments` | `(self: Ipv6Addr) -> [U16; 8]` |  |
| `Ipv6Addr.parse` | `(text: &str) -> Result<Ipv6Addr, AddressError>` | `2001:db8::1`: eight groups of one to four hex digits with `:` between, one run of zero groups written `::`, and the last two groups as an IPv4 address where wanted (`::ffff:192.0.2.1`). |
| `Ipv6Addr.is_loopback` | `(self: Ipv6Addr) -> Bool` | ::1, the machine itself, and ::, no address. |
| `Ipv6Addr.is_unspecified` | `(self: Ipv6Addr) -> Bool` |  |
| `Ipv6Addr.is_multicast` | `(self: Ipv6Addr) -> Bool` | ff00::/8. |
| `Ipv6Addr.is_link_local` | `(self: Ipv6Addr) -> Bool` | fe80::/10, addresses a link gives itself, and fc00::/7, those of a private network. |
| `Ipv6Addr.is_unique_local` | `(self: Ipv6Addr) -> Bool` |  |
| `Ipv6Addr.to_ipv4_mapped` | `(self: Ipv6Addr) -> Option<Ipv4Addr>` | The IPv4 address of `::ffff:a.b.c.d`. |
| `Ipv6Addr.push_to` | `(self: Ipv6Addr, text: &mut String, allocator: &Allocator) -> Result<(), U64>` | Appends the address as RFC 5952 writes it: lower case, no leading zeros, and the longest run of two or more zero groups, the first of equals, as `::`. |
| `IpAddr.parse` | `(text: &str) -> Result<IpAddr, AddressError>` | An IPv4 address where the text has no `:`, and an IPv6 address where it has. |
| `IpAddr.is_ipv4` | `(self: IpAddr) -> Bool` |  |
| `IpAddr.is_ipv6` | `(self: IpAddr) -> Bool` |  |
| `IpAddr.is_loopback` | `(self: IpAddr) -> Bool` |  |
| `IpAddr.is_unspecified` | `(self: IpAddr) -> Bool` |  |
| `IpAddr.is_multicast` | `(self: IpAddr) -> Bool` |  |
| `IpAddr.push_to` | `(self: IpAddr, text: &mut String, allocator: &Allocator) -> Result<(), U64>` |  |
| `SocketAddr.new` | `(ip: IpAddr, port: U16) -> SocketAddr` |  |
| `SocketAddr.parse` | `(text: &str) -> Result<SocketAddr, AddressError>` | `192.0.2.1:80` or `[2001:db8::1]:443`: an address, `:`, and a port of 0 to 65535. |
| `SocketAddr.push_to` | `(self: SocketAddr, text: &mut String, allocator: &Allocator) -> Result<(), U64>` | Appends the address as `parse` reads it. |

## `import time` (library/wasm-time.wy)

| Function | Signature | What it does |
| --- | --- | --- |
| `Duration.from_nanos` | `(nanos: U64) -> Duration` |  |
| `Duration.from_micros` | `(micros: U64) -> Duration` | From a count of a larger unit; one past what a Duration holds is the longest there is. |
| `Duration.from_ms` | `(ms: U64) -> Duration` |  |
| `Duration.from_secs` | `(seconds: U64) -> Duration` |  |
| `Duration.zero` | `() -> Duration` |  |
| `Duration.is_zero` | `(self: Duration) -> Bool` |  |
| `Duration.nanos` | `(self: Duration) -> U64` | The whole of it in nanoseconds, and in each larger unit rounded down. |
| `Duration.micros` | `(self: Duration) -> U64` |  |
| `Duration.ms` | `(self: Duration) -> U64` |  |
| `Duration.seconds` | `(self: Duration) -> U64` | Whole seconds, rounded down. |
| `Duration.subsec_nanos` | `(self: Duration) -> U64` | What is left after the whole seconds, in nanoseconds: under a thousand million. |
| `Duration.times` | `(self: Duration, count: U64) -> Duration` |  |
| `Duration.checked_add` | `(self: Duration, other: Duration) -> Option<Duration>` | The sum, and the difference; `None` where it is past what a Duration holds, or below zero. |
| `Duration.checked_sub` | `(self: Duration, other: Duration) -> Option<Duration>` |  |
| `Duration.saturating_sub` | `(self: Duration, other: Duration) -> Duration` | The difference, or no time where `other` is the longer. |
| `Clock.since` | `(clock: &Clock, start: U64) -> Duration` | The time since `start`, an earlier `clock.now_ms()`; none if the clock went back. |
| `Instant.now` | `(clock: &Clock) -> Instant` | The clock's reading now. |
| `Instant.elapsed` | `(self: Instant, clock: &Clock) -> Duration` | The time from this reading to now. |
| `Instant.since` | `(self: Instant, earlier: Instant) -> Duration` | The time from `earlier` to this reading; none where `earlier` is the later. |
| `Instant.checked_since` | `(self: Instant, earlier: Instant) -> Option<Duration>` | The same, or `None` where `earlier` is the later. |
| `Instant.checked_add` | `(self: Instant, length: Duration) -> Option<Instant>` | This reading moved on by `length`, and back by it; `None` past either end of the clock. |
| `Instant.checked_sub` | `(self: Instant, length: Duration) -> Option<Instant>` |  |
| `append_utc_seconds` | `(out: &mut String, seconds: U64, allocator: &Allocator) -> Result<(), U64>` | Append canonical YYYY-MM-DDTHH:MM:SSZ. |

