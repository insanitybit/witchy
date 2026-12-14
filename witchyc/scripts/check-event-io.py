#!/usr/bin/env python3
"""Check native socket readiness, mixed wakeups and bounded file work.

Run with a release compiler, trusted proof tools and either a Wasm host
or --native-only. --stress repeats execution without rebuilding.
"""
import argparse
import contextlib
import os
from pathlib import Path
import select
import socket
import subprocess as sp
import tempfile

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "tests/event-io"
LIVE = b"live bytes:  0\n"
ENV = {k: v for k, v in os.environ.items()
       if not k.startswith(("WITCHY_NATIVE_", "WITCHY_COUNT_", "WITCHY_REPORT_"))}
NATIVE = dict(ENV, WITCHY_REPORT_LIVE="1")


def check(ok, details):
    if not ok:
        raise RuntimeError(details)


def build(compiler, source, target, native=True, reject=False):
    flags = ["--target=native", "--profile=release"] if native else ["--heap-pages=64"]
    result = sp.run([compiler, "build", source, "-o", target, *flags], cwd=ROOT, env=ENV,
                    capture_output=True, timeout=180)
    if reject:
        check(result.returncode > 0 and not target.exists() and b"W0403" in result.stderr
              and b"nonblocking connect requires a native target" in result.stderr, result)
    else:
        check(result.returncode == 0, result)


def run(command, expected, native=True):
    result = sp.run(command, capture_output=True, timeout=20, env=NATIVE if native else ENV)
    check(result.returncode == 0 and not result.stderr and
          result.stdout == expected + (LIVE if native else b""), result)


def line(stream):
    check(select.select([stream], [], [], 5)[0], "no progress before timeout")
    value = stream.readline()
    check(value, "unexpected end of stream")
    return value


@contextlib.contextmanager
def serve(exe, *args):
    with sp.Popen([exe, "--listen=127.0.0.1:0", "--output", "--allocator", *args],
                  env=NATIVE, stdin=sp.PIPE, stdout=sp.PIPE, stderr=sp.PIPE, bufsize=0) as proc:
        try:
            announcement = line(proc.stderr)
            check(b"listening" in announcement, announcement)
            host, port = announcement.split()[-1].decode().rsplit(":", 1)
            check(host == "127.0.0.1", announcement)
            yield proc, (host, int(port))
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()


def finish(proc, expected):
    stdout, stderr = proc.communicate(timeout=10)
    check(proc.returncode == 0 and stdout == expected + LIVE and not stderr,
          (proc.args, proc.returncode, stdout, stderr))


def mixed(exe):
    with serve(exe, "--input-stdin", "--clock", "--stream-output") as (proc, addr):
        check(line(proc.stdout) == b"51\n", "timer did not wake first")
        proc.stdin.write(b"A")
        check(line(proc.stdout) == b"52\n", "worker did not wake next")
        with socket.create_connection(addr, timeout=5):
            check(line(proc.stdout) == b"54\n", "socket watcher did not start")
            finish(proc, b"72\n")


def echo(exe):
    count = 128
    with serve(exe, f"--grant=Load.connections={count}") as (proc, addr):
        total = 0
        with contextlib.ExitStack() as stack:
            peers = [stack.enter_context(socket.create_connection(addr, timeout=5)) for _ in range(count)]
            # Rearm scattered sockets while the remainder stay idle.
            for i in (count - 1, 0, 23, 0, 53, 23, *reversed(range(count))):
                sent = bytes([i]) * (i + 1)
                peers[i].sendall(sent)
                got = bytearray()
                while len(got) < len(sent):
                    chunk = peers[i].recv(len(sent) - len(got))
                    check(chunk, ("early EOF", i, len(got)))
                    got.extend(chunk)
                check(sent == got, (i, got))
                total += len(sent)
        finish(proc, f"{total}\n".encode())


def files(exe, source, output, payload):
    (output / "cancelled").write_bytes(b"old")
    run([exe, "--output", "--allocator", f"--dir={source}", f"--write-dir={output}"], b"200000\n")
    check((output / "copy").read_bytes() == payload, "wrong file contents")
    check((output / "snapshot").read_bytes() == b"ABC", "borrow escaped submission")
    check((output / "other").read_bytes() == b"ZBC", "lost second write")
    check((output / "cancelled").read_bytes() in (b"old", payload), "partial publication")
    check(not (output.parent / "escape").exists(), "directory escape")
    check({p.name for p in output.iterdir()} == {"cancelled", "copy", "snapshot", "other"},
          "refused or abandoned file left behind")


def connect(compiler, folder, stress):
    # Reserve two different ports while building. A bound socket without a
    # listener can time out instead of refusing the connection on Darwin.
    with socket.socket() as refused, socket.socket() as port:
        for sock in (refused, port):
            sock.bind(("127.0.0.1", 0))
        a, b = (f"127.0.0.1:{s.getsockname()[1]}" for s in (port, refused))
        text = (FIXTURES / "connect.wy").read_text()
        source = folder / "connect.wy"
        source.write_text(text.replace("127.0.0.1:47691", a).replace("127.0.0.1:47692", b))
        exe = folder / "connect"
        build(compiler, source, exe)
        port.close()
        refused.close()
        for _ in range(stress):
            run([exe, f"--listen={a}", f"--net={a},{b}", "--output", "--allocator"], b"19\n64\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("host", type=Path, nargs="?")
    parser.add_argument("--native-only", action="store_true")
    parser.add_argument("--stress", type=int, default=1)
    args = parser.parse_args()
    if args.stress < 1 or (not args.native_only and args.host is None):
        parser.error("supply a positive stress count and either a Wasm host or --native-only")
    compiler = args.compiler.resolve()
    with tempfile.TemporaryDirectory(prefix="witchy-io-") as temp:
        folder = Path(temp).resolve()
        source, output = folder / "in", folder / "out"
        source.mkdir()
        output.mkdir()
        payload = bytes(range(250)) * 800
        (source / "payload").write_bytes(payload)
        (source / "empty").touch()
        (source / "link").symlink_to("payload")
        connect(compiler, folder, args.stress)
        for name in ("files", "mixed", "unavailable"):
            build(compiler, FIXTURES / (name + ".wy"), folder / name)
        for name in ("server", "tasks"):
            build(compiler, ROOT / "examples/echo" / (name + ".wy"), folder / name)
        for _ in range(args.stress):
            files(folder / "files", source, output, payload)
            run([folder / "unavailable", "--output", "--allocator", f"--dir={source}"], b"0\n")
            mixed(folder / "mixed")
            echo(folder / "server")
            echo(folder / "tasks")
        print(f"native event I/O passed ({args.stress} runs)", flush=True)
        if not args.native_only:
            build(compiler, FIXTURES / "connect.wy", folder / "connect.wasm", False, True)
            wasm = folder / "unavailable.wasm"
            build(compiler, FIXTURES / "unavailable.wy", wasm, False)
            run([args.host.resolve(), wasm, "--output", "--allocator", f"--dir={source}",
                 "--output-bytes=1000", "--unmetered", "--memory-pages=128"], b"0\n", False)
            print("Wasm refusal and worker availability passed")


if __name__ == "__main__":
    main()
