"""Fetch an exact signed package through an installed native Coven command."""

from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
from shutil import rmtree, which
import socket
import ssl
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Event

from native_download_witness import test_certificates
from native_selector_witness import pin, wire


def check(client, fixture, work):
    certificates = work / "certificates"
    certificates.mkdir()
    context = test_certificates(certificates)
    ca = certificates / "ca.pem"
    ca_pin = pin(ca.read_bytes())
    root = fixture / "root"
    root_pin = pin(root.read_bytes())
    trust = fixture / "trust"
    trust_pin = pin(trust.read_bytes())
    current = fixture / "cache-2"
    payload = (fixture / "payload").read_bytes()
    bundle = (fixture / "target").read_bytes()
    digest, publisher, _, _ = (fixture / "extraction-expected").read_text().splitlines()
    assert digest == pin(payload)
    target = pin(bundle)
    snapshot = pin((current / "snapshot.json").read_bytes())
    route = f"/targets/lib/{target[7:]}.1.0.0.coven"
    responses = {
        "/metadata/2.root.json": (current / "root_history/2.root.json").read_bytes(),
        "/metadata/timestamp.json": (current / "timestamp.json").read_bytes(),
        "/metadata/2.snapshot.json": (current / "snapshot.json").read_bytes(),
        "/metadata/1.targets.json": (current / "targets.json").read_bytes(),
        "/metadata/2.lib.json": (current / "lib.json").read_bytes(),
        route: bundle,
    }
    path = work / "os-tools"
    path.mkdir()
    for tool in ("dirname", "basename", "realpath", "wc", "tr", "mkdir"):
        installed = which(tool)
        assert installed
        (path / tool).symlink_to(installed)
    state = work / "state"
    legacy_parent = state / "coven/tuf"
    legacy_parent.mkdir(parents=True, mode=0o755)
    output = work / "package"
    environment = {"PATH": str(path), "XDG_STATE_HOME": str(state)}
    stopped = Event()
    stall_target = Event()
    target_started = Event()
    target_closed = Event()
    routes = []

    with socket.create_server(("127.0.0.1", 0)) as listener, ThreadPoolExecutor(max_workers=1) as peer:
        listener.settimeout(0.1)
        authority = f"localhost:{listener.getsockname()[1]}"
        origin = f"https://{authority}"
        cache = state / "coven/tuf" / hashlib.sha256(wire([origin, root_pin])).hexdigest()

        def serve():
            while not stopped.is_set():
                try:
                    connection, _ = listener.accept()
                except TimeoutError:
                    continue
                with connection:
                    connection.settimeout(5)
                    with context.wrap_socket(connection, server_side=True) as tls:
                        assert tls.version() == "TLSv1.3"
                        head = bytearray()
                        while not head.endswith(b"\r\n\r\n"):
                            part = tls.recv(256)
                            assert part and len(head) + len(part) < 4096
                            head.extend(part)
                        request, host, *_ = head.split(b"\r\n")
                        method, resource, protocol = request.decode("ascii").split(" ")
                        assert (method, protocol, host.decode("ascii")) == ("GET", "HTTP/1.1", f"Host: {authority}")
                        routes.append(resource)
                        found = resource in responses
                        status = "200 OK" if found else "404 Not Found"
                        body = responses.get(resource, b"")
                        if resource == route and stall_target.is_set():
                            tls.sendall(f"HTTP/1.1 200 OK\r\nContent-Length: {len(body)}\r\n\r\n".encode() + body[:1])
                            target_started.set()
                            assert not tls.recv(1), "cancelled client kept the target connection open"
                            target_closed.set()
                            continue
                        tls.sendall(f"HTTP/1.1 {status}\r\nContent-Length: {len(body)}\r\n\r\n".encode() + body)
                        try:
                            tls.unwrap().close()
                        except (ssl.SSLEOFError, ConnectionResetError):
                            pass

        def command(expected_source, destination=output):
            argv = [client, "tuf", "fetch", "lib", "1.0.0", "--registry", origin,
                    "--id", "test", "--root", root, "--root-pin", root_pin,
                    "--trust", trust, "--trust-pin", trust_pin, "--ca-file", ca, "--out", destination]
            if expected_source is not None:
                argv += ["--ca-pin", ca_pin, "--expect", expected_source, "--expect-target", target,
                         "--expect-snapshot", snapshot]
            return argv

        def fetch(expected_source):
            return subprocess.run(command(expected_source), env=environment, capture_output=True,
                                  timeout=30, cwd=work)

        running = peer.submit(serve)
        try:
            bad_root = command(digest)
            bad_root[bad_root.index("--root-pin") + 1] = pin(b"wrong bootstrap root")
            rejected = subprocess.run(bad_root, env=environment, capture_output=True,
                                      timeout=10, cwd=work)
            assert rejected.returncode and not rejected.stdout and not routes, rejected
            assert not output.exists() and not cache.exists()
            accepted = fetch(digest)
            assert accepted.returncode == 0 and not accepted.stderr, accepted
            assert json.loads(accepted.stdout) == {"ca_pin": ca_pin, "digest": digest,
                                                  "publisher": publisher, "snapshot": snapshot,
                                                  "snapshot_version": 2, "target": target}, accepted
            assert output.read_bytes() == payload
            assert routes == ["/metadata/2.root.json", "/metadata/3.root.json",
                              "/metadata/timestamp.json", "/metadata/2.snapshot.json",
                              "/metadata/1.targets.json", "/metadata/2.lib.json", route]
            assert (cache / "root.json").is_symlink() and (cache / "root.json").read_bytes() == responses["/metadata/2.root.json"]
            checkpoint = (cache / "coven-fetch-history").read_bytes()
            original = output.stat().st_ino
            rmtree(cache / "fetch-stage")
            rejected = fetch(pin(b"wrong locked package"))
            assert rejected.returncode and not rejected.stdout, rejected
            assert output.stat().st_ino == original and output.read_bytes() == payload
            assert (cache / "coven-fetch-history").read_bytes() == checkpoint
            assert not (cache / "fetch-stage/selected-target.coven").exists()
            assert routes[7:] == routes[1:7]
            cancelled = work / "cancelled-package"
            stall_target.set()
            with subprocess.Popen(command(digest, cancelled), env=environment, cwd=work,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
                try:
                    assert target_started.wait(10), "client never reached the target download"
                    process.terminate()
                    process.communicate(timeout=6)
                    assert process.returncode and target_closed.wait(6)
                finally:
                    if process.poll() is None:
                        process.kill()
            assert not cancelled.exists()
            assert not (cache / "fetch-stage/selected-target.coven").exists()
            assert (cache / "coven-fetch-history").read_bytes() == checkpoint
            stall_target.clear()
            retried = subprocess.run(command(None, cancelled), env=environment, capture_output=True,
                                     timeout=30, cwd=work)
            assert retried.returncode == 0 and not retried.stderr, retried
            assert json.loads(retried.stdout) == {"digest": digest, "publisher": publisher, "snapshot": snapshot,
                                                 "snapshot_version": 2, "target": target}
            assert cancelled.read_bytes() == payload
            catalog_begin = len(routes)
            timestamp = pin(responses["/metadata/timestamp.json"])
            catalog_args = [client, "tuf", "catalog", "--registry", origin, "--id", "test",
                            "--root", root, "--root-pin", root_pin, "--trust", trust,
                            "--trust-pin", trust_pin, "--ca-file", ca, "--ca-pin", ca_pin,
                            "--expect-snapshot", snapshot, "--expect-timestamp", timestamp]
            invalid_catalog = [*catalog_args[:-1], "not-a-pin"]
            invalid = subprocess.run(invalid_catalog, env=environment, cwd=work,
                                     capture_output=True, timeout=10)
            assert invalid.returncode and not invalid.stdout and len(routes) == catalog_begin, invalid
            listing = subprocess.run(catalog_args, env=environment, cwd=work, capture_output=True, timeout=30)
            versions_file = fixture / "catalog-versions"
            versions = versions_file.read_text().splitlines() if versions_file.is_file() else ["1.0.0"]
            entries = [{"name": "lib", "version": version, "target": target, "length": len(bundle)}
                       for version in versions]
            catalog = {"ca_pin": ca_pin, "registry": "test", "releases": entries, "snapshot": snapshot,
                       "snapshot_version": 2, "timestamp": timestamp}
            assert (listing.returncode, listing.stdout, listing.stderr) == (0, wire(catalog) + b"\n", b""), listing
            assert routes[catalog_begin:] == routes[1:6]
            catalog_args[-1] = pin(b"another timestamp")
            refused = subprocess.run(catalog_args, env=environment, cwd=work, capture_output=True, timeout=30)
            assert refused.returncode and not refused.stdout, refused
            assert (cache / "coven-fetch-history").read_bytes() == checkpoint
        finally:
            stopped.set()
            running.result(timeout=8)
    print("Installed native Coven fetched the exact package and catalog without Python or Wasmtime on PATH")


if __name__ == "__main__":
    client, fixture = (Path(value).resolve() for value in sys.argv[1:])
    with TemporaryDirectory(prefix="native-coven-client-") as directory:
        check(client, fixture, Path(directory).resolve())
