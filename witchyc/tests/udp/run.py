"""Exchange datagrams between a Witchy program and a loopback peer.

    WITCHYC=... WITCHY_WASMTIME_HOST=... python3 tests/udp/run.py

The compiler checks the library's proofs as it builds, so its proof helper is set up as for
any build (WITCHY_WASM_READY_BINDING, and WITCHY_PROOF_CACHE to reuse accepted proofs).
"""
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading

HERE = Path(__file__).resolve().parent


def echo(peer, count, seen):
    """Send each datagram back upper-cased, and one stray from another port first."""
    for _ in range(count):
        data, sender = peer.recvfrom(65536)
        seen.append(data)
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as stranger:
            # Not the peer the socket was made for: the program is never handed this.
            stranger.sendto(b"stray", sender)
        peer.sendto(data.upper(), sender)


def main():
    with tempfile.TemporaryDirectory() as scratch, socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as peer:
        work = Path(scratch)
        peer.bind(("127.0.0.1", 0))
        peer.settimeout(5)
        address = f"127.0.0.1:{peer.getsockname()[1]}"
        source = work / "exchange.wy"
        source.write_text((HERE / "exchange.wy").read_text().replace("TEST_ADDRESS", address))
        program = work / "exchange.wasm"
        subprocess.run([os.environ["WITCHYC"], "build", source, "-o", program], check=True, stdout=subprocess.DEVNULL, timeout=60)
        seen = []
        server = threading.Thread(target=echo, args=(peer, 4, seen))
        server.start()
        run = subprocess.run([os.environ["WITCHY_WASMTIME_HOST"], program, "--output", f"--net={address}", "--deadline-ms=8000"],
                             capture_output=True, timeout=20)
        server.join(timeout=10)
        assert seen == [b"abc", b"bbc", b"cbc", b"0123456789:;"], seen
        # 'A', 'B', 'C' with three bytes each; then eight bytes kept of twelve, the last '7'.
        assert (run.returncode, run.stdout) == (0, b"3065\n3066\n3067\n8055\n"), (run.returncode, run.stdout, run.stderr)
        # An address the run did not grant makes no socket.
        other = subprocess.run([os.environ["WITCHY_WASMTIME_HOST"], program, "--output", "--net=127.0.0.1:9", "--deadline-ms=8000"],
                               capture_output=True, timeout=20)
        assert (other.returncode, other.stdout) == (0, b"no socket\n"), (other.returncode, other.stdout, other.stderr)
    print("udp ok")


if __name__ == "__main__":
    main()
