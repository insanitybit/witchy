"""Exercise native review commands with a real signed WebAuthn assertion."""

from base64 import urlsafe_b64encode
from hashlib import sha256, sha384
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory

from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric import ec


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode("ascii")


def b64(value):
    return urlsafe_b64encode(value).rstrip(b"=").decode("ascii")


def challenge(envelope):
    return b64(sha384(b"coven release approval 1\0" + canonical(envelope)).digest())


def hyphenated_challenge(staging, envelope, issued):
    # Seed a second pending challenge in the temporary store. Changing the token alone
    # would fail lookup before the command could check the signed assertion.
    for n in range(4096):
        variant = dict(envelope, nonce=b64(n.to_bytes(32, "big")))
        token = challenge(variant)
        if token.startswith("-") and token != issued:
            with sqlite3.connect(staging / "coven-staging.sqlite3") as database:
                database.execute("INSERT INTO challenges (challenge, policy, expires, envelope) "
                                 "SELECT ?, policy, expires, ? FROM challenges WHERE challenge=?",
                                 (token, canonical(variant), issued))
            return token
    raise AssertionError("could not construct a leading-hyphen challenge")


def check(coven):
    host = "release.example.test"
    origin = "https://" + host + ":8443"
    ident = b64(b"local maintainer")
    signing_key = ec.generate_private_key(ec.SECP256R1())
    point = signing_key.public_key().public_numbers()
    public = b64(bytes.fromhex("a5010203262001215820") + point.x.to_bytes(32, "big") +
                 bytes.fromhex("225820") + point.y.to_bytes(32, "big"))
    policy = {"credentials": {ident: {"packages": ["sample"], "public_key": public}},
              "origin": origin, "registry": "fixture", "revision": 1}
    header = b"witchy-package 1\nname sample\nversion 1.0.0\n\npub fn one() -> U64:\n    return 1\n"
    body = header + bytes(1048576 - len(header))
    digest = "sha384:" + sha384(body).hexdigest()

    with TemporaryDirectory() as temporary:
        root = Path(temporary).resolve()
        staging = root / "staging"
        scratch = root / "scratch"
        scratch.mkdir()
        options = ["--staging-dir", staging]
        env = {"TMPDIR": str(scratch)}

        def invoke(*args):
            return subprocess.run([coven, *args], cwd=root, env=env, capture_output=True, timeout=12)

        def call(*args):
            return invoke(*args, *options)

        def result(*args):
            reply = call(*args)
            assert reply.returncode == 0 and not reply.stderr, reply
            return reply.stdout

        def assertion(token, issued_origin, file):
            client = canonical({"type": "webauthn.get", "challenge": token, "origin": issued_origin,
                                "extension": "x" * 18000})
            auth = sha256(host.encode()).digest() + b"\x05" + (1).to_bytes(4, "big")
            signed = signing_key.sign(auth + sha256(client).digest(), ec.ECDSA(hashes.SHA256()))
            data = {"id": ident, "rawId": ident, "type": "public-key", "response": {
                "clientDataJSON": b64(client), "authenticatorData": b64(auth), "signature": b64(signed)}}
            file.write_bytes(canonical(data))
            return data

        (root / "policy").write_bytes(canonical(policy))
        (root / "candidate").write_bytes(body)
        assert json.loads(result("release", "set-policy", root / "policy"))["revision"] == 1
        assert json.loads(result("stage", root / "candidate"))["digest"] == digest
        denied = call("release", "receipt", digest)
        assert denied.returncode and not denied.stdout and b"no maintainer approval" in denied.stderr, denied
        assert result("release", "review-url", digest) == (origin + "/review/" + digest[7:] + "\n").encode()
        pending_wire = result("release", "challenge", digest)
        pending = json.loads(pending_wire)
        envelope = pending["envelope"]
        token = challenge(envelope)
        assert pending_wire == canonical({"envelope": envelope, "origin": origin, "publicKey": {
            "allowCredentials": [{"id": ident, "type": "public-key"}], "challenge": token,
            "rpId": host, "timeout": 300000, "userVerification": "required"}}) + b"\n"
        assert envelope["intent"]["digest"] == digest

        file = root / "-assertion"
        forced = hyphenated_challenge(staging, envelope, token)
        for args in [("--help",), (forced, "-h")]:
            assert b"coven release approve CHALLENGE ASSERTION" in result("release", "approve", *args)
        assertion(forced, "https://unapproved.example.test", file)
        hyphenated = call("release", "approve", forced, file.name)
        assert hyphenated.returncode and not hyphenated.stdout and b"assertion refused" in hyphenated.stderr, hyphenated
        assertion(token, "https://unapproved.example.test", file)
        denied = invoke("release", "approve", *options, "--", token, file.name)
        assert denied.returncode and not denied.stdout and b"assertion refused" in denied.stderr, denied
        approved_assertion = assertion(token, origin, file)
        receipt = result("release", "approve", token, file)
        evidence = json.loads(receipt)
        assert len(receipt) > 16384
        assert evidence["assertion"] == approved_assertion and evidence["envelope"] == envelope
        assert result("release", "receipt", digest) == receipt
        replay = invoke("release", "approve", f"--staging-dir={staging}", token, file)
        assert replay.returncode and not replay.stdout and b"consumed" in replay.stderr, replay
        with sqlite3.connect(staging / "coven-staging.sqlite3") as database:
            assert database.execute("SELECT count FROM counters").fetchall() == [(1,)]
            assert database.execute("SELECT COUNT(*) FROM approvals").fetchone() == (1,)
            database.execute("UPDATE candidates SET payload=? WHERE digest=?", (header, digest))
        damaged = call("release", "receipt", digest)
        assert damaged.returncode and not damaged.stdout and b"staged bytes do not match" in damaged.stderr, damaged
        assert not list(scratch.iterdir())
    print("Native review verified a signed approval, exact receipt, replay refusal, and candidate integrity")


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve())
