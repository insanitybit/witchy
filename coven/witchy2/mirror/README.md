# Coven mirror in Witchy

This service serves the public TUF tree produced by the repository publisher.
Its Witchy entry point receives one accepted connection and a read-only
capability for the published tree. It accepts `GET` and `HEAD` on canonical routes
for `metadata/timestamp.json`, versioned metadata, and SHA-384-prefixed targets.
`HEAD` checks the same representation and returns its headers without a body.
The mirror requires HTTP/1.1 and a slash-prefixed request target.
It accepts at most 8 KiB of request headers and scans
only newly received bytes and the delimiter overlap when a header spans
multiple reads. It validates header lines and refuses body framing and
the Expect field. There are no directory listings. The timestamp uses `Cache-Control: no-store`.
Versioned files use immutable caching.

## HTTPS mirror

The TLS identity is read from
two files under the tree.

- `tls/authority` contains the external DNS name and port, such as
  `registry.example:443`, optionally followed by a newline. The name
  must match the certificate and client SNI. HTTP requests must name
  this authority, with the default port optional.
- `tls/chain` is a list of DER certificates, leaf first. Each DER value
  is preceded by its unsigned three-byte big-endian length. Client trust
  anchors are provisioned separately.

Keep the P-384 PKCS#8 DER private key outside the published tree. The
launcher supplies it through an inherited descriptor. The HTTP routes
serve canonical TUF metadata and target paths.

```sh
coven tuf serve --mirror ./published --listen 127.0.0.1:8419 \
  --tls-key /path/to/server-key.pkcs8.der
```

Supervised startup with `NOTIFY_SOCKET` requires the independently
provisioned PEM trust bundle, `--tls-ca-file`. The deployed unit also requires
the independent SHA-384 pin of that file, `--tls-ca-pin`.

[`coven web publish`](../web/README.md) adds the catalog and package pages on
the same origin. The listener reads one bounded table and checks the SHA-384 of the
selected body before sending it. Catalog responses use the standard HTTP
writer for content length, type, and connection framing. The catalog's
CSP pins its bootstrap script. Package pages and the worker have separate policies. The public
routes expose only the catalog, its five assets, and release pages listed
in the active table. Deploy new catalog snapshots by publishing again.
The publication operator owns this tree and its local route table.

The provided grants bind a loopback listener. The mirror accepts its own
connections and serves them one at a time, with a read-only tree and an
opaque TLS signer. Under systemd, the launcher reports readiness only after
the listener binds. See [the Linux deployment units](../../deploy/witchy2/README.md) for
public TCP ingress that keeps TLS in Witchy.

The client needs to support P-384 and `TLS_AES_256_GCM_SHA384`. If its
first ClientHello offers a different key share, the server requests
P-384 once and validates the second ClientHello before continuing.
The mirror sends a single `Content-Length` for successful metadata and package
responses. The length and body come from the same admitted file snapshot. The worker sends
the body in bounded chunks and retains the timestamp and immutable object cache policies.
It checks the admitted snapshot length before sending a success
header. A timestamp larger than 16 KiB or another object larger than 2 MiB
returns a bodyless, non-cacheable `503`.
Repository publication, CI staging, and maintainer approval use their
own authorities and entry points.
