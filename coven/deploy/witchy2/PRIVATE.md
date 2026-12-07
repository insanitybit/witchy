# Deploy Coven's private origins on Linux

The CI staging and maintainer review services use separate DNS names,
certificates, TLS keys and private network namespaces. The supplied TCP
ingress sockets bind host loopback. Give authorized runners and maintainers
access through your private network. Witchy handles TLS and checks the
configured authority on each origin. The forwarders operate on encrypted
TCP streams. [systemd namespace sharing](https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html#JoinsNamespaceOf=)

## Build and install the private runtime

On the trusted Linux build machine, use `t/bootstrap-native` with the pinned
native crypto provider, or supply the matching `witchyc` and `witchy-local-relay`
binaries. Set `WITCHY_WASM_LEAN_ROOT` to the pinned Lean SDK.

```sh
WITCHYC=/path/to/witchyc coven/deploy/witchy2/build-runtime.sh private ./private-release
```

Verify `coven-private.tar` against its SHA-384 digest provisioned through an
independent channel. The archive supplies both services, their ingress units,
local staging and maintainer commands, recovery workers, and TLS preparation.
Install the verified runtime under root ownership at `/opt/coven` and install
its units under `/etc/systemd/system`. Stop both services and ingress sockets
before replacing their files and pins. Keep the existing staging directory,
including `.review-baseline/history`.

## Upgrade CI staging independently

```sh
WITCHYC=/path/to/witchyc coven/deploy/witchy2/build-runtime.sh ci-native ./ci-release
```

Provision the archive SHA-384 through an independent channel and verify
`coven-ci-native.tar` before installing it. The archive contains the CI
workers and launcher under `opt/coven/libexec`, and the CI service and ingress
units under `systemd`. Give the deployment account read and execute access to
the verified files under root ownership. Add the verified archive's
`pins/ci.env` inventory pin and the independently provisioned
`COVEN_CI_CONFIG_PIN` to root-owned `/etc/coven/ci/pins.env`. The launcher
checks the exact worker inventory and every worker before loading the CI
configuration. Use the [native staging instructions](../../witchy2/ci-staging.md#run-the-native-staging-service)
to prepare the database, CI identity and TLS files for the service account.

The CI service uses the existing `coven-ci.service` name and CI ingress socket.
Stop the CI backend and ingress socket before replacing their files and pins.
The maintainer review service uses its own runtime and ingress unit.

## Upgrade maintainer review independently

Use the same pinned compiler, relay, Lean SDK, and native crypto provider
used for CI staging to build the review runtime.

```sh
WITCHYC=/path/to/witchyc coven/deploy/witchy2/build-runtime.sh review-native ./review-release
```

Verify `coven-review-native.tar` against a SHA-384 pin provisioned through
an independent channel. The archive supplies its own workers under
`opt/coven/libexec/coven-review`, the launcher, and the review systemd
and ingress units. Install the verified files under root ownership at the
archive paths. The launcher checks the exact executable inventory and
browser assets against the inventory pin in `pins/review.env`.

The review service uses the existing `coven-review.service` name and
review ingress socket. Stop the review backend and ingress socket before
replacing their files and pins. Preserve `.review-baseline/history`
inside the staging directory.

## Provision accounts and inputs

Create a `coven-staging` system user and group and an owner-only
`/var/lib/coven-private/staging` directory. Use this account when running
local staging and maintainer administration commands. The two brokers
use this same account because they share the owner-only SQLite store.
They and the staging account belong to the same trust boundary. The two
Witchy guests receive separate host grants. The units give the review
broker read access to `/srv/coven/published`, where it verifies its
comparison baseline.

Provision the site-specific inputs below separately from the runtime.

| Path | Inputs |
| --- | --- |
| `/etc/coven/ci/` | `config.json`, `github-jwks.json`, `nonce.key`, `chain.derlist`, `tls.der`, `pins.env` |
| `/etc/coven/review/` | `release-trust.json`, `initial-root.json`, `chain.derlist`, `tls.der`, `pins.env` |

Install the CI configuration and JWKS as separate regular files owned by
`coven-staging`. Mode `0400` gives the service read access. Keep their
independent pins in the root-owned environment file.

Both TLS keys are owner-only P-384 PKCS#8 DER files owned by
`coven-staging`. The CI nonce is the independent owner-only 32-byte
key from the CI instructions. Run the bundled
[`coven-tls-prepare` worker](README.md#prepare-or-renew-the-tls-identity)
as the owner of each key. Set `origin` to the exact HTTPS origin, including
any nondefault port. Give it that origin's trusted issuers, full chain,
and private key. Use a new output file for each run.

```sh
set -a
. "$bundle/pins/tls.env"
set +a
/opt/coven/libexec/coven-tls-prepare "$origin" "$trusted_issuers" "$full_chain" \
  "$verified_chain" 3<"$tls_key"
```

Install the resulting chains as `chain.derlist`. Stop the affected private
service and socket before replacing the chain and key.
Keep publisher, witness, and TUF signing keys outside both services.

Install the verified `pins/ci.env` and `pins/review.env` as
the corresponding root-owned `pins.env` files. Add the independently
provisioned `COVEN_CI_CONFIG_PIN` to the CI pin file and
`COVEN_RELEASE_TRUST_PIN` and `COVEN_RELEASE_ROOT_PIN` to the review pin
file. Use SHA-384 pins in the `VAR=sha384:<digest>` form.

Initialize or upgrade the staging store and install the review policy as
`coven-staging` before starting the listeners. Copy verified
`pins/provision.env` to a root-owned `/etc/coven/provision.env` and load
the pin for local staging and review commands. Set `review_policy` to
the approved policy JSON file, readable by the staging account.

```sh
. /etc/coven/provision.env
coven=/opt/coven/bin/coven
sudo -u coven-staging env COVEN_STAGING_EXECUTABLES_PIN="$COVEN_STAGING_EXECUTABLES_PIN" \
  "$coven" release init --staging-dir /var/lib/coven-private/staging
sudo -u coven-staging env COVEN_STAGING_EXECUTABLES_PIN="$COVEN_STAGING_EXECUTABLES_PIN" \
  "$coven" release set-policy "$review_policy" --staging-dir /var/lib/coven-private/staging
```

The local challenge issuer has a different scope from the browser challenge
worker. Distribute [pinned publisher and witness workers](../../witchy2/tuf.md#sign-and-seal-without-a-compiler)
to the release signing machines.

## Start the private services

```sh
systemctl daemon-reload
systemctl enable --now coven-ci.service coven-review.service \
  coven-private-ingress@ci.socket coven-private-ingress@review.socket
```

The supplied ingress addresses are `127.0.0.1:9443` for CI and
`127.0.0.1:9444` for review. The actual origins are the HTTPS hostnames
and ports in the pinned CI configuration and review policy. To bind a
private interface, install a drop-in for the corresponding socket.
Assign `ListenStream=` with an empty value before adding the new
address, so systemd replaces the supplied listener. Restrict access to
the authorized networks. When both origins use port 443, give them
distinct ingress addresses. Each backend binds `127.0.0.1:8443` in
its own namespace.

The ingress service waits for its backend's readiness notification. The
relay sends readiness after the native listener has bound loopback.
[systemd startup notification](https://www.freedesktop.org/software/systemd/man/latest/systemd.service.html#Type=)

The relay supervises the listener and request workers. On shutdown it
terminates live workers and collects them before the launcher removes its
temporary files. Committed transactions retain their receipts.

Exercise the [CI staging and receipt flow](../../witchy2/ci-staging.md#stage-and-recover-a-receipt)
and the [maintainer review ceremony](../../witchy2/approval.md#maintainer-browser-review)
against their configured origins. Restart the affected backend after
replacing its TLS identity, pinned configuration, or worker inventory.
The public catalog and TUF distribution use their own
[mirror deployment](README.md).

After HTTPS requests have activated both proxies, run the following as
root. Each listener should share a network namespace with its own proxy.
The two pairs should use separate namespaces from each other and from
PID 1. All four processes should have `NoNewPrivs` enabled and no
effective capabilities.

```sh
set -e
previous=
for role in ci review; do
    listener=$(systemctl show "coven-$role.service" -p MainPID --value)
    proxy=$(systemctl show "coven-private-ingress@$role.service" -p MainPID --value)
    test "$listener" -gt 0
    test "$proxy" -gt 0
    network=$(readlink "/proc/$listener/ns/net")
    test "$network" = "$(readlink "/proc/$proxy/ns/net")"
    test "$network" != "$(readlink /proc/1/ns/net)"
    test "$network" != "$previous"
    previous=$network
    for pid in "$listener" "$proxy"; do
        grep -Eq '^NoNewPrivs:[[:blank:]]+1$' "/proc/$pid/status"
        grep -Eq '^CapEff:[[:blank:]]+0+$' "/proc/$pid/status"
    done
done
```

## Back up and recover private staging

Run the recovery commands as the `coven-staging` account. The private archive
includes the recovery workers. For an independent upgrade, build the recovery
archive with the same pinned Linux toolchain used for review.

```sh
WITCHYC=/path/to/witchyc coven/deploy/witchy2/build-runtime.sh recovery-native ./recovery-release
```

Verify `coven-recovery-native.tar` against its independently supplied
SHA-384 digest and install its files under root ownership at their archive
paths. Provision the verified archive's `COVEN_RECOVERY_EXECUTABLES_PIN`
from `pins/recovery.env` in the operator environment. Store the backup on
private storage and retain the manifest pin returned by `backup` through
an independent channel.

```sh
recovery=/opt/coven/libexec/coven-recovery-native-launch
"$recovery" backup --staging-dir /var/lib/coven-private/staging --out "$backup_directory"
"$recovery" restore --backup "$backup_directory" --backup-pin "$backup_pin" \
  --staging-dir "$recovered_directory"
```

The installed Coven CLI provides the same operations as `coven release backup`
and `coven release restore`.

Restore creates a new directory. It verifies the manifest and every restored
file before publication. The database snapshot includes committed candidates,
approval and CI receipts, WebAuthn counters, and CI replay records. The backup
also carries the review mirror checkpoint. Backup waits up to 30 seconds
for the checkpoint lock. Between SQLite backup batches it checks a
separate 30-second copy deadline. A timeout leaves the destination
unpublished. Recovery workers stop if the invoking Coven launcher exits.
Restore discards pending approval,
inspection, and enrollment challenges. Witchy validates the manifest and clears
pending state in one SQLite transaction scoped to the two challenge tables. The
backup check has read authority only. TLS and signing keys, the CI nonce key,
and the provisioned trust and identity configuration are managed separately.
[SQLite Online Backup](https://www.sqlite.org/backup.html)

For a migration, stop both private services and local staging writers before
taking the final backup. Start the services against the recovered directory
only after the original writers are stopped. For recovery from an earlier
backup, keep both origins down while reconciling approvals, replay records,
enrollments, and counters against later durable evidence. Replace the CI nonce
key, retire affected runner authorizations, and allow outstanding CI tokens to
expire before accepting fresh submissions. The verifier admits tokens with at
most a 15-minute lifetime. The recovered store reflects the backup's commit
point. Transactions written later require separate recovery or reconciliation.
