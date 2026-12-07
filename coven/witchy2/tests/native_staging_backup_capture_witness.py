"""Exercise native archive capture and the established staging backup manifest."""

from contextlib import closing
import fcntl
from hashlib import sha384
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
import time


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode("ascii")


def pin(value):
    return "sha384:" + sha384(value).hexdigest()


def exercise(capture, manifest, root):
    source = root / "staging"
    history_dir = source / ".review-baseline"
    history_dir.mkdir(parents=True, mode=0o700)
    source.chmod(0o700)
    db = source / "coven-staging.sqlite3"
    with closing(sqlite3.connect(db)) as connection:
        connection.executescript("CREATE TABLE candidates (payload BLOB); INSERT INTO candidates VALUES ('fixture');")
    history = history_dir / "history"
    checkpoint = b"review checkpoint\n" + b"x" * 2113710
    assert len(checkpoint) == 2113728
    history.write_bytes(checkpoint)
    archive = root / "archive"
    archive.mkdir(mode=0o700)

    def command(directory):
        return [capture, "--history", directory / "history", "--", db, directory / "coven-staging.sqlite3"]

    lock = os.open(history_dir, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with subprocess.Popen(command(archive), cwd=history_dir, env={}, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as child:
            try:
                time.sleep(0.1)
                assert child.poll() is None and not list(archive.iterdir())
            finally:
                fcntl.flock(lock, fcntl.LOCK_UN)
            output, error = child.communicate(timeout=9)
            assert (child.returncode, output, error) == (0, b"staged\n", b""), (child.returncode, output, error)
    finally:
        os.close(lock)
    assert (archive / "history").read_bytes() == checkpoint
    database = (archive / "coven-staging.sqlite3").read_bytes()

    def call(request, expected):
        result = subprocess.run([manifest], input=canonical(request) + b"\n", env={}, capture_output=True, timeout=6)
        assert (result.returncode, result.stdout, result.stderr) == (0, expected, b""), result

    def wire(history_pin):
        values = {"database": pin(database), "review_history": history_pin}
        data = canonical(values | {"format": "coven-staging-backup-1"})
        digest = pin(data)
        call(values | {"mode": "create"}, digest.encode() + b"\n" + data + b"\n")
        call({"mode": "verify", "manifest": data.decode(), "pin": digest}, b"verified\n" + data + b"\n")
        call({"mode": "verify", "manifest": data.decode(), "pin": pin(b"other")}, b"refused pin\n")

    wire(pin(checkpoint))
    wire(None)
    history.unlink()
    first = root / "fresh"
    first.mkdir(mode=0o700)
    result = subprocess.run(command(first), cwd=history_dir, env={}, capture_output=True, timeout=9)
    assert (result.returncode, result.stdout, result.stderr) == (0, b"staged\n", b""), result
    assert not (first / "history").exists()
    with closing(sqlite3.connect(first / "coven-staging.sqlite3")) as connection:
        assert connection.execute("SELECT payload FROM candidates").fetchone() == ("fixture",)
    print("Native capture preserved locked review history and verified the established backup manifest")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: native_staging_backup_capture_witness.py CAPTURE MANIFEST")
    capture, manifest = (Path(value).resolve() for value in sys.argv[1:])
    with TemporaryDirectory(prefix="coven-native-backup-capture-") as temporary:
        exercise(capture, manifest, Path(temporary).resolve())
