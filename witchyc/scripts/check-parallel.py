#!/usr/bin/env python3
"""Check worker admission, both backends, ownership, cancellation and progress.

Run from any directory with a built compiler, Wasmtime host and the same
trusted proof configuration as other native builds. Use --stress N for
repeated execution of the already built programs.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import re
import select
import signal
import socket
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "tests/fixtures/thread"
PROGRESS = ROOT / "tests/worker-progress"
LIVE = b"live bytes:  0\n"


def require(ok, what, output):
    if not ok:
        raise RuntimeError(f"{what} failed\n{output!r}")


def run(*args, env=None, timeout=30):
    return subprocess.run(args, capture_output=True, env=env, timeout=timeout, cwd=ROOT)


def build(compiler, source, target, native, env):
    flags = ["--target=native", "--profile=release"] if native else ["--heap-pages=64"]
    target.unlink(missing_ok=True)
    result = run(compiler, "build", source, "-o", target, *flags, env=env, timeout=180)
    if source.name.endswith(".refused.wy"):
        # Check diagnostic messages alone. A quoted source line containing
        # the reason cannot satisfy a refusal for a different operation.
        reasons = source.with_suffix(".expected").read_bytes().splitlines()
        messages = b"\n".join(re.findall(rb"W\d{4}(?: \d+\.\.\d+| \([^)]*\))?: (.*)", result.stderr))
        require(result.returncode > 0 and not target.exists() and reasons
                and all(r and r in messages for r in reasons), source, result)
        return False
    require(result.returncode == 0, source, result)
    return True


def build_fixture(args, source, folder, env):
    outputs = []
    for native in ((True,) if args.native_only else (False, True)):
        target = folder / (source.name + (".native" if native else ".wasm"))
        if build(args.compiler, source, target, native, env):
            outputs.append((native, target))
    return outputs


def check_fixture(args, source, outputs, env):
    for native, target in outputs:
        expectation = source.with_suffix(".native.expected")
        if not native or not expectation.exists():
            expectation = source.with_suffix(".expected")
        expected = expectation.read_bytes()
        flags = ["--allocator", "--output"]
        flag_file = source.with_suffix(".flags")
        if flag_file.exists() and "--clock" in flag_file.read_text().split():
            flags.append("--clock")
        if native:
            command = [target, *flags]
            expected += LIVE
            runtime = dict(env, WITCHY_REPORT_LIVE="1")
        else:
            command = [args.host, target, *flags, "--output-bytes=1000", "--unmetered", "--memory-pages=128"]
            runtime = env
        for _ in range(args.stress if native else 1):
            result = run(*command, env=runtime)
            require(result.returncode == 0 and result.stdout == expected and not result.stderr, source, result)
    print(source.name, "native" if args.native_only else "native + Wasm", flush=True)


def check_effects(compiler, env):
    # Running a closure inline, creating a worker and submitting work to a
    # running pool have different effects on the calling thread.
    for source, required in (
        ("context.wy", (b"create thread", b"isolated task context", b"thread join")),
        ("offload.wy", (b"worker pool", b"submit job", b"worker cancellation", b"worker shutdown")),
    ):
        result = run(compiler, "native-effects", FIXTURES / source, env=env)
        require(result.returncode == 0 and all(key in result.stdout for key in required),
                source, (result.stderr, required))
        if source == "offload.wy":
            require(b"thread spawn" not in result.stdout, source, "queue submission reported a dedicated start")


def handshake(exe, source, env):
    flags = ["--allocator", "--output", "--stream-output", "--input-stdin"]
    draining = source.stem == "drain"
    expected = [b"41", b"73", b"74"] if draining else [b"41", b"73"]
    after = b"90\n19\n" if draining else b"90\n"
    if source.stem == "read" or draining:
        flags.append("--clock")
    with subprocess.Popen([exe, *flags], env=dict(env, WITCHY_REPORT_LIVE="1"), bufsize=0,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        try:
            deadline = time.monotonic() + 5
            before = b""
            while before.count(b"\n") < len(expected):
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not select.select([proc.stdout], [], [], remaining)[0]:
                    break
                chunk = os.read(proc.stdout.fileno(), 64)
                if not chunk:
                    break
                before += chunk
            rest, error = proc.communicate(b"Z", timeout=5)
            require(proc.returncode == 0 and sorted(before.splitlines()) == expected
                    and rest == after + LIVE and not error, source, (proc.returncode, before, rest, error))
        finally:
            if proc.poll() is None:
                proc.kill()


def socket_handshake(exe, source, env):
    # Use an ephemeral loopback port. The guest binds before its first line.
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        address = reservation.getsockname()
    flags = ["--allocator", "--output", "--stream-output", "--clock",
             f"--listen={address[0]}:{address[1]}"]
    with subprocess.Popen([exe, *flags], env=dict(env, WITCHY_REPORT_LIVE="1"), bufsize=0,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        messages = set()

        def wait_for(*expected):
            deadline = time.monotonic() + 3
            while not messages.issuperset(expected):
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not select.select([proc.stdout], [], [], remaining)[0]:
                    raise RuntimeError(f"timer or socket stalled after {messages!r}")
                line = proc.stdout.readline()
                require(line in {b"41\n", b"42\n", b"43\n", b"73\n", b"74\n", b"75\n"} - messages, source, (messages, line))
                messages.add(line)
        try:
            wait_for(b"41\n", b"73\n")
            with socket.create_connection(address, timeout=3) as peer:
                wait_for(b"42\n", b"74\n")
                peer.sendall(b"A")
                wait_for(b"43\n", b"75\n")
                peer.sendall(b"Z")
                rest, error = proc.communicate(timeout=5)
                require(proc.returncode == 0 and rest == b"90\n" + LIVE and not error, source,
                        (proc.returncode, messages, rest, error))
        finally:
            if proc.poll() is None:
                proc.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("host", type=Path, nargs="?")
    parser.add_argument("--native-only", action="store_true", help="run on a native builder without a Wasm host")
    parser.add_argument("--stress", type=int, default=1)
    parser.add_argument("--checked", action="store_true")
    parser.add_argument("--off", action="store_true")
    args = parser.parse_args()
    if args.stress < 1:
        parser.error("--stress must be positive")
    args.compiler = args.compiler.resolve()
    if args.host is not None:
        args.host = args.host.resolve()
    elif not args.native_only:
        parser.error("supply the Wasmtime host or select --native-only")
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("WITCHY_NATIVE_", "WITCHY_REPORT_", "WITCHY_COUNT_"))}
    if args.checked:
        env["WITCHY_NATIVE_CHECKED"] = "1"
    if args.off:
        env["WITCHY_NATIVE_OPT"] = "off"
    check_effects(args.compiler, env)
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp).resolve()
        # Only overlap independent compiles. Preserve fixture order, fresh
        # processes and an idle compiler during the progress checks.
        with ThreadPoolExecutor(max_workers=2) as pool:
            builds = [(source, pool.submit(build_fixture, args, source, folder, env))
                      for source in sorted(FIXTURES.glob("*.wy"))]
        for source, outputs in builds:
            check_fixture(args, source, outputs.result(), env)
        for source in sorted(PROGRESS.glob("*.wy")):
            exe = folder / "progress"
            build(args.compiler, source, exe, True, env)
            if source.stem == "trap":
                result = run(exe, "--allocator", env=env)
                require(result.returncode in (-signal.SIGILL, -signal.SIGTRAP), source, result)
            else:
                for _ in range(args.stress):
                    if source.stem == "socket":
                        socket_handshake(exe, source, env)
                    else:
                        handshake(exe, source, env)
            print(source.name, "native", flush=True)


if __name__ == "__main__":
    main()
