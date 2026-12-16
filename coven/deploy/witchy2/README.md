# Deploy the public Coven mirror on Linux

On a Linux machine with systemd, install the Coven mirror runtime under
`/opt/coven`. On the public origin a socket forwards TCP to the
loopback mirror inside a private network namespace. Witchy handles TLS,
HTTP, and the public files. The forwarding service has no TLS key and
does not receive plaintext. The service units use the Debian systemd
binary path. [systemd socket proxy](https://www.freedesktop.org/software/systemd/man/latest/systemd-socket-proxyd.html)

## Build the native mirror bundle

On a trusted Linux build machine of the destination architecture, use
`witchyc` built with the pinned AWS-LC FIPS provider and configure the
pinned Lean SDK. From `coven/`, run:

```sh
WITCHYC=/path/to/witchyc deploy/witchy2/build-runtime.sh mirror ./mirror-release
```

Use the archive verification and installation below with
`mirror-release/coven-mirror.tar`. The bundle provides the native
Witchy listener, the TLS identity checker, the HTTPS probe, and the systemd unit and launcher.
Install the two executable pins from `pins/mirror.env` and add the
independently provisioned `COVEN_MIRROR_TLS_CA_PIN`. Systemd supplies the
key and CA files as service credentials. The launcher checks the executable
pins, validates the published identity and CA pin, and reports readiness
after the listener binds in the service's private network namespace.

To check an extracted native bundle in a disposable Linux environment,
run the mirror witness with `--bundle EXTRACTED_BUNDLE --systemd-notify`.
It exercises chain preparation, verifies HTTPS using an independent Python
client, runs the bundled probe, and checks the launcher's readiness notification.

## Install the runtime

Transfer `mirror-release/coven-mirror.tar` and provision its SHA-384 digest
through the trusted release channel. The build records the digest in
`SHA384SUMS`. On the destination set `archive_pin` to the independently
provisioned `sha384:<digest>` value. Verify the archive before extracting it
into a private empty directory. Use a new `/opt/coven` on first install.

```sh
set -e
archive=./coven-mirror.tar
printf '%s  %s\n' "${archive_pin#sha384:}" "$archive" | sha384sum --check --strict
bundle=$(mktemp -d)
tar --same-permissions --no-same-owner -xf "$archive" -C "$bundle"
sudo test ! -e /opt/coven
sudo cp -a --no-preserve=ownership "$bundle/opt/coven" /opt/
sudo install -d -m 0755 /etc/coven
sudo install -m 0600 "$bundle/pins/mirror.env" /etc/coven/mirror.env
sudo install -m 0644 "$bundle/systemd/"* /etc/systemd/system/
```

On upgrades, stop the affected service and socket, install a fresh runtime
tree and its pins together, then reload systemd and start the service and
socket. The archive carries no TLS identity, registry trust or stored data.

## Prepare the public tree

- Publish the TUF repository under `/srv/coven/published`. To serve its
  catalog, run [`coven web publish`](#refresh-the-public-catalog).
  Use the separate [publisher archive](#publish-from-an-operator-machine)
  to publish from an operator machine without the compiler.
  Both publications run as the publication operator. The
  mirror account needs only read and traverse access to the public tree.
- Create a system user and group named `coven-mirror`. Provision the
  P-384 PKCS#8 DER key at `/etc/coven/keys/mirror.der`, owned by that user
  with mode `0400`. Keep CI, maintainer, publisher and TUF signing keys
  outside the service and the public tree.
- Set `tls/authority` in the public tree to the external DNS name with
  `:443`. The file accepts the complete DNS name and port with an
  optional LF or CRLF line ending. Install the verified public chain as
  `tls/chain` using the preparation step below.

## Publish from an operator machine

Build the signerless publisher on a trusted Linux build machine of the
operator machine's architecture, using the pinned native compiler and Lean SDK.

```sh
WITCHYC=/path/to/witchyc deploy/witchy2/build-runtime.sh publisher ./publisher-release
```

Transfer `coven-publisher.tar` and provision its SHA-384 digest through
the trusted release channel. Verify the archive as described under
[Install the runtime](#install-the-runtime) and extract it into a private
operator directory. The launcher checks the executable pins before starting
the native workers. The publisher commits the timestamp after verifying and
staging the complete update. Run it as the account that owns the published
tree, with `publisher_bundle` set to the extracted directory.

```sh
set -a
. "$publisher_bundle/pins/publisher.env"
set +a
runtime="$publisher_bundle/opt/coven"
"$runtime/bin/coven" tuf publish --incoming "$incoming" --mirror "$published" \
  --root "$root_file" --root-pin "$root_pin" --trust "$trust_file" --trust-pin "$trust_pin"
```

The signed incoming directory and the independently provisioned trust
files are described in [Publish a signed update](../../witchy2/tuf.md#publish-a-signed-update).
Keep the publisher installation and its incoming directory outside the
read-only mirror's served tree.

## Provision the release workers

Build the release archive on a trusted Linux build machine of the operator's
architecture. Use the pinned Lean SDK and a native compiler with the AWS-LC
provider configured. The workers link SQLite themselves, from the `@sqlite3`
package.

```sh
WITCHYC=/path/to/witchyc deploy/witchy2/build-runtime.sh release ./release-workers
```

Transfer `coven-release.tar` and verify its independently provisioned
SHA-384 digest before extracting it into a private directory. The
archive contains the native workers for package signing, approval sealing,
delegated authorization, and policy rotation. Before a release operation,
the launcher checks the inventory pin and the exact bytes of each bundled worker.
Provision each key only on the machine that uses it for that role.

```sh
set -a
. "$release_bundle/pins/release.env"
set +a
runtime="$release_bundle/opt/coven"
"$runtime/bin/coven" tuf sign-package candidate.coven --registry-id "$registry_id" \
  --key publisher.seed --out publisher.sig
```

Use the same pinned launcher for `coven tuf seal`, `coven tuf authorize`,
and `coven tuf rotate-policy`. Supply the signing keys and trust inputs for
each operation.
Use the publisher archive on the machine that installs the signed files
into the public tree.

## Refresh the public catalog

After each TUF publication or timestamp renewal, publish the catalog from an
[installed native Coven](../../README.md) as the publication operator.

```sh
coven web publish --mirror /srv/coven/published --registry "https://$public_host" \
  --id "$registry_id" --root "$root_file" --root-pin "$root_pin" \
  --trust "$trust_file" --trust-pin "$trust_pin"
```

Until then the mirror returns `503` with `Cache-Control: no-store` on catalog
routes. TUF metadata and package routes stay available. A malformed or
incomplete route table has the same effect. The mirror pins the browser code it
serves, so upgrade the mirror runtime and the operator's Coven together.
[What the catalog serves](../../witchy2/web/README.md)

## Prepare or renew the TLS identity

Request a certificate for the public DNS name with an ECDSA P-384 leaf
key. For Certbot, set `--key-type ecdsa --elliptic-curve secp384r1` when
requesting the certificate. Certbot uses P-256 by default for new keys.
[Certbot certificate key options](https://eff-certbot.readthedocs.io/en/stable/using.html#rsa-and-ecdsa-keys)

Set `key_der` to the service's private PKCS#8 DER key. If your issuer's
client writes PEM, set `issued_key` to that PEM key and convert it as the
key owner. [OpenSSL PKCS#8 options](https://docs.openssl.org/3.5/man1/openssl-pkcs8/)

```sh
umask 077
candidate=$(mktemp -d)
key_der="$candidate/server.der"
openssl pkcs8 -topk8 -nocrypt -in "$issued_key" -outform DER -out "$key_der"
chmod 0400 "$key_der"
```

Run the bundled `coven-tls-prepare` as the owner of the new P-384 PKCS#8 DER key.
Give it a leaf-first PEM chain and the independently selected client trust
anchors. The Witchy worker verifies the certificate path, DNS name, validity,
and possession of the matching signing key. It creates a new public
length-prefixed DER file. The secret key is opened by descriptor. The
worker returns the verified public bytes over a bounded output pipe, and
the launcher creates the candidate file after the worker succeeds. The worker
stops if its launcher exits or its own deadline expires.

Use a copy of the intended client trust bundle for `trusted-issuers.pem`.
The PEM loader admits up to 512 KiB and 256 certificates. Install the
independently selected bundle as the mirror's startup trust anchors.
The archive contains the verification worker and its pin, while the
deployment machine supplies the trust anchors.
The verifier receives the opaque signer and read-only certificate inputs.
The publisher receives the verified chain and create-only access to the
output file.

Provision `mirror_ca_pin`, the SHA-384 digest of the approved issuer
PEM bytes, independently with the trust material. Append it after
installing `pins/mirror.env` from the archive, including during upgrades.

```sh
ca_hex=${mirror_ca_pin#sha384:}
case "$ca_hex" in *[!0-9a-f]*) exit 1 ;; esac
test "$mirror_ca_pin" = "sha384:$ca_hex" && test "${#ca_hex}" -eq 96 || exit 1
sudo install -m 0644 trusted-issuers.pem /etc/coven/mirror-ca.pem
printf 'COVEN_MIRROR_TLS_CA_PIN=%s\n' "$mirror_ca_pin" | sudo tee -a /etc/coven/mirror.env > /dev/null
```

Review the candidate output before changing the live identity.

On the deployment machine, export the executable pins from `pins/tls.env`
in the verified runtime archive. Use the public HTTPS service origin and its
port when the origin uses a nondefault port.

```sh
set -a
. "$bundle/pins/tls.env"
set +a
/opt/coven/libexec/coven-tls-prepare "https://$public_host" trusted-issuers.pem \
  fullchain.pem verified-chain.derlist 3< "$key_der"
```

During renewal, stop the affected service and its ingress socket before
changing the key and chain. Install the chain at
`/srv/coven/published/tls/chain` and the key at
`/etc/coven/keys/mirror.der` with its service ownership and private mode.
When renewing the issuer bundle, update its file and independently
approved pin together.
Start the service and socket, then verify from a client over HTTPS.
Remove the temporary DER copy after installing it if you converted a PEM key.

## Start and verify

If `systemd-socket-proxyd` lives at a different path on your host, update
`coven-public.service`.

```sh
systemd-analyze verify /etc/systemd/system/coven-mirror.service \
  /etc/systemd/system/coven-public.service /etc/systemd/system/coven-public.socket
systemctl daemon-reload
systemctl enable --now coven-mirror.service coven-public.socket
```

Before reporting readiness, the launcher runs the pinned Witchy TLS
check against the installed authority, chain and signer. The worker
verifies the chain against `/etc/coven/mirror-ca.pem` and checks the
hostname, current validity, and possession of the matching key. It
reports the SHA-384 of the exact PEM bytes it used. The launcher compares
that digest with `COVEN_MIRROR_TLS_CA_PIN` before it starts the listener.
It waits up to ten seconds for the native listener's complete readiness
marker and notifies systemd while that listener is running.

From a client that can reach the public ingress, use the verified mirror
archive for the client's architecture to check the timestamp and catalog
routes. Use the public service origin, including any nondefault port, and
independently provisioned client CA roots and their SHA-384 pin. The CA
file is the client's trust input.

```sh
. "$bundle/pins/probe.env"
runtime="$bundle/opt/coven"
for route in timestamp catalog; do
  "$runtime/libexec/coven-mirror-check" --origin "https://$public_host" --route "$route" \
    --ca-file "$ca_file" --ca-pin "$ca_pin" \
    --executable-pin "$COVEN_MIRROR_CHECK_EXECUTABLE_PIN"
done
```

The probe checks the TLS identity, HTTP 200, Content-Length,
Content-Type, and Cache-Control. It prints the status and representation
length as JSON without downloading the body. Check the catalog route
after installing the catalog. The probe needs no compiler, signing key,
or registry state.

From an [installed native Coven](../../README.md), authenticate the publication.
Obtain `snapshot_pin` and `timestamp_pin` from the signed publication through
the trusted release channel. Supply the independent TUF root and release-trust
files and pins for that registry.

```sh
coven tuf catalog --registry "https://$public_host" --id "$registry_id" \
  --root "$root_file" --root-pin "$root_pin" --trust "$trust_file" --trust-pin "$trust_pin" \
  --expect-snapshot "$snapshot_pin" --expect-timestamp "$timestamp_pin" >/dev/null
```

For a private CA, add `--ca-file "$ca_file" --ca-pin "$ca_pin"`.
The command verifies the signed metadata and its expiry before checking
the exact digests. A timestamp renewal requires the new timestamp pin
even if the snapshot is unchanged. To check package bodies as well, lock and
build a sample project against the origin as described in
[Consume releases through Grimoire](../../witchy2/tuf.md#consume-releases-through-grimoire).

The forwarder limits concurrent forwarding. TCP forwarding preserves the
client's SNI and TLS stream. The Witchy listener sees the local forwarder
as the peer address.

The mirror uses read-only grants for the public tree and an opaque TLS signer.
The deployment does not run a compiler, contact the CI service, or open the
maintainer database.

After the first HTTPS request has activated the proxy, check the live
processes as root. The mirror and proxy should share a network namespace
separate from PID 1. Both should have no effective capabilities and have
`NoNewPrivs` enabled.

```sh
set -e
mirror_pid=$(systemctl show coven-mirror.service -p MainPID --value)
proxy_pid=$(systemctl show coven-public.service -p MainPID --value)
test "$mirror_pid" -gt 0
test "$proxy_pid" -gt 0
network=$(readlink "/proc/$mirror_pid/ns/net")
test "$network" = "$(readlink "/proc/$proxy_pid/ns/net")"
test "$network" != "$(readlink /proc/1/ns/net)"
for pid in "$mirror_pid" "$proxy_pid"; do
    grep -Eq '^NoNewPrivs:[[:blank:]]+1$' "/proc/$pid/status"
    grep -Eq '^CapEff:[[:blank:]]+0+$' "/proc/$pid/status"
done
```

For the separate CI and maintainer origins, see the [private deployment units](PRIVATE.md).
