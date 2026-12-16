# Coven Web

Coven ships a read-only catalog and package release pages. The catalog and
its links work without JavaScript. With scripts enabled, one Witchy Wasm
program filters the catalog in place.

```sh
coven web publish --mirror "$published_tree" \
  --registry "$mirror_url" --id "$registry_id" \
  --root "$root_file" --root-pin "$root_pin" \
  --trust "$trust_file" --trust-pin "$trust_pin"
```

The command takes the options of [`coven tuf catalog`](../tuf.md#discover-published-versions),
which verifies the mirror's current snapshot over HTTPS. A native Witchy
worker, [`web_publish_native.wy`](../web_publish_native.wy), then renders the pages and
installs them, holding the mirror's publication lock. It refuses a catalog whose
timestamp is not the one in the tree, a name or digest outside the alphabets
the mirror routes, more than 64 releases, and browser code other than the files
the mirror was built to serve. It writes every body under its SHA-384 digest and
replaces the route table last.

Publish the catalog again after each TUF publication. Until then the
[HTTPS mirror](../mirror/README.md) withholds the old catalog, and serves packages and
metadata as before. Bodies of earlier catalogs stay in the tree for requests that
already read an earlier table.

## What runs in the browser

`glamour-browser.mjs` loads `filter.wasm` and the worker script, checks both
against digests in the page, and hands them to a sandboxed frame. `filter.wasm`
is [`filter.wy`](filter.wy), compiled by the installer. It takes the query and up to
64 names on standard input and returns one visibility byte for each.

| Boundary | What enforces it |
|---|---|
| Registry to pages | `coven tuf catalog` verifies the signed metadata. The worker admits only names, versions and digests the mirror would route, none of which can hold a character HTML gives a meaning. |
| Pages to server | The route table binds the exact timestamp and the digest of its own rows. The mirror checks both, and each body, on every request. It serves browser code only if it matches digests compiled into the mirror. |
| Server to browser | Closed `GET` routes expose the index, exact version pages and five fixed assets. The bootstrap and stylesheet carry integrity pins. Package pages load no script. |
| Sandbox to page | An iframe with `sandbox="allow-scripts"` runs at an opaque origin. Its policy permits the pinned inline broker and its blob worker, and denies fetch. The parent accepts one port from that frame and checks the whole reply before changing a row. |
| Worker to sandbox | The program imports only the Witchy console. Before compiling it, the worker admits only private memory of at most four pages within the Witchy section profile. A watchdog ends the worker on timeout. |

Responses enforce `require-trusted-types-for 'script'`. The catalog and package
pages allow no policy; the frame allows one, for the blob worker it builds from
the pinned bytes. Browsers without Trusted Types show the catalog with the
filter disabled. Keep unrelated content on a separate origin.

Check the worker's module limits with Node:

```sh
node --test coven/witchy2/tests/glamour_worker_limits.test.mjs
```
