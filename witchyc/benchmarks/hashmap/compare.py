"""Compare two already-built Witchy compilers on identical mutable-map workloads."""
import argparse
import hashlib
import json
import math
import re
import shutil
from pathlib import Path
import statistics
import subprocess
import tempfile
import time

HERE = Path(__file__).resolve().parent
# Both sparse/mixed and dense lookups include misses. The words case exercises
# repeated borrowed Span lookups and owned String insertion. All timings include teardown.
CASES = {
    "map": (HERE.parent / "witchy/map.wy", "432577\n432577\n1000000", 1000),
    "words": (HERE.parent / "witchy/words.wy", "1200000 words, 1000 distinct", 400),
    "sparse": (HERE / "sparse.wy", "537378816\n0", 200),
    "dense": (HERE / "dense.wy", "90000", 200),
    "clustered": (HERE / "clustered.wy", "50176", 16),
    "same-hash": (HERE / "same-hash.wy", "50176", 16),
    "churn": (HERE / "churn.wy", "199990000\n256", 16),
}


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as source:
        while chunk := source.read(1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def paired_ratios(times):
    """Pair adjacent runs and bound the median ratio with an exact sign interval."""
    ratios = sorted(c / b for b, c in zip(times["baseline"], times["candidate"], strict=True))
    n = len(ratios)
    # A finite two-sided 95% interval requires at least six pairs.
    interval = None
    tail = 0
    for rank in range((n + 1) // 2):
        tail += math.comb(n, rank)
        if 40 * tail > 2 ** n:
            break
        interval = [ratios[rank], ratios[-1 - rank]]
    return {"median": statistics.median(ratios), "interval_95": interval}


def timed(command, expected):
    start = time.perf_counter_ns()
    result = subprocess.run(command, check=True, capture_output=True)
    elapsed = (time.perf_counter_ns() - start) / 1e6
    if result.stdout.decode().strip() != expected:
        raise ValueError(f"{command[0]}: unexpected output {result.stdout!r}")
    return elapsed, result.stderr


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True)
    parser.add_argument("--candidate", required=True)
    parser.add_argument("--host", help="required for wasm")
    parser.add_argument("--target", required=True, choices=["macos-arm64", "linux-arm64", "wasm"])
    parser.add_argument("--runs", type=int, default=9)
    parser.add_argument("cases", nargs="*")
    args = parser.parse_args()
    if args.runs < 1 or (args.target == "wasm" and not args.host):
        parser.error("positive run count and a host for wasm required")
    compilers = {"baseline": args.baseline, "candidate": args.candidate}
    tools = {role: sha256(shutil.which(path) or path) for role, path in compilers.items()}
    with tempfile.TemporaryDirectory() as scratch:
        controls = {}
        if args.target == "wasm":
            tools["host"] = sha256(shutil.which(args.host) or args.host)
        else:
            for side, compiler in compilers.items():
                output = Path(scratch) / side
                subprocess.run([compiler, "build", HERE.parent / "startup/allocator.wy", "-o", output,
                                "--profile=release", f"--target={args.target}"], check=True)
                controls[side] = [output, "--allocator", "--output"]
        compare(args, compilers, tools, controls, parser)


def compare(args, compilers, tools, controls, parser):
    for name in args.cases or CASES:
        if name not in CASES:
            parser.error(f"unknown case {name}")
        source, expected, pages = CASES[name]
        with tempfile.TemporaryDirectory() as directory:
            commands = {}
            times = {}
            startup = {side: [] for side in controls}
            phases = {}
            artifacts = {}
            for side, compiler in compilers.items():
                output = Path(directory) / side
                if args.target == "wasm":
                    output = output.with_suffix(".wasm")
                    flags = [f"--heap-pages={pages}"]
                    command = [args.host, output, "--time", "--unmetered", "--deadline-ms=120000", f"--memory-pages={pages * 2}"]
                else:
                    flags = [f"--target={args.target}"]
                    command = [output]
                subprocess.run([compiler, "build", source, "-o", output, "--profile=release", *flags], check=True)
                artifacts[side] = {"sha256": sha256(output), "bytes": output.stat().st_size}
                commands[side] = [*command, "--allocator", "--output"]
                times[side] = []
                phases[side] = {"startup": [], "run": []}
            for trial in range(args.runs + 1):
                for side in (reversed(commands) if trial % 2 else commands):
                    if controls and trial % 2:
                        control, _ = timed(controls[side], "42")
                    elapsed, stderr = timed(commands[side], expected)
                    if controls and trial % 2 == 0:
                        control, _ = timed(controls[side], "42")
                    if trial:
                        times[side].append(elapsed)
                        if controls:
                            startup[side].append(control)
                        else:
                            timing = re.search(rb"time startup ([0-9.]+) ms run ([0-9.]+) ms", stderr)
                            if timing is None:
                                raise ValueError(f"{side}: missing host timing {stderr!r}")
                            phases[side]["startup"].append(float(timing[1]))
                            phases[side]["run"].append(float(timing[2]))
            print(json.dumps(dict(case=name, target=args.target, samples_ms=times, paired_ratio=paired_ratios(times),
                                  tool_sha256=tools, source_sha256=sha256(source), artifacts=artifacts,
                                  wasm_phases_ms=phases if args.target == "wasm" else None,
                                  startup_control_ms=startup or None,
                                  median_ms={k: statistics.median(v) for k, v in times.items()})), flush=True)


if __name__ == "__main__":
    main()
