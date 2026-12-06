"""Qualify native persistence of Coven's timestamp and history checkpoints."""

from hashlib import sha384
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


def pin(data):
    return "sha384:" + sha384(data).hexdigest()


def check(history, timestamp, fixture, cache):
    release = fixture / "cache-2"
    root = (release / "root_history/2.root.json").read_bytes()
    stamp = (release / "timestamp.json").read_bytes()
    snapshot = (release / "snapshot.json").read_bytes()
    history_path = cache / "coven-fetch-history"
    timestamp_path = cache / "coven-fetch-timestamp"

    def invoke(executable, header, data):
        request = json.dumps(header, sort_keys=True, separators=(",", ":")).encode() + b"\n" + data
        result = subprocess.run([executable], cwd=cache, input=request, env={},
                                capture_output=True, timeout=22)
        assert result.returncode == 0 and not result.stderr, result
        return result.stdout

    def snapshot_fields(version, root_bytes, stamp_bytes, snapshot_bytes):
        return {"root_version": version, "timestamp_size": len(stamp_bytes), "timestamp": pin(stamp_bytes),
                "root_size": len(root_bytes), "root": pin(root_bytes),
                "snapshot_size": len(snapshot_bytes), "snapshot": pin(snapshot_bytes)}

    def expected_history(version, root_bytes, stamp_bytes, snapshot_bytes):
        return f"{version}\n{pin(root_bytes)}\n{len(stamp_bytes)}\n".encode() + stamp_bytes + snapshot_bytes

    stamp_header = {"root_version": 2, "timestamp_size": len(stamp), "timestamp": pin(stamp)}
    assert invoke(timestamp, stamp_header, stamp) == b"saved\n"
    assert timestamp_path.read_bytes() == b"2\n" + stamp
    before = timestamp_path.stat().st_ino
    assert invoke(timestamp, stamp_header, stamp) == b"unchanged\n"
    assert timestamp_path.stat().st_ino == before
    assert invoke(timestamp, stamp_header, stamp + b" ") == b"refused\n"
    assert timestamp_path.read_bytes() == b"2\n" + stamp
    assert not history_path.exists()

    header = snapshot_fields(2, root, stamp, snapshot)
    body = root + stamp + snapshot
    original = expected_history(2, root, stamp, snapshot)
    assert invoke(history, header, body) == b"saved\n"
    assert history_path.read_bytes() == original
    before = history_path.stat().st_ino
    assert invoke(history, header, body) == b"unchanged\n"
    assert history_path.stat().st_ino == before
    for field in ("root", "timestamp", "snapshot"):
        assert invoke(history, dict(header, **{field: pin(b"other")}), body) == b"refused\n"
    for malformed in (body[:-1], body + b" "):
        assert invoke(history, header, malformed) == b"refused\n"
    assert history_path.read_bytes() == original
    assert history_path.stat().st_ino == before

    # Fill both metadata limits to check the checkpoint's framing overhead.
    full_stamp = stamp.ljust(16384, b" ")
    full_snapshot = snapshot.ljust(2 << 20, b" ")
    full_version = (1 << 53) - 1
    full_header = snapshot_fields(full_version, root, full_stamp, full_snapshot)
    full_body = root + full_stamp + full_snapshot
    assert invoke(history, full_header, full_body) == b"saved\n"
    complete = expected_history(full_version, root, full_stamp, full_snapshot)
    assert history_path.read_bytes() == complete and len(complete) > 2 << 20
    stamp_header = {"root_version": full_version, "timestamp_size": len(full_stamp), "timestamp": pin(full_stamp)}
    assert invoke(timestamp, stamp_header, full_stamp) == b"saved\n"
    assert timestamp_path.read_bytes() == f"{full_version}\n".encode() + full_stamp

    # The fixed destination may not stand for another file or a second hard link.
    sentinel = cache / "sentinel"
    sentinel.write_bytes(b"independent")
    history_path.unlink()
    history_path.symlink_to(sentinel)
    assert invoke(history, header, body) == b"refused\n"
    assert sentinel.read_bytes() == b"independent" and history_path.is_symlink()
    history_path.unlink()
    os.link(sentinel, history_path)
    assert invoke(history, header, body) == b"refused\n"
    assert sentinel.read_bytes() == b"independent" and sentinel.stat().st_nlink == 2
    assert sorted(path.name for path in cache.iterdir()) == [history_path.name, timestamp_path.name, sentinel.name]
    print("Native timestamp and history checkpoints preserved exact bytes, including a history over 2 MiB")


if __name__ == "__main__":
    if len(sys.argv) != 4:
        raise SystemExit("usage: native_checkpoint_witness.py HISTORY_WORKER TIMESTAMP_WORKER SELECTOR_FIXTURE")
    history, timestamp, fixture = (Path(value).resolve() for value in sys.argv[1:])
    with TemporaryDirectory(prefix="coven-native-checkpoint-") as directory:
        check(history, timestamp, fixture, Path(directory).resolve())
