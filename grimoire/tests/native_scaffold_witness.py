"""Exercise the standalone Witchy scaffolder and a copy with a small entry budget."""

from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


def tree(project):
    return {item.relative_to(project).as_posix(): item.read_bytes() if item.is_file() else None
            for item in project.rglob("*")}


def exercise(binary, limited):
    with TemporaryDirectory() as directory:
        workspace = Path(directory).resolve()

        def run(*words, executable=binary):
            return subprocess.run([executable, "new", *words], cwd=workspace,
                                  env={"PATH": "/nonexistent"}, capture_output=True, timeout=5)

        app = {"witchy.toml", "main.grants.toml", "main.policy", "main.wy"}
        for name, args, expected in [
            ("fixture-app", ("fixture-app",), app),
            ("fixture-exe", ("--exe", "fixture-exe"), app),
            ("fixture-lib", ("fixture-lib", "--lib"), {"witchy.toml", "fixture_lib.wy", "test.wy"}),
            ("fixture-service", ("--service", "fixture-service"), app | {"data", "reply.wy", "test.wy"}),
            ("fixture-tool", ("fixture-tool", "--tool"), app),
        ]:
            created = run(*args)
            assert created.returncode == 0 and not created.stderr, created
            state = tree(workspace / name)
            assert state.keys() == expected, state.keys()
            refused = run(*args)
            assert refused.returncode == 1 and not refused.stdout and b" exists:" in refused.stderr, refused
            assert tree(workspace / name) == state

        reply = (workspace / "fixture-service/reply.wy").read_bytes()
        assert b"content-length: 27" in reply and b"hello from fixture-service" in reply
        assert b'import "fixture_lib.wy"' in (workspace / "fixture-lib/test.wy").read_bytes()

        occupied = workspace / "occupied"
        occupied.mkdir()
        sentinel = occupied / "untouched"
        sentinel.write_bytes(b"prior state")
        link = workspace / "linked"
        link.symlink_to(workspace / "absent")
        for name in ("occupied", "linked", ".", "../outside", "/absolute", "UPPER", "a" * 65):
            refused = run(name)
            assert refused.returncode == 1 and not refused.stdout and refused.stderr, refused
        assert sentinel.read_bytes() == b"prior state"
        assert link.is_symlink() and not link.resolve().exists()

        with ThreadPoolExecutor(2) as pool:
            results = list(pool.map(lambda _: run("fixture-race"), range(2)))
        assert sorted(result.returncode for result in results) == [0, 1], results
        assert tree(workspace / "fixture-race").keys() == app

        failure = run("fixture-interrupted", "--service", executable=limited)
        assert failure.returncode == 1 and not failure.stdout and b"could not write the project" in failure.stderr, failure
        assert not (workspace / "fixture-interrupted").exists()
        assert not list(workspace.glob(".grimoire-*"))

        maximum_name = "a" * 63 + "0"
        accepted = run(maximum_name, "--service")
        assert accepted.returncode == 0, accepted
        assert b"content-length: 76" in (workspace / maximum_name / "reply.wy").read_bytes()
    print("Scaffold shapes, prior-state preservation, concurrent creation, and failure cleanup passed")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: native_scaffold_witness.py GRIMOIRE GRIMOIRE_WITH_THREE_ENTRIES")
    exercise(*(Path(arg).resolve() for arg in sys.argv[1:]))
