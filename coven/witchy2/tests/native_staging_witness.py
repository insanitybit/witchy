"""Check native release init and candidate staging with a disposable SQLite store."""

from hashlib import sha384
import json
import os
from pathlib import Path
import sqlite3
import stat
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from witchy_release import pack


def check_staging(coven):
    with TemporaryDirectory() as temporary:
        root = Path(temporary).resolve()
        scratch = root / "private work"
        scratch.mkdir()
        env = {"PATH": "/usr/bin:/bin", "TMPDIR": str(scratch)}

        def command(*args):
            return [str(coven), *args]

        def call(*args):
            return subprocess.run(command(*args), cwd=root, env=env, capture_output=True, timeout=20)

        name = "private staging"
        init = ("release", "init", "--staging-dir", name)
        stage = ("stage", "packed candidate", "--staging-dir", name)
        directory = root / name
        database = directory / "coven-staging.sqlite3"
        candidate = pack("sample", "1.0.0", {}, "value.wy", {
            "value.wy": b"pub fn value() -> U64:\n    return 42\n",
        })
        bundle = root / "packed candidate"
        bundle.write_bytes(candidate)

        for _ in range(2):
            result = call(*init)
            assert (result.returncode, result.stdout, result.stderr) == (0, b"", b""), result
        assert stat.S_IMODE(directory.stat().st_mode) == 0o700
        assert stat.S_IMODE(database.stat().st_mode) == 0o600
        inode = database.stat().st_ino
        expected = {"digest": "sha384:" + sha384(candidate).hexdigest(), "name": "sample", "version": "1.0.0"}
        receipt = json.dumps(expected, sort_keys=True, separators=(",", ":")).encode() + b"\n"
        for _ in range(2):
            result = call(*stage)
            assert (result.returncode, result.stdout, result.stderr) == (0, receipt, b""), result
        result = call("stage", "packed candidate", "--staging-dir", "on first stage/")
        assert (result.returncode, result.stdout, result.stderr) == (0, receipt, b""), result
        result = subprocess.run(command("release", "init", "--staging-dir", "."), cwd=directory,
                                env=env, capture_output=True, timeout=20)
        assert (result.returncode, result.stdout, result.stderr) == (0, b"", b""), result
        with sqlite3.connect(database) as connection:
            tables = {row[0] for row in connection.execute("SELECT name FROM sqlite_schema WHERE type = 'table'")}
            assert tables == {"candidates", "policy", "challenges", "browser_approvals",
                              "counters", "approvals", "ci_requests", "ci_receipts"}
            assert connection.execute("SELECT digest,name,version,payload FROM candidates").fetchall() == [
                (expected["digest"], "sample", "1.0.0", candidate)
            ]
        assert database.stat().st_ino == inode
        assert not list(scratch.iterdir())

        concurrent = ("release", "init", "--staging-dir", "concurrent")
        with subprocess.Popen(command(*concurrent), cwd=root, env=env, stderr=subprocess.PIPE) as first:
            second = call(*concurrent)
            assert second.returncode == 0, second
            assert first.wait(timeout=20) == 0, first.stderr.read()
        concurrent_database = root / "concurrent/coven-staging.sqlite3"
        with sqlite3.connect(concurrent_database) as connection:
            assert connection.execute("PRAGMA integrity_check").fetchone() == ("ok",)

        for unsafe, mode in (("nonempty", 0o700), ("shared", 0o755)):
            place = root / unsafe
            place.mkdir(mode=mode)
            if unsafe == "nonempty":
                (place / ".unrelated").symlink_to("absent")
            result = call("release", "init", "--staging-dir", unsafe)
            assert result.returncode and not result.stdout and not (place / database.name).exists(), result
        bad = root / "corrupt"
        bad.mkdir(mode=0o700)
        corrupted = bad / database.name
        corrupted.write_bytes(b"not an SQLite database")
        corrupted.chmod(0o600)
        result = call("release", "init", "--staging-dir", "corrupt")
        assert result.returncode and not result.stdout and corrupted.read_bytes() == b"not an SQLite database", result

        before = database.read_bytes()
        bundle.write_bytes(b"invalid candidate")
        result = call(*stage)
        assert result.returncode and not result.stdout and database.read_bytes() == before, result
        bundle.write_bytes(candidate)
        with sqlite3.connect(database) as writer:
            writer.execute("BEGIN IMMEDIATE")
            with subprocess.Popen(command(*stage), cwd=root, env=env,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as pending:
                try:
                    deadline = time.monotonic() + 5
                    while not list(scratch.glob("coven-staging.*/schema")):
                        assert pending.poll() is None and time.monotonic() < deadline
                        time.sleep(0.01)
                    pending.terminate()
                    pending.wait(timeout=4)
                    stdout, _ = pending.communicate(timeout=1)
                    assert pending.returncode == 143 and not stdout
                finally:
                    if pending.poll() is None:
                        pending.kill()
        assert database.read_bytes() == before and not list(scratch.iterdir())
        print("Native staging provisioned the exact schema, kept a candidate private, and preserved the store on refusal and cancellation")


if __name__ == "__main__":
    check_staging(Path(sys.argv[1]).resolve())
