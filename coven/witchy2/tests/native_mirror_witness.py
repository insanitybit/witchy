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

if len(sys.argv) != 3:
    raise SystemExit("usage: native_mirror_witness.py MIRROR TLS_CHECK")
if not ssl.HAS_TLSv1_3:
    raise SystemExit("the mirror witness needs a Python TLS client with TLS 1.3 support")

binary = Path(sys.argv[1]).resolve()
verify = Path(sys.argv[2]).resolve()
with tempfile.TemporaryDirectory(prefix="native-mirror-") as name:
    root = Path(name).resolve()
    published = root / "published"
    for relative in ("tls", "metadata"):
        (published / relative).mkdir(parents=True, exist_ok=True)
    stamp = b'{"native":true}\n'
    (published / "metadata/timestamp.json").write_bytes(stamp)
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
    (published / "tls/chain").write_bytes(len(certificate).to_bytes(3, "big") + certificate)
    key_file = root / "key.der"
    key_file.chmod(0o600)
    other_key = root / "other-key.der"
    other_key.chmod(0o600)
    log = root / "server.log"
    sta = published.stat()
    identity = f"{sta.st_dev}:{sta.st_ino}"
    authority_path = published / "tls/authority"
    authority_path.write_text("localhost:8419\n")
    trust = root / "ca.pem"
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
    with key_file.open("rb") as key, log.open("wb") as stderr:
        process = subprocess.Popen([binary, "--published-id", identity, "--key-fd", str(key.fileno())],
                                   env={"PATH": "/nonexistent"}, cwd=root, stderr=stderr,
                                   stdout=subprocess.DEVNULL, pass_fds=(key.fileno(),))
    try:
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
        trusted = ssl.create_default_context(cafile=root / "ca.pem")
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
        print("Native mirror identity preflight, directory binding, verified HTTPS, and refusal cases passed")
    except BaseException:
        print(log.read_text(), file=sys.stderr)
        raise
    finally:
        if process.poll() is None:
            process.terminate()
        process.wait(5)
