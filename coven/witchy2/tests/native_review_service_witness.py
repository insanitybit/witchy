"""Drive the installed native review service over TLS with disposable WebAuthn and TUF state."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from datetime import datetime, timedelta, timezone
import fcntl
from hashlib import sha256
from http.client import HTTPSConnection, RemoteDisconnected
import json
import os
from pathlib import Path
import socket
import sqlite3
import ssl
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from coven_release_review import differences
from native_review_commands_witness import canonical, b64
from witchy_release import digest_of, parse_payload, record


def identity(root):
    key = ec.generate_private_key(ec.SECP384R1())
    name = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, "localhost")])
    now = datetime.now(timezone.utc)
    certificate = (x509.CertificateBuilder().subject_name(name).issuer_name(name).public_key(key.public_key())
                   .serial_number(x509.random_serial_number()).not_valid_before(now - timedelta(minutes=1))
                   .not_valid_after(now + timedelta(minutes=10))
                   .add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
                   .add_extension(x509.KeyUsage(True, False, False, False, False, False, False, False, False),
                                  critical=True)
                   .add_extension(x509.ExtendedKeyUsage([x509.oid.ExtendedKeyUsageOID.SERVER_AUTH]), critical=False)
                   .add_extension(x509.SubjectAlternativeName([x509.DNSName("localhost")]), critical=False)
                   .sign(key, hashes.SHA384()))
    leaf = certificate.public_bytes(serialization.Encoding.DER)
    chain, tls_key = root / "chain", root / "TLS key"
    chain.write_bytes(len(leaf).to_bytes(3, "big") + leaf)
    tls_key.write_bytes(key.private_bytes(serialization.Encoding.DER, serialization.PrivateFormat.PKCS8,
                                          serialization.NoEncryption()))
    tls_key.chmod(0o600)
    return chain, tls_key, ssl.create_default_context(cadata=certificate.public_bytes(serialization.Encoding.PEM).decode())


def exercise(coven, fixture, root, deployment):
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    origin = f"https://localhost:{port}"
    stage, scratch = root / "staging", root / "scratch"
    scratch.mkdir()
    env = {"TMPDIR": str(scratch), "PATH": "/usr/bin:/bin"}
    key = ec.generate_private_key(ec.SECP256R1())
    point = key.public_key().public_numbers()
    encoded = bytes.fromhex("a5010203262001215820") + point.x.to_bytes(32, "big")
    encoded += bytes.fromhex("225820") + point.y.to_bytes(32, "big")
    credential = b64(b"fixture browser reviewer")
    policy = {"origin": origin, "registry": "test", "revision": 1,
              "credentials": {credential: {"packages": ["lib"], "public_key": b64(encoded)}}}
    candidate = record("lib", "1.1.0", {}) + b"pub fn answer() -> U64:\n    return 42\n"
    digest = digest_of(candidate)
    (root / "policy").write_bytes(canonical(policy))
    (root / "candidate").write_bytes(candidate)

    def operator(*args):
        result = subprocess.run([coven, *args, "--staging-dir", stage], env=env,
                                capture_output=True, timeout=12)
        assert result.returncode == 0 and not result.stderr, result
        return result.stdout

    operator("release", "set-policy", root / "policy")
    operator("stage", root / "candidate")
    provenance = {"registry": "test", "digest": digest}
    with sqlite3.connect(stage / "coven-staging.sqlite3") as database:
        database.execute("INSERT INTO ci_receipts VALUES (?, 'lib', 'fixture', '1', '1', ?)",
                         (digest, canonical(provenance)))

    metadata = root / "mirror/metadata"
    targets = root / "mirror/targets/lib"
    metadata.mkdir(parents=True)
    targets.mkdir(parents=True)
    cache = fixture / "cache-2"
    initial, trust = fixture / "root", fixture / "trust"
    target = (fixture / "target").read_bytes()
    root_next = (cache / "root_history/2.root.json").read_bytes()
    stamp = (cache / "timestamp.json").read_bytes()
    snapshot = (cache / "snapshot.json").read_bytes()
    for name, data in (("1.root.json", initial.read_bytes()), ("2.root.json", root_next), ("timestamp.json", stamp),
                       ("2.snapshot.json", snapshot), ("1.targets.json", (cache / "targets.json").read_bytes()),
                       ("2.lib.json", (cache / "lib.json").read_bytes())):
        (metadata / name).write_bytes(data)
    (targets / f"{digest_of(target)[7:]}.1.0.0.coven").write_bytes(target)
    previous = parse_payload((fixture / "payload").read_bytes())
    chain, tls_key, context = identity(root)
    command = [coven, "release", "review-serve"]
    if deployment:
        launcher, pin = deployment
        command = [launcher]
        env["COVEN_REVIEW_EXECUTABLES_PIN"] = pin
    argv = [*command, "--listen", f"127.0.0.1:{port}", "--staging-dir", stage,
            "--mirror", metadata.parent, "--chain", chain, "--tls-key", tls_key,
            "--trust", trust, "--trust-pin", digest_of(trust.read_bytes()),
            "--root", initial, "--root-pin", digest_of(initial.read_bytes())]
    if deployment and launcher.name == "coven-review-native-launch":
        refused = subprocess.run(argv, env=env | {"COVEN_REVIEW_EXECUTABLES_PIN": digest_of(b"wrong inventory")},
                                 capture_output=True, timeout=6)
        assert refused.returncode and b"inventory pin differs" in refused.stderr, refused
        asset = launcher.parent / "coven-review" / "review-web" / "review.css"
        original = asset.read_bytes()
        try:
            asset.write_bytes(original + b" ")
            refused = subprocess.run(argv, env=env, capture_output=True, timeout=6)
            assert refused.returncode and b"asset differs from its pin" in refused.stderr, refused
        finally:
            asset.write_bytes(original)
    bad_pin = subprocess.run([*argv[:-1], digest_of(b"wrong root")], env=env, capture_output=True, timeout=6)
    assert bad_pin.returncode and b"initial root was refused" in bad_pin.stderr, bad_pin
    assert not list(scratch.iterdir()), list(scratch.iterdir())

    def assertion(token, count, claimed_origin=origin):
        client = canonical({"type": "webauthn.get", "origin": claimed_origin, "challenge": token})
        auth = sha256(b"localhost").digest() + b"\x05" + count.to_bytes(4, "big")
        signature = key.sign(auth + sha256(client).digest(), ec.ECDSA(hashes.SHA256()))
        return {"challenge": token, "assertion": {"rawId": credential, "id": credential, "type": "public-key",
                "response": {"clientDataJSON": b64(client), "authenticatorData": b64(auth), "signature": b64(signature)}}}

    def request(path, body=None, status=200, supplied_origin=origin):
        with closing(HTTPSConnection("localhost", port, context=context, timeout=22)) as connection:
            if body is None:
                connection.request("GET", path)
            else:
                connection.request("POST", "/v1/review/" + path, canonical(body),
                                   {"Origin": supplied_origin, "Content-Type": "application/json"})
            response = connection.getresponse()
            received = response.read()
            assert response.status == status, (path, response.status, received[:400])
            return received

    def issue():
        data = json.loads(request("challenge", {"digest": digest}))
        assert "allowCredentials" not in data["publicKey"]
        return data["publicKey"]["challenge"]

    readiness = root / "notify"
    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as notify:
        notify.bind(str(readiness))
        notify.settimeout(12)
        with subprocess.Popen(argv, env=env | {"NOTIFY_SOCKET": str(readiness)}, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as process:
            try:
                assert notify.recv(16) == b"READY=1"
                assert b"View staged candidate" in request("/review/" + digest[7:])
                assets = Path(__file__).resolve().parents[1] / "release_web"
                for asset in ("review.css", "review.mjs", "enroll.mjs"):
                    assert request("/" + asset) == (assets / asset).read_bytes()
                assert b"Enroll a passkey" in request("/enroll")
                request("challenge", {"digest": digest}, 403, "https://wrong.example")
                request("challenge", {"digest": digest, "extra": True}, 403)
                token = issue()
                proof = assertion(token, 1)
                request("approve", proof, 403)
                request("inspect", assertion(token, 1, "https://wrong.example"), 403)
                reviewed = json.loads(request("inspect", proof))
                assert reviewed["provenance"] == provenance
                assert reviewed["digest"] == digest and reviewed["approved"] is False
                assert reviewed["comparison"] == differences(previous, parse_payload(candidate))
                request("inspect", proof, 403)
                approval = reviewed["approval"]["publicKey"]["challenge"]
                request("approve", assertion(approval, 1), 403)
                reply = request("approve", assertion(approval, 2))
                assert reply == canonical({"digest": digest})
                request("approve", assertion(approval, 2), 403)
                assert json.loads(operator("release", "receipt", digest))["envelope"]["intent"]["digest"] == digest
                history = stage / ".review-baseline" / "history"
                checkpoint = f"2\n{digest_of(root_next)}\n{len(stamp)}\n".encode() + stamp + snapshot
                assert history.read_bytes() == checkpoint
                (metadata / "timestamp.json").unlink()
                request("inspect", assertion(issue(), 3), 403)
                assert history.read_bytes() == checkpoint
                (metadata / "timestamp.json").write_bytes(stamp)
                reviewed = json.loads(request("inspect", assertion(issue(), 4)))
                assert reviewed["approved"] and reviewed["approval"] is None
                cancelled = assertion(issue(), 5)
                locked = os.open(history.parent, os.O_RDONLY | os.O_DIRECTORY)
                try:
                    fcntl.flock(locked, fcntl.LOCK_EX)
                    with ThreadPoolExecutor(max_workers=1) as pool:
                        pending = pool.submit(request, "inspect", cancelled)
                        try:
                            deadline = time.monotonic() + 6
                            while True:
                                with closing(sqlite3.connect(stage / "coven-staging.sqlite3")) as database:
                                    if database.execute("SELECT count FROM counters").fetchone() == (5,):
                                        break
                                assert process.poll() is None and time.monotonic() < deadline
                                time.sleep(0.01)
                        finally:
                            process.terminate()
                        try:
                            pending.result(timeout=6)
                        except (ConnectionError, RemoteDisconnected, ssl.SSLError):
                            pass
                        else:
                            raise AssertionError("expected the in-flight review request to be cancelled")
                finally:
                    os.close(locked)
                assert history.read_bytes() == checkpoint
            finally:
                process.terminate()
                output, diagnostics = process.communicate(timeout=7)
                assert process.returncode == 143 and not output, (process.returncode, output, diagnostics)
    assert not list(scratch.iterdir()), list(scratch.iterdir())
    with socket.socket() as closed:
        closed.settimeout(1)
        assert closed.connect_ex(("127.0.0.1", port)) != 0
    print("Installed native review served TLS, verified WebAuthn and exact comparison, refused replay and rollback, and cleaned up")


if __name__ == "__main__":
    if len(sys.argv) not in (3, 5):
        raise SystemExit("usage: native_review_service_witness.py COVEN SIGNED_TUF_FIXTURE [DEPLOYMENT_LAUNCHER INVENTORY_PIN]")
    coven, fixture = (Path(value).resolve() for value in sys.argv[1:3])
    deployment = (Path(sys.argv[3]).resolve(), sys.argv[4]) if len(sys.argv) == 5 else None
    with TemporaryDirectory(prefix="coven-review-service-") as temporary:
        exercise(coven, fixture, Path(temporary).resolve(), deployment)
