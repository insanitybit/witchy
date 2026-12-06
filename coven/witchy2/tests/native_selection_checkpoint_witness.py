"""Persist a snapshot floor using receipts from the actual native TUF selector."""

import fcntl
import os
from pathlib import Path
from shutil import copytree
import subprocess
import sys
from tempfile import TemporaryDirectory

from native_selector_witness import CATALOG_BYTES, COORDINATE, pin, wire


def check(selector, checkpoint, fixture, cache):
    stage = cache / "fetch-stage"
    copytree(fixture / "cache-2", stage)
    bootstrap = (fixture / "root").read_bytes()
    trust = (fixture / "trust").read_bytes()
    recovered = (stage / "root_history/2.root.json").read_bytes()
    stamp = stage / "timestamp.json"
    snapshot = stage / "snapshot.json"
    timestamp_bytes = stamp.read_bytes()
    snapshot_bytes = snapshot.read_bytes()

    def selection(coordinate, version, kind):
        request = wire({"coordinate": coordinate, "registry": "test", "root": pin(bootstrap),
                        "trust": pin(trust), "root_version": version, "root_size": len(bootstrap),
                        "trust_size": len(trust), "mode": "refresh"}) + b"\n" + bootstrap + trust
        result = subprocess.run([selector, "--cache-dir", stage, "--cache-budget", str(64 << 20),
                                 "--receipt-budget", str(CATALOG_BYTES)], input=request, env={},
                                capture_output=True, timeout=22)
        assert not result.returncode and not result.stderr and result.stdout.startswith(kind + b"\n"), result
        return result.stdout

    def store(receipt, expected, version=2, announced_size=None):
        size = len(receipt) if announced_size is None else announced_size
        framed = f"{version}\n{size}\n".encode() + receipt
        result = subprocess.run([checkpoint], input=framed, cwd=cache, env={},
                                capture_output=True, timeout=22)
        assert (result.returncode, result.stdout, result.stderr) == (0, expected + b"\n", b""), result

    # Both the intermediate targets request and the three final verdicts
    # authorize the same floor, including on a negative package lookup.
    (stage / "targets.json").rename(stage / "top")
    targets = selection(COORDINATE, 2, b"targets")
    (stage / "top").rename(stage / "targets.json")
    selected = selection(COORDINATE, 2, b"verified")
    absent = selection("lib/8.0.0.coven", 2, b"absent")
    catalog = selection(None, 2, b"catalog")
    history = cache / "coven-fetch-history"
    expected = f"2\n{pin(recovered)}\n{len(timestamp_bytes)}\n".encode() + timestamp_bytes + snapshot_bytes
    # Root revision one is the independently pinned bootstrap. The staged
    # copy must match the pin in the selector output before it can be recorded.
    (stage / "root_history/1.root.json").write_bytes(bootstrap)
    first = selection(COORDINATE, 1, b"verified")
    store(first, b"saved", version=1)
    assert history.read_bytes() == f"1\n{pin(bootstrap)}\n{len(timestamp_bytes)}\n".encode() + timestamp_bytes + snapshot_bytes

    store(targets, b"saved")
    original_inode = history.stat().st_ino
    assert history.read_bytes() == expected and len(expected) > 1 << 20
    for receipt in (selected, absent, catalog):
        store(receipt, b"unchanged")
        assert history.stat().st_ino == original_inode

    for invalid in (selected[:-1], selected + b"\n", selected.replace(b"/targets/lib/", b"/targets/../"),
                    selected.replace(b"\n2\n", b"\n02\n"), b"refused rollback\n"):
        store(invalid, b"refused")
    for wrong_length in (len(selected) - 1, len(selected) + 1, CATALOG_BYTES + 1):
        store(selected, b"refused", announced_size=wrong_length)
    for path in (stamp, snapshot, stage / "root_history/2.root.json"):
        correct = path.read_bytes()
        path.write_bytes(correct + b" ")
        store(selected, b"refused")
        path.write_bytes(correct)
    alias_target = stage / "snapshot-copy"
    snapshot.rename(alias_target)
    snapshot.symlink_to(alias_target.name)
    store(selected, b"refused")
    snapshot.unlink()
    alias_target.rename(snapshot)
    # The path supplied by the coordinator cannot relabel the authenticated root.
    wrong_version = stage / "root_history/3.root.json"
    wrong_version.write_bytes(recovered)
    store(selected, b"refused", version=3)
    wrong_version.unlink()
    assert history.stat().st_ino == original_inode and history.read_bytes() == expected

    assert sorted(path.name for path in cache.iterdir()) == ["coven-fetch-history", "fetch-stage"]
    print("Native selector receipts advanced the exact checkpoint and refused changed metadata or framing")


if __name__ == "__main__":
    if len(sys.argv) != 4:
        raise SystemExit("usage: native_selection_checkpoint_witness.py SELECTOR CHECKPOINT SELECTOR_FIXTURE")
    selector, checkpoint, fixture = (Path(value).resolve() for value in sys.argv[1:])
    with TemporaryDirectory(prefix="coven-native-selection-checkpoint-") as directory:
        cache = Path(directory).resolve()
        fd = os.open(cache, os.O_RDONLY | os.O_DIRECTORY)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX)
            check(selector, checkpoint, fixture, cache)
        finally:
            os.close(fd)
