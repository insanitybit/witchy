"""Check the native runner against a disposable Witchy CI HTTPS listener.

Run with BIN_DIRECTORY LISTENER CRYPTO_LIBRARY. Build LISTENER from ci_https.wy
and tests/native-ci-listener.grants.toml.
"""

import base64
from ctypes import c_char_p, c_int, c_size_t, c_void_p
from functools import partial
import json
from native_extract_witness import SigningOracle, pin, wire
import os
from pathlib import Path
import select
import socket
import subprocess
import sys
import threading
from tempfile import TemporaryDirectory
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from witchy_release import pack

bin_path = Path(sys.argv[1]).resolve()
listener_path = Path(sys.argv[2]).resolve()
oracle = SigningOracle(sys.argv[3])
verify_init = oracle.symbol("EVP_DigestVerifyInit", c_int, c_void_p, c_void_p, c_void_p, c_void_p, c_void_p)
verify = oracle.symbol("EVP_DigestVerify", c_int, c_void_p, c_char_p, c_size_t, c_char_p, c_size_t)
with TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    port_probe = socket.socket()
    port_probe.bind(("127.0.0.1", 0))
    port = port_probe.getsockname()[1]
    port_probe.close()
    origin = f"https://localhost:{port}"
    os.umask(0o077)
    openssl = partial(subprocess.run, check=True, cwd=root, capture_output=True)
    (root / "ca.conf").write_text("[req]\ndistinguished_name=dn\n[dn]\n[ca]\n"
        "basicConstraints=critical,CA:true,pathlen:0\nkeyUsage=critical,keyCertSign,cRLSign\n"
        "subjectKeyIdentifier=hash\n")
    openssl(["openssl", "ecparam", "-name", "secp384r1", "-genkey", "-noout", "-out", "ca.key"])
    openssl(["openssl", "req", "-new", "-x509", "-key", "ca.key", "-sha384", "-days", "1",
             "-subj", "/CN=CI Test CA", "-config", "ca.conf", "-extensions", "ca", "-out", "ca.pem"])
    openssl(["openssl", "ecparam", "-name", "secp384r1", "-genkey", "-noout", "-out", "leaf.key"])
    openssl(["openssl", "req", "-new", "-key", "leaf.key", "-subj", "/CN=localhost", "-out", "leaf.csr"])
    (root / "leaf.ext").write_text("basicConstraints=critical,CA:false\nkeyUsage=critical,digitalSignature\n"
                                   "extendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost\n")
    openssl(["openssl", "x509", "-req", "-in", "leaf.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
             "-set_serial", "2", "-days", "1", "-sha384", "-extfile", "leaf.ext", "-out", "leaf.pem"])
    openssl(["openssl", "x509", "-in", "leaf.pem", "-outform", "DER", "-out", "leaf.der"])
    openssl(["openssl", "pkcs8", "-topk8", "-nocrypt", "-in", "leaf.key", "-outform", "DER", "-out", "tls.der"])
    identity = root / "identity"
    identity.mkdir()
    der = (root / "leaf.der").read_bytes()
    (identity / "chain").write_bytes(len(der).to_bytes(3, "big") + der)
    (identity / "authority").write_text(f"localhost:{port}\n")
    key_path = root / "runner seed"
    key_path.write_bytes(os.urandom(32))
    key, _ = oracle.key(key_path.read_bytes())
    small_content = b"pub fn value() -> U64:\n    return 42\n"
    small_release = pack("sample", "1.0.0", {}, "value.wy", {"value.wy":small_content})
    fills = 1_048_576 - len(small_release)
    release = pack("sample", "1.0.0", {}, "value.wy", {"value.wy":small_content + b"x" * fills})
    while len(release) > 1_048_576:
        fills -= len(release) - 1_048_576
        release = pack("sample", "1.0.0", {}, "value.wy", {"value.wy":small_content + b"x" * fills})
    assert len(release) == 1_048_576
    (root / "candidate release").write_bytes(release)
    expected = {"name":"sample", "digest":pin(release), "run":"42", "attempt":"1"}
    challenge_tokens = []
    seen = []
    faults = []
    send_wrong_receipt = threading.Event()
    block_challenge = threading.Event()
    challenge_blocked = threading.Event()
    resume_challenge = threading.Event()
    left, right = socket.socketpair()
    listener = subprocess.Popen(
        ["/bin/sh", "-ec", 'exec 9<&"$1"; shift; exec "$@"', "fixture", str(left.fileno()),
         listener_path, "--binding", f"127.0.0.1:{port}", "--identity", identity, "--key", root / "tls.der"],
        env={}, pass_fds=(left.fileno(),), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    left.close()

    def relay():
        try:
            with right, right.makefile("rb") as stream:
                while header := stream.read(4):
                    length = int.from_bytes(header, "big")
                    data = stream.read(length)
                    assert len(data) == length
                    if data == b"C":
                        if block_challenge.is_set():
                            challenge_blocked.set()
                            assert resume_challenge.wait(10)
                        nonce = ("a"*43 + "." + str(len(seen) + 1) + "." + "b"*64).encode()
                        challenge_tokens.append(nonce)
                        seen.append("challenge")
                        reply = wire({"nonce":nonce.decode()})
                    else:
                        mode, token, nonce, package, digest, proof, body = data.split(b"\n", 6)
                        assert challenge_tokens and nonce == challenge_tokens.pop(0)
                        assert token == b"fixture.enterprise.token" and package == b"sample" and digest.decode() == pin(release)
                        path = "/v1/ci/stage" if mode == b"S" else "/v1/ci/receipt"
                        assert mode in (b"S",b"R")
                        assert body == (release if mode == b"S" else b"")
                        message = b"coven-ci-request-1-ml-dsa-87\0" + wire(
                            {"body":pin(body), "identity":pin(token), "method":"POST", "nonce":nonce.decode(),
                             "package":package.decode(), "release":digest.decode(), "uri":origin+path})
                        signature = base64.urlsafe_b64decode(proof + b"==")
                        verification = oracle.start()
                        try:
                            assert verify_init(verification, None, None, None, key) == 1
                            assert verify(verification, signature, len(signature), message, len(message)) == 1
                        finally:
                            oracle.finish(verification)
                        seen.append(mode)
                        # Deliberately noncanonical member order. The CLI must render exactly
                        # the canonical object that the previous client printed.
                        reply = json.dumps(dict(expected, name="wrong") if send_wrong_receipt.is_set()
                                           else expected).encode()
                    frame = b"\0" + reply
                    right.sendall(len(frame).to_bytes(4, "big") + frame)
        except BaseException as exc:
            faults.append(exc)

    thread = threading.Thread(target=relay, daemon=True)
    thread.start()
    try:
        assert select.select([listener.stdout], [], [], 6)[0]
        assert listener.stdout.read(6) == b"READY\n"
        env = {"PATH":"/usr/bin:/bin", "TMPDIR":str(root), "SSL_CERT_FILE":str(root / "ca.pem")}
        coven = bin_path / "coven"
        token = b"fixture.enterprise.token"
        def call(action, *args, stdin=token+b"\r\n"):
            return subprocess.run([coven, "ci", action, *args, "--origin", origin, "--key", str(key_path)],
                                  cwd=root, env=env, input=stdin, capture_output=True, timeout=32)
        ca_pin = pin((root / "ca.pem").read_bytes())
        staged = call("stage", "candidate release")
        assert (staged.returncode, staged.stdout, staged.stderr) == (0, wire(expected)+b"\n", b""), staged
        received = call("receipt", "sample", pin(release), "--ca-pin", ca_pin, stdin=token)
        assert (received.returncode, received.stdout, received.stderr) == (0, wire(expected)+b"\n", b""), received
        assert seen == ["challenge", b"S", "challenge", b"R"], (seen, faults)
        bad_ca = call("stage", "candidate release", "--ca-pin", "sha384:" + "0"*96)
        assert bad_ca.returncode and not bad_ca.stdout and b"CA bundle does not match its pin" in bad_ca.stderr, bad_ca
        bad_token = call("stage", "candidate release", stdin=b"not_a.token\nextra")
        assert bad_token.returncode and not bad_token.stdout, bad_token
        (root / "bad.coven").write_bytes(b"not a release")
        bad_release = call("stage", "bad.coven")
        assert bad_release.returncode and not bad_release.stdout, bad_release
        (root / "linked.coven").symlink_to("candidate release")
        linked = call("stage", "linked.coven")
        assert linked.returncode and not linked.stdout, linked
        assert seen == ["challenge", b"S", "challenge", b"R"], (seen, faults)
        send_wrong_receipt.set()
        bad_reply = call("receipt", "sample", pin(release), "--ca-pin", ca_pin)
        assert bad_reply.returncode and not bad_reply.stdout and b"receipt differs from the request" in bad_reply.stderr, bad_reply
        assert seen[-2:] == ["challenge", b"R"] and not faults, (seen, faults)
        assert not list(root.glob("coven-ci.*"))
        block_challenge.set()
        command = [coven, "ci", "receipt", "sample", pin(release), "--origin", origin, "--key", str(key_path)]
        with subprocess.Popen(command, cwd=root, env=env, stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as pending:
            try:
                pending.stdin.write(token)
                pending.stdin.close()
                assert challenge_blocked.wait(6), faults
                pending.terminate()
                assert pending.wait(timeout=6) == 143
                assert not pending.stdout.read() and not list(root.glob("coven-ci.*"))
                assert (root / "candidate release").read_bytes() == release
            finally:
                resume_challenge.set()
                if pending.poll() is None:
                    pending.kill()
        print("Native Coven verified exact CI stage and receipt signatures, rejected bad inputs and cleaned up on cancellation")
    except BaseException:
        if listener.poll() is not None:
            print(listener.stderr.read(), faults)
        raise
    finally:
        listener.terminate()
        listener.wait(timeout=6)
        thread.join(timeout=3)
        oracle.free(key)
