"""Exercise native review with a signed fixture from native_selector_witness.py."""

from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from native_extract_witness import pin, wire


def exercise(worker, fixture, scratch):
    root = (fixture / "root").read_bytes()
    trust = (fixture / "trust").read_bytes()
    payload = (fixture / "payload").read_bytes()
    target = (fixture / "target").read_bytes()
    cache = fixture / "cache-2"
    mirror = scratch / "mirror"
    metadata = mirror / "metadata"
    targets = mirror / "targets/lib"
    metadata.mkdir(parents=True)
    targets.mkdir(parents=True)
    destination = scratch / "comparison"
    target_path = targets / f"{pin(target)[7:]}.1.0.0.coven"

    def request(*, floor=b"", version="1.1.0", root_pin=pin(root)):
        body = {"name": "lib", "version": version, "registry": "test", "root": root_pin,
                "trust": pin(trust), "root_size": len(root), "trust_size": len(trust),
                "floor_size": len(floor)}
        return subprocess.run([worker, "--mirror", mirror, "--out", destination],
                              input=wire(body) + b"\n" + root + trust + floor,
                              env={}, capture_output=True, timeout=12)

    def expect(output, **kwargs):
        result = request(**kwargs)
        assert (result.returncode, result.stdout, result.stderr) == (0, output, b""), result

    expect(b"unpublished\n")
    expect(b"refused\n", root_pin=pin(b"untrusted root"))
    expect(b"rollback\n", floor=b"formerly published")
    assert not destination.exists()

    latest_root = (cache / "root_history/2.root.json").read_bytes()
    stamp = (cache / "timestamp.json").read_bytes()
    snapshot = (cache / "snapshot.json").read_bytes()
    for name, data in (("1.root.json", root), ("2.root.json", latest_root), ("timestamp.json", stamp),
                       ("2.snapshot.json", snapshot), ("1.targets.json", (cache / "targets.json").read_bytes()),
                       ("2.lib.json", (cache / "lib.json").read_bytes())):
        (metadata / name).write_bytes(data)
    target_path.write_bytes(target)
    checkpoint = f"2\n{pin(latest_root)}\n{len(stamp)}\n".encode() + stamp + snapshot
    assert len(checkpoint) + len(payload) > 2113728
    header = f"{len(checkpoint)}\n".encode()
    verified = header + f"1.0.0\n{pin(payload)}\nverified\n".encode()
    expect(header + b"absent\n", version="1.0.0")
    assert destination.read_bytes() == checkpoint
    destination.unlink()
    expect(verified, floor=checkpoint)
    assert destination.read_bytes() == checkpoint + payload
    assert request(floor=checkpoint).stdout != verified
    assert destination.read_bytes() == checkpoint + payload
    destination.unlink()

    target_path.write_bytes(target + b" ")
    expect(header + b"refused\n", floor=checkpoint)
    assert not destination.exists()
    target_path.write_bytes(target)
    (metadata / "timestamp.json").unlink()
    expect(b"rollback\n", floor=checkpoint)
    assert not destination.exists()
    (metadata / "timestamp.json").write_bytes(stamp)
    expect(verified, floor=checkpoint)
    assert destination.read_bytes() == checkpoint + payload
    print("Native review verified the previous release, preserved its checkpoint, and refused rollback")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: native_review_baseline_witness.py WORKER SIGNED_TUF_FIXTURE")
    worker, fixture = (Path(argument).resolve() for argument in sys.argv[1:])
    with TemporaryDirectory(prefix="coven-native-review-baseline-") as temporary:
        exercise(worker, fixture, Path(temporary).resolve())
