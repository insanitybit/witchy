"""Exercise the native durable root cursor with a native selector fixture."""

import fcntl
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def receipt(version, wire):
    return f"{version}\nroot\nsha384:{hashlib.sha384(wire).hexdigest()}\n".encode()


def check(binary, fixture):
    first = (fixture / "root").read_bytes()
    second = (fixture / "cache-1/root_history/2.root.json").read_bytes()
    with tempfile.TemporaryDirectory(prefix="coven-root-cursor-") as directory:
        cache = Path(directory)
        history = cache / "root_history"
        history.mkdir(mode=0o700)
        (history / "1.root.json").write_bytes(first)
        (history / "2.root.json").write_bytes(second)
        (history / "3.root.json").write_bytes(first)
        (history / "4.root.json").symlink_to("2.root.json")
        cursor = cache / "root.json"

        def run(frame):
            return subprocess.run([binary], cwd=cache, input=frame, capture_output=True, timeout=5)

        def expect(frame, status):
            result = run(frame)
            assert (result.returncode, result.stdout, result.stderr) == (0, status, b""), result
            assert not list(cache.glob(".witchy-*")), "cursor publication left a staging entry"

        fd = os.open(cache, os.O_RDONLY | os.O_DIRECTORY)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX)
            expect(receipt(1, first), b"saved\n")
            assert os.readlink(cursor) == "root_history/1.root.json" and cursor.read_bytes() == first
            original = cursor.lstat().st_ino
            for frame in (receipt(2, first), receipt(3, first), receipt(4, second),
                          receipt(2, second)[:-1], receipt(2, second) + b"x"):
                expect(frame, b"refused\n")
                assert cursor.lstat().st_ino == original and cursor.read_bytes() == first
            expect(receipt(2, second), b"saved\n")
            assert os.readlink(cursor) == "root_history/2.root.json" and cursor.read_bytes() == second
            assert (history / "1.root.json").read_bytes() == first
            cursor.unlink()
            cursor.write_bytes(b"keep regular file")
            expect(receipt(2, second), b"refused\n")
            assert cursor.read_bytes() == b"keep regular file" and not cursor.is_symlink()
            cursor.unlink()
            cache.chmod(0o755)
            rejected = run(receipt(2, second))
            assert rejected.returncode and not rejected.stdout and not cursor.is_symlink(), rejected
        finally:
            os.close(fd)
    print("Native root cursor publication, pin and revision checks, and refusal cases passed")


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
