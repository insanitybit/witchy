"""Check optimized native IR and verified effects. Supply a release compiler
and the same proof environment as native-checked.py. Uses no timing thresholds.
"""
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

compiler = Path(sys.argv[1]).resolve()
fixtures = Path(__file__).resolve().parents[1] / "tests" / "fixtures"
env = {k: v for k, v in os.environ.items() if not k.startswith("WITCHY_NATIVE_")}


def run(*args, reject=None, **options):
    proc = subprocess.run(args, env=env | options, capture_output=True, timeout=120)
    if reject:
        assert proc.returncode > 0 and reject in proc.stderr, (args, proc.stderr)
    else:
        assert proc.returncode == 0, (args, proc.stderr)
    return proc


def body(source, name, *flags, **options):
    result = run(compiler, "build", source, "-o", exe, "--target=native",
                 "--profile=release", WITCHY_NATIVE_CLIF=name, **options)
    assert run(exe, "--output", *flags).stdout == source.with_suffix(".expected").read_bytes()
    marker = f"; {name} after Cranelift's mid-end\n"
    return result.stderr.decode().split(marker)[1].split("}", 1)[0]


with tempfile.TemporaryDirectory() as tmp:
    exe = Path(tmp) / "program"
    window = fixtures / "simd/guarded-window.wy"
    ir = body(window, "window")
    assert len(re.findall(r"\bload\.(?:i64x2|i8x16)\b", ir)) == 2, ir
    assert ir.count("vhigh_bits") == 1 and ir.count("icmp eq") == 2, ir
    assert not re.search(r"\b(trapnz|insertlane|extractlane|call)\b", ir), ir
    assert "trapnz" in body(window, "window", WITCHY_NATIVE_RANGES="off")
    proved = fixtures / "simd/proved-window.wy"
    assert b"main: never traps" in run(compiler, "wasm-traps", proved).stdout
    body(proved, "window")
    previous = exe.read_bytes()
    # Same path and cache, changed precondition use. A failed proof must
    # preserve the preceding executable, even if every ordinal is unchanged.
    edit = Path(tmp) / "edit.wy"
    edit.write_bytes(proved.read_bytes())
    for src in (proved, fixtures / "simd/past-window.refused.wy", proved):
        edit.write_bytes(src.read_bytes())
        if src == proved:
            run(compiler, "build", edit, "-o", exe, "--target=native")
            previous = exe.read_bytes()
        else:
            run(compiler, "build", edit, "-o", exe, "--target=native", reject=b"W0402")
            assert exe.read_bytes() == previous
    isolated = {"WITCHY_NATIVE_INLINING": "off"}
    mixed = fixtures / "slices/mixed-proof.wy"
    ir = body(mixed, "mixed", WITCHY_NATIVE_RANGES="off", **isolated)
    assert ir.count("trapnz") == 1, ir
    args = fixtures / "functions/forward-arguments.wy"
    for name in ("inner", "relay", "second"):
        ir = body(args, name, "--allocator", **isolated)
        assert "(i64) -> i64" in ir.splitlines()[0], ir
        run(exe, "--output", reject=b"Allocator requires --allocator")
    ir = body(args, "inner", "--allocator", WITCHY_NATIVE_ARGUMENTS="off", **isolated)
    assert "(i64, i64, i64, i64)" in ir.splitlines()[0], ir
    for promise in ("noalloc", "noblock", "noreentry", "nosuspend"):
        run(compiler, "wasm-effects", "--check", "inner", promise, args)
    run(compiler, "wasm-effects", "--check", "forward", "noblock", args,
        reject=b"forward -> emit")
    print("Optimization checks passed")
