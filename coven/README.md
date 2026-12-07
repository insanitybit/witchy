# Coven

Coven is the Witchy package registry. Package authors and consumers use
`grimoire`. Production distribution serves a signed TUF repository and the
Glamour catalog from a Witchy HTTPS mirror. CI and maintainer review use
separate Witchy HTTPS origins.

- [Deploy the public mirror](deploy/witchy2/README.md)
- [Deploy private CI staging and maintainer review](deploy/witchy2/PRIVATE.md)
- [Authorize, publish, and fetch TUF releases](witchy2/tuf.md)

The native Coven installer includes `coven pack PACKAGE`,
`coven inspect RELEASE`, `coven tuf sign-package`, `coven tuf seal`,
`coven tuf authorize`, `coven tuf rotate-policy`, `coven tuf publish`, and `coven tuf serve`.
Pack writes the canonical release bytes to stdout. Inspect reports the
coordinate, requirements, source manifest for multi-file releases, and
SHA-384 digest. Both release formats use the same canonical parser as the
native registry client.

```sh
coven tuf sign-package release.coven --registry-id example --key publisher.seed --out release.sig
```

Use a private 32-byte ML-DSA-87 seed file owned by the invoking user. The
signature covers the exact release bytes and registry ID. The command creates
the signature file exclusively.

After maintainer approval, use the full `sha384:` release digest and the
approval witness's private ML-DSA-87 seed to seal the staged release.

```sh
coven tuf seal "$release_digest" --staging-dir staging --publisher-signature release.sig \
  --trust release-trust.json --witness-key witness.seed --out sealed.coven
```

The signer checks the active policy, approval, publisher signature, and release
digest. Publication rechecks the same evidence under a SQLite write reservation
and creates the output file exclusively.

```sh
coven tuf serve --mirror published --tls-key mirror.der --listen 127.0.0.1:8419 \
  --tls-ca-file trusted-issuers.pem --tls-ca-pin "$mirror_ca_pin"
```

The native HTTPS mirror serves the published tree on IPv4 or IPv6 loopback.
Use a private P-384 PKCS#8 DER key and install the public identity in
`published/tls/authority` and `published/tls/chain`. With a CA file, the
launcher verifies the chain, hostname, and signing key before it starts the listener.
With `NOTIFY_SOCKET` set, the launcher reports readiness using `systemd-notify`
and requires the CA file.

Prepare the public chain with the same trust anchors and private key.

```sh
coven tls-prepare --origin https://mirror.example.com:8419 --fullchain fullchain.pem \
  --ca-file trusted-issuers.pem --key mirror.der --out published/tls/chain
```

The command verifies the identity and creates the chain file exclusively.

From a client, check the served timestamp or catalog with
`coven mirror-check --origin HTTPS_ORIGIN --ca-file PEM --ca-pin PIN`.
The command verifies the mirror's TLS identity and reports the selected
route's status and representation length as JSON.

Use `coven ci public-key --key runner.seed` to print the public key for
CI enrollment. The native signer opens the runner's private 32-byte seed
and prints the enrollment key as JSON.

```sh
coven ci stage candidate.coven --origin "$ci_origin" --key runner.seed \
  --ca-file ci-roots.pem --ca-pin "$ci_ca_pin" < oidc-token
coven ci receipt example "$candidate_digest" --origin "$ci_origin" --key runner.seed \
  --ca-file ci-roots.pem --ca-pin "$ci_ca_pin" < fresh-oidc-token
```

Each command reads a CI identity token from standard input and writes the
verified receipt as JSON. The signer and HTTPS worker use separate grants.

Use `coven release init --staging-dir DIR` to provision a private staging
database. `coven stage BUNDLE --staging-dir DIR` stages a local candidate
and prints its digest and coordinates. Both commands use native SQLite workers.
Use `coven release set-policy POLICY --staging-dir DIR` to install the
maintainer approval policy. A replacement increments the revision and clears
outstanding challenges while retaining enrolled credential counters.
The native release tools also provide `review-url`, `challenge`, `approve`,
and `receipt`. `approve` verifies a signed WebAuthn assertion for the staged
candidate and returns its archived evidence.
Use `coven release enroll-start` and `coven release enroll-finish` to add or
replace a maintainer passkey in the native staging store. A replacement must
keep the retired credential's package scope.

The native install also includes `coven ci serve`. Provision its CI
configuration pin, OIDC keys, staging directory, nonce key, and P-384 TLS
identity before starting it. See the [native CI service guide](witchy2/ci-staging.md#run-the-native-staging-service).

Witchy implements TLS and HTTP, validates GitHub OIDC tokens, and authorizes
release and staging transactions. SQLite stores private staging state. The
installed `coven release review-serve` command uses native Witchy for TLS,
WebAuthn, SQLite transactions, and authenticated source comparisons.
See the [browser review instructions](witchy2/approval.md#maintainer-browser-review).
Use `coven release backup` and `coven release restore` for private staging
archives. The backup prints the SHA-384 manifest pin required for restore.
See the [staging recovery instructions](deploy/witchy2/PRIVATE.md#back-up-and-recover-private-staging).

## Local registry

The loopback registry is available for fixtures and local development.

```sh
coven serve --store ./store --port 8787
```

The server creates a private storage directory if needed. Its HTTP endpoint is `http://127.0.0.1:8787`. Consumers configure that URL and their trust anchors. The operator bootstraps the first snapshot against the private store. Subsequent snapshots can be signed from the operator's own machine over the loopback API. Keep the installed proof binding and Wasmtime host available to each tool that runs the registry guests.

[Service API and administration](witchy2/service.md) · [Signing roles, rotation and rollback rules](witchy2/README.md) · [Glamour web UI and security model](witchy2/web/README.md) · [Private candidate staging and release approval](witchy2/approval.md)

The earlier web and publishing examples remain under `coven-web/` and `coven-publish-demo/`. The Witchy 2 server and its guests live in `witchy2/`.
