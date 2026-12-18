"""Drive the typed HTTPS client against a scripted TLS 1.3 peer over loopback.

    WITCHYC=... WITCHY_WASMTIME_HOST=... python tests/http_client/run.py [--native]

Needs a Python whose `ssl` speaks TLS 1.3 (the repository's test Python does) and an
`openssl` command for the test certificates. The peer serves one origin with a chain to
the trusted root, one with a chain to another root, and one whose certificate names
another host. `client.wy` counts the checks that hold; the peer's log shows what was sent.
"""
import argparse
import json
import os
from pathlib import Path
import socket
import ssl
import subprocess
import tempfile
import threading
import time

HERE = Path(__file__).resolve().parent
ADA = b'{"id":1,"name":"Ada"}'


def openssl(*args, cwd):
    subprocess.run(["openssl", *args], cwd=cwd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def authority(work, name):
    """A P-384 root named `name`: `name.key` and `name.pem`."""
    (work / f"{name}.cnf").write_text(
        "[req]\ndistinguished_name=dn\nx509_extensions=ca\nprompt=no\n[dn]\nCN=Witchy test " + name +
        "\n[ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\n")
    openssl("ecparam", "-name", "secp384r1", "-genkey", "-noout", "-out", f"{name}.key", cwd=work)
    openssl("req", "-x509", "-new", "-key", f"{name}.key", "-sha384", "-days", "7", "-config", f"{name}.cnf",
            "-out", f"{name}.pem", cwd=work)


def leaf(work, name, issuer, host):
    """A P-384 server certificate for `host`, signed by `issuer`."""
    (work / f"{name}.ext").write_text(
        f"subjectAltName=DNS:{host}\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\n"
        "extendedKeyUsage=serverAuth\n")
    openssl("ecparam", "-name", "secp384r1", "-genkey", "-noout", "-out", f"{name}.key", cwd=work)
    openssl("req", "-new", "-key", f"{name}.key", "-subj", f"/CN={host}", "-out", f"{name}.csr", cwd=work)
    openssl("x509", "-req", "-in", f"{name}.csr", "-CA", f"{issuer}.pem", "-CAkey", f"{issuer}.key", "-CAcreateserial",
            "-sha384", "-days", "7", "-extfile", f"{name}.ext", "-out", f"{name}.pem", cwd=work)


class Peer:
    """An HTTPS server on a loopback port that logs each request line."""

    def __init__(self, work, name):
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.minimum_version = ssl.TLSVersion.TLSv1_3
        context.load_cert_chain(work / f"{name}.pem", work / f"{name}.key")
        context.set_alpn_protocols(["http/1.1"])
        context.set_ecdh_curve("secp384r1")
        self.context = context
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.port = self.listener.getsockname()[1]
        self.log = []
        self.lock = threading.Lock()
        threading.Thread(target=self.accept, daemon=True).start()

    def accept(self):
        while True:
            try:
                raw, _ = self.listener.accept()
            except OSError:
                return
            threading.Thread(target=self.serve, args=(raw,), daemon=True).start()

    def serve(self, raw):
        try:
            raw.settimeout(10)
            conn = self.context.wrap_socket(raw, server_side=True)
        except (ssl.SSLError, OSError):
            raw.close()
            return
        try:
            stream = conn.makefile("rb")
            while self.exchange(conn, stream):
                pass
        except (ssl.SSLError, OSError):
            pass
        finally:
            try:
                conn.close()
            except OSError:
                pass

    def answer(self, conn, status, body, kind="application/json", extra=""):
        reason = {200: "OK", 201: "Created", 302: "Found", 307: "Temporary Redirect", 404: "Not Found"}[status]
        head = f"HTTP/1.1 {status} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {len(body)}\r\n{extra}\r\n"
        conn.sendall(head.encode() + body)

    def exchange(self, conn, stream):
        line = stream.readline()
        if not line:
            return False
        method, target, _ = line.decode().split(" ", 2)
        headers = {}
        while (field := stream.readline()) not in (b"\r\n", b""):
            name, _, value = field.decode().partition(":")
            headers[name.strip().lower()] = value.strip()
        body = stream.read(int(headers.get("content-length", "0")))
        with self.lock:
            self.log.append((method, target, headers))
            seen = sum(1 for entry in self.log if entry[1] == target)
        here = f"https://localhost:{self.port}"
        redirects = {
            "/redirect/path": (302, "/users/1"),
            "/redirect/same-origin": (307, f"{here}/users/1"),
            "/redirect/elsewhere": (302, "https://example.test/users/1"),
            "/redirect/plain": (302, f"http://localhost:{self.port}/users/1"),
            "/redirect/slashes": (302, "//example.test/users/1"),
            "/redirect/loop": (302, "/redirect/loop"),
        }
        if target in redirects:
            status, location = redirects[target]
            self.answer(conn, status, b"", extra=f"Location: {location}\r\n")
        elif method == "POST" and target == "/users":
            name = json.loads(body)["name"]
            self.answer(conn, 201, json.dumps({"id": 2, "name": name}, separators=(",", ":")).encode())
        elif target == "/users/1":
            trace = headers.get("x-trace")
            self.answer(conn, 200, ADA, extra=f"X-Saw-Trace: {trace}\r\n" if trace else "")
        elif target.startswith("/users/"):
            self.answer(conn, 404, b'{"error":"no such user"}')
        elif target == "/n":
            self.answer(conn, 200, b"42")
        elif target == "/bad-json":
            self.answer(conn, 200, b'{"id": ')
        elif target == "/wrong-shape":
            self.answer(conn, 200, b'{"id":"one","name":"Ada"}')
        elif target.startswith("/echo/"):
            self.answer(conn, 200, target.encode(), kind="text/plain")
        elif target == "/big":
            self.answer(conn, 200, b"x" * 10000, kind="text/plain")
        elif target == "/until-close":
            conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nall of it")
            conn.unwrap().close()
            return False
        elif target == "/then-close":
            self.answer(conn, 200, b"bye", kind="text/plain")
            time.sleep(0.05)
            conn.unwrap().close()
            return False
        elif target.startswith("/count/"):
            self.answer(conn, 200, str(seen).encode(), kind="text/plain")
        elif target == "/slow":
            time.sleep(2.5)
            self.answer(conn, 200, b"late", kind="text/plain")
        else:
            self.answer(conn, 404, b"{}")
        return True


def launch(program, native, net, roots):
    if native:
        command = [program, "--output", "--allocator", "--clock", "--rand", f"--net={net}", f"--dir={roots}"]
    else:
        command = [os.environ["WITCHY_WASMTIME_HOST"], program, "--output", "--allocator", "--rand", "--clock",
                   f"--dir={roots}", f"--net={net}", "--memory-pages=128", "--module-bytes=2097152",
                   "--fuel=20000000000", "--deadline-ms=30000"]
    return subprocess.run(command, capture_output=True, timeout=30 if native else 60)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--native", action="store_true", help="use the macOS ARM64 native target")
    args = parser.parse_args()
    assert ssl.HAS_TLSv1_3, "this Python's ssl has no TLS 1.3"
    with tempfile.TemporaryDirectory() as temporary:
        # The native launcher takes a directory grant by its canonical path.
        work = Path(temporary).resolve()
        authority(work, "root")
        authority(work, "stranger")
        leaf(work, "good", "root", "localhost")
        leaf(work, "untrusted", "stranger", "localhost")
        leaf(work, "misnamed", "root", "other.test")
        roots = work / "roots"
        roots.mkdir()
        (roots / "root.pem").write_bytes((work / "root.pem").read_bytes())
        good, untrusted, misnamed = Peer(work, "good"), Peer(work, "untrusted"), Peer(work, "misnamed")
        source = work / "client.wy"
        source.write_text((HERE / "client.wy").read_text().replace("MAIN_PORT", str(good.port))
                          .replace("UNTRUSTED_PORT", str(untrusted.port)).replace("MISNAMED_PORT", str(misnamed.port)))
        program = work / ("client" if args.native else "client.wasm")
        target = ["--target=macos-arm64"] if args.native else ["--heap-pages=64"]
        subprocess.run([os.environ["WITCHYC"], "build", source, "-o", program, *target], check=True,
                       stdout=subprocess.DEVNULL, timeout=900)
        net = ",".join(f"localhost:{peer.port}" for peer in (good, untrusted, misnamed))
        done = launch(program, args.native, net, roots)
        expected = b"plain HTTP origin refused\nungranted origin refused\nchecks 30\n"
        assert (done.returncode, done.stdout) == (0, expected), (done.returncode, done.stdout, done.stderr[-600:])
        targets = [target for _, target, _ in good.log]
        # Requests that could not be made were never sent, and the request after a stale
        # connection arrived once.
        assert not any(target.startswith("/never") for target in targets), targets
        assert targets.count("/count/stale") == 1, targets
        short = [headers for _, target, headers in good.log if target == "/n"]
        assert len(short) == 1 and "x-trace" not in short[0] and "content-length" not in short[0], short
        assert "/echo/a%2Fb%3Fc%23d%20e%25..%2F?q=a%2Fb%3Fc%23d%20e%25..%2F" in targets, targets
        # A refused redirect is not followed anywhere, and a refused certificate gets no request.
        assert untrusted.log == [] and misnamed.log == [], (untrusted.log, misnamed.log)
        assert all(headers.get("host") == f"localhost:{good.port}" for _, _, headers in good.log)
        # The public example, with the type it shares with the users service.
        examples = HERE.parents[1] / "examples" / "http"
        (work / "user.wy").write_text((examples / "user.wy").read_text())
        example = work / "fetch-user.wy"
        example.write_text((examples / "fetch-user.wy").read_text().replace("localhost:8443", f"localhost:{good.port}"))
        program = work / ("fetch-user" if args.native else "fetch-user.wasm")
        subprocess.run([os.environ["WITCHYC"], "build", example, "-o", program, *target], check=True,
                       stdout=subprocess.DEVNULL, timeout=900)
        done = launch(program, args.native, f"localhost:{good.port}", roots)
        expected = b"user #1 Ada\nuser 99: the service answered 404\n"
        assert (done.returncode, done.stdout) == (0, expected), (done.returncode, done.stdout, done.stderr[-600:])
    print("HTTPS client checks passed")


if __name__ == "__main__":
    main()
