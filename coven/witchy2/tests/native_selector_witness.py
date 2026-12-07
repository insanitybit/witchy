"""Verify signed Coven TUF selection, catalog, and rollback through the native worker."""

from base64 import b64encode
from datetime import datetime, timedelta, timezone
from hashlib import sha256, sha384, sha512
from pathlib import Path
from shutil import copytree
import subprocess
import sys
from tempfile import TemporaryDirectory
from textwrap import wrap

from native_extract_witness import SigningOracle, b64, pin, wire


COORDINATE = "lib/1.0.0.coven"
SPKI = bytes.fromhex("30820a32300b060960864801650304031303820a2100")
CATALOG_BYTES = 4096 * 216 + 1024
FS_LIMIT = 1 << 40


def generate(directory, library, signed_release=None, additional_versions=()):
    oracle = SigningOracle(library)
    handles = []

    def key():
        handle, raw = oracle.key()
        handles.append(handle)
        encoded = "\n".join(wrap(b64encode(SPKI + raw).decode("ascii"), 64))
        pem = f"-----BEGIN PUBLIC KEY-----\n{encoded}\n-----END PUBLIC KEY-----\n"
        public = {"keytype": "ml-dsa", "scheme": "ml-dsa-87/1", "keyval": {"public": pem}}
        return sha256(wire(public)).hexdigest(), (handle, public)

    def signed(kind, version, authorities, **fields):
        body = {"_type": kind, "version": version, "spec_version": "1.0.31", "expires": expires, **fields}
        # TUF leaves the PEM line breaks literal in its signature input.
        canonical = wire(body).replace(b"\\n", b"\n")
        message = b"tuf\x01" + sha512(canonical).digest()
        signatures = [{"keyid": name, "sig": oracle.signature(keys[name][0], message).hex()}
                      for name in authorities]
        return wire({"signed": body, "signatures": signatures})

    def reference(version, data):
        return {"version": version, "length": len(data), "hashes": {"sha384": sha384(data).hexdigest()}}

    expires = (datetime.now(timezone.utc) + timedelta(days=1)).strftime("%Y-%m-%dT%H:%M:%SZ")
    try:
        keys = dict(key() for _ in range(6))
        root_a, root_b, targets, snapshot, timestamp, delegated = keys
        roles = {name: {"keyids": ids, "threshold": len(ids)} for name, ids in (
            ("root", [root_a, root_b]), ("targets", [targets]), ("snapshot", [snapshot]),
            ("timestamp", [timestamp]),
        )}
        root_fields = dict(roles=roles, consistent_snapshot=True,
                           keys={name: entry[1] for name, entry in keys.items() if name != delegated})
        (directory / "root").write_bytes(signed("root", 1, roles["root"]["keyids"], **root_fields))
        (directory / "root-insufficient").write_bytes(signed("root", 2, [root_a], **root_fields))
        witness_key, witness = oracle.key()
        handles.append(witness_key)
        trust = {"format": "coven-target-1-ml-dsa-87", "publishers": {}, "witness": b64(witness),
                 "policy": {"registry": "test", "revision": 1, "origin": "https://release.example.test",
                            "credentials": {}}}
        target = b"sealed target selected by authenticated metadata"
        if signed_release is None:
            (directory / "trust").write_bytes(wire(trust))
        else:
            target = (signed_release / "target").read_bytes()
            request, _, trust_bytes = (signed_release / "request").read_bytes().partition(b"\n")
            assert pin(trust_bytes).encode() in request and pin(target).encode() in request
            (directory / "trust").write_bytes(trust_bytes)
            (directory / "payload").write_bytes((signed_release / "payload").read_bytes())
            (directory / "extraction-expected").write_bytes((signed_release / "expected").read_bytes())
        (directory / "target").write_bytes(target)
        root_next = signed("root", 2, roles["root"]["keyids"], **root_fields)
        delegations = {"keys": {delegated: keys[delegated][1]}, "roles": [
            {"name": "lib", "keyids": [delegated], "threshold": 1, "terminating": True, "paths": ["lib/*"]}
        ]}
        top = signed("targets", 1, [targets], targets={}, delegations=delegations)
        offer = {"length": len(target), "hashes": {"sha384": sha384(target).hexdigest()}}
        delegated_targets = {COORDINATE: offer}
        for version in additional_versions:
            delegated_targets[f"lib/{version}.coven"] = offer
        if additional_versions:
            ordered = sorted(["1.0.0", *additional_versions], key=lambda version: tuple(map(int, version.split("."))))
            (directory / "catalog-versions").write_text("\n".join(ordered) + "\n")
        for version in (1, 2):
            cache = directory / f"cache-{version}"
            (cache / "root_history").mkdir(parents=True)
            (cache / "root_history/2.root.json").write_bytes(root_next)
            role = signed("targets", version, [delegated], targets=delegated_targets)
            # Exercise a supported snapshot and rollback checkpoint over 1 MiB.
            pad = ["p" * 8192] * 144 if version == 2 else []
            snap = signed("snapshot", version, [snapshot], fixture_padding=pad,
                          meta={"targets.json": reference(1, top), "lib.json": reference(version, role)})
            stamp = signed("timestamp", version, [timestamp], meta={"snapshot.json": reference(version, snap)})
            for name, data in (("targets.json", top), ("lib.json", role), ("snapshot.json", snap),
                               ("timestamp.json", stamp)):
                (cache / name).write_bytes(data)
    finally:
        for handle in handles:
            oracle.free(handle)


def exercise(executable, fixture, scratch):
    root = (fixture / "root").read_bytes()
    trust = (fixture / "trust").read_bytes()
    target = (fixture / "target").read_bytes()
    cache = scratch / "cache"
    copytree(fixture / "cache-2", cache)
    root_next = cache / "root_history/2.root.json"
    latest_root = root_next.read_bytes()
    snapshot_path = cache / "snapshot.json"
    snapshot = snapshot_path.read_bytes()
    timestamp_path = cache / "timestamp.json"
    timestamp = timestamp_path.read_bytes()
    assert len(snapshot) > 1 << 20
    selected = pin(snapshot), pin(target), len(target)
    route = f"/targets/lib/{pin(target)[7:]}.1.0.0.coven"
    expected = f"verified\n{selected[0]}\n{selected[1]}\n{selected[2]}\n{route}\n2\n{pin(timestamp)}\n{pin(latest_root)}\n".encode()

    def request(*, coordinate=COORDINATE, mode="select", fs_budget=None, receipt_budget=768):
        if fs_budget is None:
            # Match the legacy launcher's budget for a cache with two root versions.
            fs_budget = 512000 + (5 << 21) + 32768 + (2 << 20) + 16384 + 192 + 16401
            if coordinate is None:
                fs_budget += 32 << 20
        body = {"coordinate": coordinate, "registry": "test", "root": pin(root), "trust": pin(trust),
                "root_version": 2, "root_size": len(root), "trust_size": len(trust), "mode": mode}
        return subprocess.run([executable, "--cache-dir", cache, "--cache-budget", str(fs_budget),
                               "--receipt-budget", str(receipt_budget)], input=wire(body) + b"\n" + root + trust,
                              env={}, capture_output=True, timeout=22)

    def expect(wanted, **kwargs):
        result = request(**kwargs)
        assert (result.returncode, result.stdout, result.stderr) == (0, wanted, b""), result

    expect(f"root\n{pin(latest_root)}\n".encode(), mode="root")
    timestamp_path.unlink()
    expect(f"timestamp\n{pin(latest_root)}\n".encode(), mode="refresh")
    timestamp_path.write_bytes(timestamp)
    snapshot_path.unlink()
    expect(f"snapshot\n2\n{len(snapshot)}\n{pin(snapshot)}\n{pin(timestamp)}\n{pin(latest_root)}\n".encode(),
           mode="refresh")
    snapshot_path.write_bytes(snapshot)
    expect(expected)
    absent = f"absent\n{pin(snapshot)}\n{pin(timestamp)}\n{pin(latest_root)}\n".encode()
    expect(absent, coordinate="lib/8.0.0.coven")
    catalog = f"catalog\n2\n{pin(snapshot)}\n{COORDINATE} {pin(target)} {len(target)}\n{pin(timestamp)}\n{pin(latest_root)}\n"
    expect(catalog.encode(), coordinate=None, receipt_budget=CATALOG_BYTES)
    for kwargs in ({"fs_budget": FS_LIMIT + 1}, {"receipt_budget": CATALOG_BYTES + 1}, {"fs_budget": "unlimited"}):
        rejected = request(**kwargs)
        assert rejected.returncode == 2 and not rejected.stdout, rejected
    assert request(fs_budget=0).stdout != expected
    assert request(receipt_budget=10).stdout != expected

    root_next.write_bytes((fixture / "root-insufficient").read_bytes())
    expect(b"refused\n")
    root_next.write_bytes(latest_root)
    snapshot_path.write_bytes(snapshot + b" ")
    expect(b"refused\n")
    snapshot_path.unlink()
    snapshot_path.symlink_to(fixture / "cache-2/snapshot.json")
    expect(b"refused\n")
    snapshot_path.unlink()
    snapshot_path.write_bytes(snapshot)
    expect(expected)

    checkpoint = cache / "coven-fetch-history"
    history = f"2\n{pin(latest_root)}\n{len(timestamp)}\n".encode() + timestamp + snapshot
    checkpoint.write_bytes(history)
    expect(expected)
    for name in ("timestamp.json", "snapshot.json", "lib.json"):
        (cache / name).write_bytes((fixture / "cache-1" / name).read_bytes())
    expect(b"refused rollback\n")
    assert checkpoint.read_bytes() == history
    print("Native TUF selector verified a delegated release, catalog, root rotation, and rollback checkpoint over 1 MiB")


if __name__ == "__main__":
    if len(sys.argv) not in (4, 5) or sys.argv[1] not in ("generate", "check"):
        raise SystemExit("usage: native_selector_witness.py generate AWS_LC_LIBRARY NEW_FIXTURE [SIGNED_RELEASE] | check SELECTOR FIXTURE")
    mode, *values = sys.argv[1:]
    left, right, *optional = (Path(value).resolve() for value in values)
    if mode == "generate":
        right.mkdir()
        generate(right, left, *optional)
    else:
        if optional:
            raise SystemExit("check takes a selector and one fixture")
        with TemporaryDirectory(prefix="coven-native-selector-") as temporary:
            exercise(left, right, Path(temporary).resolve())
