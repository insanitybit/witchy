# Coven releases over TUF

The TUF path takes a witnessed private candidate through a delegated targets
signer to a standard static repository. Grimoire verifies both the TUF chain
and the release evidence before any source reaches the compiler. An ordinary
TUF client downloads the same target and verifies the TUF chain.

Keep the staging store and release signing machines separate from the public
mirror. Provision the initial TUF root and release trust file independently.
Run `t/test native` from the repository root to check every command and worker
described here against signed fixtures.

## Approve and seal a candidate

Pack the package and follow the private WebAuthn ceremony in [Approval](approval.md).
The release trust JSON contains these fields:

| Field | Value |
| --- | --- |
| `format` | `coven-target-1-ml-dsa-87` |
| `policy` | The complete enrolled WebAuthn policy for this registry |
| `publishers` | A map from package name to its ML-DSA-87 public key |
| `witness` | The independent ML-DSA-87 approval witness public key |
| `policy_history` | Optional older policies paired with SHA-384 pins of the exact sealed bundles they can verify |

Keys use unpadded base64url of the raw public key bytes. Use independent
32-byte ML-DSA-87 seed files with owner-only access for the publisher,
witness, and delegated TUF signer. The format uses SHA-384 for package and
evidence integrity. The publisher and witness sign in a Witchy guest.
The runtime grants each signer only its own message domain. The witness
checks the active policy, publisher signature, and
WebAuthn assertion before signing. A FIPS deployment requires separate
validation of the module and environment.

```sh
coven tuf sign-package candidate.coven --registry-id my-registry \
  --key publisher.seed --out publisher.sig
coven tuf seal "$digest" --staging-dir ./staging --publisher-signature publisher.sig \
  --trust release-trust.json --witness-key witness.seed --out approved.coven
```

The publisher worker reads and validates the packed package and writes a
detached signature with only the publisher signing grant. A Witchy worker
with read-only access to the candidate, policy and approval tables selects
all three in one transaction. The witness worker receives that evidence,
its own signing grant and a clock. Native publication takes a SQLite write
reservation, checks that the evidence still matches the selected bytes, and
creates the output exclusively under that same reservation.

Seal while the approval intent is still valid. The witness signs the release
coordinate, digest, publisher signature, WebAuthn evidence, and observation
time. The Witchy worker reads that time from its granted clock and emits the
complete canonical sealed bundle. This lets a consumer check when the approval
was witnessed after the intent has expired. The verifier compares the receipt
with the provisioned policy, including registry, credential scope, origin,
and user verification.

## Rotate the maintainer policy

After installing a new staging policy, give `rotate-policy` the new policy
JSON and the published sealed bundles that should remain available. Use an
independently authenticated copy of the previous release trust and its pin.

```sh
coven tuf rotate-policy published/approved.coven \
  --trust release-trust.json --trust-pin "$trust_pin" \
  --policy new-policy.json --out rotated-trust.json
```

The read-only Witchy worker checks the previous trust pin, verifies each newly
retained bundle, and pins its exact sealed bytes. It carries forward existing
archive entries and requires a higher policy revision for the same registry
and origin before emitting the canonical trust file. Provision
the resulting trust file and its printed pin through the existing operator
channel before advertising releases approved under the new policy.

The command creates the trust file exclusively and prints its canonical JSON
receipt containing the new revision, archived target count, and SHA-384 pin.

Fresh releases use the active policy. For a retained release, both the TUF
publisher and Coven fetch require the sealed bundle pin and recheck its
publisher, witness, and WebAuthn evidence under the referenced policy. TUF
metadata continues to authenticate the exact delivered target bytes.
[TUF target verification](https://theupdateframework.github.io/specification/latest/#fetch-target)

An archive entry contains `policy` and a nonempty `targets` array of up to
2,048 SHA-384 digest strings. The trust file supports up to 16 historical
revisions within its 256 KiB limit. `rotate-policy` preserves the publisher
and witness keys. Treat rotation of those authorities as a separate operation.

## Authorize target metadata

Supply the previously authenticated parent Targets metadata and its SHA-384
pin. A read-only Witchy worker verifies each bundle, derives the target path
from its approved coordinate, and writes unsigned stock TUF Targets metadata
with expiry derived from its clock. Preparation and signing read the same
private copy of the selected bundles. The Witchy signer checks the parent and
release trust pins, the `NAME/*` scopes of the selected role, the expiry,
and the key's assignment and independence. It opens the sealed bundle for each
target and verifies its length, digest, coordinate, and evidence in the invocation
that signs the metadata. Each seed reaches the host through a separate
descriptor carrying only TUF Targets signing authority. A separate Witchy
worker verifies the signature threshold against the pinned parent and writes
the signed envelope without access to signing keys.
`--key` may be repeated to meet the role threshold. The caller sets the next
version and supplies all bundles that will remain active in the role.
[TAP 21](https://github.com/theupdateframework/taps/blob/master/tap21.md)

```sh
coven tuf authorize approved.coven --role my-package \
  --parent 1.targets.json --parent-pin "$parent_pin" \
  --trust release-trust.json --trust-pin "$trust_pin" \
  --key delegated.seed --version 2 --valid-days 7 --out 2.my-package.json
```

## Publish a signed update

Use independently held roles to sign top-level targets, snapshot, and timestamp
metadata. The initial root requires a threshold of at least two keys. Supply
rotations as consecutive `N.root.json` files signed by both the old and new
thresholds. The mirror publisher takes public verification inputs only.

Prepare an incoming directory separate from the mirror. Place the signed
timestamp at `metadata/timestamp.json`. Place supporting metadata at
`metadata/N.ROLE.json` and sealed bundles at
`targets/NAME/SHA384.VERSION.coven`, where `SHA384` is the digest of the entire
sealed bundle. Files already published can be omitted from the incoming
directory. The publisher takes lengths and SHA-384 hashes from the signed
metadata. [TUF consistent snapshots](https://theupdateframework.github.io/specification/latest/#consistent-snapshots)

```sh
mkdir -m 755 ./mirror
coven tuf publish --incoming ./incoming --mirror ./mirror \
  --root registry-root.json --root-pin "$root_pin" \
  --trust release-trust.json --trust-pin "$trust_pin"
```

The native installer includes the publisher. Its verifier reads the incoming
tree and the current mirror through separate read-only grants and records the
mirror timestamp while holding the publication lock. Verified objects go to a
private spool. The commit worker reacquires the mirror lock and checks that
the mirror is still the same directory and its timestamp is unchanged before
installing immutable objects and replacing the timestamp. If another publisher
changes the timestamp, Coven prepares the update again against the new generation.

Publication takes public inputs only. Witchy checks the root chain, each signature threshold, metadata
expiry and rollback, package delegation scopes, and independent approval
for every active release. It verifies ES256 WebAuthn assertions with no
authenticator extensions. Top-level targets delegates disjoint `NAME/*`
namespaces. Package roles list bundles directly and use distinct ML-DSA-87
keys. Withdraw a package by publishing an empty role, or withdraw one release
by omitting it from the next version of its role.

The publisher holds an exclusive lock on the operator-owned mirror from
the rollback check through commit. It stages verified bytes privately,
keeps immutable targets and versioned metadata in place, syncs each new
file and its directory, then replaces `timestamp.json` atomically. An interrupted update can be retried
with the same signed inputs. The mirror retains the older immutable files for
clients holding an older snapshot and preserves a version's original bundle
digest after withdrawal. When rotating an online role key, plan for
clients that refresh during the brief interval between the root and timestamp
updates.

The [Witchy mirror](mirror/README.md) serves this layout for local verification.
Public service requires HTTPS.

Serve only the mirror directory through a read-only HTTPS static web server.
Disable directory listing, keep the timestamp uncached, and use a separate
service account for the static server. The incoming directory, staging store,
and signing keys belong outside the served tree.

## Consume releases through Grimoire

[Install native Coven and Grimoire](../../grimoire/native/README.md#building-with-frozen-registry-dependencies)
on the consumer machine. Obtain the initial TUF root, release trust document,
and their SHA-384 pins independently of the mirror. Use the canonical HTTPS
origin, with an explicit port only when it differs from 443. The origin
spelling identifies the client's rollback cache.

`coven tuf fetch` uses Witchy for HTTPS and TUF metadata refresh. A read-only
Witchy worker verifies each root rotation from the provisioned pin. Coven
persists each verified root before requesting its successor, so a failed
successor request leaves the latest trusted root in place. The worker
authenticates timestamp, snapshot, and Targets metadata before requesting
the next versioned object. Coven commits the authenticated timestamp
before fetching its snapshot and commits the authenticated snapshot
before fetching Targets metadata. The rollback floors survive an interrupted
refresh. Each checkpoint is written atomically relative to the locked
cache directory. A client refuses to complete verification if the cache
name no longer identifies the directory it locked.
Witchy checks that a later root chain passes through the exact root
recorded with the authenticated snapshot. It selects the exact
delegated target. A command waits up to 30 seconds for another command
holding that origin and root's cache lock. It reports busy state if the lock
is still held.

During incident recovery, Witchy checks the old and new root thresholds on
every root transition. A transition starts fresh timestamp and snapshot
floors when the previous timestamp keys or the previous snapshot keys can
no longer meet the applicable new threshold. Witchy compares the raw public
key fingerprints. Adding a key while the old keys still meet the threshold
keeps the floors. Checkpoints written under the replacement authority remain
in force across retries. Grimoire's existing project lock still requires
its pinned snapshot floor and all exact package pins.

Coven passes the authenticated mirror path and length
to the Witchy downloader. The download worker enforces that length while
receiving the target and writes it to a private file for extraction. It
receives one network endpoint,
a read-only PEM CA bundle, and a private response file. It authenticates
the configured DNS hostname and requests one same-origin path. The worker
enforces a maximum of 512,000 bytes for a root update and 16,384 bytes for a
timestamp as it reads the response, before publishing the private file.
Objects referenced by signed metadata still require the exact declared
length, up to 2 MiB. The host file budget covers the bound for that
request, the bytes in the staged CA file for HTTPS, and the cost of
publishing one file. Use HTTP/1.1 responses with `Content-Length` or a TLS
`close_notify` to delimit the body. An explicit IPv4 loopback HTTP origin
is available for test fixtures.
The TUF download, selection, extraction, signing, and review baseline
workers read an LF-terminated JSON header of at most 1 KiB. Workers that
receive binary data after the header separately check its declared length.
A header refusal stops processing before the worker reads the body.

Each refresh retrieves a fresh timestamp. Coven can reuse a saved snapshot,
top-level Targets file, or delegated role when its authenticated version
reference matches the saved file's length and digest. Witchy verifies those
bytes again before selection.
Pass `--expect-snapshot sha384:DIGEST` to require the exact snapshot
selected earlier in a multi-package operation. If fresh metadata selects
another snapshot, the command refuses before downloading a target. Supply
`--expect-target sha384:DIGEST` to pin the complete sealed target and
`--expect sha384:DIGEST` to pin the extracted release payload. Successful
fetches report the verified snapshot digest and version, target digest,
payload digest, and publisher key fingerprint.
[HTTP framing](https://www.rfc-editor.org/rfc/rfc9112.html#section-6.3) · [TLS closure](https://www.rfc-editor.org/rfc/rfc8446.html#section-6.1)

### Install the native HTTPS client

Run this from the repository root with a native `witchyc` built with the
pinned AWS-LC FIPS provider and the pinned Lean SDK configured in
`WITCHY_WASM_LEAN_ROOT`.

```sh
prefix="$HOME/.local/coven-native"
coven/install-native "$prefix" witchyc/target/release/witchyc
"$prefix/bin/coven" tuf fetch lib 1.0.0 \
  --registry "$https_origin" --id "$registry_id" \
  --root root.json --root-pin "$root_pin" \
  --trust trust.json --trust-pin "$trust_pin" --out lib.coven

"$prefix/bin/coven" tuf catalog \
  --registry "$https_origin" --id "$registry_id" \
  --root root.json --root-pin "$root_pin" \
  --trust trust.json --trust-pin "$trust_pin"
```

Use `--ca-file` and `--ca-pin` for a separately provisioned mirror CA,
and `--expect-snapshot`, `--expect-target`, and `--expect` for fetch
pins. Catalog accepts `--expect-snapshot` and `--expect-timestamp`.
Installation claims a fresh prefix. The client updates the existing Coven
TUF cache under `XDG_STATE_HOME` or `~/.local/state`. Both commands
refresh their working metadata from the mirror and preserve the durable
rollback state for the next command. Catalog returns canonical JSON with
release coordinates sorted by package name and numeric version.

### Discover published versions

`coven tuf catalog` uses the same mirror, pins, and local rollback state as
`coven tuf fetch`. It emits the registry ID, the verified timestamp digest,
the snapshot version and digest, and every release coordinate from that
snapshot in one JSON object. Each entry
includes the length and SHA-384 of the sealed TUF target. Use the coordinate
with `coven tuf fetch` or in a Grimoire manifest to obtain the package source.

```sh
coven tuf catalog --registry "$mirror_url" --id "$registry_id" \
  --root "$root_file" --root-pin "$root_pin" \
  --trust "$trust_file" --trust-pin "$trust_pin"
```

Witchy checks all delegated metadata before Coven prints the list. The command
fetches metadata only, so the result is a view of advertised releases. Fetch
checks package availability, release attestations, and any locked source
digest separately. The catalog refuses snapshots exceeding 64 delegated
roles, 32 MiB of delegated metadata, or 4,096 releases.

The Witchy extraction worker receives the selected target and release trust file,
the authenticated target digest, and the requested registry and coordinate.
It uses the publisher's release-evidence verifier for the package, publisher
signature, witness signature, and maintainer assertion. It writes the exact
source bytes only after checking that evidence and any locked source digest.
Its grants cover the private input directory, private output file, clock,
and memory. [TUF target verification](https://theupdateframework.github.io/specification/latest/#fetch-target)

```toml
[registry]
protocol = "tuf"
url = "https://packages.example.com"
id = "my-registry"
root = "registry-root.json"
root-pin = "sha384:<96 lowercase hex digits>"
trust = "release-trust.json"
trust-pin = "sha384:<96 lowercase hex digits>"

[dependencies]
my-package = "1.0.0"
```

Put the provisioned files inside the project. Run `grimoire lock` and then
`grimoire review --write-policy`, and review the package source and the
drafted capability policy. After a later lock, `grimoire review` shows what no
longer fits and `grimoire review --accept` updates the digest pins of an
existing policy. Then run `grimoire build` and `grimoire run`.
For a project-specific CA, add `ca-file = "registry-ca.pem"` under
`[registry]` or give `--ca-file registry-ca.pem` to `coven tuf fetch`.
Provision the bundle's SHA-384 pin independently and set `ca-pin` in
the manifest or pass `--ca-pin` to Coven. A different PEM bundle
is refused even if it contains the same trusted roots. The Witchy
HTTPS worker checks that pin before it decodes the roots or opens a
connection. A successful HTTPS fetch receipt includes the effective
`ca_pin`.
The pin also applies to `coven tuf catalog` and `coven web publish`.
The lock records the mirror origin, registry ID, TUF root,
release-trust pin, and the verified CA pin when the manifest supplies one.
It also records the exact sealed target and release
payload digests and publisher fingerprint for each dependency. Each
resolution requires a single verified TUF snapshot and HTTPS CA bundle
for the whole graph. Review, build, and run require the manifest to retain a
locked CA pin. To rotate the pin, update the manifest from the trusted release
channel and run `grimoire lock`.
Grimoire refuses cyclic requirements and requests for conflicting package
versions before publishing the lock. If the mirror updates during a
resolution, retry the command. Later resolutions
verify current metadata, so removing a target prevents further builds of that
version. The lock carries its verified snapshot version and digest across
machines. A build rejects an older version or different metadata at the same
version. Cached metadata preserves additional TUF rollback floors across runs
on the same machine. Switch trust pins only after independently reviewing
the replacement trust files and explicitly replacing the project lock.

When the registry retires its metadata signing keys, the replacement snapshot
can fall below a lock's snapshot floor. Obtain the replacement snapshot's
digest through the registry operator's trusted incident channel, remove
`witchy.lock`, and lock again. Compare the new lock with the committed one:
the packages' target, payload, and publisher digests should be unchanged.
