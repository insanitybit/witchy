"""Exercise the real native private CI dispatcher with a disposable issuer and database."""

from argparse import ArgumentParser
from base64 import urlsafe_b64encode
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from hashlib import sha384
from http.client import HTTPSConnection
import json
import os
from pathlib import Path
import select
import socket
import sqlite3
import ssl
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
from uuid import uuid4

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, mldsa, padding, rsa

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from witchy_release import pack


def canonical(document):
    return json.dumps(document, sort_keys=True, separators=(",", ":")).encode("ascii")


def pin(wire):
    return "sha384:" + sha384(wire).hexdigest()


def b64(wire):
    return urlsafe_b64encode(wire).rstrip(b"=").decode("ascii")


def ephemeral_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


@contextmanager
def live_dispatch(root, coven, workers, audience, database, relay, listener, port, bundle):
    identity = root / "identity"
    identity.mkdir(mode=0o700)
    host = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, "localhost")])
    root_name = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, "CI Fixture Root")])
    key = ec.generate_private_key(ec.SECP384R1())
    root_key = ec.generate_private_key(ec.SECP384R1())
    now = datetime.now(timezone.utc)
    trust = (x509.CertificateBuilder().subject_name(root_name).issuer_name(root_name).public_key(root_key.public_key())
             .serial_number(x509.random_serial_number()).not_valid_before(now - timedelta(minutes=1))
             .not_valid_after(now + timedelta(minutes=10))
             .add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
             .add_extension(x509.KeyUsage(False, False, False, False, False, True, True, False, False), critical=True)
             .add_extension(x509.SubjectKeyIdentifier.from_public_key(root_key.public_key()), critical=False)
             .sign(root_key, hashes.SHA384()))
    certificate = (x509.CertificateBuilder().subject_name(host).issuer_name(root_name).public_key(key.public_key())
                   .serial_number(x509.random_serial_number()).not_valid_before(now - timedelta(minutes=1))
                   .not_valid_after(now + timedelta(minutes=10))
                   .add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
                   .add_extension(x509.KeyUsage(True, False, False, False, False, False, False, False, False), critical=True)
                   .add_extension(x509.ExtendedKeyUsage([x509.oid.ExtendedKeyUsageOID.SERVER_AUTH]), critical=False)
                   .add_extension(x509.SubjectAlternativeName([x509.DNSName("localhost")]), critical=False)
                   .add_extension(x509.AuthorityKeyIdentifier.from_issuer_public_key(root_key.public_key()), critical=False)
                   .sign(root_key, hashes.SHA384()))
    leaf = certificate.public_bytes(serialization.Encoding.DER)
    (identity / "chain").write_bytes(len(leaf).to_bytes(3, "big") + leaf)
    (identity / "authority").write_text(f"localhost:{port}\n")
    tls_key = root / "TLS key"
    tls_key.write_bytes(key.private_bytes(serialization.Encoding.DER, serialization.PrivateFormat.PKCS8,
                                         serialization.NoEncryption()))
    tls_key.chmod(0o600)
    ca = trust.public_bytes(serialization.Encoding.PEM)
    (root / "ca.pem").write_bytes(ca)
    context = ssl.create_default_context(cadata=ca.decode())
    binding = f"127.0.0.1:{port}"
    scratch = root / "service work"
    scratch.mkdir()
    env = {"TMPDIR": str(scratch)}
    if relay:
        command = [relay, "--private-input", "6", "1", "525000", root / "boot",
                   "--private-input", "7", "32", "32", root / "nonce", "1064960", "16384", listener,
                   "--binding", binding, "--identity", identity, "--key", tls_key,
                   "--", "/bin/sh", workers / "coven-native-ci-dispatch", workers, "6", audience, database, "7"]
    else:
        pin_value = pin((root / "configuration").read_bytes())
        env.update(COVEN_CI_CONFIG=str(root / "configuration"), COVEN_CI_CONFIG_PIN=pin_value,
                   COVEN_CI_JWKS=str(root / "keys"), COVEN_CI_STAGING=str(database.parent),
                   COVEN_CI_NONCE_KEY=str(root / "nonce"))
        command = [coven, "ci", "serve"] if bundle is None else [bundle[0]]
        command += ["--listen", binding, "--chain", identity / "chain", "--tls-key", tls_key]
        rejected = [
            ("COVEN_CI_CONFIG_PIN", pin(b"different configuration"), b"pinned CI configuration"),
            ("COVEN_CI_STAGING", str(root / "missing staging"), b"coven release init"),
        ]
        if bundle:
            env.update(COVEN_CI_EXECUTABLES_PIN=bundle[1])
            rejected.append(("COVEN_CI_EXECUTABLES_PIN", pin(b"other worker inventory"), b"inventory pin differs"))
        for name, value, diagnostic in rejected:
            refused = subprocess.run(command, env=env | {name: value}, capture_output=True, timeout=8)
            assert refused.returncode and not refused.stdout and diagnostic in refused.stderr, refused
            assert not list(scratch.iterdir())
        (root / "nonce").chmod(0o644)
        refused = subprocess.run(command, env=env, capture_output=True, timeout=8)
        assert refused.returncode and not refused.stdout and b"private owner-only file" in refused.stderr, refused
        assert not list(scratch.iterdir())
        (root / "nonce").chmod(0o600)

    def dispatch(payload):
        headers = {"connection": "close"}
        if payload == b"C":
            target, body = "challenge", b""
        else:
            route, token, nonce, package, digest, proof, body = payload.split(b"\n", 6)
            target = "stage" if route == b"S" else "receipt"
            headers.update({"authorization": "Bearer " + token.decode(), "coven-nonce": nonce.decode(),
                            "coven-package": package.decode(), "coven-digest": digest.decode(),
                            "coven-proof": proof.decode(), "content-type": "application/octet-stream"})
        connection = HTTPSConnection("localhost", port, context=context, timeout=8)
        try:
            connection.request("POST", "/v1/ci/" + target, body=body, headers=headers)
            response = connection.getresponse()
            status = {200: b"\0", 403: b"\1", 503: b"\2"}[response.status]
            return status + response.read()
        finally:
            connection.close()

    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as notified:
        if bundle and sys.platform == "linux":
            name = "coven-ci-test-" + str(uuid4())
            notified.bind("\0" + name)
            env["NOTIFY_SOCKET"] = "@" + name
        else:
            env["NOTIFY_SOCKET"] = str(root / "notify")
            notified.bind(env["NOTIFY_SOCKET"])
        with subprocess.Popen(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as service:
            ready = False
            try:
                observed = select.select([notified, service.stdout], [], [], 10)[0]
                assert observed, "service did not announce readiness"
                if notified not in observed:
                    service.wait(timeout=4)
                    raise AssertionError(service.stderr.read())
                ready = notified.recv(32) == b"READY=1"
                assert ready
                yield dispatch
            finally:
                if service.poll() is None:
                    service.terminate()
                output, err = service.communicate(timeout=4)
                if ready:
                    assert (service.returncode, output) == (143, b""), (service.returncode, output, err)
                    assert not list(scratch.iterdir()), list(scratch.iterdir())


def check(coven, workers=None, relay=None, listener=None, *, bundle=None, client=None):
    port = ephemeral_port() if workers is None or relay else None
    authority = f"localhost:{port}" if port else "stage.example.test:8443"
    origin = "https://" + authority
    audience = origin + "/v1/ci/test"
    issuer = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    runner = mldsa.MLDSA87PrivateKey.generate()
    public = issuer.public_key().public_numbers()
    jwk = {"kty": "RSA", "n": b64(public.n.to_bytes(256, "big")), "e": "AQAB", "kid": "fixture", "alg": "RS256", "use": "sig"}
    keys = canonical({"keys": [jwk]})
    caller = "owner/repo/.github/workflows/release.yml"
    revision = "b" * 40
    enrolled = {"sub": "repo:owner/repo:environment:release", "repository_id": "123",
                "repository_owner_id": "456", "environment": "release", "caller_workflow": caller,
                "job_workflow_ref": "owner/automation/.github/workflows/stage.yml@" + revision,
                "job_workflow_sha": revision, "key": b64(runner.public_key().public_bytes_raw())}
    config = canonical({"profile": "github-actions-v1", "origin": origin, "registry": "test",
                        "jwks_pin": pin(keys), "packages": {"demo": enrolled}})
    body = pack("demo", "1.0.0", {}, "value.wy", {"value.wy": b"pub fn value() -> U64:\n    return 42\n"})
    digest = pin(body)

    def identity_token(**overrides):
        now = int(time.time())
        claims = {name: value for name, value in enrolled.items() if name not in {"key", "caller_workflow"}}
        ref = "refs/tags/v1.0.0"
        claims.update(iss="https://token.actions.githubusercontent.com", aud=audience, ref=ref,
                      workflow_ref=caller + "@" + ref, runner_environment="self-hosted", ref_type="tag",
                      event_name="push", sha="c" * 40, run_id="7", run_attempt="1", check_run_id=8,
                      iat=now, nbf=now, exp=now + 90, jti=str(uuid4()))
        claims.update(overrides)
        message = b64(canonical({"alg": "RS256", "kid": "fixture", "typ": "JWT"})) + "." + b64(canonical(claims))
        return message + "." + b64(issuer.sign(message.encode("ascii"), padding.PKCS1v15(), hashes.SHA256()))

    def request(operation, token, nonce, candidate):
        route = "/v1/ci/stage" if operation == "S" else "/v1/ci/receipt"
        transcript = b"coven-ci-request-1-ml-dsa-87\0" + canonical({"method": "POST", "uri": origin + route,
                      "identity": pin(token.encode()), "nonce": nonce, "package": "demo", "release": digest,
                      "body": pin(candidate)})
        proof = b64(runner.sign(transcript))
        return "\n".join((operation, token, nonce, "demo", digest, proof, "")).encode() + candidate

    with TemporaryDirectory() as temporary:
        root = Path(temporary).resolve()
        staging = root / "private staging"
        created = subprocess.run([coven, "release", "init", "--staging-dir", staging], env={}, capture_output=True, timeout=8)
        assert created.returncode == 0, created.stderr
        database = staging / "coven-staging.sqlite3"
        (root / "configuration").write_bytes(config)
        (root / "keys").write_bytes(keys)
        (root / "nonce").write_bytes(b"C" * 32)
        (root / "nonce").chmod(0o600)
        if workers:
            with (root / "configuration").open("rb") as configuration, (root / "keys").open("rb") as key_set:
                config_fd, keys_fd = configuration.fileno(), key_set.fileno()
                prepared = subprocess.run([workers / "ci_configuration_native", "--config-fd", str(config_fd), "--jwks-fd",
                                           str(keys_fd), "--", pin(config)], pass_fds=(config_fd, keys_fd), env={},
                                          capture_output=True, timeout=8)
            assert prepared.returncode == 0, prepared
            (root / "boot").write_bytes(prepared.stdout)
            (root / "boot").chmod(0o600)

        def dispatch(payload):
            with (root / "boot").open("rb") as boot, (root / "nonce").open("rb") as seed:
                command = ["/bin/sh", workers / "coven-native-ci-dispatch", workers, str(boot.fileno()), audience,
                           database, str(seed.fileno())]
                reply = subprocess.run(command, pass_fds=(boot.fileno(), seed.fileno()), env={}, capture_output=True,
                                       input=len(payload).to_bytes(4, "big") + payload, timeout=8)
            assert reply.returncode == 0, reply
            return reply.stdout

        if port:
            with live_dispatch(root, coven, workers, audience, database, relay, listener, port, bundle) as connected:
                receipt = verify(connected, database, body, digest, caller, revision, identity_token, request)
                if client:
                    (root / "release").write_bytes(body)
                    seed = root / "runner seed"
                    seed.write_bytes(runner.private_bytes_raw())
                    seed.chmod(0o600)
                    ca_path = root / "ca.pem"
                    options = ["--origin", origin, "--key", seed, "--ca-file", ca_path, "--ca-pin", pin(ca_path.read_bytes())]
                    client_env = {name: os.environ[name] for name in ("COVEN_CI_RUNNER_EXECUTABLES_PIN",) if name in os.environ}
                    for invocation in (["stage", root / "release"], ["receipt", "demo", digest]):
                        result = subprocess.run([client, "ci", *invocation, *options], env=client_env, capture_output=True,
                                                input=identity_token().encode() + b"\n", timeout=32)
                        assert (result.returncode, result.stdout, result.stderr) == (0, receipt + b"\n", b""), result
        else:
            verify(dispatch, database, body, digest, caller, revision, identity_token, request)
    print("Native CI stored exact signed release bytes, retrieved its receipt, and refused replay and mismatched identity")


def verify(dispatch, database, body, digest, caller, revision, identity_token, request):
    def nonce():
        response = dispatch(b"C")
        assert response[:1] == b"\0", response
        return json.loads(response[1:])["nonce"]

    upload = request("S", identity_token(), nonce(), body)
    before = int(time.time())
    staged = dispatch(upload)
    assert staged[:1] == b"\0", staged
    timestamp = json.loads(staged[1:])["staged_at"]
    assert before <= timestamp <= int(time.time())
    expected = b"\0" + canonical({"check_run_id": "8", "digest": digest, "name": "demo", "registry": "test",
                                  "repository_id": "123", "revision": "c" * 40, "run_attempt": "1", "run_id": "7",
                                  "staged_at": timestamp, "version": "1.0.0", "workflow_commit": revision,
                                  "workflow": caller + "@refs/tags/v1.0.0"})
    assert staged == expected, staged
    assert dispatch(upload) == b"\1"
    assert dispatch(request("R", identity_token(), nonce(), b"")) == expected
    assert dispatch(request("R", identity_token(repository_id="999"), nonce(), b"")) == b"\1"
    assert dispatch(request("S", identity_token(), nonce(), body) + b"corrupt") == b"\1"
    with sqlite3.connect(database) as connection:
        assert connection.execute("SELECT digest, payload FROM candidates").fetchall() == [(digest, body)]
        assert connection.execute("SELECT COUNT(*) FROM ci_receipts").fetchone() == (1,)
    return expected[1:]


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("programs", nargs="+", type=lambda value: Path(value).resolve())
    parser.add_argument("--bundle", nargs=2, metavar=("LAUNCHER", "INVENTORY_PIN"))
    parser.add_argument("--client", type=lambda value: Path(value).resolve())
    arguments = parser.parse_args()
    check(*arguments.programs, bundle=arguments.bundle, client=arguments.client)
