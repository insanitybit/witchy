"""Exercise the native TUF HTTPS download worker against a local TLS peer."""

from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import socket
import ssl
import subprocess
import sys
from tempfile import TemporaryDirectory


HERE = Path(__file__).resolve().parents[1]
LIMIT = 2 << 20
PACKAGE_PATH = "/targets/lib/1.0.0"


def test_certificates(work):
    def openssl(*args):
        subprocess.run(["/usr/bin/openssl", *args], cwd=work, capture_output=True, check=True)

    (work / "extensions").write_text(
        "[root]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\n"
        "subjectKeyIdentifier=hash\n[leaf]\nsubjectAltName=DNS:localhost\n"
        "basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\n"
        "extendedKeyUsage=serverAuth\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid:always\n"
    )
    openssl("ecparam", "-name", "secp384r1", "-genkey", "-noout", "-out", "ca.key")
    openssl("req", "-new", "-key", "ca.key", "-subj", "/CN=Coven test root", "-out", "ca.csr")
    openssl("x509", "-req", "-in", "ca.csr", "-signkey", "ca.key", "-extfile", "extensions",
            "-extensions", "root", "-days", "1", "-sha384", "-out", "ca.pem")
    openssl("ecparam", "-name", "secp384r1", "-genkey", "-noout", "-out", "leaf.key")
    openssl("req", "-new", "-key", "leaf.key", "-subj", "/CN=localhost", "-out", "leaf.csr")
    openssl("x509", "-req", "-in", "leaf.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial",
            "-extfile", "extensions", "-extensions", "leaf", "-days", "1", "-sha384", "-out", "leaf.pem")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.minimum_version = ssl.TLSVersion.TLSv1_3
    context.set_ecdh_curve("secp384r1")
    context.set_alpn_protocols(["http/1.1"])
    context.load_cert_chain(work / "leaf.pem", work / "leaf.key")
    return context


def exercise(compiler, work, signed_fixture=None):
    context = test_certificates(work)
    with (
        socket.create_server(("127.0.0.1", 0)) as listener,
        socket.create_server(("127.0.0.1", 0)) as other,
        ThreadPoolExecutor(max_workers=1) as workers,
    ):
        for server in (listener, other):
            server.settimeout(5)
        endpoint = f"localhost:{listener.getsockname()[1]}"
        other_endpoint = f"localhost:{other.getsockname()[1]}"
        manifest = (HERE / "tuf_get.native.grants.toml").read_text()

        def build(name, grants):
            path = work / f"{name}.toml"
            path.write_text(grants)
            binary = work / name
            subprocess.run([compiler, "build", HERE / "tuf_get.wy", "-o", binary,
                            "--target=native", f"--manifest={path}"], check=True, timeout=120)
            return binary

        downloader = build("download", manifest)
        default = build("default", manifest.replace("write-file-bytes = 2097152\n", ""))
        destination = work / "sealed"

        def respond(server, address, body, status, early_close):
            connection, _ = server.accept()
            with connection:
                connection.settimeout(5)
                with context.wrap_socket(connection, server_side=True) as tls:
                    assert tls.version() == "TLSv1.3" and tls.selected_alpn_protocol() == "http/1.1"
                    request = bytearray()
                    while not request.endswith(b"\r\n\r\n"):
                        part = tls.recv(256)
                        assert part and len(request) + len(part) < 4096
                        request.extend(part)
                    assert request.startswith(f"GET {PACKAGE_PATH} HTTP/1.1\r\nHost: {address}\r\n".encode())
                    tls.sendall(f"HTTP/1.1 {status}\r\nContent-Length: {len(body)}\r\n\r\n".encode())
                    try:
                        tls.sendall(body)
                    except (ssl.SSLEOFError, BrokenPipeError, ConnectionResetError):
                        if early_close:
                            return
                        raise
                    try:
                        tls.unwrap().close()
                    except (ssl.SSLEOFError, ConnectionResetError):
                        pass

        def run(binary, request, endpoint_args):
            return subprocess.run([binary, "--ca-file", work / "ca.pem", "--destination-file", destination,
                                   *endpoint_args],
                                  input=json.dumps(request, separators=(",", ":")).encode() + b"\n",
                                  env={}, capture_output=True, timeout=16)

        def download(binary, body, length, status="200 OK", early_close=False, server=listener):
            address = f"localhost:{server.getsockname()[1]}"
            peer = workers.submit(respond, server, address, body, status, early_close)
            result = run(binary, {"origin": f"https://{address}", "path": PACKAGE_PATH, "length": length},
                         ["--mirror-endpoint", address])
            try:
                peer.result(timeout=6)
            except (OSError, AssertionError) as error:
                raise AssertionError(result) from error
            assert result.returncode == 0 and not result.stderr, result
            return result.stdout

        large = bytes(range(256)) * (LIMIT // 256)
        off_grant = {"origin": f"https://{other_endpoint}", "path": PACKAGE_PATH, "length": 1}
        for arguments in ([], ["--mirror-endpoint", "localhost"], ["--mirror-endpoint", "localhost:0"],
                          ["--mirror-endpoint", f"https://{endpoint}"],
                          ["--mirror-endpoint", f"{endpoint},{other_endpoint}"],
                          ["--mirror-endpoint", endpoint, "--mirror-endpoint", other_endpoint]):
            rejected = run(downloader, off_grant, arguments)
            assert rejected.returncode == 2 and not rejected.stdout, rejected
        rejected = run(downloader, off_grant, [f"--mirror-endpoint={endpoint}"])
        assert (rejected.returncode, rejected.stdout, rejected.stderr) == (0, b"refused 2\n", b""), rejected
        other.setblocking(False)
        try:
            try:
                connection, _ = other.accept()
            except BlockingIOError:
                pass
            else:
                connection.close()
                raise AssertionError("a request dialed a mirror outside the launch grant")
        finally:
            other.settimeout(5)
        assert not destination.exists()
        request = {"origin": f"https://{endpoint}", "path": PACKAGE_PATH, "length": 1,
                   "ca_pin": "sha384:" + "0" * 96}
        rejected = run(downloader, request, ["--mirror-endpoint", endpoint])
        assert (rejected.returncode, rejected.stdout, rejected.stderr) == (0, b"refused 7\n", b""), rejected
        assert not destination.exists()
        assert download(default, large, LIMIT, early_close=True) == b"refused 6\n"
        assert not destination.exists()
        assert download(downloader, b"short", 6).startswith(b"refused ")
        assert not destination.exists()
        assert download(downloader, b"", 1, "404 Not Found") == b"refused 404\n"
        assert not destination.exists()
        assert download(downloader, large, LIMIT) == b"ok\n"
        assert destination.read_bytes() == large
        assert download(downloader, b"replacement", 11) == b"refused 6\n"
        assert destination.read_bytes() == large
        destination.unlink()
        assert download(downloader, b"second mirror", 13, server=other) == b"ok\n"
        assert destination.read_bytes() == b"second mirror"
        if signed_fixture is not None:
            destination.unlink()
            sealed = (signed_fixture / "target").read_bytes()
            assert download(downloader, sealed, len(sealed)) == b"ok\n"
            extractor = work / "extract"
            subprocess.run([compiler, "build", HERE / "tuf_extract.wy", "-o", extractor, "--target=native",
                            f"--manifest={HERE / 'tuf_extract.native.grants.toml'}"], check=True, timeout=120)
            package = work / "package"
            extracted = subprocess.run(
                [extractor, "--target-file", destination, "--destination-file", package],
                input=(signed_fixture / "request").read_bytes(), env={}, capture_output=True, timeout=15,
            )
            assert extracted.returncode == 0 and not extracted.stderr, extracted
            assert extracted.stdout == (signed_fixture / "expected").read_bytes(), extracted
            assert package.read_bytes() == (signed_fixture / "payload").read_bytes()
            print("Verified and extracted the signed release fetched over native HTTPS")
    print("Native TLS 1.3 download preserved the exact 2 MiB output and refused partial or replacement writes")


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3):
        raise SystemExit("usage: native_download_witness.py WITCHYC [SIGNED_FIXTURE]")
    if not ssl.HAS_TLSv1_3:
        raise SystemExit("the download witness needs Python TLS 1.3 support")
    fixture = Path(sys.argv[2]).resolve() if len(sys.argv) == 3 else None
    with TemporaryDirectory(prefix="coven-native-download-") as directory:
        exercise(Path(sys.argv[1]).resolve(), Path(directory).resolve(), fixture)
