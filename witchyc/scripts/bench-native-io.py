#!/usr/bin/env python3
"""Native TCP echo and worker wake latency. Run with the release compiler.

    python3 scripts/bench-native-io.py /path/to/witchyc --output result.json

The optional --baseline is a pre-change compiler. Supply --baseline-source
if it requires its own examples/echo directory. The old 16-socket runtime
can only enter the small case. The Go server uses one logical processor.
The open connection count, active subset, rounds, payload bytes and raw
per-run measurements are preserved in the JSON result.
"""
import argparse
from collections import deque
import contextlib
import fcntl
import hashlib
import json
import os
from pathlib import Path
import platform
import resource
import select
import socket
import statistics
import subprocess as sp
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
ECHO = ROOT / "examples/echo"
CASES = [(8, 8, 2500, 64), (512, 512, 48, 64), (2048, 2048, 16, 64), (2048, 8, 500, 64)]
ENV = {k: v for k, v in os.environ.items()
       if not k.startswith(("WITCHY_NATIVE_", "WITCHY_COUNT_", "WITCHY_REPORT_"))}
LIVE = b"live bytes:  0\n"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


LOCKS = (Path("/tmp/witchy-benchmark-slot.lock"),
         Path.home() / "Library/Caches/witchy-host-benchmark.lock")
HANDOFF = "WITCHY_NATIVE_IO_BENCH_FD"


def host_locks(stack, flags):
    received = []
    if flags and HANDOFF in os.environ:
        with socket.socket(fileno=int(os.environ.pop(HANDOFF))) as link:
            try:
                link.sendall(b"R")
                _, received, _, _ = socket.recv_fds(link, 1, len(LOCKS))
            except ConnectionError:
                pass  # Reservation took longer than the handoff window.
    paths = [p for p in LOCKS if p.parent.exists()]
    locks = [stack.enter_context(open(fd, "a")) for fd in received]
    if not locks:
        locks = [stack.enter_context(p.open("a")) for p in paths]
    if len(paths) != len(locks):
        raise RuntimeError("benchmark lock set changed")
    for path, lock in zip(paths, locks):
        if not os.path.samefile(path, lock.fileno()):
            raise RuntimeError("benchmark lock file replaced")
        fcntl.flock(lock, fcntl.LOCK_EX | flags)
    return [lock.fileno() for lock in locks]


def reserve():
    cpus = str(os.cpu_count())
    if os.environ.get("MBX_RESERVED_CPUS") == cpus:
        return
    if os.environ.get("MBX_SCHED_DISABLE"):
        sys.exit("Run from outside the smaller MBX reservation")
    # Pass the locked file descriptions to the reserved child so queued
    # jobs cannot continually overtake it. If MBX is busy, release both
    # locks after one second. A job holding MBX may itself need the host.
    # The reserved child only ever tries nonblocking lock acquisition.
    while True:
        with contextlib.ExitStack() as stack:
            locks = host_locks(stack, 0)
            parent, child = socket.socketpair()
            stack.enter_context(parent)
            with child:
                result = sp.Popen(["mbx", "reserve", "--cpus", cpus, "--", sys.executable, *sys.argv],
                                  pass_fds=(child.fileno(),), env={**os.environ, HANDOFF: str(child.fileno())})
            if select.select([parent], [], [], 1)[0] and parent.recv(1) == b"R":
                socket.send_fds(parent, [b"L"], locks)
        if result.wait() != 75:
            sys.exit(result.returncode)


def line(stream):
    if not select.select([stream], [], [], 5)[0]:
        raise TimeoutError("server did not respond")
    data = stream.readline()
    if not data:
        raise RuntimeError("unexpected end of stream")
    return data


@contextlib.contextmanager
def server(command, env):
    with sp.Popen(command, stdin=sp.PIPE, stdout=sp.PIPE, stderr=sp.PIPE,
                  bufsize=0, env=env) as proc:
        try:
            announcement = line(proc.stderr)
            if b"listening" not in announcement:
                raise RuntimeError(announcement)
            yield proc, announcement.split()[-1].decode()
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()


def cpu():
    sample = resource.getrusage(resource.RUSAGE_CHILDREN)
    return sample.ru_utime + sample.ru_stime


def echo(exe, client, case, go):
    count, active, rounds, size = case
    command = ([exe, "127.0.0.1:0", str(count)] if go else
               [exe, "--listen=127.0.0.1:0", "--allocator", "--output", f"--grant=Load.connections={count}"])
    env = dict(ENV, GOMAXPROCS="1") if go else dict(ENV, WITCHY_REPORT_LIVE="1")
    with server(command, env) as (proc, address):
        result = sp.run([client, address, str(count), str(rounds), str(size), str(active)],
                        env=ENV, timeout=120, capture_output=True)
        if result.returncode:
            raise RuntimeError((exe.name, case, result.returncode, result.stderr, proc.poll()))
        # The client is already reaped. The only child reaped between
        # these two readings is the server, including setup and teardown.
        before = cpu()
        out, err = proc.communicate(timeout=20)
        cost = cpu() - before
        expected = f"{1 + active * rounds * size}\n".encode() + (b"" if go else LIVE)
        if proc.returncode or out != expected or err:
            raise RuntimeError((command, proc.returncode, out, err))
        seconds, rate, p50, p99 = map(float, result.stdout.split())
        return dict(connections=count, active=active, rounds=rounds, size=size,
                    seconds=seconds, rate=rate, p50_us=p50, p99_us=p99, server_cpu_ms=cost * 1000)


def wake(exe, delay):
    cmd = [exe, "--listen=127.0.0.1:0", "--output", "--allocator", "--input-stdin", "--stream-output"]
    with server(cmd, dict(ENV, WITCHY_REPORT_LIVE="1")) as (proc, address):
        if line(proc.stdout) != b"1\n":
            raise RuntimeError("worker did not start")
        host, port = address.rsplit(":", 1)
        with socket.socket() as peer:
            peer.settimeout(5)
            time.sleep(delay)
            start = time.monotonic_ns()
            peer.connect((host, int(port)))
            if line(proc.stdout) != b"2\n":
                raise RuntimeError("listener did not wake")
            listener = (time.monotonic_ns() - start) / 1000
        time.sleep(delay)
        start = time.monotonic_ns()
        proc.stdin.write(b"Z")
        reply = line(proc.stdout)
        micros = (time.monotonic_ns() - start) / 1000
        rest, err = proc.communicate(timeout=5)
        if proc.returncode or reply != b"90\n" or rest != b"0\n" + LIVE or err:
            raise RuntimeError((proc.returncode, reply, rest, err))
        return listener, micros


def build(args, tmp, data):
    names = {}
    for name in ("go-client", "go-server"):
        source = ECHO / name / "main.go"
        sp.run(["go", "build", "-o", tmp / name, source], check=True, env=ENV, timeout=120)
        data["sources"][name] = digest(source)
    for kind, cc, folder in (("new", args.compiler, ECHO), ("base", args.baseline, args.baseline_source)):
        if cc is None:
            continue
        data["compiler"][kind] = digest(cc)
        for program in ("server", "tasks", "wake"):
            source = ROOT / "tests/event-io/wake.wy" if program == "wake" else folder / (program + ".wy")
            name = f"{kind}-{program}"
            data["sources"][name] = digest(source)
            sp.run([cc, "build", source, "-o", tmp / name, "--target=native", "--profile=release"],
                   check=True, env=ENV, timeout=180)
            if program != "wake":
                names[name] = tmp / name
    names["go-single"] = tmp / "go-server"
    return names


def pace(connections, recent):
    # A Darwin client that closes first can hold its local TCP port
    # through TIME_WAIT. Give it room before launching the next server.
    # Do not change kernel settings, use resets, or time these pauses.
    if sys.platform != "darwin":
        return
    first, last, msl = map(int, sp.check_output(
        ["sysctl", "-n", "net.inet.ip.portrange.first",
         "net.inet.ip.portrange.last", "net.inet.tcp.msl"]).split())
    room = (last - first + 1) * 3 // 4
    if connections > room:
        raise RuntimeError("client port range too small for this case")
    resume = 0
    while recent and connections + sum(count for _, count in recent) > room:
        closed, _ = recent.popleft()
        resume = closed + 2 * msl / 1000 + 2
    delay = resume - time.monotonic()
    if delay > 0:
        print(f"Waiting {delay:.1f}s for client ports before server launch", flush=True)
        time.sleep(delay)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--baseline-source", type=Path, default=ECHO)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--repeat", type=int, default=3)
    parser.add_argument("--wakes", type=int, default=24)
    args = parser.parse_args()
    if min(args.repeat, args.wakes) < 1:
        parser.error("positive repetition counts required")
    reserve()
    soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    if soft < 4096 and soft != resource.RLIM_INFINITY:
        resource.setrlimit(resource.RLIMIT_NOFILE, (4096, hard))
    data = dict(host=platform.platform(), cpus=os.cpu_count(), compiler={}, sources={},
                go=sp.check_output(["go", "version"], text=True).strip(), echo=[], wake_us={})
    with contextlib.ExitStack() as stack:
        try:
            host_locks(stack, fcntl.LOCK_NB)
        except BlockingIOError:
            print("Another benchmark acquired the host. Releasing the MBX reservation.", file=sys.stderr)
            sys.exit(75)
        tmp = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="witchy-io-")))
        names = build(args, tmp, data)
        data["binary"] = {p.name: digest(p) for p in tmp.iterdir() if p.is_file()}
        for c, exe in names.items():
            echo(exe, tmp / "go-client", (4, 4, 4, 64), c == "go-single")
        for rep in range(args.wakes):
            ids = list(data["compiler"])[::1 if rep % 2 else -1]
            for kind in ids:
                arrival, value = wake(tmp / (kind + "-wake"), 0.012 + rep % 7 * 0.00017)
                data["wake_us"].setdefault(kind + "-listener", []).append(arrival)
                data["wake_us"].setdefault(kind + "-worker", []).append(value)
        for kind, values in data["wake_us"].items():
            print(f"{kind} wake {statistics.median(values):.1f} us", flush=True)
        recent = deque()
        for case in CASES:
            valid = [k for k in names if case[0] <= 16 or not k.startswith("base-")]
            for rep in range(args.repeat):
                order = valid[rep % len(valid):] + valid[:rep % len(valid)]
                for name in order:
                    pace(case[0], recent)
                    run = echo(names[name], tmp / "go-client", case, name == "go-single")
                    recent.append((time.monotonic(), case[0]))
                    data["echo"].append(dict(run, name=name, repeat=rep))
                    args.output.write_text(json.dumps(data, indent=2) + "\n")
            print(case, "round trips/s, p50 us, p99 us, server CPU ms", flush=True)
            for name in valid:
                items = [r for r in data["echo"] if r["name"] == name and
                         r["connections"] == case[0] and r["active"] == case[1]]
                print(f"{name:12}", *(round(statistics.median(x[k] for x in items), 1)
                      for k in ("rate", "p50_us", "p99_us", "server_cpu_ms")), flush=True)


if __name__ == "__main__":
    main()
