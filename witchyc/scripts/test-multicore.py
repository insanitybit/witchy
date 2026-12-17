#!/usr/bin/env python3
"""Run the scheduler regressions on both backends. Reuse each native image for stress."""
import argparse
import os
import shlex
from pathlib import Path
import subprocess
import sys
import tempfile

COMPILER = Path("target/release/witchyc").resolve()
HOST = Path("tools/wasmtime-host/target/release/witchy-wasmtime-host").resolve()
FIXTURES = Path("tests/fixtures")
LOCAL = [
    "task-groups/cancel-again", "task-groups/rotation", "task-groups/issuer",
    "task-groups/ready-space", "task-groups/default-room", "task-exchange/issuer",
    "borrowed-tasks/scope", "waiters/losing-key", "waiters/join-parked",
]


def native_flags(source):
    flags = ["--output", "--allocator"]
    options = source.with_suffix(".flags")
    if options.exists():
        for line in options.read_text().splitlines():
            if line.startswith("run:"):
                flags.extend(arg for arg in shlex.split(line[4:])
                             if arg == "--clock" or arg.startswith(("--net=", "--listen=")))
    return flags


def native(source, image, repeat, timeout=10):
    expected = source.with_suffix(".expected").read_bytes()
    build = subprocess.run([COMPILER, "build", source, "-o", image, "--target=native"],
                           capture_output=True, timeout=120)
    if source.name.endswith(".refused.wy"):
        if build.returncode <= 0 or expected.strip() not in build.stderr or image.exists():
            raise SystemExit(f"{source} expected refusal {expected!r}, got {build}")
        return
    if build.returncode:
        raise SystemExit(f"{source} {build.stderr.decode()}")
    flags = native_flags(source)
    # An ordinary executable must ignore both forms of the private test order.
    env = dict(os.environ, WITCHY_TEST_TASK_SEED="1", WITCHY_TEST_TASK_PATH="2", WITCHY_REPORT_LIVE="1")
    env.pop("WITCHY_REPORT_PEAK", None)
    env.pop("WITCHY_COUNT_ALLOCATIONS", None)
    expected += b"live bytes:  0\n"
    for trial in range(repeat):
        done = subprocess.run([image, *flags], capture_output=True, timeout=timeout, env=env)
        if done.returncode or done.stdout != expected:
            raise SystemExit(f"{source} trial {trial + 1} expected {expected!r}, got {done}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--repeat", type=int, default=1, help="native runs per multicore program")
    parser.add_argument("--pressure", action="store_true", help="also fill native tables and check simultaneous senders once")
    parser.add_argument("--native-only", action="store_true", help="run on a native builder without a Wasm host")
    args = parser.parse_args()
    if args.repeat < 1:
        parser.error("--repeat must be positive")
    local = [FIXTURES / (name + ".wy") for name in LOCAL]
    cores = sorted((FIXTURES / "cores").glob("*.wy"))
    with tempfile.TemporaryDirectory() as work:
        for index, source in enumerate(local + cores):
            native(source, Path(work) / str(index), args.repeat if source in cores else 1)
            print("ok native", source, flush=True)
        if args.pressure:
            # The table sizes and the worker-ticket fallback are native.
            # Check per-sender FIFO and transfer of owned vectors on both.
            writers = Path("tests/multicore/writers.wy")
            for source in [Path("tests/multicore/pressure.wy"), writers]:
                native(source, Path(work) / source.stem, 1, timeout=60)
                print("ok native", source, flush=True)
            cores.append(writers)
    if args.native_only:
        return
    subprocess.run([sys.executable, "scripts/run-fixtures.py", "--compiler", COMPILER,
                    "--runtime", HOST, "--binding", os.environ["WITCHY_WASM_READY_BINDING"],
                    "--proof-cache", os.environ["WITCHY_PROOF_CACHE"], "--jobs", "4",
                    *local, *cores], check=True)


if __name__ == "__main__":
    main()
