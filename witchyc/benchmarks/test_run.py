"""Fast checks for native comparisons. Run with python3 benchmarks/test_run.py."""
import hashlib
import io
import runpy
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import native_timing
import run
import rust_baseline


class NativeRuns(unittest.TestCase):
    sides = ("go", "witchy", "rust")

    def measure(self, launch, trials=2, *, include_sandbox=False):
        commands = {side: ([side], None) for side in self.sides}
        controls = {side: ([side + "-control"], None) for side in self.sides}

        def complete(command, **kwargs):
            measure = command[0].startswith("witchy") and not include_sandbox
            self.assertEqual(command[1:], ["--measure-sandbox"] if measure else [])
            response = launch(command[0])
            if command[1:]:
                response.stdout += b"witchy sandbox ns 500000\n"
            return response

        clock = [tick for ms in range(1, 6 * (trials + 1) + 1) for tick in (0, ms * 1_000_000)]
        with patch.object(subprocess, "run", side_effect=complete), \
                patch.object(native_timing.time, "perf_counter_ns", side_effect=clock):
            return run.native_runs(commands, controls, trials, include_sandbox=include_sandbox)

    def test_warmup_and_interleaved_measurements_keep_full_times(self):
        order = []

        def launch(name):
            order.append(name)
            output = b"42\n" if name.endswith("-control") else b"answer\n"
            return subprocess.CompletedProcess([name], 0, output)

        results = self.measure(launch)
        first = list(self.sides) + [side + "-control" for side in self.sides]
        self.assertEqual(order, first + first + first[::-1])
        for i, side in enumerate(self.sides):
            self.assertEqual(results["warmup"]["launch_to_exit_ms"][side], 1 + i)
            self.assertEqual(results["warmup"]["startup_control_ms"][side], 4 + i)
            self.assertEqual(results["launch_to_exit_ms"][side], [7 + i, 18 - i])
            self.assertEqual(results["startup_control_ms"][side], [10 + i, 15 - i])
        self.assertEqual(results["comparison_ms"]["witchy"], [7.5, 16.5])
        self.assertEqual(results["warmup"]["comparison_ms"]["witchy"], 1.5)
        for key in ("witchy_sandbox_ns", "witchy_control_sandbox_ns"):
            self.assertEqual(results[key], [500000, 500000])
            self.assertEqual(results["warmup"][key], 500000)
        for side in ("go", "rust"):
            self.assertEqual(results["comparison_ms"][side], results["launch_to_exit_ms"][side])
        self.assertEqual(results["output_sha256"], hashlib.sha256(b"answer\n").hexdigest())

    def test_a_bad_control_or_program_rejects_the_comparison(self):
        for broken in ("go", "witchy", "rust", "witchy-control", "go-control", "rust-control"):
            for status in (0, 1):
                def launch(name):
                    output = b"42\n" if name.endswith("-control") else b"answer\n"
                    failure = name == broken
                    if failure and not status:
                        output = output.rstrip()
                    return subprocess.CompletedProcess([name], status if failure else 0, output, b"failed")

                with self.subTest(broken=broken, status=status), self.assertRaises(ValueError):
                    self.measure(launch)

    def test_explicit_full_launch_supports_older_compilers(self):
        def launch(name):
            output = b"42\n" if name.endswith("-control") else b"answer"
            return subprocess.CompletedProcess([name], 0, output)

        results = self.measure(launch, include_sandbox=True)
        self.assertEqual(results["comparison_ms"], results["launch_to_exit_ms"])
        self.assertNotIn("witchy_sandbox_ns", results)
        self.assertNotIn("witchy_control_sandbox_ns", results["warmup"])

    def test_adjust_each_launch_before_taking_medians_and_ratios(self):
        # Workload and control durations vary independently. A difference
        # of the two medians would give 5 ms, the paired median is 6 ms.
        printed = b"\xffwitchy sandbox ns 35\n\x00"
        # (elapsed ms, sandbox ms), beginning with each binary's warmup.
        reports = {
            "witchy": iter([(3, 1), (14, 6), (10, 9), (21, 15)]),
            "witchy-control": iter([(11, 2), (11, 7), (11, 1), (11, 9)]),
        }
        now = 0

        def complete(command, **kwargs):
            nonlocal now
            name = command[0]
            output = b"42\n" if name.endswith("-control") else printed
            elapsed, sandbox = next(reports[name]) if name in reports else (4, None)
            now += elapsed * 1_000_000
            if sandbox is not None:
                output += f"witchy sandbox ns {sandbox * 1_000_000}\n".encode()
            return subprocess.CompletedProcess(command, 0, output)

        commands = {side: ([side], None) for side in ("go", "witchy")}
        controls_cmd = {side: ([side + "-control"], None) for side in commands}
        with patch.object(subprocess, "run", side_effect=complete), \
                patch.object(native_timing.time, "perf_counter_ns", side_effect=lambda: now):
            result = run.native_runs(commands, controls_cmd, 3)
        self.assertEqual(result["comparison_ms"]["witchy"], [8, 1, 6])
        self.assertEqual(result["witchy_sandbox_ns"], [6_000_000, 9_000_000, 15_000_000])
        self.assertEqual(result["witchy_control_sandbox_ns"], [7_000_000, 1_000_000, 9_000_000])
        self.assertEqual(result["output_sha256"], hashlib.sha256(printed).hexdigest())
        with patch("sys.stdout", new_callable=io.StringIO) as output:
            run.print_native("probe", result)
        self.assertEqual(output.getvalue().split(), ["probe", "4.00", "6.00", "1.50"])

    def test_missing_or_impossible_sandbox_time_fails(self):
        for field in (b"", b"xyz\n", b"-1\n", b"1.5\n", b"0\n", b"1", b"1\nextra", b"99\n", b"100\n"):
            data = b"answer" + (b"witchy sandbox ns " + field if field else b"")
            result = subprocess.CompletedProcess([], 0, data)
            with self.subTest(field=field), patch.object(subprocess, "run", return_value=result), \
                    patch.object(native_timing.time, "perf_counter_ns", side_effect=[0, 99]), \
                    self.assertRaises(ValueError):
                native_timing.launch(["witchy"], measure_sandbox=True)

    def test_unsupported_timer_requires_explicit_full_launch(self):
        refusal = subprocess.CompletedProcess([], 2, b"", b"usage: executable ...\n")
        with patch.object(subprocess, "run", return_value=refusal) as run_command, \
                self.assertRaisesRegex(ValueError, "--include-sandbox"):
            native_timing.launch(["old"], measure_sandbox=True)
        run_command.assert_called_once()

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


class NativeBuildTiming(unittest.TestCase):
    def test_identical_builds_are_compared_by_launch_order(self):
        script = Path(__file__).resolve().parents[1] / "scripts/bench-native-go.py"
        summarize = runpy.run_path(str(script))["summarize"]
        rows = []
        for sample in range(3):
            for tool in ("witchy", "witchy_session", "go"):
                row = dict(mode="warm_edit", tool=tool, build_ms=6, relaunch_ms=2,
                           launch_run_ms=4, phases={})
                if tool != "go":
                    first = (tool == "witchy") == (sample % 2 == 0)
                    row.update(witchy_copy=1 if first else 2, launch_run_ms=50 if first else 5)
                rows.append(row)
        report = summarize(rows)["warm_edit"]
        self.assertNotIn("launch_run_ms_by_copy", report["go"])
        for tool, count in (("witchy", 2), ("witchy_session", 1)):
            positions = report[tool]["launch_run_ms_by_copy"]
            self.assertEqual(positions["first"]["samples"], count)
            self.assertEqual(positions["second"]["samples"], 3 - count)
            self.assertEqual(positions["first"]["median"], 50)
            self.assertEqual(positions["second"]["median"], 5)
            self.assertEqual(report[tool]["relaunch_ms"]["median"], 2)


if __name__ == "__main__":
    unittest.main()
