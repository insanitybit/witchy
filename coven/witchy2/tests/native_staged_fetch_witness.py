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

    # A staged symlink to the legacy pointer must be visible as a name, even
    # though the manifest follows no links and the target is absent.
    cursor = cache / "root.json"
    cursor.symlink_to("root_history/3.root.json")
    run(cache, b"refused\n")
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
    print("Locked native fetch selected and checkpointed signed metadata, and refused rollback")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: native_staged_fetch_witness.py WITCHYC SELECTOR_FIXTURE")
    compiler, fixture = (Path(value).resolve() for value in sys.argv[1:])
    with TemporaryDirectory(prefix="coven-native-staged-fetch-") as directory:
        work = Path(directory).resolve()
        tools = work / "bin"
        tools.mkdir()
        coven = Path(__file__).resolve().parents[1]
        for name in ("tuf_fetch_staged_selector", "tuf_checkpoint_selection"):
            build(compiler, coven / f"{name}.wy", tools / name, coven / f"{name}.native.grants.toml")
        manifest = work / "coordinator.toml"
        plan = (coven / "tuf_fetch_staged.native.grants.toml").read_text()
        manifest.write_text(plan.replace('{ from = "home", path = ".local/witchy/bin" }', json.dumps(str(tools))))
        coordinator = work / "fetch-staged"
        build(compiler, coven / "tuf_fetch_staged.wy", coordinator, manifest)
        check(coordinator, fixture, work)
