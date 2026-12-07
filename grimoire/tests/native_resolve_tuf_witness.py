"""Resolve a frozen graph over native Coven and compile its staged package."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread

from native_tuf_lock_witness import fields, lockfile, manifest

repository = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(repository / "coven/witchy2/tests"))
from native_download_witness import test_certificates
from native_selector_witness import pin
sys.path.insert(0, str(repository / "grimoire"))
from witchy_release import parse_payload


def check(resolver, builder, fixture, work):
    project = work / "project"
    project.mkdir()
    metadata = project / "metadata"
    metadata.mkdir()
    (metadata / "root.json").write_bytes((fixture / "root").read_bytes())
    (metadata / "trust.json").write_bytes((fixture / "trust").read_bytes())
    certificate = test_certificates(metadata)
    current = fixture / "cache-2"
    sealed = (fixture / "target").read_bytes()
    payload = (fixture / "payload").read_bytes()
    release = parse_payload(payload, "lib", "1.0.0")
    source, publisher, _, _ = (fixture / "extraction-expected").read_text().splitlines()
    target = pin(sealed)
    assert source == pin(payload)
    files = {
        "/metadata/2.root.json": (current / "root_history/2.root.json").read_bytes(),
        "/metadata/timestamp.json": (current / "timestamp.json").read_bytes(),
        "/metadata/2.snapshot.json": (current / "snapshot.json").read_bytes(),
        "/metadata/1.targets.json": (current / "targets.json").read_bytes(),
        "/metadata/2.lib.json": (current / "lib.json").read_bytes(),
        f"/targets/lib/{target[7:]}.1.0.0.coven": sealed,
    }
    requests = []

    class Mirror(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_args):
            pass

        def do_GET(self):
            requests.append(self.path)
            wire = files.get(self.path)
            self.send_response(200 if wire is not None else 404)
            self.send_header("Content-Length", str(len(wire or b"")))
            self.send_header("Connection", "close")
            self.end_headers()
            if wire is not None:
                self.wfile.write(wire)

    with ThreadingHTTPServer(("127.0.0.1", 0), Mirror) as http:
        http.socket = certificate.wrap_socket(http.socket, server_side=True)
        host = f"https://localhost:{http.server_port}"
        thread = Thread(target=http.serve_forever, daemon=True)
        thread.start()
        try:
            registry = {"url": host, "id": "test", "root-pin": pin((fixture / "root").read_bytes()),
                        "trust-pin": pin((fixture / "trust").read_bytes()),
                        "ca-pin": pin((metadata / "ca.pem").read_bytes())}
            project_text = (manifest({"lib": "1.0.0"}, registry)
                            + fields({"ca-file": "metadata/ca.pem"})
                            + '\n[run]\nentry = "main.wy"\n[grants]\ndocument = "launch.toml"\n')
            (project / "witchy.toml").write_text(project_text)
            row = {"name": "lib", "version": "1.0.0", "digest": source, "publisher": publisher,
                   "target": target, "requires": []}
            floor = pin((fixture / "cache-1/snapshot.json").read_bytes())
            state = work / "state"
            state.mkdir(mode=0o700)

            def resolve(label, records, floor_version=1):
                folder = work / label
                folder.mkdir(mode=0o700)
                wire = lockfile(records, registry, floor_version).replace('snapshot = "sha384:' + "4" * 96,
                                                                          'snapshot = "' + floor)
                (project / "witchy.lock").write_text(wire)
                output = subprocess.run([resolver, "--project-root", project, "--stage-root", folder,
                                         "--", project, state], env={}, capture_output=True, timeout=40)
                return folder, output

            folder, accepted = resolve("accepted", [row])
            expected = f"lib 1.0.0: packages/lib/files/{release.entry} ; requires\n".encode()
            assert (accepted.returncode, accepted.stdout, accepted.stderr) == (0, expected, b""), accepted
            assert files and len(requests) == 7, requests
            for name, body in release.files:
                assert (folder / "packages/lib/files" / name).read_bytes() == body
            assert not (folder / "packages/lib/release").exists()
            (folder / "main.packages").write_bytes(accepted.stdout)
            (folder / "witchy.toml").write_text(project_text)
            (folder / "launch.toml").write_text("[launch]\nversion = 1\n")
            (folder / "main.wy").write_text(
                'import "@lib"\nimport console\n\nfn main(out: Console<Write>):\n    out.print_int(lib.answer())\n'
            )
            policy = "<standard>/: *\nmain.wy: Console<Write>\n"
            for name, body in release.files:
                key = "@lib" if name == release.entry else f"@lib/{name}"
                policy += f"{key}: nothing ; no unchecked ; digest {pin(body)}\n"
            (folder / "main.policy").write_text(policy)
            sdk = {"WITCHY_WASM_LEAN_ROOT": os.environ["WITCHY_WASM_LEAN_ROOT"]}
            if builder is not None:
                def build():
                    return subprocess.run([builder, "--project-root", folder, "--", "program"],
                                          env=sdk, capture_output=True, timeout=125)

                built = build()
                assert (built.returncode, built.stdout, built.stderr) == (0, b"", b""), built
                binary = folder / "program"
                prior = binary.read_bytes()
                assert subprocess.check_output([binary], env={}, timeout=8) == b"42\n"

                def refuses(message):
                    refused = build()
                    assert refused.returncode and message in refused.stderr, refused
                    assert binary.read_bytes() == prior

                policy_path = folder / "main.policy"
                policy_path.unlink()
                refuses(b"is required to build frozen packages")
                released = {f"@lib/{name}" if name != release.entry else "@lib": pin(body)
                            for name, body in release.files}
                root_listing = "".join(f"{name.removeprefix('@lib/')}\0{digest}\n"
                                       for name, digest in sorted(released.items()))
                directory_rule = f"@lib/: nothing ; no unchecked ; digest {pin(root_listing.encode())}\n"
                directory_policy = "<standard>/: *\nmain.wy: Console<Write>\n" + directory_rule
                policy_path.write_text(directory_policy)
                built = build()
                assert built.returncode == 0, built
                prior = binary.read_bytes()
                # A later rule of equal specificity governs the same bytes.
                policy_path.write_text(directory_policy + "@lib/: nothing\n")
                refuses(b"is held to a line with no digest")
                policy_path.write_text(policy.replace(released["@lib"], pin(b"stale review"), 1))
                refuses(b"has changed since its line was reviewed")
                policy_path.write_text(policy)
                orphan = folder / "packages/lib/files/extra.wy"
                orphan.write_text("// Outside the consumer's import graph.\n")
                refuses(b"@lib/extra.wy is in no line of the policy")
                orphan.unlink()

            for label, records, version in (
                ("publisher", [dict(row, publisher=pin(b"wrong publisher"))], 1),
                ("rollback", [row], 3),
            ):
                rejected, result = resolve(label, records, version)
                assert result.returncode and not result.stdout and b"differs from witchy.lock" in result.stderr, result
                assert not (rejected / "packages/lib/files").exists()
                assert not (rejected / "packages/lib/release").exists()
            forged = [dict(row, requires=["unpublished 1.0.0"]), dict(row, name="unpublished")]
            rejected, invalid_edges = resolve("forged-requirements", forged)
            assert invalid_edges.returncode and not invalid_edges.stdout, invalid_edges
            assert not (rejected / "packages/lib/files").exists()
            assert not (rejected / "packages/lib/release").exists()
            assert not (rejected / "packages/unpublished").exists()
            before = len(requests)
            rejected, invalid = resolve("unreachable", [row, dict(row, name="unreachable")])
            assert invalid.returncode and not invalid.stdout and not list(rejected.iterdir()), invalid
            assert len(requests) == before
        finally:
            http.shutdown()
            thread.join(5)
    built = " and built the fixture" if builder is not None else ""
    print(f"Native Grimoire resolved a signed frozen lock over HTTPS and staged its exact files{built}")


if __name__ == "__main__":
    resolver, builder, fixture = sys.argv[1:]
    build_tool = None if builder == "--stage-only" else Path(builder).resolve()
    with TemporaryDirectory(prefix="grimoire-native-frozen-witness-") as directory:
        check(Path(resolver).resolve(), build_tool, Path(fixture).resolve(), Path(directory).resolve())
