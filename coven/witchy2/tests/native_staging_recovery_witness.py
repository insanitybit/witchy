"""Drive the real Coven recovery commands with a live disposable staging database."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import fcntl
from hashlib import sha384
import json
import os
from pathlib import Path
from shutil import copytree
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

DATABASE = "coven-staging.sqlite3"


def digest(data):
    return "sha384:" + sha384(data).hexdigest()


def exercise(operator, command, root, env):
    staging, archive, restored = (root / name for name in ("live store", "backup", "restored"))
    history_dir = staging / ".review-baseline"
    history = b"pinned history fixture\n" + b"x" * 1190000
    env = env | {"TMPDIR": str(root), "PATH": "/usr/bin:/bin"}

    def run(*args):
        return subprocess.run([*command, *args], env=env, capture_output=True, timeout=20)

    def success(result):
        assert result.returncode == 0 and not result.stderr, result
        return result.stdout

    def reject(*args):
        result = run(*args)
        assert result.returncode != 0 and not result.stdout and result.stderr, result

    def backup(destination):
        return ["backup", "--staging-dir", staging, "--out", destination]

    def restore(backup_dir, pin, destination):
        return ["restore", "--backup", backup_dir, "--backup-pin", pin, "--staging-dir", destination]

    success(subprocess.run([operator, "release", "init", "--staging-dir", staging],
                           env=env, capture_output=True, timeout=12))
    history_dir.mkdir(mode=0o700)
    (history_dir / "history").write_bytes(history)
    payload = b"witchy-package 1\nname fixture\nversion 1.0.0\n\nreturn"
    package_digest = digest(payload)

    with closing(sqlite3.connect(staging / DATABASE)) as db:
        assert db.execute("PRAGMA journal_mode=WAL").fetchone() == ("wal",)
        db.execute("INSERT INTO candidates VALUES (?, 'fixture', '1.0.0', ?)", (package_digest, payload))
        db.execute("INSERT INTO approvals VALUES ('fixture', '1.0.0', ?, ?)", (package_digest, b"approval evidence"))
        db.execute("INSERT INTO challenges VALUES ('pending', 'policy', 4, ?)", (b"envelope",))
        db.execute("INSERT INTO browser_approvals VALUES ('pending', 'reviewer')")
        db.execute("INSERT INTO counters VALUES ('reviewer', 'pk', 7)")
        db.execute("INSERT INTO ci_receipts VALUES (?, 'fixture', 'workload', '1', '1', ?)",
                   (package_digest, b"CI receipt"))
        db.execute("INSERT INTO ci_requests VALUES ('jti', 1, 'nonce', 1)")
        db.commit()
        db.execute("INSERT INTO counters VALUES ('uncommitted', 'key', 8)")
        pin = json.loads(success(run(*backup(archive))))["pin"]
        db.rollback()

    expected = {"database": digest((archive / DATABASE).read_bytes()), "format": "coven-staging-backup-1",
                "review_history": digest(history)}
    manifest = (archive / "manifest.json").read_bytes()
    assert manifest == json.dumps(expected, separators=(",", ":"), sort_keys=True).encode()
    assert pin == digest(manifest) and (archive / "history").read_bytes() == history
    assert {p.name for p in archive.iterdir()} == {DATABASE, "manifest.json", "history"}
    assert archive.stat().st_mode & 0o777 == 0o700
    assert all(p.stat().st_mode & 0o777 == 0o600 for p in archive.iterdir())

    assert success(run(*restore(archive, pin, restored))) == b""
    assert (restored / ".review-baseline/history").read_bytes() == history
    with closing(sqlite3.connect(restored / DATABASE)) as db:
        assert db.execute("SELECT COUNT(*) FROM challenges").fetchone() == (0,)
        assert db.execute("SELECT COUNT(*) FROM browser_approvals").fetchone() == (0,)
        assert db.execute("SELECT COUNT(*) FROM ci_requests").fetchone() == (1,)
        assert db.execute("SELECT * FROM counters").fetchall() == [("reviewer", "pk", 7)]
        assert db.execute("SELECT receipt FROM approvals").fetchall() == [(b"approval evidence",)]
        assert db.execute("SELECT document FROM ci_receipts").fetchall() == [(b"CI receipt",)]
        assert db.execute("SELECT payload FROM candidates").fetchall() == [(payload,)]
    with closing(sqlite3.connect(staging / DATABASE)) as db:
        assert db.execute("SELECT COUNT(*) FROM challenges").fetchone() == (1,)

    reject(*backup(archive))
    reject(*restore(archive, pin, restored))
    reject(*backup(staging / "inside"))
    refused = root / "refused"
    reject(*restore(archive, digest(b"wrong pin"), refused))
    assert not refused.exists()
    altered = root / "altered"
    copytree(archive, altered)
    (altered / "unexpected").touch()
    reject(*restore(altered, pin, refused))
    (altered / "unexpected").unlink()
    (altered / "history").unlink()
    (altered / "history").symlink_to(archive / "history")
    reject(*restore(altered, pin, refused))
    (altered / "history").unlink()
    (altered / "history").write_bytes(history)
    with (altered / DATABASE).open("ab") as database:
        database.write(b"changed bytes")
    reject(*restore(altered, pin, refused))
    assert not refused.exists()

    legacy = root / "historic archive"
    copytree(archive, legacy)
    legacy_manifest = json.dumps(expected, indent=2).encode() + b"\n"
    (legacy / "manifest.json").write_bytes(legacy_manifest)
    old_restore = root / "restored historic archive"
    assert success(run(*restore(legacy, digest(legacy_manifest), old_restore))) == b""
    assert (old_restore / ".review-baseline/history").read_bytes() == history
    (old_restore / ".review-baseline/history").unlink()
    empty_history = root / "backup without history"
    empty_pin = json.loads(success(run("backup", "--staging-dir", old_restore, "--out", empty_history)))["pin"]
    assert json.loads((empty_history / "manifest.json").read_bytes())["review_history"] is None
    empty_restore = root / "restore without history"
    assert success(run(*restore(empty_history, empty_pin, empty_restore))) == b""
    assert not (empty_restore / ".review-baseline").exists()

    winner = root / "parallel"
    with ThreadPoolExecutor(max_workers=2) as pool:
        first, second = [pool.submit(run, *backup(winner)) for _ in range(2)]
        results = sorted((first.result(), second.result()), key=lambda process: process.returncode)
        assert len(json.loads(success(results[0]))["pin"]) == 103
        assert results[1].returncode and "already exists" in results[1].stderr.decode(), results[1]
    assert (winner / "history").read_bytes() == history

    cancelled = root / "cancelled"
    lock = os.open(history_dir, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with subprocess.Popen([*command, *backup(cancelled)], env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as process:
            deadline = time.monotonic() + 4
            while not list(root.glob(".coven-recovery.*")):
                assert process.poll() is None and time.monotonic() < deadline
                time.sleep(0.01)
            time.sleep(0.1)
            assert process.poll() is None and not cancelled.exists()
            process.terminate()
            out, error = process.communicate(timeout=5)
            assert process.returncode == 143 and not out, (process.returncode, out, error)
    finally:
        os.close(lock)
    assert not cancelled.exists() and not list(root.glob(".coven-recovery.*"))
    assert (history_dir / "history").read_bytes() == history
    print("Native staging backup and restore preserved the archive format, verified recovery, refused collisions and tampering, and cleaned up cancellation")


if __name__ == "__main__":
    if len(sys.argv) not in (3, 4):
        raise SystemExit("usage: native_staging_recovery_witness.py STAGING_COVEN RECOVERY_COVEN [RECOVERY_INVENTORY_PIN]")
    operator, tool = (Path(value).resolve() for value in sys.argv[1:3])
    command = [tool] if len(sys.argv) == 4 else [tool, "release"]
    environment = {"COVEN_RECOVERY_EXECUTABLES_PIN": sys.argv[3]} if len(sys.argv) == 4 else {}
    with TemporaryDirectory(prefix="coven-native-recovery-") as temporary:
        exercise(operator, command, Path(temporary).resolve(), environment)
