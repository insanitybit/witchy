"""Compare native CI boot pins and challenge bytes with independent encoders."""

from base64 import urlsafe_b64decode, urlsafe_b64encode
from hashlib import sha384
import hmac
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import time


def pin(raw):
    return "sha384:" + sha384(raw).hexdigest()


def b64(raw):
    return urlsafe_b64encode(raw).rstrip(b"=").decode("ascii")


def verify(configuration, challenge, frame):
    authority = b"stage.example.test:8443"
    audience = b"https://" + authority + b"/v1/ci/fixture"
    jwks = json.dumps({"keys": [{"kty": "RSA", "n": b64(bytes([0xE3]) * 256),
                                 "e": "AQAB", "kid": "fixture", "alg": "RS256", "use": "sig"}]}, indent=2).encode() + b"\n"
    revision = "b" * 40
    enrolled = {"sub": "repo:owner/repo:environment:release", "repository_id": "123",
                "repository_owner_id": "456", "environment": "release",
                "caller_workflow": "owner/repo/.github/workflows/release.yml",
                "job_workflow_ref": "owner/automation/.github/workflows/stage.yml@" + revision,
                "job_workflow_sha": revision, "key": b64(bytes(2592))}
    settings = {"profile": "github-actions-v1", "registry": "fixture",
                "origin": "https://" + authority.decode(), "jwks_pin": pin(jwks), "packages": {"demo": enrolled}}
    formatted = json.dumps(settings, indent=2).encode() + b"\n"
    canonical = json.dumps(settings, sort_keys=True, separators=(",", ":")).encode()
    key = b"C" * 32

    with TemporaryDirectory() as temporary:
        root = Path(temporary)
        (root / "config").write_bytes(formatted)
        (root / "keys").write_bytes(jwks)
        (root / "nonce").write_bytes(key)
        (root / "nonce").chmod(0o600)

        def configure(config_pin):
            with (root / "config").open("rb") as config, (root / "keys").open("rb") as keys:
                command = [configuration, "--config-fd", str(config.fileno()), "--jwks-fd", str(keys.fileno()), "--", config_pin]
                return subprocess.run(command, pass_fds=(config.fileno(), keys.fileno()), env={}, capture_output=True, timeout=5)

        checked = configure(pin(formatted))
        expected = b"\n".join((b"valid configuration", authority, audience, canonical, jwks))
        assert (checked.returncode, checked.stdout, checked.stderr) == (0, expected, b""), checked
        refused = configure(pin(b"stale"))
        assert refused.returncode and refused.stdout == b"refused configuration pin\n", refused
        (root / "keys").write_bytes(jwks + b" ")
        refused = configure(pin(formatted))
        assert refused.returncode and refused.stdout == b"refused key pin\n", refused

        (root / "boot").write_bytes(checked.stdout)
        token = b"fixture.enterprise.token"
        nonce = b"A" * 43 + b".1796622488." + b"B" * 64
        proof = b"C" * 6170
        payload = bytes(range(256)) * 4096
        digest = pin(payload).encode()
        fields = [token, nonce, b"demo", digest, proof]

        def transaction(data, size=None):
            size = len(data) if size is None else size
            with (root / "boot").open("rb") as boot:
                command = [frame, "--snapshot-fd", str(boot.fileno())]
                return subprocess.run(command, pass_fds=(boot.fileno(),), env={}, capture_output=True,
                                      input=size.to_bytes(4, "big") + data, timeout=5)

        framed = transaction(b"C")
        assert (framed.returncode, framed.stdout, framed.stderr) == (0, b"C", b""), framed

        for route, body in ((b"S", payload), (b"R", b"")):
            framed = transaction(b"\n".join([route, *fields, body]))
            assert framed.returncode == 0 and not framed.stderr, framed.stderr
            assert framed.stdout[:1] == route
            limit = 4 + int.from_bytes(framed.stdout[1:4], "big")
            header = {"body_size": len(body), "digest": digest.decode(), "keys": jwks.decode(),
                      "nonce": nonce.decode(), "origin": settings["origin"], "package": "demo",
                      "packages": settings["packages"], "proof": proof.decode(), "registry": settings["registry"],
                      "route": "/v1/ci/stage" if route == b"S" else "/v1/ci/receipt", "token": token.decode()}
            assert framed.stdout[4:limit] == json.dumps(header, sort_keys=True, separators=(",", ":")).encode()
            assert framed.stdout[limit:] == body

        request = b"\n".join([b"R", *fields, b""])
        cases = (transaction(request + b"\0"), transaction(request, len(request) - 1),
                 transaction(request.replace(token, b'bad".token.signature')))
        for refused in cases:
            assert refused.returncode and refused.stdout == b"\1", refused
        (root / "boot").write_bytes(b"invalid boot snapshot\n")
        refused = transaction(request)
        assert refused.returncode and refused.stdout == b"\2", refused

        previous = None
        for _ in range(2):
            now = int(time.time())
            with (root / "nonce").open("rb") as source:
                command = [challenge, "--nonce-key-fd", str(source.fileno()), "--", audience.decode()]
                result = subprocess.run(command, pass_fds=(source.fileno(),), env={}, capture_output=True, timeout=5)
            assert result.returncode == 0 and not result.stderr, result
            nonce = json.loads(result.stdout[1:])["nonce"].encode()
            assert result.stdout == b'\0{"nonce":"' + nonce + b'"}'
            entropy, expires, tag = nonce.split(b".")
            assert len(urlsafe_b64decode(entropy + b"=")) == 32 and entropy != previous
            previous = entropy
            assert now + 60 <= int(expires) <= int(time.time()) + 60
            authenticated = b"\0".join((b"coven-ci-challenge-1", audience, entropy + b"." + expires))
            assert hmac.compare_digest(urlsafe_b64decode(tag), hmac.digest(key, authenticated, "sha384"))
    print("Native CI matched boot pins, transaction framing, exact body bytes and authenticated challenges")


if __name__ == "__main__":
    verify(*[str(Path(argument).resolve()) for argument in sys.argv[1:]])
