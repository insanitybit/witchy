"""Cache Rust executables. The language runner times them alongside every other implementation."""
import fcntl
import hashlib
import json
import os
import pathlib
import platform
import shutil
import subprocess
import tempfile
import time

HERE = pathlib.Path(__file__).resolve().parent
CASES = {
    "pidigits": ("pidigits-rust-4", 1000),
    "regex-redux": ("regexredux-rust-1", None),
    "reverse-complement": ("revcomp-rust-2", None),
    "trees": ("binarytrees-rust-5", 16),
    "k-nucleotide": ("knucleotide-rust-1", None),
    "fannkuch-redux": ("fannkuchredux-rust-2", 10),
    "fasta": ("fasta-rust-3", 250000),
    "mandel": ("mandelbrot-rust-1", 2000),
    "nbody": ("nbody-rust-1", 1000000),
    "spectral": ("spectralnorm-rust-1", 1000),
}
CARGO_PROGRAMS = {"pidigits-rust-4", "regexredux-rust-1", "revcomp-rust-2", "binarytrees-rust-5"}
FLAGS = ["-C", "opt-level=3", "-C", "target-cpu=native", "-C", "codegen-units=1"]


class RustBaseline:
    def __init__(self, cache, backend):
        self.cache = pathlib.Path(cache).expanduser().resolve()
        self.mbx = shutil.which("mbx")
        if not self.mbx:
            raise ValueError("Rust builds require mbx on PATH")
        self.rustc = os.environ.get("RUSTC", "rustc")
        version = subprocess.run([self.mbx, "exec", self.rustc, "-vV"], capture_output=True, text=True)
        if version.returncode:
            raise ValueError(f"Cannot run {self.rustc} through MBX. {version.stderr.strip()}")
        self.compiler = version.stdout
        self.target = next(line.split()[1] for line in self.compiler.splitlines() if line.startswith("host:"))
        self.flags = FLAGS + (["-Zcodegen-backend=cranelift"] if backend == "cranelift" else [])

    def build(self, name):
        if name == "startup":
            program, size = "startup", None
            source = HERE / "startup/main.rs"
        else:
            program, size = CASES[name]
            source = HERE / "rust" / f"{program}.rs"
        identity = {
            "source": hashlib.sha256(source.read_bytes()).hexdigest(),
            "compiler": self.compiler,
            "host": platform.platform(),
            "machine": platform.node(),
            "flags": self.flags,
        }
        if program in CARGO_PROGRAMS:
            identity["cargo"] = hashlib.sha256(
                (HERE / "rust/Cargo.toml").read_bytes() + (HERE / "rust/Cargo.lock").read_bytes()
            ).hexdigest()
        key = hashlib.sha256(json.dumps(identity, sort_keys=True).encode()).hexdigest()
        directory = self.cache / key
        directory.mkdir(parents=True, exist_ok=True)
        artifact = directory / program
        record = directory / "build.json"
        with (directory / "lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            if not artifact.is_file() or not record.is_file():
                with tempfile.TemporaryDirectory(dir=directory) as scratch:
                    binary = pathlib.Path(scratch) / program
                    start = time.perf_counter()
                    self.compile(program, source, binary)
                    elapsed = (time.perf_counter() - start) * 1000
                    binary.replace(artifact)
                    record.write_text(json.dumps({"compile_ms": elapsed, **identity}, indent=2) + "\n")
            build = json.loads(record.read_text())
        return [artifact, *([str(size)] if size is not None else [])], build["compile_ms"]

    def compile(self, program, source, binary):
        if program in CARGO_PROGRAMS:
            # Pass the backend to target dependencies too. Build scripts run on the host.
            profile = hashlib.sha256(json.dumps([self.compiler, self.flags]).encode()).hexdigest()
            target = self.cache / "cargo-target" / profile
            built = subprocess.run([
                self.mbx, "exec", "cargo", "build", "--release", "--locked", "--offline",
                "--manifest-path", HERE / "rust/Cargo.toml", "--target-dir", target,
                "--target", self.target, "--bin", program,
            ], capture_output=True, env=dict(os.environ, CARGO_ENCODED_RUSTFLAGS="\x1f".join(self.flags)))
            if built.returncode == 0:
                shutil.copy2(target / self.target / "release" / program, binary)
        else:
            built = subprocess.run([self.mbx, "exec", self.rustc, *self.flags, source, "-o", binary],
                                   capture_output=True)
        if built.returncode:
            message = built.stderr.decode(errors="replace")
            if "-Zcodegen-backend=cranelift" in self.flags:
                message += "\nRust/Cranelift requires a nightly rustc with rustc-codegen-cranelift-preview."
            raise ValueError(message)
