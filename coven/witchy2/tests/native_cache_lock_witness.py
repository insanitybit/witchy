"""Exercise the native cache lock against the legacy directory flock."""

from contextlib import contextmanager
import fcntl
import os
from pathlib import Path
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
import time


SOURCE = """fn main(state: Dir<Read>, ready: File<Write>, input: Console<Read>, out: Console<Write>):
    let closed = state.raw_close()
    let ready_status = ready.raw_close()
    out.print_int(ready_status)
    out.print_int(input.next_byte())
"""
MANIFEST = """[launch]
version = 1

[flags]
cache-dir = { type = "path" }
ready-file = { type = "path" }

[dirs]
state = { root = { from = "arg", name = "cache-dir" }, lock-ms = 200 }

[files]
ready = { path = { from = "arg", name = "ready-file" }, mode = "create" }

[input]
input = { stdin = true }

[limits]
deadline-ms = 5000
fs-entries = 1
"""


@contextmanager
def opened_directory(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        yield fd
    finally:
        os.close(fd)


def await_ready(marker, process):
    deadline = time.monotonic() + 3
    while not marker.exists():
        assert process.poll() is None, process.communicate()
        assert time.monotonic() < deadline, marker
        time.sleep(0.005)


def assert_available(fd):
    deadline = time.monotonic() + 3
    while True:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            assert time.monotonic() < deadline, "the exited worker retained its cache lock"
            time.sleep(0.005)
        else:
            fcntl.flock(fd, fcntl.LOCK_UN)
            return


def set_access_acl(path):
    if sys.platform == "darwin":
        subprocess.run(["/bin/chmod", "+a", "everyone allow list", path], check=True)
    else:
        # Linux POSIX ACL xattr v2. The zero mask leaves the directory mode
        # owner-only, so checking the ACL is still required.
        entries = ((1, 7, 0xffffffff), (2, 4, 12345), (4, 0, 0xffffffff),
                   (16, 0, 0xffffffff), (32, 0, 0xffffffff))
        wire = struct.pack("<I", 2) + b"".join(struct.pack("<HHI", *entry) for entry in entries)
        os.setxattr(path, "system.posix_acl_access", wire)


def check(compiler, work):
    source = work / "probe.wy"
    source.write_text(SOURCE)
    manifest = work / "probe.toml"
    manifest.write_text(MANIFEST)
    probe = work / "probe"
    subprocess.run([compiler, "build", source, "-o", probe, "--target=native",
                    f"--manifest={manifest}"], check=True, timeout=20)
    cache = work / "cache"
    cache.mkdir(mode=0o700)
    other = work / "other-cache"
    other.mkdir(mode=0o700)

    def command(directory, marker):
        return [probe, "--cache-dir", directory, "--ready-file", marker]

    def refused(directory, marker):
        result = subprocess.run(command(directory, marker), env={}, input=b"",
                                capture_output=True, timeout=3)
        assert result.returncode == 2 and not result.stdout and not marker.exists(), result
        return result.stderr

    with opened_directory(cache) as fd:
        fcntl.flock(fd, fcntl.LOCK_EX)
        start = time.monotonic()
        diagnostic = refused(cache, work / "legacy-lock")
        assert b"lock is unavailable" in diagnostic and time.monotonic() - start >= 0.18, diagnostic
        fcntl.flock(fd, fcntl.LOCK_UN)
        for force_kill in (False, True):
            marker = work / f"ready-{force_kill}"
            with subprocess.Popen(command(cache, marker), env={}, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
                try:
                    await_ready(marker, process)
                    # The guest has already closed its directory capability.
                    try:
                        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    except BlockingIOError:
                        pass
                    else:
                        raise AssertionError("the guest released the cache lock")
                    assert b"lock is unavailable" in refused(cache, work / "concurrent")
                    parallel = subprocess.run(command(other, work / f"other-ready-{force_kill}"),
                                              env={}, input=b"q", capture_output=True, timeout=3)
                    assert (parallel.returncode, parallel.stdout, parallel.stderr) == (0, b"0\n113\n", b""), parallel
                    if force_kill:
                        process.kill()
                        assert process.wait(timeout=3) == -9
                    else:
                        stdout, stderr = process.communicate(b"z", timeout=3)
                        assert (process.returncode, stdout, stderr) == (0, b"0\n122\n", b"")
                finally:
                    if process.poll() is None:
                        process.kill()
            assert_available(fd)

    alias = work / "alias"
    alias.symlink_to(cache)
    diagnostic = refused(alias, work / "symlink")
    assert b"symbolic link" in diagnostic or b"not a directory" in diagnostic, diagnostic
    cache.chmod(0o755)
    assert b"state directory is unsafe" in refused(cache, work / "public")
    cache.chmod(0o700)
    set_access_acl(cache)
    assert cache.stat().st_mode & 0o077 == 0
    assert b"state directory is unsafe" in refused(cache, work / "acl")
    print("Native cache lock contends with the legacy flock, survives guest handle close, and releases on exit")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: native_cache_lock_witness.py WITCHYC")
    with TemporaryDirectory(prefix="coven-native-cache-lock-") as directory:
        check(Path(sys.argv[1]).resolve(), Path(directory).resolve())
