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
    for rule in ("guards", "joins", "induction", "masks", "continuation", "forwarding", "combination"):
        body(window, "window", WITCHY_NATIVE_RANGES="no-" + rule)
    # Change only the guard, the stride, or the callee contract. Reuse
    # both the source and output paths across failed edits and restores.
    edit = Path(tmp) / "edit.wy"
    stride = fixtures / "simd/inferred-stride.wy"
    assert b"main: never traps" in run(compiler, "wasm-traps", stride).stdout
    contract = """import console

fn read(data: &[U8], pos: U64) -> U64:
    requires pos < data.len()
    ensures true
    proof:
        auto
    return U8.to_u64(data[pos])

fn caller(data: &[U8], pos: U64) -> U64:
    ensures true
    proof:
        auto
    if pos >= data.len():
        return 0
    return read(data, pos)

fn main(console: Console<Write>):
    let a: [U8; 1] = [7]
    console.print_int(caller(a.slice(), 0))
"""
    for good, bad in (
        (proved.read_text(), (fixtures / "simd/past-window.refused.wy").read_text()),
        (proved.read_text(), proved.read_text().replace("offset < 16", "offset < 15")),
        (stride.read_text(), stride.read_text().replace("pos += 16", "pos += 17", 1)),
        (contract, contract.replace("requires pos <", "requires pos == 0 && pos <")),
    ):
        assert good != bad
        for target in ((), ("--target=native",)):
            output = exe if target else exe.with_suffix(".wasm")
            for source in (good, bad, good):
                edit.write_text(source)
                run(compiler, "build", edit, "-o", output, *target,
                    reject=b"W0402" if source == bad else None)
                if source == bad:
                    assert output.read_bytes() == previous
                else:
                    previous = output.read_bytes()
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
    readers = fixtures / "effects/readers.wy"
    report = run(compiler, "wasm-effects", readers).stdout
    for witness in (b"deferred entry remote_part", b"run other code via main -> Task.step",
                    b"suspend via remote_part -> pause", b"release via main -> Task.close"):
        assert witness in report, report
    run(compiler, "wasm-effects", "--check", "two<Memory>", "nosuspend", readers)
    run(compiler, "wasm-effects", "--check", "remote_part", "nosuspend", readers,
        reject=b"remote_part -> pause")
    run(compiler, "wasm-effects", "--check", "main", "noblock",
        fixtures / "closures/authority.wy", reject=b"main -> run_steps<Closure")
    cleanup = fixtures / "discard/own-at-scope-end.wy"
    report = run(compiler, "wasm-effects", cleanup).stdout
    assert b"host console write via main -> Both.discard" in report, report
    run(compiler, "wasm-effects", "--check", "Vec.close<U64>", "noalloc", cleanup)
    print("Optimization checks passed")
