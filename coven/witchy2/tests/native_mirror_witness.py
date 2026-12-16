"""Exercise a built native HTTPS mirror and its identity check with a local test CA."""

import hashlib
import os
from pathlib import Path
import socket
import ssl
import subprocess
import sys
import tempfile
import time
from http.client import HTTPResponse


def provision_chain(bundle, root, chain, expected, key_file, other_key):
    entry = bundle / "opt/coven/libexec/coven-tls-prepare"
    pins = dict(line.split("=", 1) for line in (bundle / "pins/tls.env").read_text().splitlines())
    environment = dict(pins, PATH="/usr/bin:/bin", TMPDIR=str(root))

    def prepare(origin, pem, key, env=environment):
        return subprocess.run(
            ["/bin/sh", "-ec", 'key=$1; shift; exec "$@" 3< "$key"', "fixture", key,
             entry, origin, root / "ca.pem", pem, chain],
            env=env, cwd=root, capture_output=True, timeout=10,
        )

    leaf = root / "leaf.pem"
    malformed = root / "malformed.pem"
    malformed.write_bytes(b"\xff")
    local_origin = "https://localhost:8419"
    for origin, pem, key in (
        ("https://wrong.invalid:8419", leaf, key_file),
        (local_origin, leaf, other_key),
        (local_origin, malformed, key_file),
    ):
        rejected = prepare(origin, pem, key)
        assert rejected.returncode and b"refused TLS identity" in rejected.stderr, rejected
        assert not chain.exists()
    for pin in ("COVEN_TLS_VERIFY_PIN", "COVEN_TLS_PUBLISH_PIN"):
        wrong_pin = dict(environment, **{pin: "sha384:" + "0" * 96})
        rejected = prepare(local_origin, leaf, key_file, wrong_pin)
        assert rejected.returncode and b"executable pin differs" in rejected.stderr, rejected
        assert not chain.exists()
    accepted = prepare(local_origin, leaf, key_file)
    assert accepted.returncode == 0 and not accepted.stdout, accepted
    assert chain.read_bytes() == expected
    original = chain.stat()
    collision = prepare(local_origin, leaf, key_file)
    assert collision.returncode and chain.read_bytes() == expected, collision
    assert chain.stat().st_ino == original.st_ino
    assert not list(root.glob("tmp.*")), "the TLS provisioning launcher left staging files"


bundle = None
notify = sys.argv[-1] == "--systemd-notify"
arguments = sys.argv[1:-1] if notify else sys.argv[1:]
if len(arguments) == 2 and arguments[0] == "--bundle":
    bundle = Path(arguments[1]).resolve()
    libexec = bundle / "opt/coven/libexec"
    binary = libexec / "coven-mirror"
    verify = libexec / "coven-mirror-tls-check"
elif len(arguments) == 2 and not notify:
    binary = Path(arguments[0]).resolve()
    verify = Path(arguments[1]).resolve()
else:
    raise SystemExit("usage: native_mirror_witness.py MIRROR TLS_CHECK | --bundle EXTRACTED_BUNDLE [--systemd-notify]")
if not ssl.HAS_TLSv1_3:
    raise SystemExit("the mirror witness needs a Python TLS client with TLS 1.3 support")

with tempfile.TemporaryDirectory(prefix="native-mirror-") as name:
    root = Path(name).resolve()
    published = root / "published"
    for relative in ("tls", "metadata"):
        (published / relative).mkdir(parents=True, exist_ok=True)
    stamp = b'{"native":true}\n'
    (published / "metadata/timestamp.json").write_bytes(stamp)
    source = Path(__file__).resolve().parents[1] / "web"
    catalog = b"<!doctype html><title>Disposable Coven catalog</title>\n"
    web_assets = published / "web/assets"
    web_assets.mkdir(parents=True)
    assets = {
        "/": catalog,
        "/coven.css": b"body {}\n",
        "/filter.wasm": b"\0asm",
        "/glamour-frame.html": (source / "glamour-frame.html").read_bytes(),
        "/glamour-browser.mjs": (source / "glamour-browser.mjs").read_bytes(),
        "/glamour-worker.mjs": (source / "glamour-worker.mjs").read_bytes(),
    }
    rows = []
    for route, content in sorted(assets.items()):
        digest = hashlib.sha384(content).hexdigest()
        (web_assets / digest).write_bytes(content)
        rows.append(f"{route} {digest}\n")
    (published / "web/routes").write_text(
        f"coven-web-https-4\n{hashlib.sha384(stamp).hexdigest()}\n"
        f"{hashlib.sha384(''.join(rows).encode()).hexdigest()}\n" + "".join(rows)
    )
    conf = root / "leaf.conf"
    conf.write_text("[v3_leaf]\nsubjectAltName=DNS:localhost\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid:always\n")
    (root / "ca.conf").write_text("[req]\ndistinguished_name=dn\n[dn]\n[v3_ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\n")
    def openssl(*arguments):
        completed = subprocess.run(["/usr/bin/openssl", *arguments], cwd=root, capture_output=True)
        if completed.returncode:
            raise RuntimeError(completed.stderr.decode(errors="replace"))
    openssl("ecparam", "-name", "secp384r1", "-genkey", "-noout", "-out", "ca.key")
    openssl("req", "-new", "-x509", "-key", "ca.key", "-sha384", "-days", "1", "-subj", "/CN=Coven test root", "-config", "ca.conf", "-extensions", "v3_ca", "-out", "ca.pem")
    openssl("ecparam", "-name", "secp384r1", "-genkey", "-noout", "-out", "leaf.key")
    openssl("req", "-new", "-key", "leaf.key", "-subj", "/CN=localhost", "-out", "leaf.csr")
    openssl("x509", "-req", "-in", "leaf.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial",
            "-extfile", "leaf.conf", "-extensions", "v3_leaf", "-days", "1", "-sha384", "-out", "leaf.pem")
    openssl("x509", "-in", "leaf.pem", "-outform", "DER", "-out", "leaf.der")
    openssl("pkcs8", "-topk8", "-nocrypt", "-in", "leaf.key", "-outform", "DER", "-out", "key.der")
    openssl("pkcs8", "-topk8", "-nocrypt", "-in", "ca.key", "-outform", "DER", "-out", "other-key.der")
    certificate = (root / "leaf.der").read_bytes()
    framed = len(certificate).to_bytes(3, "big") + certificate
    chain = published / "tls/chain"
    key_file = root / "key.der"
    key_file.chmod(0o600)
    other_key = root / "other-key.der"
    other_key.chmod(0o600)
    if bundle is None:
        chain.write_bytes(framed)
    else:
        provision_chain(bundle, root, chain, framed, key_file, other_key)
    log = root / "server.log"
    sta = published.stat()
    identity = f"{sta.st_dev}:{sta.st_ino}"
    authority_path = published / "tls/authority"
    authority_path.write_text("localhost:8419\n")
    trust = root / "ca.pem"
    notification = None
    def check_identity(authority, wanted, published_id=identity, signer=key_file):
        authority_path.write_text(authority + "\n")
        with signer.open("rb") as key, trust.open("rb") as ca:
            result = subprocess.run([verify, "--published-id", published_id,
                                     "--ca-fd", str(ca.fileno()), "--key-fd", str(key.fileno())],
                                    env={"PATH": "/nonexistent"}, cwd=root,
                                    pass_fds=(key.fileno(), ca.fileno()), capture_output=True, timeout=8)
        if wanted is None:
            assert result.returncode == 2 and not result.stdout, result
        else:
            assert result.returncode == 0 and result.stdout == wanted, result
    check_identity("wrong.invalid:8419", b"refused\n")
    check_identity("localhost:8419", b"refused\n", signer=other_key)
    check_identity("localhost:8419", None, f"{sta.st_dev}:{sta.st_ino + 1}")
    check_identity("localhost:8419", b"verified\n" + hashlib.sha384(trust.read_bytes()).digest())
    if bundle is None:
        with key_file.open("rb") as key, log.open("wb") as stderr:
            process = subprocess.Popen([binary, "--binding", "127.0.0.1:8419",
                                        "--published-id", identity, "--key-fd", str(key.fileno())],
                                       env={"PATH": "/nonexistent"}, cwd=root, stderr=stderr,
                                       stdout=subprocess.DEVNULL, pass_fds=(key.fileno(),))
    else:
        credentials = root / "credentials"
        credentials.mkdir(mode=0o700)
        key_file.rename(credentials / "mirror.der")
        trust.rename(credentials / "mirror-ca.pem")
        trust = credentials / "mirror-ca.pem"
        pins = dict(line.split("=", 1) for line in (bundle / "pins/mirror.env").read_text().splitlines())
        ca_pin = "sha384:" + hashlib.sha384(trust.read_bytes()).hexdigest()
        environment = dict(pins, CREDENTIALS_DIRECTORY=str(credentials),
                           COVEN_MIRROR_TLS_CA_PIN=ca_pin, PATH="/usr/bin:/bin", TMPDIR=str(root))
        launch = [libexec / "coven-mirror-native-launch"]
        for key, refusal in (("COVEN_MIRROR_TLS_CA_PIN", b"CA bundle differs"),
                             ("COVEN_MIRROR_EXECUTABLE_PIN", b"executable pin differs")):
            rejected = dict(environment)
            rejected[key] = "sha384:" + "0" * 96
            checked = subprocess.run(launch, cwd=root, env=rejected, capture_output=True, timeout=8)
            assert checked.returncode and not checked.stdout and refusal in checked.stderr, checked
        if notify:
            notification = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
            notification.bind(str(root / "notify"))
            environment["NOTIFY_SOCKET"] = str(root / "notify")
            with socket.socket() as occupied:
                occupied.bind(("127.0.0.1", 8419))
                occupied.listen()
                rejected = subprocess.run(launch, cwd=root, env=environment, capture_output=True, timeout=8)
                assert rejected.returncode and b"could not bind the granted listener" in rejected.stderr, rejected
                notification.settimeout(0.2)
                try:
                    unexpected = notification.recv(4096)
                except TimeoutError:
                    pass
                else:
                    raise AssertionError(f"occupied port reported readiness: {unexpected!r}")
            notification.settimeout(10)
        with log.open("wb") as stderr:
            process = subprocess.Popen(launch, env=environment, cwd=root, stderr=stderr,
                                       stdout=subprocess.DEVNULL)
    try:
        if notification is not None:
            ready = notification.recv(4096)
            assert b"READY=1" in ready.splitlines(), ready
            barrier, descriptors, _, _ = socket.recv_fds(notification, 4096, 1)
            for descriptor in descriptors:
                os.close(descriptor)
            assert b"BARRIER=1" in barrier.splitlines() and len(descriptors) == 1, barrier
        deadline = time.monotonic() + 5
        port = 8419
        while True:
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                    break
            except ConnectionRefusedError:
                assert process.poll() is None and time.monotonic() < deadline, log.read_text()
                time.sleep(0.01)
        authority = f"localhost:{port}"
        (published / "tls/authority").write_text(authority + "\n")
        trusted = ssl.create_default_context(cafile=trust)
        def request(method, path, host=authority):
            with socket.create_connection(("127.0.0.1", port), timeout=5) as raw:
                with trusted.wrap_socket(raw, server_hostname="localhost") as tls:
                    assert tls.version() == "TLSv1.3"
                    tls.sendall(f"{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n".encode())
                    response = HTTPResponse(tls, method=method)
                    response.begin()
                    return response.status, response.read(), response.getheader("Cache-Control"), response.getheader("Content-Length")
        assert request("GET", "/metadata/timestamp.json") == (200, stamp, "no-store", str(len(stamp)))
        assert request("HEAD", "/metadata/timestamp.json") == (200, b"", "no-store", str(len(stamp)))
        assert request("GET", "/metadata/timestamp.json", "other.invalid")[0] == 421
        assert request("POST", "/metadata/timestamp.json")[0] == 405
        assert request("GET", "/metadata/does-not-exist.json")[0] == 404
        if bundle is not None:
            name, checker_pin = (bundle / "pins/probe.env").read_text().strip().split("=")
            assert name == "COVEN_MIRROR_CHECK_EXECUTABLE_PIN"
            checker = [
                libexec / "coven-mirror-check", "--origin", f"https://{authority}",
                "--ca-file", trust, "--ca-pin", ca_pin, "--executable-pin", checker_pin,
            ]
            for route, size in (("timestamp", len(stamp)), ("catalog", len(catalog))):
                expected = f'{{"content_length":{size},"status":200}}\n'.encode()
                checked = subprocess.run(checker + ["--route", route], cwd=root, env=environment,
                                         capture_output=True, timeout=8)
                assert checked.returncode == 0 and checked.stdout == expected, checked
            for argument, message in (
                ("--ca-pin", b"CA bundle does not match its pin"),
                ("--executable-pin", b"executable pin differs"),
            ):
                rejected = subprocess.run(checker + [argument, "sha384:" + "0" * 96], cwd=root,
                                          env=environment, capture_output=True, timeout=8)
                assert rejected.returncode and not rejected.stdout and message in rejected.stderr, rejected
            assert not list(root.glob("coven-mirror-check.*")), "the checker left staging files"
            print("Native bundled checker verified both HEAD routes and refused bad pins")
        print("Native mirror identity preflight, directory binding, verified HTTPS, and refusal cases passed")
    except BaseException:
        print(log.read_text(), file=sys.stderr)
        raise
    finally:
        if notification is not None:
            notification.close()
        if process.poll() is None:
            process.terminate()
        process.wait(5)
    if bundle is not None:
        assert not list(root.glob("tmp.*")), "the launcher left staging files"
    if notification is not None:
        assert process.returncode == 143, process.returncode
        with socket.socket() as client:
            assert client.connect_ex(("127.0.0.1", 8419)) != 0, "the listener survived shutdown"
