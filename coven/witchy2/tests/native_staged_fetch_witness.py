"""Exercise locked native selection with signed metadata and durable floors."""

import fcntl
import json
import os
from pathlib import Path
from shutil import copytree
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import monotonic, sleep

from native_selector_witness import COORDINATE, pin, wire


def build(compiler, source, output, manifest):
    subprocess.run([compiler, "build", source, "-o", output, "--target=native",
                    f"--manifest={manifest}"], check=True, timeout=50)


def check(coordinator, fixture, work):
    root = (fixture / "root").read_bytes()
    trust = (fixture / "trust").read_bytes()
    current = fixture / "cache-2"
    timestamp = (current / "timestamp.json").read_bytes()
    snapshot = (current / "snapshot.json").read_bytes()
    root_pin = pin((current / "root_history/2.root.json").read_bytes())
    target = (fixture / "target").read_bytes()
    coordinate = f"/targets/lib/{pin(target)[7:]}.1.0.0.coven"
    expected_history = f"2\n{root_pin}\n{len(timestamp)}\n".encode() + timestamp + snapshot
    expected = f"verified\n{pin(snapshot)}\n{pin(target)}\n{len(target)}\n{coordinate}\n2\n{pin(timestamp)}\n{root_pin}\n".encode()

    def request(coordinate=COORDINATE, version=2, **edits):
        body = {"coordinate": coordinate, "registry": "test", "root": pin(root),
                "trust": pin(trust), "root_version": version, "root_size": len(root),
                "trust_size": len(trust), "mode": "select"}
        return wire(body | edits) + b"\n" + root + trust

    def run(cache, wanted, data=None):
        result = subprocess.run([coordinator], cwd=cache, input=request() if data is None else data,
                                env={}, capture_output=True, timeout=30)
        assert (result.returncode, result.stdout, result.stderr) == (0, wanted, b""), result

    rotation = work / "rotation"
    rotation.mkdir(mode=0o700)
    rotation_stage = rotation / "fetch-stage"
    copytree(current, rotation_stage)
    rotation_cursor = rotation / "root.json"
    rotation_history = rotation / "root_history"
    root_one = request(mode="root", version=1)
    root_two = request(mode="root", version=2)
    run(rotation, b"refused\n", root_two)
    run(rotation, b"refused\n", request(mode="root", version=1, root=pin(trust)))
    assert not rotation_cursor.is_symlink() and not rotation_history.exists()
    run(rotation, f"root\n{pin(root)}\n".encode(), root_one)
    assert os.readlink(rotation_cursor) == "root_history/1.root.json"
    assert rotation_cursor.read_bytes() == root
    first_cursor = rotation_cursor.lstat().st_ino
    run(rotation, b"refused rollback\n", root_one)
    run(rotation, b"refused\n", request(mode="root", version=3))
    staged_root = rotation_stage / "root_history/2.root.json"
    accepted_root = staged_root.read_bytes()
    staged_root.write_bytes((fixture / "root-insufficient").read_bytes())
    run(rotation, b"refused\n", root_two)
    assert rotation_cursor.lstat().st_ino == first_cursor and rotation_cursor.read_bytes() == root
    assert not (rotation_history / "2.root.json").exists()
    staged_root.write_bytes(accepted_root)
    # An interrupted run may have saved the successor before moving the cursor.
    (rotation_history / "2.root.json").write_bytes(accepted_root)
    run(rotation, f"root\n{root_pin}\n".encode(), root_two)
    assert os.readlink(rotation_cursor) == "root_history/2.root.json"
    assert rotation_cursor.read_bytes() == accepted_root
    assert (rotation_history / "1.root.json").read_bytes() == root
    run(rotation, b"refused rollback\n", root_one)
    run(rotation, expected)
    assert (rotation / "coven-fetch-history").read_bytes() == expected_history

    cache = work / "cache"
    cache.mkdir(mode=0o700)
    stage = cache / "fetch-stage"
    copytree(current, stage)
    history = cache / "coven-fetch-history"
    fd = os.open(cache, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        full_request = work / "request"
        full_request.write_bytes(request())
        with full_request.open("rb") as stream, subprocess.Popen(
                [coordinator], cwd=cache, env={}, stdin=stream,
                stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
            try:
                # The whole input is available while the conflicting lock is held.
                deadline = monotonic() + 0.15
                while monotonic() < deadline:
                    assert not history.exists() and process.poll() is None
                    sleep(0.005)
                fcntl.flock(fd, fcntl.LOCK_UN)
                output, error = process.communicate(timeout=25)
                assert (process.returncode, output, error) == (0, expected, b""), (output, error)
            finally:
                if process.poll() is None:
                    process.kill()
    finally:
        os.close(fd)

    assert history.read_bytes() == expected_history
    inode = history.stat().st_ino
    run(cache, expected)
    run(cache, f"absent\n{pin(snapshot)}\n{pin(timestamp)}\n{root_pin}\n".encode(),
        request("lib/8.0.0.coven"))
    run(cache, f"catalog\n2\n{pin(snapshot)}\n{COORDINATE} {pin(target)} {len(target)}\n{pin(timestamp)}\n{root_pin}\n".encode(),
        request(None))
    run(cache, b"refused\n", request(mode="refresh"))
    run(cache, b"refused\n", request(registry="wrong"))
    run(cache, b"refused\n", request() + b" ")
    run(cache, b"refused rollback\n", request(version=1))
    assert (history.stat().st_ino, history.read_bytes()) == (inode, expected_history)

    partial = stage / "top"
    (stage / "targets.json").rename(partial)
    run(cache, b"refused\n")
    partial.rename(stage / "targets.json")
    assert (history.stat().st_ino, history.read_bytes()) == (inode, expected_history)

    # Honor the existing root cursor and preserve its exact on-disk representation.
    cursor = cache / "root.json"
    roots = cache / "root_history"
    roots.mkdir()
    durable = roots / "2.root.json"
    current_root = (current / "root_history/2.root.json").read_bytes()
    durable.write_bytes(current_root)
    cursor.symlink_to("root_history/2.root.json")
    run(cache, expected)
    run(cache, b"refused rollback\n", request(version=1))
    run(cache, b"refused\n", request(version=3))
    durable.write_bytes((fixture / "root-insufficient").read_bytes())
    run(cache, b"refused rollback\n")
    durable.write_bytes(current_root)
    assert os.readlink(cursor) == "root_history/2.root.json" and durable.read_bytes() == current_root
    cursor.unlink()
    for invalid in ("/dev/null", "../root_history/2.root.json", "root_history/02.root.json",
                    "root_history/4.root.json"):
        cursor.symlink_to(invalid)
        run(cache, b"refused rollback\n" if invalid == "root_history/4.root.json" else b"refused\n")
        cursor.unlink()
    for target in (None, "x" * 40):
        if target is None:
            cursor.write_bytes(b"root_history/2.root.json")
        else:
            cursor.symlink_to(target)
        refusal = subprocess.run([coordinator], cwd=cache, input=request(), env={},
                                 capture_output=True, timeout=5)
        assert refusal.returncode == 2 and not refusal.stdout and b"symbolic link" in refusal.stderr, refusal
        cursor.unlink()
    assert (history.stat().st_ino, history.read_bytes()) == (inode, expected_history)

    # The cursor is sampled after obtaining the lock, even when the holder
    # advances it while the coordinator is waiting.
    cursor.symlink_to("root_history/2.root.json")
    with full_request.open("rb") as stream:
        fd = os.open(cache, os.O_RDONLY | os.O_DIRECTORY)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX)
            with subprocess.Popen([coordinator], cwd=cache, env={}, stdin=stream,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as waiting:
                try:
                    sleep(0.15)
                    assert waiting.poll() is None
                    updated = cache / "root-next"
                    updated.symlink_to("root_history/3.root.json")
                    updated.replace(cursor)
                    fcntl.flock(fd, fcntl.LOCK_UN)
                    output, error = waiting.communicate(timeout=5)
                    assert (waiting.returncode, output, error) == (0, b"refused rollback\n", b""), (output, error)
                finally:
                    if waiting.poll() is None:
                        waiting.kill()
        finally:
            os.close(fd)
    cursor.unlink()
    assert (history.stat().st_ino, history.read_bytes()) == (inode, expected_history)

    older = work / "older"
    stage.rename(older)
    copytree(fixture / "cache-1", stage)
    # A caller must not steer rollback verification to a staged floor of its choosing.
    (stage / "coven-fetch-history").write_bytes(b"different")
    (stage / "coven-fetch-timestamp").write_bytes(b"different")
    run(cache, b"refused rollback\n")
    assert (history.stat().st_ino, history.read_bytes()) == (inode, expected_history)

    history.unlink()
    floor = cache / "coven-fetch-timestamp"
    floor.write_bytes(b"2\n" + timestamp)
    run(cache, b"refused rollback\n")
    assert not history.exists() and floor.read_bytes() == b"2\n" + timestamp

    stage.rename(work / "rolled-back")
    older.rename(stage)
    history.symlink_to(floor)
    run(cache, b"refused\n")
    assert history.is_symlink() and floor.read_bytes() == b"2\n" + timestamp
    print("Locked native fetch rotated its root and selected and checkpointed signed metadata")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: native_staged_fetch_witness.py WITCHYC SELECTOR_FIXTURE")
    compiler, fixture = (Path(value).resolve() for value in sys.argv[1:])
    with TemporaryDirectory(prefix="coven-native-staged-fetch-") as directory:
        work = Path(directory).resolve()
        tools = work / "bin"
        tools.mkdir()
        coven = Path(__file__).resolve().parents[1]
        for name in ("tuf_fetch_staged_selector", "tuf_checkpoint_selection",
                     "tuf_checkpoint_root_file", "tuf_checkpoint_root_cursor"):
            build(compiler, coven / f"{name}.wy", tools / name, coven / f"{name}.native.grants.toml")
        manifest = work / "coordinator.toml"
        plan = (coven / "tuf_fetch_staged.native.grants.toml").read_text()
        manifest.write_text(plan.replace('{ from = "home", path = ".local/witchy/bin" }', json.dumps(str(tools))))
        coordinator = work / "fetch-staged"
        build(compiler, coven / "tuf_fetch_staged.wy", coordinator, manifest)
        check(coordinator, fixture, work)
