"""Exercise the native mirror commit boundary without touching a live mirror."""

from argparse import ArgumentParser
from hashlib import sha384
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from time import monotonic, sleep


def pin(body):
    return b"sha384:" + sha384(body).hexdigest().encode("ascii")


def record(path, body):
    return path.encode("ascii") + b" " + str(len(body)).encode("ascii") + b"\n" + body


def request(baseline, objects, timestamp):
    header = b"coven-publish 1\n" + baseline + b"\n" + str(len(objects)).encode("ascii") + b"\n"
    content = b"".join(record(path, body) for path, body in objects)
    return header + content + str(len(timestamp)).encode("ascii") + b"\n" + timestamp


def target_path(body):
    return "targets/lib/" + sha384(body).hexdigest() + ".1.0.0.coven"


def check(worker, packer=None):
    with TemporaryDirectory() as temporary:
        root = Path(temporary).resolve()
        mirror = root / "public mirror"
        mirror.mkdir()
        mirror.chmod(0o755)
        identity = mirror.stat()
        command = [worker, "--mirror", mirror, "--mirror-id", f"{identity.st_dev}:{identity.st_ino}"]
        timestamp = mirror / "metadata" / "timestamp.json"
        old = b"original signed timestamp"
        latest = b"next signed timestamp"

        def run(payload):
            return subprocess.run(command, input=payload, env={}, capture_output=True, timeout=10)

        target = b"x" * (1536 << 10)
        staged = [(target_path(target), target), ("metadata/1.snapshot.json", b"first snapshot"),
                  ("metadata/1.root.json", b"first root")]
        initial_request = request(b"-", staged, old)
        wrong_identity = subprocess.run([*command[:-1], "0:0"], input=initial_request,
                                        env={}, capture_output=True, timeout=10)
        assert wrong_identity.returncode == 2 and not timestamp.exists(), wrong_identity

        refused = run(request(pin(old), staged, old))
        assert refused.returncode == 2 and b"timestamp changed" in refused.stderr
        assert not timestamp.exists()
        first = run(initial_request)
        assert (first.returncode, first.stdout, first.stderr) == (0, b"committed\n", b""), first
        assert timestamp.read_bytes() == old
        for path, body in staged:
            saved = mirror / path
            assert saved.read_bytes() == body
            assert saved.stat().st_mode & 0o777 == 0o644
        assert timestamp.stat().st_mode & 0o777 == 0o644
        for directory in (mirror / "metadata", mirror / "targets", mirror / "targets" / "lib"):
            assert directory.stat().st_mode & 0o777 == 0o755

        revoked = run(request(pin(old), [("metadata/1.snapshot.json", b"conflict")], latest))
        assert revoked.returncode == 3 and timestamp.read_bytes() == old, revoked
        alternate = b"conflicting target version"
        revoked = run(request(pin(old), [(target_path(alternate), alternate)], latest))
        assert revoked.returncode == 3 and timestamp.read_bytes() == old, revoked
        assert not (mirror / target_path(alternate)).exists()
        corrupt = run(request(pin(old), [(target_path(alternate), b"wrong bytes")], latest))
        assert corrupt.returncode and timestamp.read_bytes() == old, corrupt

        sequence = [("metadata/2.snapshot.json", b"second snapshot")]
        for incomplete in (request(pin(old), sequence, latest)[:-1], request(pin(old), sequence, latest) + b"x"):
            rejected = run(incomplete)
            assert rejected.returncode and timestamp.read_bytes() == old, rejected

        pending_file = mirror / "metadata" / "3.snapshot.json"
        prefix = request(pin(old), [("metadata/3.snapshot.json", b"third snapshot")], latest)
        with subprocess.Popen(command, env={}, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, umask=0o077) as pending:
            try:
                pending.stdin.write(prefix[:-(len(latest) + len(str(len(latest))) + 1)])
                pending.stdin.flush()
                deadline = monotonic() + 5
                while not pending_file.exists():
                    assert pending.poll() is None and monotonic() < deadline
                    sleep(0.01)
                pending.terminate()
                pending.communicate(timeout=5)
                assert pending.returncode and timestamp.read_bytes() == old
            finally:
                if pending.poll() is None:
                    pending.kill()
                    pending.communicate(timeout=5)

        for mode in (0o775, 0o777):
            (mirror / "metadata").chmod(mode)
            unsafe = run(request(pin(old), sequence, latest))
            assert unsafe.returncode == 2 and b"unsafe object" in unsafe.stderr, unsafe
        (mirror / "metadata").chmod(0o755)
        alias = mirror / "metadata" / "duplicate"
        os.link(timestamp, alias)
        unsafe = run(request(pin(old), sequence, latest))
        assert unsafe.returncode == 2 and b"unsafe object" in unsafe.stderr, unsafe
        alias.unlink()
        alias.symlink_to(timestamp)
        unsafe = run(request(pin(old), sequence, latest))
        assert unsafe.returncode == 2 and b"unsafe object" in unsafe.stderr, unsafe
        alias.unlink()
        assert timestamp.read_bytes() == old
        accepted = run(request(pin(old), sequence, latest))
        assert (accepted.returncode, accepted.stdout, accepted.stderr) == (0, b"committed\n", b""), accepted
        assert timestamp.read_bytes() == latest
        assert not any(path.is_file() for path in (mirror / ".witchy-staging").glob("*"))
        if packer:
            check_packing(packer, root, command, timestamp, latest)
        print("Verified mirror permissions, immutable objects, timestamp preservation and cancellation")


def check_packing(packer, root, command, timestamp, latest):
    spool = root / "verified spool"
    spool.mkdir(mode=0o700)
    (spool / "metadata").mkdir()
    (spool / "targets").mkdir()
    (spool / ".witchy-staging").mkdir()
    (spool / "metadata" / "9.root.json").write_bytes(b"ninth root")
    (spool / "metadata" / "10.root.json").write_bytes(b"tenth root")
    (spool / "metadata" / "9.snapshot.json").write_bytes(b"ninth snapshot")
    (spool / "metadata" / "timestamp.json").write_bytes(b"packed timestamp")
    packed = subprocess.run([packer, "--spool", spool, "--", pin(latest).decode("ascii")],
                            env={}, capture_output=True, timeout=10)
    assert (packed.returncode, packed.stderr) == (0, b""), packed
    installed = subprocess.run(command, input=packed.stdout, env={}, capture_output=True, timeout=10)
    assert (installed.returncode, installed.stdout, installed.stderr) == (0, b"committed\n", b""), installed
    assert timestamp.read_bytes() == b"packed timestamp"
    for name in ("9.root.json", "10.root.json", "9.snapshot.json"):
        assert (timestamp.parent / name).read_bytes() == (spool / "metadata" / name).read_bytes()
    (spool / "metadata" / "junk.txt").write_bytes(b"unexpected")
    refused = subprocess.run([packer, "--spool", spool, "--", "-"], env={}, capture_output=True, timeout=10)
    assert refused.returncode and not refused.stdout, refused
    print("Verified native packing, including numeric root order and refusal of stray spool files")


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("worker", type=Path)
    parser.add_argument("--packer", type=Path)
    args = parser.parse_args()
    check(args.worker.resolve(), args.packer.resolve() if args.packer else None)
