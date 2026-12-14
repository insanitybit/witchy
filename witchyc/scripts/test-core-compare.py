"""Routing and fallback for the Lean checker, independent of a Lean installation."""
from pathlib import Path
import hashlib
import importlib.util
import json
import subprocess
import tempfile
import unittest
from unittest.mock import patch


source = Path(__file__).resolve().parents[1] / "tools" / "core-compare.py"
spec = importlib.util.spec_from_file_location("core_compare", source)
compare = importlib.util.module_from_spec(spec)
spec.loader.exec_module(compare)


class CheckerBatch(unittest.TestCase):
    def test_spread_and_reassemble_fixtures_in_discovery_order(self):
        def batch(paths, witchyc, checker):
            self.assertLessEqual(len(paths), compare.BATCH)
            return [str(i) for i in paths]

        with patch.object(compare, "compare_batch", side_effect=batch) as run:
            for n in (0, 1, compare.BATCH, 2 * compare.BATCH + 1):
                files = list(range(n))
                self.assertEqual(compare.compare_programs(files, "compiler", "checker", 2), list(map(str, files)))
            self.assertCountEqual([c.args[0] for c in run.call_args_list[-3:]], [files[i::3] for i in range(3)])

    def test_frame_order_count_and_verdict_lines(self):
        paths = ["a file", "second"]
        one, two = "f: accepted\n", "f: refused: borrowed\n"
        left, right = "== a file\n" + one, "== second\n" + two
        self.assertEqual(compare.split_verdicts(left + right, paths), [one, two])
        for bad in (left, left + left, right + left, left + right + left, left + "== second\n",
                    left + right.rstrip(), left + right + "unexpected\n"):
            with self.subTest(bad=bad):
                self.assertIsNone(compare.split_verdicts(bad, paths))

    def test_batch_failures_retry_each_input_and_preserve_its_status(self):
        paths = ["first", "second"]
        clean = "== first\nf: accepted\n== second\ng: accepted\n"
        for bad in (subprocess.TimeoutExpired("checker", 300), subprocess.CompletedProcess([], 1, clean, ""),
                    subprocess.CompletedProcess([], 0, clean, "warning"), subprocess.CompletedProcess([], 0, "", "")):
            answers = [subprocess.CompletedProcess([], 0, "f: accepted\n", ""),
                       subprocess.CompletedProcess([], 2, "error: invalid\n", "")]
            with self.subTest(bad=bad), patch.object(compare.subprocess, "run", side_effect=[bad, *answers]) as run:
                self.assertEqual(compare.check_files(paths, "checker"), answers)
                self.assertEqual([c.args[0] for c in run.call_args_list],
                                 [["checker", *paths], ["checker", "first"], ["checker", "second"]])

    def test_a_partial_hit_preserves_per_file_cache_entries(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(compare, "CACHE", directory):
            checker = Path(directory) / "checker"
            checker.write_bytes(b"model")
            def run(args, **kwargs):
                self.assertEqual([Path(p).read_text() for p in args[1:]], expected)
                lines = []
                for p in args[1:]:
                    if len(args) > 2:
                        lines.append(f"== {p}\n")
                    lines.append(f"{Path(p).read_text()}: accepted\n")
                return subprocess.CompletedProcess(args, 0, "".join(lines), "")

            with patch.object(compare.subprocess, "run", side_effect=run) as ran:
                expected = ["b"]
                compare.check_cores({0: "b"}, checker)
                expected = ["a", "c"]
                programs = {1: "a", 3: "b", 4: "c"}
                for _ in range(2):
                    results = compare.check_cores(programs, checker)
                    for i, name in programs.items():
                        self.assertEqual(results[i].stdout, f"{name}: accepted\n")
                self.assertEqual(ran.call_count, 2)
            digest = hashlib.sha256(b"model").hexdigest().encode()
            for name in programs.values():
                key = hashlib.sha256(b"witchy.borrowck-verdict.v1\0" + digest + b"\0" + name.encode()).hexdigest()
                saved = json.loads((Path(directory) / key[:2] / key).read_text())
                self.assertEqual(saved, dict(returncode=0, stdout=f"{name}: accepted\n", stderr=""))


if __name__ == "__main__":
    unittest.main()
