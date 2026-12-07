"""Check the installed publisher against the canonical transcript and FIPS verifier."""

from ctypes import c_char_p, c_int, c_size_t, c_void_p
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from native_extract_witness import SigningOracle, pin, wire

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from witchy_release import pack


def exercise(coven, library):
    oracle = SigningOracle(library)
    verify_init = oracle.symbol("EVP_DigestVerifyInit", c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p)
    verify = oracle.symbol("EVP_DigestVerify", c_int, c_void_p, c_char_p, c_size_t, c_char_p, c_size_t)

    with TemporaryDirectory(prefix="coven-native-publisher-") as directory:
        root = Path(directory).resolve()
        seed = os.urandom(32)
        seed_fd = os.open(root / "publisher seed", os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(seed_fd, "wb") as stream:
            stream.write(seed)
        key, _ = oracle.key(seed)

        def invoke(payload, registry="test", seed_file="publisher seed", output="release.sig"):
            (root / "release bundle").write_bytes(payload)
            return subprocess.run(
                [coven, "tuf", "sign-package", "release bundle", "--registry-id", registry,
                 "--key", seed_file, "--out", output], cwd=root, env={"PATH": "/nonexistent"},
                capture_output=True, timeout=15,
            )

        def matches(payload, signature, registry):
            claim = {"digest": pin(payload), "name": "sample", "registry": registry,
                     "suite": "coven-target-1-ml-dsa-87", "version": "1.0.0"}
            message = b"coven target publisher ml-dsa-87 v1\0" + wire(claim)
            context = oracle.start()
            assert context
            try:
                assert verify_init(context, None, None, None, key) == 1
                return verify(context, signature, len(signature), message, len(message)) == 1
            finally:
                oracle.finish(context)

        try:
            single = pack("sample", "1.0.0", {}, "value.wy", {"value.wy": b"pub fn value() -> U64:\n    return 42\n"})
            multi = pack("sample", "1.0.0", {}, "lib.wy", {
                "lib.wy": b'import "./value.wy"\n', "value.wy": b"pub fn value() -> U64:\n    return 42\n",
            })
            for payload in (single, multi):
                accepted = invoke(payload)
                assert (accepted.returncode, accepted.stdout, accepted.stderr) == (0, b"", b""), accepted
                signature = (root / "release.sig").read_bytes()
                assert len(signature) == 4627
                assert matches(payload, signature, "test") and not matches(payload, signature, "elsewhere")
                occupied = invoke(payload)
                assert occupied.returncode and (root / "release.sig").read_bytes() == signature, occupied
                (root / "release.sig").unlink()

            (root / "linked seed").symlink_to("publisher seed")
            for payload, registry, seed_file in ((b"malformed", "test", "publisher seed"),
                                                 (single, 'bad"registry', "publisher seed"),
                                                 (single, "test", "linked seed")):
                refused = invoke(payload, registry, seed_file)
                assert refused.returncode and not refused.stdout and not (root / "release.sig").exists(), refused
            (root / "publisher seed").chmod(0o644)
            refused = invoke(single)
            assert refused.returncode and not (root / "release.sig").exists(), refused
        finally:
            oracle.free(key)


if __name__ == "__main__":
    exercise(Path(sys.argv[1]).resolve(), sys.argv[2])
    print("Verified native publisher signatures for both release formats and refusal without publication")
