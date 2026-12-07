"""Exercise the native staging SQLite backup primitive against live databases."""

from contextlib import closing
from pathlib import Path
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
import time


def check(helper, root):
    source_dir, result_dir = root / "live", root / "prepared"
    source_dir.mkdir(mode=0o700)
    result_dir.mkdir(mode=0o700)
    source = source_dir / "staging.sqlite3"
    target = result_dir / "staging.sqlite3"

    def run(*args):
        return subprocess.run([helper, *args], capture_output=True, timeout=9)

    def success(result):
        assert (result.returncode, result.stdout, result.stderr) == (0, b"", b""), result

    def refused(result, reason):
        assert result.returncode == 2 and not result.stdout and reason in result.stderr, result

    with closing(sqlite3.connect(source)) as live:
        assert live.execute("PRAGMA journal_mode=WAL").fetchone() == ("wal",)
        live.execute("PRAGMA wal_autocheckpoint=0")
        live.executescript("CREATE TABLE parents(id INTEGER PRIMARY KEY);"
                           "CREATE TABLE records(parent INTEGER REFERENCES parents(id), data BLOB);"
                           "INSERT INTO parents VALUES (1);")
        live.executemany("INSERT INTO records VALUES (1, ?)", [(bytes([n % 256]) * 4096,) for n in range(800)])
        live.commit()
        live.execute("INSERT INTO records VALUES (1, 'uncommitted')")
        assert (source_dir / "staging.sqlite3-wal").stat().st_size > 1 << 20
        success(run("snapshot", source, target))
        assert live.in_transaction
        live.rollback()
        assert list(result_dir.iterdir()) == [target]
        assert target.stat().st_mode & 0o777 == 0o600
        with closing(sqlite3.connect(target)) as backup:
            assert backup.execute("PRAGMA journal_mode").fetchone() == ("delete",)
            assert backup.execute("SELECT COUNT(*), SUM(length(data)) FROM records").fetchone() == (800, 3276800)
        success(run("verify", target))
        prior = target.read_bytes()
        refused(run("snapshot", source, target), b"cannot reserve")
        assert target.read_bytes() == prior

    tampered = result_dir / "corrupt"
    tampered.write_bytes(b"damaged database")
    refused(run("verify", tampered), b"invalid Coven staging backup database")
    forbidden = result_dir / "foreign"
    with closing(sqlite3.connect(forbidden)) as incorrect:
        incorrect.executescript("CREATE TABLE parent(id INTEGER PRIMARY KEY);"
                                "CREATE TABLE child(parent INTEGER REFERENCES parent(id));"
                                "INSERT INTO child VALUES(1);")
    refused(run("verify", forbidden), b"broken references")
    failed = result_dir / "failed"
    refused(run("snapshot", forbidden, failed), b"broken references")
    assert not failed.exists() and not (result_dir / "failed-journal").exists()
    refused(run("snapshot", source, root / "missing" / "destination"), b"private owner-controlled directory")
    blocked = result_dir / "blocked"
    blocked.symlink_to(target)
    refused(run("snapshot", source, blocked), b"cannot reserve")
    assert blocked.is_symlink() and target.read_bytes() == prior
    target.chmod(0o622)
    refused(run("verify", target), b"private owner-controlled database")
    target.chmod(0o600)
    (result_dir / "hardlink").hardlink_to(target)
    refused(run("verify", target), b"private owner-controlled database")

    with closing(sqlite3.connect(source)) as locked:
        assert locked.execute("PRAGMA journal_mode=DELETE").fetchone() == ("delete",)
        locked.execute("BEGIN EXCLUSIVE")
        waiting = result_dir / "waiting"
        with subprocess.Popen([helper, "snapshot", source, waiting], stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as process:
            try:
                time.sleep(0.12)
                assert process.poll() is None
            finally:
                locked.rollback()
            output, error = process.communicate(timeout=7)
            assert (process.returncode, output, error) == (0, b"", b""), (process.returncode, output, error)
    success(run("verify", waiting))
    print("Native SQLite copied a live WAL, waited for its writer, and refused corrupt or unsafe backup state")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: native_staging_sqlite_witness.py SQLITE_MAINTENANCE_HELPER")
    with TemporaryDirectory(prefix="coven-native-staging-") as temporary:
        check(Path(sys.argv[1]).resolve(), Path(temporary).resolve())
