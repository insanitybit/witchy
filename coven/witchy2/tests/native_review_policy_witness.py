"""Verify native policy installation, revision checks, and concurrent replacement."""

from base64 import urlsafe_b64encode
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha384
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

from cryptography.hazmat.primitives.asymmetric import ec


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode("ascii")


def b64(value):
    return urlsafe_b64encode(value).rstrip(b"=").decode("ascii")


def public_key():
    point = ec.generate_private_key(ec.SECP256R1()).public_key().public_numbers()
    # CBOR map of COSE EC2, ES256, P-256, x and y.
    wire = bytes.fromhex("a5010203262001215820") + point.x.to_bytes(32, "big")
    return b64(wire + bytes.fromhex("225820") + point.y.to_bytes(32, "big"))


def receipt(document):
    digest = "sha384:" + sha384(canonical(document)).hexdigest()
    return canonical({"digest": digest, "revision": document["revision"]}) + b"\n"


def check(coven):
    ident = b64(b"maintainer")
    key = public_key()
    document = {"registry": "test", "origin": "https://release.example.test", "revision": 1,
                "credentials": {ident: {"public_key": key, "packages": ["sample"]}}}
    with TemporaryDirectory() as temporary:
        root = Path(temporary).resolve()
        staging = root / "staging store"
        scratch = root / "work"
        scratch.mkdir()
        database = staging / "coven-staging.sqlite3"

        def write(name, value):
            file = root / name
            file.write_bytes(json.dumps(value, indent=2).encode() + b"\n")
            return file

        def command(file):
            return [coven, "release", "set-policy", file, "--staging-dir", staging]

        env = {"TMPDIR": str(scratch)}

        def install(file):
            return subprocess.run(command(file), env=env, capture_output=True, timeout=10)

        initial = write("new policy", document)
        for _ in range(2):
            result = install(initial)
            assert (result.returncode, result.stdout, result.stderr) == (0, receipt(document), b""), result
        with sqlite3.connect(database) as store:
            store.execute("INSERT INTO counters VALUES (?, ?, 12)", (ident, key))
            store.execute("INSERT INTO challenges VALUES ('pending', 'current', 10000, X'30')")
            store.execute("INSERT INTO browser_approvals VALUES ('pending', ?)", (ident,))

        bad = write("wrong origin", document | {"origin": "https://other.example.test", "revision": 2})
        refused = install(bad)
        assert refused.returncode and not refused.stdout and b"cannot change" in refused.stderr, refused
        bad = write("replacement key", document | {"revision": 2, "credentials": {
            ident: {"public_key": public_key(), "packages": ["sample"]}}})
        refused = install(bad)
        assert refused.returncode and not refused.stdout and b"new ID" in refused.stderr, refused

        documents = [document | {"revision": 2, "credentials": {
            ident: {"public_key": key, "packages": ["sample", scope]}}} for scope in ("one", "two")]
        files = [write(str(index), change) for index, change in enumerate(documents)]
        with ThreadPoolExecutor(max_workers=2) as pool:
            results = list(pool.map(install, files))
        winning = []
        for result, change in zip(results, documents):
            if result.returncode:
                assert not result.stdout and b"revision must increase" in result.stderr, result
            else:
                assert result.stdout == receipt(change)
                winning.append(canonical(change))
        assert len(winning) == 1, results
        with sqlite3.connect(database) as store:
            assert store.execute("SELECT document FROM policy").fetchone() == (winning[0],)
            assert store.execute("SELECT count FROM counters").fetchone() == (12,)
            assert store.execute("SELECT COUNT(*) FROM challenges").fetchone() == (0,)
            assert store.execute("SELECT COUNT(*) FROM browser_approvals").fetchone() == (0,)
        linked = root / "linked policy"
        linked.symlink_to(initial)
        refused = install(linked)
        assert refused.returncode and not refused.stdout, refused
        saved = database.read_bytes()
        with sqlite3.connect(database) as writer:
            writer.execute("BEGIN IMMEDIATE")
            with subprocess.Popen(command(initial), env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as pending:
                try:
                    deadline = time.monotonic() + 4
                    while not list(scratch.glob("coven-review-policy.*/provision")):
                        assert pending.poll() is None and time.monotonic() < deadline
                        time.sleep(0.01)
                    pending.terminate()
                    out, err = pending.communicate(timeout=4)
                    assert pending.returncode == 143 and not out, (pending.returncode, out, err)
                finally:
                    if pending.poll() is None:
                        pending.kill()
        assert database.read_bytes() == saved
        assert not list(scratch.iterdir())
    print("Native review policy verified exact receipts, revision races, credential binding, and cancellation")


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve())
