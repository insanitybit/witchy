"""Qualify native persistence of Coven's timestamp checkpoint."""

from hashlib import sha384
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


def pin(data):
    return "sha384:" + sha384(data).hexdigest()


def check(timestamp, fixture, cache):
    stamp = (fixture / "cache-2/timestamp.json").read_bytes()
    path = cache / "coven-fetch-timestamp"

    def invoke(header, data):
        request = json.dumps(header, sort_keys=True, separators=(",", ":")).encode() + b"\n" + data
        result = subprocess.run([timestamp], cwd=cache, input=request, env={},
                                capture_output=True, timeout=22)
        assert result.returncode == 0 and not result.stderr, result
        return result.stdout

    header = {"root_version": 2, "timestamp_size": len(stamp), "timestamp": pin(stamp)}
    assert invoke(header, stamp) == b"saved\n"
    assert path.read_bytes() == b"2\n" + stamp
    before = path.stat().st_ino
    assert invoke(header, stamp) == b"unchanged\n"
    assert path.stat().st_ino == before
    assert invoke(header, stamp + b" ") == b"refused\n"
    assert path.read_bytes() == b"2\n" + stamp

    # Fill the metadata limit to check the checkpoint's framing overhead.
    full = stamp.ljust(16384, b" ")
    version = (1 << 53) - 1
    full_header = {"root_version": version, "timestamp_size": len(full), "timestamp": pin(full)}
    assert invoke(full_header, full) == b"saved\n"
    assert path.read_bytes() == f"{version}\n".encode() + full

    # The fixed destination may not stand for another file or a second hard link.
    sentinel = cache / "sentinel"
    sentinel.write_bytes(b"independent")
    path.unlink()
    path.symlink_to(sentinel)
    assert invoke(header, stamp) == b"refused\n"
    assert sentinel.read_bytes() == b"independent" and path.is_symlink()
    path.unlink()
    os.link(sentinel, path)
    assert invoke(header, stamp) == b"refused\n"
    assert sentinel.read_bytes() == b"independent" and sentinel.stat().st_nlink == 2
    assert sorted(item.name for item in cache.iterdir()) == [path.name, sentinel.name]
    print("The native timestamp checkpoint preserved exact bytes and refused links")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: native_checkpoint_witness.py TIMESTAMP_WORKER SELECTOR_FIXTURE")
    timestamp, fixture = (Path(value).resolve() for value in sys.argv[1:])
    with TemporaryDirectory(prefix="coven-native-checkpoint-") as directory:
        check(timestamp, fixture, Path(directory).resolve())
