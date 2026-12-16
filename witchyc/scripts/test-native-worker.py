#!/usr/bin/env python3
"""Exercise normal CLI publication across separate processes on a native host."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


def exercise(compiler, root, proofs):
    # A private copy can only match the worker this test started.
    driver = root / "witchyc"
    shutil.copy2(compiler, driver)
    entry, module, output = root / "app.wy", root / "maths.wy", root / "app"
    cache = root / "proofs"
    cache.mkdir(mode=0o700)
    env = {k: v for k, v in os.environ.items() if not k.startswith("WITCHY_")}
    env["WITCHY_PROOF_CACHE"] = str(cache)
    if proofs:
        env["WITCHY_WASM_READY_BINDING"] = os.environ["WITCHY_WASM_READY_BINDING"]

    def build(*flags, refuse=False, **options):
        previous = output.read_bytes() if output.exists() else None
        result = subprocess.run(
            [driver, "build", entry, "-o", output, "--target=native", "--measure", *flags],
            env=env | options, capture_output=True, timeout=60,
        )
        if refuse:
            assert result.returncode and result.stderr and not result.stdout
            assert output.read_bytes() == previous
            return
        assert result.returncode == 0, result.stderr
        return json.loads(result.stdout)

    def check_output(expected):
        actual = subprocess.check_output([output, "--output"], timeout=10)
        assert actual == f"{expected}\n".encode(), actual
        binary = output.read_bytes()
        assert build(WITCHY_COMPILER_WORKER="off")["worker_pid"] == 0
        assert output.read_bytes() == binary

    entry.write_text('import "maths.wy"\n\nfn main(out: Console<Write>):\n'
                     '    out.print_int(maths.transform(40))\n' + "// padding\n" * 100)
    module.write_text("pub fn transform(n: U64) -> U64:\n    return n + 1\n")
    assert build()["worker_pid"] == 0
    worker = build()["worker_pid"]
    assert worker, "a free worker slot and a supported native host are required"
    check_output(41)
    assert build()["reused_object"]
    module.write_text("pub fn transform(n: U64) -> U64:\n    return n + 2\n")
    changed = build()
    assert changed["worker_pid"] == worker and not changed["reused_object"]
    check_output(42)
    assert build(WITCHY_NATIVE_OPT="off")["worker_pid"] == 0
    assert build("--profile=debug")["worker_pid"] == 0
    manifest = root / "launch.toml"
    manifest.write_text("[launch]\nversion = 1\n")
    flag = f"--manifest={manifest}"
    assert build(flag)["worker_pid"] == worker
    manifest.write_text("[launch]\nversion = 2\n")
    build(flag, refuse=True)
    entry.with_suffix(".policy").write_text("refuse all\n")
    build(refuse=True)
    entry.with_suffix(".policy").unlink()
    module.write_text("pub fn transform() -> U64:\n    return 0\n")
    build(refuse=True)

    if proofs:
        entry.write_text("fn value() -> U64:\n    ensures result == 42\n"
                         "    proof:\n        auto\n    return 42\n\n"
                         "fn main(out: Console<Write>):\n    out.print_int(value())\n")
        force = {"WITCHY_COMPILER_WORKER": "on"}
        assert build(**force)["lean_invocations"] > 0
        assert build(**force)["worker_pid"] == worker
        assert build(**force)["reused_object"]
        check_output(42)
        accepted = cache / "accepted.v1"
        accepted.write_bytes(b"")
        assert build(**force)["lean_invocations"] > 0
        assert build(**force)["reused_object"]
        key = accepted.read_bytes().split()[0]
        (cache / "refused.v1").write_bytes(key + b" denied\n")
        build(refuse=True, **force)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--proofs", action="store_true", help="also exercise a ready proof binding")
    args = parser.parse_args()
    if args.proofs and not os.environ.get("WITCHY_WASM_READY_BINDING"):
        parser.error("--proofs requires WITCHY_WASM_READY_BINDING")
    if not __debug__:
        parser.error("enable Python assertions")
    with tempfile.TemporaryDirectory() as temp:
        exercise(args.compiler, Path(temp).resolve(), args.proofs)
    print("Native worker checks passed")
