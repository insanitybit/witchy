"""Verify the native browser request workers and their real SQLite transactions."""

from hashlib import sha256, sha384
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory

from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric import ec
from native_review_commands_witness import b64, canonical


def exercise(coven, workers, framer, root):
    stage = root / "staging"
    spool = root / "spool"
    spool.mkdir(mode=0o700)
    database = stage / "coven-staging.sqlite3"
    host = "release.example.test"
    origin = "https://" + host + ":8443"
    credential = b64(b"browser fixture credential")
    key = ec.generate_private_key(ec.SECP256R1())
    point = key.public_key().public_numbers()
    encoded = bytes.fromhex("a5010203262001215820") + point.x.to_bytes(32, "big")
    encoded += bytes.fromhex("225820") + point.y.to_bytes(32, "big")
    policy = {"origin": origin, "registry": "fixture", "revision": 1,
              "credentials": {credential: {"packages": ["lib"], "public_key": b64(encoded)}}}

    def call(*args, data=b""):
        return subprocess.run(args, input=data, env={"TMPDIR": str(root)}, capture_output=True, timeout=10)

    def success(result):
        assert result.returncode == 0 and not result.stderr, result
        return result.stdout

    def transaction(worker, data):
        return success(call(workers / worker, "--database", database, data=data))

    def frame(operation, document):
        packet = bytes([operation]) + canonical(document)
        return call(framer, "--spool", spool, "--", "frame", data=len(packet).to_bytes(4, "big") + packet)

    def prepare(route, operation, document):
        wire = success(frame(operation, document))
        code, action = wire.split(b"\n", 1)
        assert code == route and action == canonical(document), wire
        (spool / "action").write_bytes(action)

    def phase(name):
        return success(call(framer, "--spool", spool, "--", name))

    def issued(reference):
        prepare(b"C", 3, {"digest": reference})
        (spool / "policy").write_bytes(transaction("review-challenge-policy", b'{"mode":"challenge-policy"}\n'))
        (spool / "transaction").write_bytes(transaction("review-read-challenge", phase("issue-request")))
        wire = phase("challenge-result")
        response = json.loads(wire[1:])
        token = response["publicKey"]["challenge"]
        assert wire == b"\0" + canonical({"publicKey": {"challenge": token, "rpId": host,
                                                        "timeout": 300000, "userVerification": "required"}})
        return token

    def assertion(token, count, claimed_origin=origin):
        client = canonical({"type": "webauthn.get", "origin": claimed_origin, "challenge": token})
        auth = sha256(host.encode()).digest() + b"\x05" + count.to_bytes(4, "big")
        signature = key.sign(auth + sha256(client).digest(), ec.ECDSA(hashes.SHA256()))
        return {"challenge": token, "assertion": {"rawId": credential, "id": credential,
                "type": "public-key", "response": {"clientDataJSON": b64(client),
                "authenticatorData": b64(auth), "signature": b64(signature)}}}

    (root / "policy").write_bytes(canonical(policy))
    success(call(coven, "release", "set-policy", root / "policy", "--staging-dir", stage))
    header = b"witchy-package 1\nname lib\nversion 1.0.0\n\n"
    payload = header + b"\xff" * (1048576 - len(header))
    digest = "sha384:" + sha384(payload).hexdigest()
    (root / "candidate").write_bytes(payload)
    success(call(coven, "stage", root / "candidate", "--staging-dir", stage))
    assert frame(3, {"digest": digest, "extra": True}).returncode != 0
    assert frame(8, {"digest": digest}).returncode != 0
    assert issued("sha384:" + "0" * 96)

    probe = b'{"mode":"provenance-schema"}\n'
    assert transaction("review-provenance-schema", probe) == b"committed\ntrue\n"
    token = issued(digest)
    prepare(b"I", 4, assertion(token, 1))
    with sqlite3.connect(database) as connection:
        connection.execute("ALTER TABLE ci_receipts RENAME TO saved_ci_receipts")
    assert transaction("review-provenance-schema", probe) == b"committed\nfalse\n"
    legacy = transaction("review-legacy-inspection-snapshot", phase("legacy-inspect-snapshot"))
    assert legacy.startswith(b"snapshot\n") and legacy.split(b"\n", 2)[2] == payload
    assert json.loads(legacy.split(b"\n", 2)[1])["provenance"] is None
    with sqlite3.connect(database) as connection:
        connection.execute("ALTER TABLE saved_ci_receipts RENAME TO ci_receipts")
        provenance = {"registry": "fixture", "digest": digest}
        connection.execute("INSERT INTO ci_receipts VALUES (?,?,?,?,?,?)",
                           (digest, "lib", "fixture", "1", "1", canonical(provenance)))
    snapshot = transaction("review-inspection-snapshot", phase("inspect-snapshot"))
    assert snapshot.startswith(b"snapshot\n") and snapshot.split(b"\n", 2)[2] == payload
    assert json.loads(snapshot.split(b"\n", 2)[1])["provenance"] == provenance
    (spool / "snapshot").write_bytes(snapshot)
    reviewed = transaction("review-inspect", phase("inspect-request"))
    assert reviewed.startswith(b"committed\n"), reviewed
    assert transaction("review-inspection-snapshot", phase("inspect-snapshot")).startswith(b"refused\n")
    pending = json.loads(reviewed.split(b"\n", 2)[1])
    assert pending["previous"] is None and pending["envelope"]["intent"]["digest"] == digest
    approval = pending["token"]
    (spool / "transaction").write_bytes(reviewed)
    context = {"approved": False, "digest": digest, "name": "lib", "provenance": provenance,
               "registry": "fixture", "version": "1.0.0", "approval": {
                   "envelope": pending["envelope"], "origin": origin, "publicKey": {
                       "allowCredentials": [{"id": credential, "type": "public-key"}],
                       "challenge": approval, "rpId": host, "timeout": 300000,
                       "userVerification": "required"}}}
    formatted = phase("inspection-result")
    assert formatted == canonical(context) + b"\n", (formatted, canonical(context))
    for count, claimed_origin in ((1, origin), (2, "https://wrong.example.test"), (2, origin)):
        prepare(b"A", 5, assertion(approval, count, claimed_origin))
        (spool / "snapshot").write_bytes(transaction("review-snapshot", phase("approve-snapshot")))
        result = transaction("review-commit", phase("approve-request"))
        if count == 2 and claimed_origin == origin:
            assert result.startswith(b"committed\n"), result
        else:
            assert not result.startswith(b"committed\n"), result
    (spool / "transaction").write_bytes(result)
    assert phase("approval-result") == b"\0" + canonical({"digest": digest})
    assert transaction("review-snapshot", phase("approve-snapshot")).startswith(b"refused\n")
    token = issued(digest)
    prepare(b"I", 4, assertion(token, 3))
    (spool / "snapshot").write_bytes(transaction("review-inspection-snapshot", phase("inspect-snapshot")))
    (spool / "transaction").write_bytes(transaction("review-inspect", phase("inspect-request")))
    assert phase("inspection-result") == canonical(context | {"approved": True, "approval": None}) + b"\n"
    with sqlite3.connect(database) as connection:
        assert connection.execute("SELECT count FROM counters").fetchall() == [(3,)]
        assert connection.execute("SELECT digest FROM approvals").fetchall() == [(digest,)]
    print("Native browser workers verified inspection, provenance, approval and replay refusal")


if __name__ == "__main__":
    if len(sys.argv) != 4:
        raise SystemExit("usage: native_review_browser_witness.py COVEN SQLITE_WORKERS REQUEST_WORKER")
    coven, workers, framer = (Path(value).resolve() for value in sys.argv[1:])
    with TemporaryDirectory(prefix="coven-browser-witness-") as scratch:
        exercise(coven, workers, framer, Path(scratch).resolve())
