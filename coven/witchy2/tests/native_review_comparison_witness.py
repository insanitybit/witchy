"""Compare native browser review output to the legacy source comparison."""

import json
from pathlib import Path
from random import Random
import subprocess
import sys
from tempfile import TemporaryDirectory

from release_review import differences
from witchy_release import digest_of, parse_payload, record


def canonical(document):
    return json.dumps(document, sort_keys=True, separators=(",", ":")).encode("ascii")


def single(version, body, requires=None):
    return record("lib", version, requires or {}) + body


def multi(version, files, requires):
    listing = [(path, len(body), digest_of(body)) for path, body in sorted(files.items())]
    return record("lib", version, requires, "main.wy", listing) + b"".join(files[path] for path, _, _ in listing)


def verify(worker, spool):
    def run():
        return subprocess.run([worker, "--spool", spool], env={}, capture_output=True, timeout=12)

    def compare(before, after, absent=False):
        candidate = parse_payload(after)
        previous = parse_payload(before) if before is not None else None
        context = {"approval": None, "approved": False, "name": candidate.name, "version": candidate.version,
                   "digest": candidate.digest, "registry": "fixture", "provenance": None}
        (spool / "review").write_bytes(canonical(context) + b"\n")
        (spool / "snapshot").write_bytes(b"snapshot\n{}\n" + after)
        checkpoint = b"authenticated history fixture"
        if previous is not None:
            receipt = f"{len(checkpoint)}\n{previous.version}\n{previous.digest}\nverified\n".encode()
            (spool / "baseline").write_bytes(checkpoint + before)
        elif absent:
            receipt = f"{len(checkpoint)}\nabsent\n".encode()
            (spool / "baseline").write_bytes(checkpoint)
        else:
            receipt = b"unpublished\n"
        (spool / "baseline-receipt").write_bytes(receipt)
        expected = canonical(context | {"comparison": differences(previous, candidate)})
        result = run()
        assert result.returncode == 0 and not result.stderr, (result.returncode, result.stderr)
        assert result.stdout[:1] == b"\0"
        if result.stdout[1:] != expected:
            got = json.loads(result.stdout[1:])
            wanted = json.loads(expected)
            assert got == wanted, (got["comparison"], wanted["comparison"])
            raise AssertionError("native comparison uses different JSON encoding")

    def one(before, after):
        compare(single("1.0.0", before), single("1.1.0", after))

    compare(None, single("1.0.0", b""))
    compare(None, single("1.0.0", b"a\nb\n"), absent=True)
    one(b"\r\t\x00\\\x1b\xf0\x9f\x91\xa9\xc2\xa0\xed\xa0\x80\xff", "e\u0301\u2028\ue000\u200f\n".encode())
    one(b"\n".join(str(i).encode() for i in range(30)),
        b"\n".join(str(i * (i not in (2, 20, 28))).encode() for i in range(30)))
    one(b"a\nb\nc\na\nb\nc\n", b"b\nc\na\nb\nc\na\n")
    one(b"start\n" + b"repeat\n" * 10 + b"end\n", b"start\n" + b"repeat\n" * 205 + b"end\n")
    one(b"a\n" * 130, b"b\n" * 126)
    one(b"a\n" * 130, b"b\n" * 127)
    before = {"main.wy": b'import "old.wy"\n', "old.wy": b"pub fn a() -> U64:\n    return 1\n"}
    after = {"main.wy": b'import "new.wy"\n', "new.wy": b"pub fn b() -> U64:\n    return 2\n"}
    compare(multi("1.0.0", before, {"base": "1.0.0"}), multi("1.1.0", after, {"base": "2.0.0"}))

    # C code is named even when only something else changed, and so is a declaration without any.
    bound = {"c/lib.c": b"int one(void) { return 1; }\n", "main.wy": b"pub trusted extern fn one() -> U64\n"}
    compare(multi("1.0.0", bound, {}), multi("1.1.0", bound | {"main.wy": bound["main.wy"] + b"// note\n"}, {}))
    one(b"", b"trusted   extern fn getpid() -> U64\n")
    one(b"", b"// trusted\n// extern, externally trusted\n")

    rng = Random(2694)
    choices = [b"a\n", b"b\n", b"c\n", b"repeat\n", b"\\\n", b"\xff", b"\r\n", b"end"]
    for _ in range(48):
        one(b"".join(rng.choices(choices, k=rng.randrange(35))),
            b"".join(rng.choices(choices, k=rng.randrange(35))))

    size = 1048576 - len(single("1.0.0", b""))
    one(b"\xff" * size, b"\xfe" * size)
    (spool / "baseline").write_bytes((spool / "baseline").read_bytes()[:-1] + b"x")
    refused = run()
    assert refused.returncode and not refused.stdout, refused.returncode
    print("Native review matched legacy diff and JSON bytes, including binary releases, and refused a changed baseline")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: native_review_comparison_witness.py COMPARISON_WORKER")
    with TemporaryDirectory(prefix="coven-review-comparison-") as temporary:
        verify(Path(sys.argv[1]).resolve(), Path(temporary).resolve())
