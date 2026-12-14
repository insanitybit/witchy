#!/usr/bin/env python3
"""Measure equivalent proof-free scalar builds through linking, then run each output."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import time

GO = """package main
import (
    "fmt"
    "math/bits"
)

func bump(value uint64) uint64 {
    sum, carry := bits.Add64(value, EDIT, 0)
    if carry != 0 {
        panic("integer overflow")
    }
    return sum
}

func main() { fmt.Println(bump(41)) }
"""


def timed(args, directory, env):
    start = time.perf_counter_ns()
    result = subprocess.run(args, cwd=directory, env=env, capture_output=True, check=True)
    return (time.perf_counter_ns() - start) / 1e6, result.stdout


def session_build(session, request, source):
    start = time.perf_counter_ns()
    digest = hashlib.sha256(source.read_bytes()).hexdigest()
    session.stdin.write(f"build {request} {digest}\n".encode())
    session.stdin.flush()
    line = session.stdout.readline()
    elapsed = (time.perf_counter_ns() - start) / 1e6
    if not line:
        raise ValueError(f"build session stopped before replying to {request}")
    reply = json.loads(line)
    if reply["request_id"] != request or reply["schema"] != "witchy.native-build.v1":
        raise ValueError(f"unexpected build reply {reply!r}")
    return elapsed, reply["measurements"]


def measure(work, compiler, go, source, n, include_session=False):
    env = os.environ.copy()
    for key in ("WITCHY_WASM_READY_BINDING", "WITCHY_WASM_LEAN_ROOT", "WITCHY_PROOF_CACHE"):
        env.pop(key, None)
    go_env = env | {"GOENV": "off", "GOTOOLCHAIN": "local", "GOFLAGS": "", "CGO_ENABLED": "0"}
    rows = []

    def pair(mode, sample, edit, cache, session=None):
        (work / "main.wy").write_text(source.replace("value + 1", f"value + {edit}"))
        (work / "main.go").write_text(GO.replace("EDIT", str(edit)))
        expected = f"{41 + edit}\n".encode()
        commands = [
            ("witchy", [compiler, "build", "main.wy", "-o", "witchy", "--target=macos-arm64", "--measure"], env, ["--output"]),
            ("go", [go, "build", "-o", "go", "main.go"], go_env | {"GOCACHE": str(cache)}, []),
        ]
        if session is not None:
            commands.append(("witchy_session", None, env, ["--output"]))
        if sample % 2:
            commands.reverse()
        witchy_copies = 0
        for name, command, build_env, flags in commands:
            output = work / name
            output.unlink(missing_ok=True)
            if name == "witchy_session":
                build_ms, phases = session_build(session, f"edit{sample}", work / "main.wy")
            else:
                build_ms, stdout = timed(command, work, build_env)
                phases = json.loads(stdout) if name == "witchy" else {}
            launch_run_ms, observed = timed([output, *flags], work, env)
            if observed != expected:
                raise ValueError(f"{name} printed {observed!r}, expected {expected!r}")
            relaunch_ms, observed = timed([output, *flags], work, env)
            if observed != expected:
                raise ValueError(f"{name} relaunch printed {observed!r}, expected {expected!r}")
            rows.append(dict(mode=mode, sample=sample, edit=edit, tool=name, build_ms=build_ms,
                             launch_run_ms=launch_run_ms, relaunch_ms=relaunch_ms, output=observed.decode().strip(),
                             phases=phases))
            # The first of the two identical executables for this edit can
            # launch much more slowly. Record which one actually ran first.
            if session is not None and name != "go":
                witchy_copies += 1
                rows[-1]["witchy_copy"] = witchy_copies
        if session is not None and (work / "witchy_session").read_bytes() != (work / "witchy").read_bytes():
            raise ValueError("session and single build produced different executables")

    # Warm executable pages, the macOS toolchain, and one private Go dependency cache.
    warm = work / "go-cache"
    pair("warmup", 0, 1, warm)
    rows.clear()
    for sample in range(n):
        with tempfile.TemporaryDirectory(prefix="cold-", dir=work) as cold:
            pair("clean", sample, 1, cold)
    if include_session:
        command = [compiler, "build-session", "main.wy", "-o", "witchy_session", "--target=macos-arm64"]
        with subprocess.Popen(command, cwd=work, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as session:
            session_build(session, "warmup", work / "main.wy")
            for sample in range(n):
                pair("warm_edit", sample, sample + 2, warm, session)
        if session.returncode:
            raise subprocess.CalledProcessError(session.returncode, command)
    else:
        for sample in range(n):
            pair("warm_edit", sample, sample + 2, warm)
    return rows


def distribution(values):
    return dict(median=statistics.median(values), min=min(values), max=max(values))


def summarize(rows):
    report = {}
    for mode in ("clean", "warm_edit"):
        report[mode] = {}
        for tool in ("witchy", "go", "witchy_session"):
            selected = [row for row in rows if row["mode"] == mode and row["tool"] == tool]
            if not selected:
                continue
            summary = {}
            for name in ("build_ms", "launch_run_ms", "relaunch_ms"):
                values = [row[name] for row in selected]
                summary[name] = distribution(values)
            by_copy = {}
            for index, position in enumerate(("first", "second"), 1):
                launches = [row["launch_run_ms"] for row in selected if row.get("witchy_copy") == index]
                if launches:
                    by_copy[position] = dict(samples=len(launches), **distribution(launches))
            if by_copy:
                summary["launch_run_ms_by_copy"] = by_copy
            summary["phase_medians"] = {
                key: statistics.median(row["phases"][key] for row in selected)
                for key, value in selected[0]["phases"].items() if isinstance(value, int)
            }
            report[mode][tool] = summary
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--samples", type=int, default=9)
    parser.add_argument("--session", action="store_true", help="also time warm edits in one native build-session")
    args = parser.parse_args()
    if args.samples < 1:
        parser.error("--samples must be positive")
    source = (Path(__file__).resolve().parents[1] / "examples/native-scalar.wy").read_text()
    go = shutil.which("go")
    if not go:
        parser.error("go must be on PATH")
    with tempfile.TemporaryDirectory(prefix="witchy-go-") as work:
        rows = measure(Path(work), args.compiler.resolve(), go, source, args.samples, args.session)
    print(json.dumps({"go_version": subprocess.check_output([go, "version"], text=True).strip(),
                      "summary": summarize(rows), "samples": rows}, indent=2))


if __name__ == "__main__":
    main()
