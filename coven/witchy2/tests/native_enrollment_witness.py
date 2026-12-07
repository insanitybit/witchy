"""Exercise native enrollment with independently signed WebAuthn assertions."""

from base64 import urlsafe_b64encode
from hashlib import sha256, sha384
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric import ec


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode("ascii")


def pin(value):
    return "sha384:" + sha384(value).hexdigest()


def b64(raw):
    return urlsafe_b64encode(raw).rstrip(b"=").decode("ascii")


def cose(key):
    point = key.public_key().public_numbers()
    return b64(bytes.fromhex("a5010203262001215820") + point.x.to_bytes(32, "big") +
               bytes.fromhex("225820") + point.y.to_bytes(32, "big"))


def check(coven):
    host = "review.example.test"
    origin = "https://" + host + ":8443"
    old_id, other_id, new_id = map(b64, (b"retired maintainer", b"another maintainer", b"new maintainer"))
    signing_key = ec.generate_private_key(ec.SECP256R1())
    key = cose(signing_key)
    old = {"packages": ["alpha", "sample"], "public_key": cose(ec.generate_private_key(ec.SECP256R1()))}
    other = {"packages": ["other"], "public_key": cose(ec.generate_private_key(ec.SECP256R1()))}
    policy = {"registry": "fixture", "origin": origin, "revision": 1,
              "credentials": {old_id: old, other_id: other}}

    with TemporaryDirectory() as temporary:
        root = Path(temporary).resolve()
        scratch = root / "work"
        scratch.mkdir()
        staging = root / "private staging"
        policy_file = root / "maintainers"
        policy_file.write_bytes(canonical(policy))
        response_file = root / "signed enrollment"

        def launch(*args):
            return subprocess.run([coven, "release", *args, "--staging-dir", staging],
                                  env={"TMPDIR": str(scratch)}, capture_output=True, timeout=12)

        def succeeded(*args):
            result = launch(*args)
            assert result.returncode == 0 and not result.stderr, result
            record = json.loads(result.stdout)
            assert result.stdout == canonical(record) + b"\n"
            return record

        def denied(substring, *args):
            result = launch(*args)
            assert result.returncode and not result.stdout and substring in result.stderr, result

        assert succeeded("set-policy", policy_file) == {"digest": pin(canonical(policy)), "revision": 1}
        with sqlite3.connect(staging / "coven-staging.sqlite3") as database:
            database.execute("INSERT INTO counters VALUES (?, ?, 4)", (old_id, old["public_key"]))
        provisional = succeeded("enroll-start", "--package", "sample", "--package", "alpha", "--package=sample")
        assert provisional["packages"] == ["alpha", "sample"] and provisional["replace"] == ""
        denied(b"existing package scope", "enroll-start", "--package", "other", "--replace", old_id)
        denied(b"invalid enrollment package name", "enroll-start", "--package", "bad\nother")
        before = int(time.time())
        issued = succeeded("enroll-start", "--package", "sample", "--package", "alpha", "--replace", old_id)
        token, expires = issued["challenge"], issued["expires"]
        assert before + 300 <= expires <= int(time.time()) + 300
        assert issued == {"challenge": token, "expires": expires, "format": "coven-enrollment-1",
                          "origin": origin, "registry": "fixture", "packages": ["alpha", "sample"],
                          "replace": old_id, "url": origin + "/enroll"}

        client = canonical({"type": "webauthn.get", "challenge": token, "origin": origin})
        auth = sha256(host.encode()).digest() + b"\x05" + (6).to_bytes(4, "big")
        signature = signing_key.sign(auth + sha256(client).digest(), ec.ECDSA(hashes.SHA256()))
        response = {"format": issued["format"], "challenge": token, "public_key": key, "assertion": {
            "id": new_id, "rawId": new_id, "type": "public-key", "response": {
                "authenticatorData": b64(auth), "clientDataJSON": b64(client), "signature": b64(signature)}}}
        response_file.write_bytes(canonical(response | {"public_key": other["public_key"]}))
        denied(b"fresh credential ID and public key", "enroll-finish", response_file)
        response_file.write_bytes(canonical(response))
        with sqlite3.connect(staging / "coven-staging.sqlite3") as database:
            database.execute("UPDATE challenges SET expires=0 WHERE challenge=?", (token,))
        denied(b"expired", "enroll-finish", response_file)
        with sqlite3.connect(staging / "coven-staging.sqlite3") as database:
            assert database.execute("SELECT document FROM policy").fetchone() == (canonical(policy),)
            database.execute("UPDATE challenges SET expires=? WHERE challenge=?", (expires, token))
        next_policy = policy | {"revision": 2, "credentials": {new_id: {"packages": old["packages"], "public_key": key}, other_id: other}}
        assert succeeded("enroll-finish", response_file) == {"credential": new_id, "digest": pin(canonical(next_policy)),
                                                            "policy": next_policy, "revision": 2}
        denied(b"unknown", "enroll-finish", response_file)
        with sqlite3.connect(staging / "coven-staging.sqlite3") as database:
            assert database.execute("SELECT document FROM policy").fetchone() == (canonical(next_policy),)
            assert database.execute("SELECT credential, count FROM counters ORDER BY count").fetchall() == [(old_id, 4), (new_id, 6)]
        assert not list(scratch.iterdir())
    print("Native enrollment verified exact scope and receipt, credential replacement, signed counters, expiry, and replay refusal")


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve())
