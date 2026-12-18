#!/usr/bin/env python3
"""Witchy against Go and optionally Rust on matched programs (docs/benchmarks.md).

Builds each `go/NAME/main.go` and `witchy/NAME.wy`, checks that both print the same bytes, and
times each launch through exit. Native ratios exclude the measured Witchy sandbox interval.
Raw samples and small-program controls remain in the JSON.
For Wasm, the host times startup and guest execution separately.

    python3 benchmarks/run.py --compiler PATH --host PATH [--runs N] [NAME ...]
    python3 benchmarks/run.py --compiler PATH --target macos-arm64 [--runs N] [NAME ...]

The compiler inherits the proof configuration it needs (for a
development build, WITCHY_WASM_READY_BINDING and WITCHY_PROOF_CACHE) already set by the caller.
"""
import argparse, hashlib, json, os, re, shutil, statistics, subprocess, sys, tempfile, time
from pathlib import Path

from native_timing import launch

HERE = os.path.dirname(os.path.abspath(__file__))

# Workload inventory from the Benchmarks Game index.
WORKLOADS = {
    "fannkuch-redux": "fannkuch-redux",
    "n-body": "nbody",
    "spectral-norm": "spectral",
    "mandelbrot": "mandel",
    "fasta": "fasta",
    "k-nucleotide": "k-nucleotide",
    "reverse-complement": "reverse-complement",
    "binary-trees": "trees",
    "pidigits": "pidigits",
    "regex-redux": "regex-redux",
}

BENCHMARKS = {
    "fannkuch-redux": ([], ["--unmetered"]),
    "pidigits": (["--heap-pages=64"], ["--memory-pages=80", "--allocator", "--unmetered"]),
    "regex-redux": (["--heap-pages=64"], ["--memory-pages=80", "--allocator", "--unmetered"]),
    "reverse-complement": (["--heap-pages=64"], ["--memory-pages=80", "--allocator", "--unmetered"]),
    "k-nucleotide": (["--heap-pages=64"], ["--memory-pages=80", "--allocator", "--unmetered"]),
    "mandel": ([], ["--unmetered"]),
    "fasta": ([], ["--unmetered", "--output-bytes=4000000"]),
    "nbody": ([], ["--unmetered"]),
    "spectral": (["--heap-pages=16"], ["--allocator", "--unmetered", "--memory-pages=20"]),
    "trees": (["--heap-pages=2048"], ["--allocator", "--unmetered", "--memory-pages=4096"]),
}

def run(command, stdin=None):
    started = time.perf_counter()
    done = subprocess.run(command, capture_output=True, input=stdin)
    return time.perf_counter() - started, done

def startup_commands(compiler, work, rust, flags, piped):
    """Match the native grants. The controls print 42 and do no workload I/O."""
    kind = "input" if piped else "allocator" if "--allocator" in flags else "output"
    go = os.path.join(work, "startup-go")
    native = os.path.join(work, "startup-" + kind)
    if not os.path.exists(go):
        subprocess.run(["go", "build", "-o", go, os.path.join(HERE, "startup", "main.go")], check=True)
    if not os.path.exists(native):
        source = os.path.join(HERE, "startup", kind + ".wy")
        subprocess.run([compiler, "build", source, "-o", native, "--target=macos-arm64"], check=True)
    stdin = b"" if piped else None
    controls = {"go": ([go], stdin), "witchy": ([native, *flags], None)}
    if rust:
        controls["rust"] = (rust.build("startup")[0], stdin)
    return controls


def native_runs(commands, controls, count, *, include_sandbox=False):
    """Warm each executable once, then rotate and reverse order to share drift."""
    samples = {side: [] for side in commands}
    startup = {side: [] for side in commands}
    comparison = {side: [] for side in commands}
    sandbox, control_sandbox = [], []
    expected = None
    for trial in range(-1, count):
        sides = list(commands)
        offset = max(0, trial) // 2 % len(sides)
        sides = sides[offset:] + sides[:offset]
        groups = [(commands, samples), (controls, startup)]
        if trial >= 0 and trial % 2:
            sides.reverse()
            groups.reverse()
        for programs, timings in groups:
            for side in sides:
                command, stdin = programs[side]
                measured = launch(command, stdin, measure_sandbox=side == "witchy" and not include_sandbox)
                if expected is None:
                    expected = measured.stdout  # Go warmup
                control = programs is controls
                if measured.stdout != (b"42\n" if control else expected):
                    raise ValueError(f"{side} {'startup control' if control else 'workload'} output differs")
                timings[side].append(measured.launch_ms)
                if not control:
                    comparison[side].append(measured.comparison_ms)
                if measured.sandbox_ns is not None:
                    (control_sandbox if control else sandbox).append(measured.sandbox_ns)

    result = {"launch_to_exit_ms": samples, "startup_control_ms": startup, "comparison_ms": comparison}
    warmup = {key: {side: values.pop(0) for side, values in group.items()} for key, group in result.items()}
    if not include_sandbox:
        for key, values in (("witchy_sandbox_ns", sandbox), ("witchy_control_sandbox_ns", control_sandbox)):
            warmup[key] = values.pop(0)
            result[key] = values
    return {**result, "warmup": warmup, "output_sha256": hashlib.sha256(expected).hexdigest()}


def print_native(name, result):
    values = {side: statistics.median(times) for side, times in result["comparison_ms"].items()}
    row = f"{name:20} {values['go']:9.2f} {values['witchy']:9.2f}"
    if "rust" in values:
        row += f" {values['rust']:9.2f}"
    row += f" {values['witchy'] / values['go']:7.2f}"
    if "rust" in values:
        row += f" {values['witchy'] / values['rust']:7.2f}"
    print(row, flush=True)


PARALLEL = {"fannkuch-redux", "spectral", "mandel", "trees", "k-nucleotide", "regex-redux", "reverse-complement"}

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--compiler", required=True)
    parser.add_argument("--host")
    parser.add_argument("--target", choices=("wasm", "macos-arm64"), default="wasm")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--parallel", action="store_true",
                        help="run the threaded native variants, or a named subset")
    parser.add_argument("--rust-cache", help="compare with Rust and reuse builds in this directory")
    parser.add_argument("--rust-backend", choices=("llvm", "cranelift"),
                        help="compare with Rust using this backend (default with --rust-cache: llvm)")
    parser.add_argument("--include-sandbox", action="store_true",
                        help="compare full native launches, including with older Witchy compilers")
    parser.add_argument("--json", type=Path, help="write native comparison, launch, sandbox and control samples")
    parser.add_argument("--fasta-size", type=int, default=1000, help="FASTA size for input-driven workloads")
    parser.add_argument("names", nargs="*", metavar="WORKLOAD")
    options = parser.parse_args()
    native = options.target == "macos-arm64"
    if not native and options.host is None:
        parser.error("--host is required for the Wasm target")
    if options.runs < 1:
        parser.error("--runs must be positive")
    if options.fasta_size < 1:
        parser.error("--fasta-size must be positive")
    if not native and (options.rust_cache or options.rust_backend or options.json):
        parser.error("--rust-cache, --rust-backend and --json require --target macos-arm64")
    if options.include_sandbox and not native:
        parser.error("--include-sandbox requires --target macos-arm64")
    if options.parallel and not native:
        parser.error("--parallel requires --target macos-arm64")
    names = options.names or [key for key, name in WORKLOADS.items()
                              if not options.parallel or name in PARALLEL]
    for workload in names:
        if workload not in WORKLOADS:
            parser.error(f"unknown Benchmarks Game workload: {workload}")
        if options.parallel and WORKLOADS[workload] not in PARALLEL:
            parser.error(f"no parallel variant for {workload}")
    print("Benchmarks Game workloads at local input sizes.")
    if options.parallel:
        print("Witchy uses native threads. Worker startup and joins are timed.")
        print("Most Go programs here use one thread, so these ratios do not compare the languages.")
    temporary = tempfile.TemporaryDirectory(prefix="witchy-bench-")
    work = os.path.realpath(temporary.name)
    rust = None
    records = []
    if native:
        if options.rust_cache or options.rust_backend:
            from rust_baseline import RustBaseline
            options.rust_backend = options.rust_backend or "llvm"
            try:
                rust = RustBaseline(options.rust_cache or os.path.join(work, "rust"), options.rust_backend)
            except (ValueError, subprocess.CalledProcessError) as exc:
                parser.error(str(exc))
            backend = {"llvm": "LLVM", "cranelift": "Cranelift"}[options.rust_backend]
            print(f"Rust/{backend} with {rust.compiler.splitlines()[0]}")
        print(f"Launch to exit in ms, median of {options.runs} after one warmup.")
        if options.include_sandbox:
            print("Full launch times and ratios include sandbox setup.")
        else:
            print("Witchy times and ratios exclude each launch's measured sandbox setup.")
        if options.json:
            print("The JSON retains the full times and separate startup controls.")
        print(f"{'program':20} {'Go':>9} {'Witchy':>9}" +
              (f" {'Rust':>9} {'W/Go':>7} {'W/Rust':>7}" if rust else f" {'W/Go':>7}"))
    else:
        print(f"{'program':10} {'go':>9} {'witchy':>9} {'ratio':>6} {'startup':>9} {'run':>9}  (best of {options.runs}, ms)")
    failed = False
    fasta_input = None
    for workload in names:
        name = WORKLOADS[workload]
        build, flags = BENCHMARKS[name]
        go = os.path.join(work, name + "-go")
        subprocess.run(["go", "build", "-o", go, os.path.join(HERE, "go", name, "main.go")], check=True)
        stdin = None
        input_path = None
        if name in {"k-nucleotide", "reverse-complement", "regex-redux"}:
            input_path = os.path.join(work, "fasta-input")
            if fasta_input is None:
                generator = os.path.join(work, "fasta-input-generator")
                subprocess.run(["go", "build", "-o", generator, os.path.join(HERE, "go", "fasta", "main.go")], check=True)
                fasta_input = subprocess.check_output([generator, str(options.fasta_size)])
                with open(input_path, "wb") as input_file:
                    input_file.write(fasta_input)
            stdin = fasta_input
        source_name = "parts/spectral-paired.wy" if native and name == "spectral" else name + ".wy"
        source = (os.path.join(HERE, "..", "tests", "fixtures", "benchmarks", name + ".wy")
                  if name in {"k-nucleotide", "reverse-complement"} else os.path.join(HERE, "witchy", source_name))
        if options.parallel:
            source = os.path.join(HERE, "witchy", "parallel", name + ".wy")
        artifact = os.path.join(work, name + ("-native" if native else ".wasm"))
        if native:
            compile_cmd = [options.compiler, "build", source, "-o", artifact, "--target=macos-arm64"]
            witchy = [artifact, "--output", *(["--allocator"] if options.parallel or "--allocator" in flags else [])]
        else:
            compile_cmd = [options.compiler, "wasm-checked", source, "-o", artifact, *build]
            witchy = [options.host, artifact, "--output", "--deadline-ms=120000", *flags, "--time"]
        if input_path is not None:
            witchy.append("--input=" + input_path)
        built = subprocess.run(compile_cmd, capture_output=True)
        if built.returncode != 0:
            print(f"{workload:18} Witchy build failed: {built.stderr.decode(errors='replace')[-300:]}"); failed = True; continue
        go_args = {"fannkuch-redux": ["10"], "pidigits": ["1000"]}
        go_command = [go, *go_args.get(name, [])]
        if native:
            try:
                commands = {"go": (go_command, stdin), "witchy": (witchy, None)}
                if rust:
                    rust_command, compile_ms = rust.build(name)
                    commands["rust"] = (rust_command, stdin)
                controls = startup_commands(options.compiler, work, rust, witchy[1:], stdin is not None)
                result = native_runs(commands, controls, options.runs, include_sandbox=options.include_sandbox)
                result["workload"] = workload
                result["witchy_control"] = os.path.basename(controls["witchy"][0][0])
                if rust:
                    result["rust_original_build_ms"] = compile_ms
                print_native(workload, result)
                records.append(result)
            except (ValueError, subprocess.CalledProcessError) as exc:
                print(f"{workload}: {exc}", file=sys.stderr)
                failed = True
            continue
        go_times, witchy_times, startups, runs, outputs = [], [], [], [], set()
        for _ in range(options.runs):
            elapsed, done = run(go_command, stdin)
            if done.returncode:
                print(f"{workload:18} Go run failed: {done.stderr.decode(errors='replace')[-300:]}")
                failed = True
                break
            go_times.append(elapsed)
            outputs.add(("go", hashlib.sha256(done.stdout).hexdigest()))
            elapsed, done = run(witchy); witchy_times.append(elapsed)
            outputs.add(("witchy", hashlib.sha256(done.stdout).hexdigest()))
            found = re.search(rb"time startup ([0-9.]+) ms run ([0-9.]+) ms", done.stderr)
            if done.returncode != 0 or not found:
                print(f"{workload:18} Witchy run failed: {done.stderr.decode(errors='replace')[-300:]}"); failed = True; break
            startups.append(float(found[1])); runs.append(float(found[2]))
        else:
            if len({digest for _, digest in outputs}) != 1:
                print(f"{workload:18} outputs differ"); failed = True; continue
            best_go, best_witchy = min(go_times) * 1e3, min(witchy_times) * 1e3
            print(f"{workload:18} {best_go:9.1f} {best_witchy:9.1f} {best_witchy / best_go:6.2f} {min(startups):9.1f} {min(runs):9.1f}")
    if options.json:
        compiler = Path(shutil.which(options.compiler) or options.compiler)
        report = {"witchyc_sha256": hashlib.sha256(compiler.read_bytes()).hexdigest(),
                  "go_version": subprocess.check_output(["go", "version"], text=True).strip(),
                  "target": options.target, "parallel": options.parallel, "runs": options.runs,
                  "fasta_size": options.fasta_size, "rust_backend": options.rust_backend,
                  "comparison": "launch_to_exit" if options.include_sandbox else "launch_minus_sandbox",
                  "results": records}
        if rust:
            report.update(rustc=rust.compiler, rust_flags=rust.flags)
        options.json.write_text(json.dumps(report, indent=2) + "\n")
    sys.exit(1 if failed else 0)

if __name__ == "__main__":
    main()
