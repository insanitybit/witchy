"""A declared supervisor on this machine's native target (docs/supervisor.md).

    WITCHYC=... python3 tests/supervisor/run.py

The worker answers a byte with the next one; `t` traps and `s` waits for a byte that never
comes. Checked: each connection is answered by an instance of its own; a worker that traps
ends alone and the next connection is served; a worker past `connection-deadline-ms` ends
alone and the next is served; the declaration is refused for a `Listener` program; a
`Socket` program whose document does not declare the supervisor is refused.

The Rust test `declared_supervisor_serves_on_after_a_worker_traps_and_one_times_out` is the
same check on macOS ARM64; this form also runs on a Linux host.
"""
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time

WORKER = """fn main(socket: Socket):
    let byte = socket.raw_recv_byte()
    if byte == 116:
        unreachable
    if byte == 115:
        let more = socket.raw_recv_byte()
    let sent = socket.raw_send_byte(U8.truncate(byte + 1))
    let closed = socket.raw_close()
"""
LIMITS = "[limits]\nconnections = 6\nwaiting-connections = 4\nconnection-deadline-ms = 700\ndeadline-ms = 20000\n"
DECLARED = '[launch]\nversion = 1\n[supervisor]\nworker = "connection"\n[listen]\nsocket = "127.0.0.1:0"\n' + LIMITS


def build(work, name, source, manifest):
    (work / f"{name}.wy").write_text(source)
    (work / f"{name}.grants.toml").write_text(manifest)
    return subprocess.run([os.environ["WITCHYC"], "build", f"{name}.wy", "-o", name, "--target=native",
                           f"--manifest={name}.grants.toml"], cwd=work, capture_output=True, text=True, timeout=600)


def main():
    with tempfile.TemporaryDirectory() as temporary:
        work = Path(temporary).resolve()
        built = build(work, "worker", WORKER, DECLARED)
        assert built.returncode == 0, built.stderr
        log = work / "worker.stderr"
        with open(log, "wb") as errors:
            server = subprocess.Popen([work / "worker"], cwd=work, stderr=errors)
        try:
            port = None
            for _ in range(3000):
                for line in log.read_text().splitlines():
                    if line.startswith("witchy: listening on "):
                        port = int(line.rsplit(":", 1)[1])
                if port is not None:
                    break
                assert server.poll() is None, log.read_text()
                time.sleep(0.001)
            assert port, log.read_text()

            def ask(byte):
                with socket.create_connection(("127.0.0.1", port), timeout=3) as peer:
                    peer.settimeout(6)
                    peer.sendall(byte)
                    reply = b""
                    try:
                        while chunk := peer.recv(16):
                            reply += chunk
                    except ConnectionResetError:
                        pass
                    return reply

            assert ask(b"a") == b"b"
            assert ask(b"t") == b"", "a worker that trapped answered"
            assert ask(b"c") == b"d", "the connection after a trap was not served"
            started = time.monotonic()
            assert ask(b"s") == b"", "a worker past its deadline answered"
            took = time.monotonic() - started
            assert 0.5 < took < 5, took
            assert ask(b"e") == b"f", "the connection after a deadline was not served"
            assert ask(b"g") == b"h"
            server.wait(timeout=10)
        finally:
            server.kill()
        own = build(work, "own", "fn main(listener: Listener):\n    return\n",
                    '[launch]\nversion = 1\n[supervisor]\nworker = "connection"\n[listen]\nlistener = "127.0.0.1:0"\n')
        assert own.returncode != 0 and "main takes no Socket" in own.stderr, own.stderr
        old = build(work, "old", WORKER, '[launch]\nversion = 1\n[listen]\nsocket = "127.0.0.1:0"\n' + LIMITS)
        assert old.returncode != 0 and not (work / "old").exists() and 'worker = "connection"' in old.stderr, old.stderr
    print("supervisor checks passed")


if __name__ == "__main__":
    main()
