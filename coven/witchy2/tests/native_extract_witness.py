"""Exercise native extraction with a signed release that exceeds 1 MiB."""

from base64 import urlsafe_b64encode
from ctypes import CDLL, POINTER, byref, c_char_p, c_int, c_size_t, c_void_p, create_string_buffer
from hashlib import sha256, sha384
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import time


def wire(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode("ascii")


def b64(value):
    return urlsafe_b64encode(value).rstrip(b"=").decode("ascii")


def pin(value):
    return "sha384:" + sha384(value).hexdigest()


class SigningOracle:
    def __init__(self, library):
        self.lib = CDLL(library)
        self.make = self.symbol("EVP_PKEY_pqdsa_new_raw_private_key", c_void_p, c_int, c_char_p, c_size_t)
        self.public = self.symbol("EVP_PKEY_get_raw_public_key", c_int, c_void_p, c_void_p, POINTER(c_size_t))
        self.start = self.symbol("EVP_MD_CTX_new", c_void_p)
        self.init = self.symbol("EVP_DigestSignInit", c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p)
        self.sign = self.symbol("EVP_DigestSign", c_int, c_void_p, c_void_p, POINTER(c_size_t), c_char_p, c_size_t)
        self.finish = self.symbol("EVP_MD_CTX_free", None, c_void_p)
        self.free = self.symbol("EVP_PKEY_free", None, c_void_p)

    def symbol(self, name, result, *args):
        found = getattr(self.lib, "aws_lc_fips_0_14_4_" + name)
        found.restype = result
        found.argtypes = args
        return found

    def key(self, seed=None):
        key = self.make(996, os.urandom(32) if seed is None else seed, 32)
        assert key
        encoded, length = create_string_buffer(2592), c_size_t(2592)
        assert self.public(key, encoded, byref(length)) == 1 and length.value == 2592
        return key, encoded.raw

    def signature(self, key, message):
        context = self.start()
        assert context
        try:
            assert self.init(context, None, None, None, key) == 1
            signature, length = create_string_buffer(4627), c_size_t(4627)
            assert self.sign(context, signature, byref(length), message, len(message)) == 1 and length.value == 4627
            return signature.raw
        finally:
            self.finish(context)


def exercise(extractor, library, export=None, *, payload_size=1 << 20, witness_signer=None):
    suite = "coven-target-1-ml-dsa-87"
    openssl = "/usr/bin/openssl"
    with TemporaryDirectory() as directory:
        root = Path(directory).resolve()
        maintainer = root / "maintainer.pem"
        subprocess.run([openssl, "ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", maintainer],
                       capture_output=True, check=True)
        spki = subprocess.check_output([openssl, "ec", "-in", maintainer, "-pubout", "-outform", "DER"],
                                       stderr=subprocess.DEVNULL)
        assert spki[-68:-64] == b"\x03\x42\x00\x04"
        cose = bytes.fromhex("a5010203262001215820") + spki[-64:-32] + bytes.fromhex("225820") + spki[-32:]
        ident, rp = b64(b"fixture-maintainer"), "release.example.test"
        policy = {"registry": "test", "revision": 1, "origin": "https://" + rp,
                  "credentials": {ident: {"public_key": b64(cose), "packages": ["lib"]}}}
        source = b"witchy-package 1\nname lib\nversion 1.0.0\n\npub fn answer() -> U64:\n    return 42\n//"
        assert len(source) <= payload_size <= (1 << 20)
        payload = source + b"x" * (payload_size - len(source))
        base = {"registry": "test", "name": "lib", "version": "1.0.0", "digest": pin(payload)}
        now = int(time.time()) - 3
        envelope = {"intent": {**base, "expires": now + 180, "operation": "release", "policy": pin(wire(policy))},
                    "nonce": b64(os.urandom(32))}
        challenge = b64(sha384(b"coven release approval 1\0" + wire(envelope)).digest())
        client = wire({"type": "webauthn.get", "challenge": challenge, "origin": "https://" + rp})
        auth = sha256(rp.encode()).digest() + b"\x05\x00\x00\x00\x01"
        credential_signature = subprocess.check_output(
            [openssl, "dgst", "-sha256", "-sign", maintainer], input=auth + sha256(client).digest())
        assertion = {"id": ident, "rawId": ident, "type": "public-key", "response": {
            "clientDataJSON": b64(client), "authenticatorData": b64(auth), "signature": b64(credential_signature)}}
        receipt = {"format": "coven-approval-1", "approved_at": now, "envelope": envelope, "assertion": assertion}
        claim = {**base, "suite": suite}
        oracle = SigningOracle(library)
        publisher, publisher_public = oracle.key()
        witness_seed = os.urandom(32)
        witness, witness_public = oracle.key(witness_seed)
        try:
            signed_source = oracle.signature(publisher, b"coven target publisher ml-dsa-87 v1\0" + wire(claim))
            witness_claim = {"approval": pin(wire(receipt)), "attested_at": now + 1,
                             "publisher_signature": pin(signed_source), "release": claim}
            signed_witness = oracle.signature(
                witness, b"coven target approval witness ml-dsa-87 v1\0" + wire(witness_claim))
        finally:
            oracle.free(witness)
            oracle.free(publisher)
        trust = wire({"format": suite, "policy": policy, "publishers": {"lib": b64(publisher_public)},
                      "witness": b64(witness_public)})
        envelope = {"format": suite, "attested_at": now + 1, "approval": receipt, "package": b64(payload),
                    "publisher_signature": b64(signed_source), "witness_signature": b64(signed_witness)}
        target = root / "target"
        destination = root / "package"

        def request_bytes(bundle, expect):
            request = {"name": "lib", "version": "1.0.0", "registry": "test",
                       "trust": pin(trust), "trust_size": len(trust), "target": pin(bundle), "source": expect}
            return wire(request) + b"\n" + trust

        def run(bundle, expect):
            assert payload_size < len(bundle) < (2 << 20), len(bundle)
            if payload_size == (1 << 20):
                assert len(bundle) > (1 << 20), len(bundle)
            target.write_bytes(bundle)
            return subprocess.run([extractor, "--target-file", target, "--destination-file", destination],
                                  input=request_bytes(bundle, expect), env={}, capture_output=True, timeout=15)

        invalid_signature = bytes([signed_source[0] ^ 1]) + signed_source[1:]
        refused = run(wire(dict(envelope, publisher_signature=b64(invalid_signature))), pin(payload))
        assert (refused.returncode, refused.stdout, refused.stderr) == (0, b"refused\n", b""), refused
        assert not destination.exists()
        wrong_lock = run(wire(envelope), pin(b"different payload"))
        assert (wrong_lock.returncode, wrong_lock.stdout, wrong_lock.stderr) == (0, b"refused lock\n", b""), wrong_lock
        assert not destination.exists()
        sealed = wire(envelope)
        if witness_signer is not None:
            seed = root / "witness seed"
            wrong_seed = root / "other seed"
            for path, key_bytes in ((seed, witness_seed), (wrong_seed, os.urandom(32))):
                fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
                with os.fdopen(fd, "wb") as stream:
                    stream.write(key_bytes)
            approval_bytes = wire(receipt)
            policy_bytes = wire(policy)

            def seal(digest, active_policy, key=seed):
                body = payload + active_policy + approval_bytes + trust + signed_source
                evidence = {"name": "lib", "version": "1.0.0", "digest": digest,
                            "package_size": len(payload), "policy_size": len(active_policy),
                            "approval_size": len(approval_bytes), "trust_size": len(trust), "body_size": len(body)}
                return subprocess.run([witness_signer, "--witness-key", key],
                                      input=wire(evidence) + b"\n" + body, capture_output=True, env={}, timeout=15)

            wrong_digest = seal(pin(b"wrong release"), policy_bytes)
            assert (wrong_digest.returncode, wrong_digest.stdout, wrong_digest.stderr) == (0, b"refused digest\n", b""), wrong_digest
            wrong_policy = seal(pin(payload), wire(dict(policy, revision=2)))
            assert (wrong_policy.returncode, wrong_policy.stdout, wrong_policy.stderr) == (0, b"refused policy\n", b""), wrong_policy
            wrong_key = seal(pin(payload), policy_bytes, wrong_seed)
            assert (wrong_key.returncode, wrong_key.stdout, wrong_key.stderr) == (0, b"refused key\n", b""), wrong_key
            signed = seal(pin(payload), policy_bytes)
            assert signed.returncode == 0 and signed.stdout.startswith(b"{") and not signed.stderr, signed
            assert signed.stdout.endswith(b"}\n"), signed
            sealed = signed.stdout[:-1]
        accepted = run(sealed, pin(payload))
        expected = f"{pin(payload)}\n{pin(publisher_public)}\nlib/1.0.0\nverified\n".encode()
        assert accepted.returncode == 0 and accepted.stdout == expected and not accepted.stderr, accepted
        assert destination.read_bytes() == payload
        repeated = run(sealed, pin(payload))
        assert repeated.stdout != expected and destination.read_bytes() == payload, repeated
        if export is not None:
            export.mkdir()
            (export / "target").write_bytes(sealed)
            (export / "request").write_bytes(request_bytes(sealed, pin(payload)))
            (export / "expected").write_bytes(expected)
            (export / "payload").write_bytes(payload)
        print(f"Verified a {len(sealed)}-byte signed envelope and extracted the exact {len(payload)}-byte release")


if __name__ == "__main__":
    if len(sys.argv) not in (3, 4):
        raise SystemExit("usage: native_extract_witness.py EXTRACTOR AWS_LC_LIBRARY [NEW_EXPORT_DIRECTORY]")
    exercise(*(Path(arg).resolve() for arg in sys.argv[1:]))
