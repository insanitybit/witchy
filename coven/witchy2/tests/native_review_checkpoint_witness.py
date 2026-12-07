"""Exercise durable native review history against a signed TUF fixture."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import fcntl
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

from native_extract_witness import pin, wire


def exercise(worker, fixture, scratch):
    initial = (fixture / "root").read_bytes()
    trust = (fixture / "trust").read_bytes()
    target = (fixture / "target").read_bytes()
    payload = (fixture / "payload").read_bytes()
    state = scratch / "state"
    metadata = scratch / "mirror" / "metadata"
    targets = scratch / "mirror" / "targets" / "lib"
    state.mkdir(mode=0o700)
    metadata.mkdir(parents=True)
    targets.mkdir(parents=True)
    target_file = targets / f"{pin(target)[7:]}.1.0.0.coven"
    history = state / "history"

    def process(spool):
        body = {"name": "lib", "version": "1.1.0", "registry": "test",
                "root": pin(initial), "trust": pin(trust), "root_size": len(initial), "trust_size": len(trust)}
        frame = wire(body) + b"\n" + initial + trust
        args = [worker, "--spool", spool, "--", metadata.parent]
        return args, frame

    def request(expected):
        with TemporaryDirectory(dir=scratch) as temporary:
            spool = Path(temporary)
            args, frame = process(spool)
            result = subprocess.run(args, input=frame, env={}, cwd=state, capture_output=True, timeout=14)
            assert (result.returncode, result.stdout, result.stderr) == (0, expected, b""), result
            file = spool / "baseline"
            return file.read_bytes() if file.exists() else None

    assert request(b"unpublished\n") is None
    assert not history.exists()
    latest = fixture / "cache-2"
    root = (latest / "root_history/2.root.json").read_bytes()
    stamp = (latest / "timestamp.json").read_bytes()
    snap = (latest / "snapshot.json").read_bytes()
    for name, data in (("1.root.json", initial), ("2.root.json", root), ("timestamp.json", stamp),
                       ("2.snapshot.json", snap), ("1.targets.json", (latest / "targets.json").read_bytes()),
                       ("2.lib.json", (latest / "lib.json").read_bytes())):
        (metadata / name).write_bytes(data)
    target_file.write_bytes(target)
    checkpoint = f"2\n{pin(root)}\n{len(stamp)}\n".encode() + stamp + snap
    verified = f"{len(checkpoint)}\n1.0.0\n{pin(payload)}\nverified\n".encode()

    with TemporaryDirectory(dir=scratch) as temporary:
        spool = Path(temporary)
        args, _ = process(spool)
        with directory_lock(state) as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            with subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                  cwd=state, env={}) as child:
                time.sleep(0.1)
                assert child.poll() is None
                child.terminate()
                child.communicate(timeout=3)
                assert child.returncode != 0 and not list(spool.iterdir()) and not history.exists()

    with TemporaryDirectory(dir=scratch) as temporary:
        spool = Path(temporary)
        args, frame = process(spool)
        with directory_lock(state) as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            with subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                  cwd=state, env={}) as child:
                with ThreadPoolExecutor(max_workers=1) as pool:
                    pending = pool.submit(child.communicate, frame, 14)
                    try:
                        time.sleep(0.1)
                        assert child.poll() is None and not history.exists() and not (spool / "baseline").exists()
                    finally:
                        fcntl.flock(lock, fcntl.LOCK_UN)
                    out, err = pending.result()
                assert (child.returncode, out, err) == (0, verified, b""), (child.returncode, out, err)
        assert (spool / "baseline").read_bytes() == checkpoint + payload
    assert history.read_bytes() == checkpoint
    original = history.stat().st_ino
    assert request(verified) == checkpoint + payload
    assert history.stat().st_ino == original
    (metadata / "timestamp.json").unlink()
    assert request(b"rollback\n") is None
    assert history.read_bytes() == checkpoint
    (metadata / "timestamp.json").write_bytes(stamp)
    target_file.write_bytes(target + b" ")
    assert request(b"refused\n") is None
    assert history.read_bytes() == checkpoint
    target_file.write_bytes(target)

    def refuse_owner():
        with TemporaryDirectory(dir=scratch) as temporary:
            args, frame = process(Path(temporary))
            result = subprocess.run(args, input=frame, env={}, cwd=state, capture_output=True, timeout=4)
            assert result.returncode == 2 and b"writable only by its owner" in result.stderr, result
            assert history.read_bytes() == checkpoint

    history.chmod(0o622)
    refuse_owner()
    history.chmod(0o600)
    link = scratch / "external-history"
    link.hardlink_to(history)
    refuse_owner()
    history.unlink()
    history.symlink_to(link)
    refuse_owner()
    history.unlink()
    link.rename(history)
    assert request(verified) == checkpoint + payload
    print("Native browser comparison locked, published, reused and preserved authenticated review history")


@contextmanager
def directory_lock(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        yield fd
    finally:
        os.close(fd)


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: native_review_checkpoint_witness.py CHECKPOINT_WORKER SIGNED_TUF_FIXTURE")
    worker, fixture = (Path(value).resolve() for value in sys.argv[1:])
    with TemporaryDirectory(prefix="coven-review-checkpoint-") as temporary:
        exercise(worker, fixture, Path(temporary).resolve())
