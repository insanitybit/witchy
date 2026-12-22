"""Take a library with an embedded file and C code from `coven pack` to a program that `grimoire build` makes."""

from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread

from native_tuf_lock_witness import fields, manifest

repository = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(repository / "coven/witchy2/tests"))
from native_download_witness import test_certificates
from native_extract_witness import exercise as sign_and_seal, pin
from native_prepare_repository_witness import lay_out
from native_selector_witness import generate

LIBRARY = '''embed TABLE = "data/table.txt"

const fn total(text: &str) -> U64:
    let bytes = text.as_bytes()
    let mut sum: U64 = 0
    for i in 0..bytes.len():
        if bytes[i] >= 48 && bytes[i] <= 57:
            sum += U8.to_u64(bytes[i]) - 48
    return sum

const TOTAL: U64 = total(TABLE)

trusted extern fn lib_twice(value: U64) -> U64

pub fn answer() -> U64:
    return lib_twice(TOTAL)
'''


class Mirror(SimpleHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def end_headers(self):
        self.send_header("Connection", "close")
        super().end_headers()

    def log_message(self, *_args):
        pass


def exercise(coven, grimoire, extractor, crypto):
    with TemporaryDirectory() as directory:
        work = Path(directory).resolve()
        env = {"PATH": "/usr/bin:/bin", "HOME": str(work), "TMPDIR": str(work), "XDG_STATE_HOME": str(work / "state")}
        (work / "state").mkdir(mode=0o700)

        def run(*command, cwd=work):
            done = subprocess.run(command, cwd=cwd, env=env, capture_output=True, timeout=125)
            assert done.returncode == 0, done
            return done.stdout

        # The publisher packs, signs and seals.
        library = work / "lib"
        (library / "data").mkdir(parents=True)
        (library / "witchy.toml").write_text('[package]\nname = "lib"\nversion = "1.0.0"\nsource = "lib.wy"\n')
        (library / "lib.wy").write_text(LIBRARY)
        (library / "data/table.txt").write_text("9 9\n3\n")
        (library / "c/inner").mkdir(parents=True)
        (library / "c/twice.c").write_text('#include "inner/twice.h"\nuint64_t lib_twice(uint64_t value) { return value * TIMES; }\n')
        (library / "c/inner/twice.h").write_text("#include <stdint.h>\n#ifdef DOUBLE\n#define TIMES 2\n#endif\n")
        (library / "c/flags").write_text("-DDOUBLE\n")
        packed = run(coven, "pack", library)
        assert b"data/table.txt" in packed and b"9 9\n3\n" in packed, packed
        sign_and_seal(extractor, crypto, work / "release", coven=coven, packed=packed)

        # The registry's roles sign the metadata, and the operator publishes it.
        signed = work / "signed"
        signed.mkdir()
        generate(signed, crypto, work / "release")
        lay_out(signed, work / "incoming")
        root, trust = signed / "root", signed / "trust"
        pins = ["--root", root, "--root-pin", pin(root.read_bytes()), "--trust", trust, "--trust-pin", pin(trust.read_bytes())]
        mirror = work / "mirror"
        mirror.mkdir(mode=0o755)
        run(coven, "tuf", "publish", "--incoming", work / "incoming", "--mirror", mirror, *pins)

        project = work / "project"
        metadata = project / "metadata"
        metadata.mkdir(parents=True)
        context = test_certificates(metadata)
        with ThreadingHTTPServer(("127.0.0.1", 0), partial(Mirror, directory=mirror)) as http:
            http.socket = context.wrap_socket(http.socket, server_side=True)
            origin = f"https://localhost:{http.server_port}"
            thread = Thread(target=http.serve_forever, daemon=True)
            thread.start()
            try:
                # Anyone can fetch exactly what was packed.
                fetched = json.loads(run(coven, "tuf", "fetch", "lib", "1.0.0", "--registry", origin, "--id", "test",
                                         *pins, "--ca-file", metadata / "ca.pem", "--out", work / "fetched"))
                assert fetched["digest"] == pin(packed) and (work / "fetched").read_bytes() == packed

                # A program depends on it, by name and version only.
                (metadata / "root.json").write_bytes(root.read_bytes())
                (metadata / "trust.json").write_bytes(trust.read_bytes())
                registry = {"url": origin, "id": "test", "root-pin": pin(root.read_bytes()),
                            "trust-pin": pin(trust.read_bytes()), "ca-pin": pin((metadata / "ca.pem").read_bytes())}
                (project / "witchy.toml").write_text(
                    manifest({"lib": "1.0.0"}, registry) + fields({"ca-file": "metadata/ca.pem"})
                    + '\n[run]\nentry = "main.wy"\n[grants]\ndocument = "launch.toml"\n')
                (project / "launch.toml").write_text("[launch]\nversion = 1\n")
                (project / "main.wy").write_text(
                    'import "@lib"\nimport console\n\nfn main(out: Console<Write>):\n    out.print_int(lib.answer())\n')
                assert run(grimoire, "lock", cwd=project) == b"witchy.lock\n"
                assert pin(packed) in (project / "witchy.lock").read_text()
                run(grimoire, "review", "--write-policy", cwd=project)
                policy = project / "main.policy"
                reviewed = policy.read_text()
                assert "@lib: nothing ; c ; digest sha384:" in reviewed, reviewed
                run(grimoire, "build", cwd=project)
                assert run(project / "target/main") == b"42\n"
                # A dependency's C code is built only for a reader who approved it.
                policy.write_text(reviewed.replace(" ; c ;", " ;"))
                refused = subprocess.run([grimoire, "build"], cwd=project, env=env, capture_output=True, timeout=125)
                assert refused.returncode and b"@lib includes C code that Witchy can't check" in refused.stderr, refused
            finally:
                http.shutdown()
                thread.join(5)
    print("A library with an embedded file and C code was packed, signed, sealed, published, fetched, locked, reviewed and built")


if __name__ == "__main__":
    if len(sys.argv) != 5:
        raise SystemExit("usage: native_embedded_release_witness.py COVEN GRIMOIRE EXTRACTOR AWS_LC_LIBRARY")
    exercise(*(Path(path).resolve() for path in sys.argv[1:4]), sys.argv[4])
