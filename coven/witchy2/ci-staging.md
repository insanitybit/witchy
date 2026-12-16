# Private Coven staging from GitHub Actions

The `github-actions-v1` profile stages a packed Witchy library on a dedicated
HTTPS origin. It requires a GitHub-issued identity token and an ML-DSA-87
signature from a separately enrolled runner key. The first authorized upload
consumes both the issuer's token ID and a short-lived Coven challenge in the
same SQLite transaction as the candidate and its receipt. CI cannot approve a
release through this service.

## Enroll a package

Use a self-hosted runner assigned only to the trusted release workflow. Generate
its 32-byte seed independently of the GitHub token. Store the seed as an
owner-only file on the runner. Use `coven ci public-key --key runner.seed` to
export the corresponding public key for independent enrollment. Keep this key
separate from publisher, maintainer, and TUF signing credentials.

The operator provisions a configuration and its SHA-384 pin through a trusted
channel. The pinned configuration has this structure:

```json
{
  "profile": "github-actions-v1",
  "registry": "my-registry",
  "origin": "https://staging.example.com",
  "jwks_pin": "sha384:<96 lowercase hex digits>",
  "packages": {
    "my-package": {
      "sub": "repo:owner/repo:environment:release",
      "repository_id": "123456",
      "repository_owner_id": "98765",
      "environment": "release",
      "caller_workflow": "owner/repo/.github/workflows/release.yml",
      "job_workflow_ref": "owner/automation/.github/workflows/stage.yml@<commit>",
      "job_workflow_sha": "<same 40 lowercase hex commit digits>",
      "key": "<public key exported by coven ci public-key>"
    }
  }
}
```

Pin the exact subject configured for the repository, including its actual
GitHub subject format. The OIDC audience for this example is
`https://staging.example.com/v1/ci/my-registry`. The job must be a tag push in
its enrolled environment. The tag must be `v` followed by the exact package
version. The caller path is pinned and the reusable workflow is pinned by
commit. GitHub's `self-hosted` claim identifies the runner class. The
independently enrolled key proves possession and supplies no hardware
attestation. [GitHub Actions OIDC claims](https://docs.github.com/en/actions/reference/security/oidc)

Provision and pin a JWKS snapshot from GitHub's reported HTTPS endpoint. The
Witchy verifier accepts RS256 from those keys and refuses unknown key IDs.
It verifies the original compact token bytes and checks issuer, audience,
expiry, token lifetime, and the enrolled workload. Rotate the JWKS pin and
restart the service through the same provisioning channel. Token headers
cannot supply issuer keys or direct the service to a URL.
The CI workers use the separately packaged [Witchy OIDC verifier](../../witchyc/packages/oidc/README.md) with an allocator grant. [GitHub OIDC discovery](https://token.actions.githubusercontent.com/.well-known/openid-configuration)

## Run the native staging service

Use the native Coven installation and initialize the owner-only SQLite store
as the service account. The service accepts the same pinned enrollment and
OIDC key sets used by the CI workers. Install these files as single-link,
service-owned regular files with mode `0400`. Use a separate owner-only
32-byte nonce key and a private P-384 PKCS#8 DER TLS key. Prepare the leaf-first
DER chain for the host in the pinned configuration with `coven tls-prepare`.

```sh
coven release init --staging-dir /var/lib/coven/staging
export COVEN_CI_CONFIG=/etc/coven/ci/config.json
export COVEN_CI_CONFIG_PIN=$config_pin
export COVEN_CI_JWKS=/etc/coven/ci/github-jwks.json
export COVEN_CI_NONCE_KEY=/var/lib/coven/staging-nonce.key
export COVEN_CI_STAGING=/var/lib/coven/staging
coven ci serve --listen 127.0.0.1:8443 \
  --chain /etc/coven/ci/chain.derlist --tls-key /var/lib/coven/staging-tls.der
```

The listener gets the TLS signing grant. A bounded private Unix stream carries
each accepted request to workers with separate challenge and staging-directory grants.
The service binds loopback and reports readiness after it checks the pinned
configuration and the staging schema. Restart after an approved key,
configuration, or certificate replacement. For the Linux deployment archive,
configure the systemd unit and load the archive pins for local administration.
[Linux deployment](../deploy/witchy2/PRIVATE.md#build-and-install-the-private-runtime)

The example binds loopback. For external runners, make the staging origin
reachable only from authorized runner networks and apply connection and
request rate limits there. Supervise the launcher and restart it if the
private transaction stream closes. Keep CI staging, [maintainer review](approval.md), and the
[TUF mirror](tuf.md) on distinct origins and outside each other's served
roots. [HTTP/1.1 message framing](https://www.rfc-editor.org/rfc/rfc9112.html#section-6)

## Stage and recover a receipt

Use the [pinned reusable GitHub workflow and runner archive](../deploy/witchy2/github/README.md)
to stage from an enrolled tag job.

Give the reusable job `id-token: write`. Request an identity token for the
staging audience using GitHub's runner token endpoint. Pass the identity token
on standard input without logging it. `coven pack` builds the canonical release
record and source bytes that will be reviewed.

```sh
coven pack ./my-package > candidate.coven
coven ci stage candidate.coven --origin "$stage_origin" --key "$runner_seed" \
  --ca-pin "$ca_pin" < "$token_file"
```

The installed CLI runs the outbound TLS and HTTP exchange in Witchy. It
expects the Coven TLS 1.3 profile on a DNS hostname with a P-384 server
certificate. For a private CA, pass `--ca-file runner-ca.pem` to both
`stage` and `receipt`. With no override, the runner uses the platform's
PEM bundle.
Provision CA certificates in that file and send the leaf and any
intermediates from the staging server. The runner snapshots its CA file
for the challenge and authenticated request. Provision the approved PEM
digest independently and pass it as `--ca-pin` for either CA path. The
Witchy worker checks the exact staged bytes against that digest before
opening a connection. Without a configured pin, the client computes
one from its selected bundle and uses it for the entire exchange.
[PEM certificates](https://www.rfc-editor.org/rfc/rfc7468.html#section-5)

The listener uses Witchy’s checked HTTPS writer for fixed-length JSON,
including refusals. A method refusal carries `Allow: POST`. The client
accepts one bounded, fixed-length JSON response and waits for
TLS close_notify before using it. Redirects, conflicting length fields,
transfer encodings, and trailing application bytes are refused.
[HTTP/1.1 message framing](https://www.rfc-editor.org/rfc/rfc9112.html#section-6)

The CLI verifies HTTPS, obtains a fresh challenge, and signs the method, exact
URI, identity token digest, challenge, package, candidate digest, and body
digest. The runner's Witchy program hashes the body and token and builds the
same transcript as the Witchy service verifier. The signer receives only the
runner's seed and restricts signing to the CI request domain. The [runner archive](../deploy/witchy2/github/README.md)
carries the same commands for a machine without a compiler. The service validates the package before
the staging transaction. There is
no reusable release credential or access token issued by Coven. The receipt
records the candidate digest and authenticated run and workflow information.

If the upload result was lost, obtain a fresh GitHub identity token for the
same job and run:

```sh
coven ci receipt my-package "$candidate_digest" --origin "$stage_origin" \
  --key "$runner_seed" < "$fresh_token_file"
```

The lookup requires fresh key proof and returns the original receipt for that
job and digest. A successful upload still awaits independent maintainer approval.
