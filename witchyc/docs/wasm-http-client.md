# HTTPS client

A typed client for one HTTPS origin. `import http_client`. Working program:
[`examples/http/fetch-user.wy`](../examples/http/fetch-user.wy), which shares its `User`
type with the [server example](wasm-http-server.md).

```
fn load_user(api: &mut HttpClient, id: U64) -> Result<User, ClientError> suspends:
    return api.json(api.get("/users/{id}").path("id", &id))
```

## Making a client

```
let client = HttpClient.new(&net, "https://api.example.test", roots, &rand, &clock, &allocator, client_config())
```

| Argument | What it is for |
| --- | --- |
| `net` | Network authority. It must reach the origin (`OriginNotGranted` otherwise); the client keeps a `Net` narrowed to that one endpoint. |
| origin | `https://host` or `https://host:port`, nothing after it. Plain `http://` is `OriginNotHttps`. |
| `roots` | The trust anchors a server certificate must chain to, from `tls_trust_pem.read_trust_bundle`. The client takes them. |
| `rand`, `clock` | TLS key agreement, certificate dates and deadlines. |
| `allocator` | The client's scratch space, taken once here, and the requests and responses it makes. |
| `ClientConfig` | `head_bytes` (8192), `body_bytes` (65536), `exchange_ms` (10000), `redirects` (0). |

All of a client's scratch space is allocated in `new`: about 106 KiB for TLS plus the
head and body limits. `client.close()` gives it back and closes the connection.

The server's certificate is always verified: its chain against `roots`, its name
against the origin's host, its dates against the clock. There is no switch to turn
this off. A certificate that does not verify is `ExchangeFailed(HandshakeRefused)`, and
no request is sent. TLS is 1.3 with the profile of [TLS](wasm-tls.md).

## Requests

`client.get(template)`, `.post`, `.put` and `.delete` give a `Call`: an owned request
that borrows nothing of the client. Its methods take and return it, so they chain.

| Call | Effect |
| --- | --- |
| `.path("id", &value)` | Binds `{id}`. The value is percent-encoded as one segment: every byte that is not a letter, a digit, `-`, `.`, `_` or `~` becomes `%XX`, so a value cannot add a segment, a query or a fragment. An empty value, `.` and `..` are refused. |
| `.query("name", &value)` | Appends `name=value` to the query, both encoded. |
| `.header("Name", "value")` | Adds a header. `Host`, `Content-Length`, `Transfer-Encoding`, `Connection`, `Expect`, `Upgrade`, `TE` and `Trailer` are the client's, and a value may not hold a line break. |
| `.body(content_type, bytes)` | The body. |
| `.json_body(&value)` | The body as the value's JSON, by `ToJson` ([JSON](wasm-json.md)). |

A value for `path` or `query` implements `ToSegment`: `U64`, `String` and `Text` do, and
a program's own types may.

A request that cannot be made is not sent. The terminal operation returns
`RequestInvalid` with the first reason: `TargetNotRelative` (the template does not begin
with `/`), `PlaceholderUnbound` (a `{name}` was given no value), `PlaceholderUnknown`,
`PathValueInvalid`, `HeaderInvalid`, `RequestTooLong`, `RequestNoMemory`.

## Terminal operations

| Call | Gives |
| --- | --- |
| `client.json<T>(call)` | Sends, checks for a 2xx status, and decodes the body by `FromJson`: `Result<T, ClientError>`. |
| `client.json_direct<T>(call)` | Checks for 2xx and decodes with `ReadJson` and `Discard`, returning `Result<T, ClientError>`. |
| `client.text(call)` | The same, with the body as a `String`. |
| `client.send(call)` | The response whatever its status: `ClientResponse` with `status()`, `success()`, `header(name)`, `body()`, `text(&allocator)` and `close()`. |

Each takes `&mut HttpClient` until it returns, and each is `suspends`: it pauses while
it waits for the response, so it runs in a task (under a runtime's `block_on`), and
calling one from `main` is refused when compiled.

### Errors

| `ClientError` | Meaning |
| --- | --- |
| `RequestInvalid(RequestError)` | The request could not be made. Nothing was sent. |
| `ExchangeFailed(ExchangeError)` | No whole response: `ConnectFailed(code)`, `HandshakeRefused`, `WriteFailed`, `ReadFailed`, `ResponseInvalid`, `ExchangeTimedOut`, `ExchangeCancelled`, `RedirectRefused`, `RedirectLimit`, `ExchangeNoMemory`. |
| `LimitExceeded(LimitError)` | The response head or body passed its limit: `HeadOverLimit`, `BodyOverLimit`. |
| `StatusUnsuccessful(status)` | A whole response whose status is not 2xx (`json`, `json_direct` and `text` only). |
| `DecodeFailed(JsonError)` | A 2xx response whose body did not decode. |

A missing user (`StatusUnsuccessful(404)`) is therefore told apart from a body that is
not the JSON asked for, and both from an exchange that failed.

## One exchange at a time

A terminal operation holds the client's one connection and its scratch space for the
whole exchange, pauses included. A task that needs exchanges of its own owns its own
client: a client moved into one task is gone from the other (`http-client/two-tasks.refused.wy`).

The client can reuse one request head buffer for its origin. It clears
the length after an exchange and releases buffers larger than 32 KiB.
After encoding, `json_body` takes the writer's byte vector directly.
Response ownership and the conditions for reusing a connection are unchanged.
See [direct typed decoding](wasm-json.md#direct-typed-decoding) for
`json_direct`.

| Event | What the client does |
| --- | --- |
| The exchange completes | The connection is kept only when the whole body was read, the framing said where it ended (a length or chunks, not the end of the connection), the response is HTTP/1.1, and its `Connection` header does not say otherwise. Otherwise it is closed. |
| The exchange is cancelled | The operation returns `ExchangeFailed(ExchangeCancelled)` through its own code. The connection is closed first. The scratch space never left the client. |
| The deadline passes | `ExchangeFailed(ExchangeTimedOut)`, and the connection is closed. `exchange_ms` covers one terminal operation: connecting, redirects and all. |
| A response passes a limit | `LimitExceeded`, and the connection is closed. |
| The kept connection has gone stale | Before a kept connection is given anything, the client checks that nothing has arrived on it and that it has not ended. If it has, the client opens a new connection and sends the request there. No byte of the request had been handed to TLS, so this is the request's first transmission. |
| A write fails | `ExchangeFailed(WriteFailed)`. The request is not sent again: TLS may have sent part of it. |

`client.opened()` counts connections opened, `client.connected()` says whether one is
kept, and `client.disconnect()` closes it.

## Redirects

With `redirects` at 0, the default, a 3xx is the response. With `redirects` at n, up
to n are followed in one exchange, and only within the origin over HTTPS: a `Location`
that is a path, or an `https://` URL with the client's own host and port. A redirect to
another host, another port, plain HTTP, or `//host/...` is `RedirectRefused`, and the
client connects nowhere else. One more than n is `RedirectLimit`. 307 and 308 repeat
the request; 303, and 301 or 302 after anything but GET, become a GET with no body.

## Limits of this version

- **Names.** The design calls the types `Client`, `HttpError` and `Response`. `Client` is
  a variant of the TLS library's `Peer`, and `http` already has `HttpError` and
  `Response`, so the types are `HttpClient`, `ClientError` and `ClientResponse`.
- **The request is an owned value.** A record cannot hold `&mut`, so `get` does not
  borrow the client; the terminal operation does, for the whole exchange. It is written
  `api.json(api.get(...).path(...))`.
- **Where it pauses.** The client pauses while it waits for each record of the response,
  and hears a cancel and its deadline there. The TLS handshake and the writes of the
  request use the TLS library's blocking socket calls: they are bounded by the host's
  socket timeouts and the run's deadline, and other tasks do not run during them.
- **No pooling, no streaming.** One connection, whole bodies. A client shared between
  tasks is a later design.

## Tests

`tests/http_client/run.py [--native]` runs `tests/http_client/client.wy` and the
example against a scripted TLS 1.3 peer: thirty checks covering the round trip, reuse,
404 against decode failures, request refusals (and that nothing was sent), segment
encoding, the body limit, a response framed by the end of the connection, a stale
connection (the request arrives once), redirects followed and refused, a deadline,
cancellation, and certificates that are untrusted or for another name. It needs a
Python with TLS 1.3 and `openssl`; natively it needs a compiler built with
`WITCHY_NATIVE_AWS_LC_ROOT`. `tests/fixtures/http-client/` covers setup and request
refusals without a network, and the two compile-time refusals.
