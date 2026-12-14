"""Fast checks for native comparisons. Run with python3 benchmarks/test_run.py."""
import hashlib
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import run
import rust_baseline


class NativeRuns(unittest.TestCase):
    sides = ("go", "witchy", "rust")

    def measure(self, launch, trials=2):
        commands = {side: ([side], None) for side in self.sides}
        controls = {side: ([side + "-control"], None) for side in self.sides}
        with patch.object(run, "run", side_effect=launch):
            return run.native_runs(commands, controls, trials)

    def test_warmup_and_interleaved_measurements_keep_full_times(self):
        order = []

        def launch(command, stdin):
            order.append(command[0])
            output = b"42\n" if command[0].endswith("-control") else b"answer\n"
            return len(order) / 1000, subprocess.CompletedProcess(command, 0, output)

        results = self.measure(launch)
        first = list(self.sides) + [side + "-control" for side in self.sides]
        self.assertEqual(order, first + first + first[::-1])
        for i, side in enumerate(self.sides):
            self.assertEqual(results["warmup"]["launch_to_exit_ms"][side], 1 + i)
            self.assertEqual(results["warmup"]["startup_control_ms"][side], 4 + i)
            self.assertEqual(results["launch_to_exit_ms"][side], [7 + i, 18 - i])
            self.assertEqual(results["startup_control_ms"][side], [10 + i, 15 - i])
        self.assertEqual(results["output_sha256"], hashlib.sha256(b"answer\n").hexdigest())

    def test_a_bad_control_or_program_rejects_the_comparison(self):
        for broken in ("go", "witchy", "rust", "witchy-control", "go-control", "rust-control"):
            for status in (0, 1):
                def launch(command, stdin):
                    output = b"42\n" if command[0].endswith("-control") else b"answer\n"
                    failure = command[0] == broken
                    if failure and not status:
                        output = output.rstrip()
                    return 0.01, subprocess.CompletedProcess(command, status if failure else 0, output, b"failed")

                with self.subTest(broken=broken, status=status), self.assertRaises(ValueError):
                    self.measure(launch)

    def test_control_keeps_input_and_allocator_grants(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(subprocess, "run"):
            for kind, extra in (("output", []), ("allocator", ["--allocator"]),
                                ("input", ["--allocator", "--input=/tmp/fixture"])):
                flags = ["--output", *extra]
                controls = run.startup_commands("compiler", directory, None, flags, kind == "input")
                self.assertEqual(controls["witchy"], ([str(Path(directory) / ("startup-" + kind)), *flags], None))
                self.assertEqual(controls["go"][1], b"" if kind == "input" else None)


class RustBuilds(unittest.TestCase):
    def test_reuse_only_artifacts_for_the_selected_backend(self):
        def compile_program(self, program, source, binary):
            binary.write_bytes(b"program")

        version = subprocess.CompletedProcess([], 0, "rustc test\nhost: aarch64-apple-darwin\n")
        with tempfile.TemporaryDirectory() as directory, patch.object(rust_baseline.shutil, "which", return_value="mbx"), \
                patch.object(rust_baseline.platform, "platform", return_value="host"), patch.object(subprocess, "run", return_value=version), \
                patch.object(rust_baseline.RustBaseline, "compile", autospec=True, side_effect=compile_program) as compile:
            llvm = rust_baseline.RustBaseline(directory, "llvm")
            clif = rust_baseline.RustBaseline(directory, "cranelift")
            path, _ = llvm.build("startup")
            self.assertNotEqual(path, clif.build("startup")[0])
            self.assertEqual(path, llvm.build("startup")[0])
            self.assertEqual(compile.call_count, 2)
            self.assertIn("-Zcodegen-backend=cranelift", clif.flags)
            self.assertNotIn("-Zcodegen-backend=cranelift", llvm.flags)
            self.assertFalse(list(Path(directory).rglob("runs*.json")))


if __name__ == "__main__":
    unittest.main()
