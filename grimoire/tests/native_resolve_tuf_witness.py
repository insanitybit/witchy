"""Resolve a frozen graph over native Coven and compile its staged package."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import subprocess
import sys
import tomllib
from tempfile import TemporaryDirectory
from threading import Event, Thread

from native_tuf_lock_witness import fields, lockfile, manifest

repository = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(repository / "coven/witchy2/tests"))
from native_download_witness import test_certificates
from native_selector_witness import pin
from witchy_release import parse_payload, policy_pins


def check(resolver, builder, fixture, work, installed=None, creator=None, lock_command=None):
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
    pause, waiting, resume = Event(), Event(), Event()

    class Mirror(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_args):
            pass

        def do_GET(self):
            requests.append(self.path)
            if pause.is_set() and self.path == "/metadata/timestamp.json":
                waiting.set()
                resume.wait(30)
                return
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

            def resolve(label, records, floor_version=1, generated=None):
                folder = work / label
                folder.mkdir(mode=0o700)
                wire = lockfile(records, registry, floor_version).replace('snapshot = "sha384:' + "4" * 96,
                                                                          'snapshot = "' + floor)
                (project / "witchy.lock").write_text(wire if generated is None else generated)
                output = subprocess.run([resolver, "--project-root", project, "--stage-root", folder,
                                         "--", project, state], env={}, capture_output=True, timeout=40)
                return folder, output

            generated = None
            if creator is not None or lock_command is not None:
                expected_lock = lockfile([row], registry, 2).replace('snapshot = "sha384:' + "4" * 96,
                                                                     'snapshot = "' + pin(files["/metadata/2.snapshot.json"]))
                if creator is not None:
                    check_created_lock(creator, project, state, work, expected_lock, publisher)
                if lock_command is not None:
                    generated = check_public_lock(lock_command, project, state, work, expected_lock,
                                                  publisher, creator, pause, waiting, resume)

            folder, accepted = resolve("accepted", [row], generated=generated)
            expected = f"lib 1.0.0: packages/lib/files/{release.entry} ; requires\n".encode()
            assert (accepted.returncode, accepted.stdout, accepted.stderr) == (0, expected, b""), accepted
            if creator is None and lock_command is None:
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
            pins = policy_pins(dict(release.files))
            for name, digest in pins.items():
                key = "@lib" if name == release.entry else f"@lib/{name}"
                policy += f"{key}: nothing ; no unchecked ; digest {digest}\n"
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
                released = {f"@lib/{name}" if name != release.entry else "@lib": digest
                            for name, digest in pins.items()}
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
            if installed is not None:
                pause.clear()
                waiting.clear()
                resume.clear()
                accepted_lock = lockfile([row], registry, 1).replace(
                    'snapshot = "sha384:' + "4" * 96, 'snapshot = "' + floor,
                )
                check_installed(installed, project, project_text, accepted_lock, policy,
                                state, sdk, requests, pause, waiting, resume)
        finally:
            http.shutdown()
            thread.join(5)
    built = " and built the fixture" if builder is not None else ""
    print(f"Native Grimoire resolved a signed frozen lock over HTTPS and staged its exact files{built}")


def check_created_lock(creator, project, state, work, expected, publisher):
    control = project / "witchy.lock"

    def create(label):
        stage = work / label
        stage.mkdir(mode=0o700)
        result = subprocess.run([creator, "--project-root", project, "--stage-root", stage,
                                 "--", project, state], env={}, capture_output=True, timeout=45)
        assert not (stage / "fetch/release").exists()
        return result

    result = create("create")
    assert result.returncode == 0 and not result.stderr, result
    assert tomllib.loads(result.stdout.decode()) == tomllib.loads(expected), result.stdout
    assert not control.exists()
    control.write_bytes(result.stdout)
    again = create("refresh")
    assert (again.returncode, again.stdout, again.stderr) == (0, result.stdout, b""), again
    for label, altered in (
        ("wrong-publisher", result.stdout.replace(publisher.encode(), pin(b"other publisher").encode())),
        ("rollback-floor", result.stdout.replace(b"snapshot-version = 2", b"snapshot-version = 3")),
    ):
        control.write_bytes(altered)
        refused = create(label)
        assert refused.returncode and not refused.stdout and b"conflicts with the lock" in refused.stderr, refused
        assert control.read_bytes() == altered
    control.unlink()
    # The lock candidate itself has already passed the frozen graph preflight.
    print("Native Grimoire created and refreshed an exact signed TUF lock candidate and refused changed evidence")


def check_public_lock(command, project, state, work, expected, publisher, creator, pause, waiting, resume):
    temp = work / "lock-runtime"
    temp.mkdir()
    env = {"XDG_STATE_HOME": str(state), "PATH": "/usr/bin:/bin", "TMPDIR": str(temp)}
    path = project / "witchy.lock"
    invocation = [command, "lock", project.name]

    def lock():
        result = subprocess.run(invocation, cwd=project.parent, env=env, capture_output=True, timeout=65)
        assert not list(temp.iterdir())
        assert not list((project / ".grimoire").glob("lock-update.*"))
        return result

    result = lock()
    assert (result.returncode, result.stdout, result.stderr) == (0, b"witchy.lock\n", b""), result
    text = path.read_text()
    assert tomllib.loads(text) == tomllib.loads(expected)
    result = lock()
    assert (result.returncode, result.stdout, result.stderr) == (0, b"witchy.lock\n", b""), result
    assert path.read_text() == text
    altered = text.replace(publisher, pin(b"other publisher"))
    path.write_text(altered)
    result = lock()
    assert result.returncode and not result.stdout and b"conflicts with the lock" in result.stderr, result
    assert path.read_text() == altered
    path.write_text(text)

    if creator is not None:
        # The candidate from the no-lock case must no longer be publishable.
        request = project / ".grimoire/lock-update.stale/request"
        request.parent.mkdir()
        request.write_bytes((work / "create/binding").read_bytes() + text.encode())
        publisher_worker = command.with_name("grimoire-commit-tuf-lock")
        result = subprocess.run([publisher_worker, "--lock-root", project / ".grimoire/lock-writer",
                                 "--", project, request.relative_to(project)], env={}, capture_output=True, timeout=35)
        assert result.returncode and b"changed during locking" in result.stderr, result
        assert path.read_text() == text
        manifest = project / "witchy.toml"
        original = manifest.read_bytes()
        request.write_bytes((work / "refresh/binding").read_bytes() + text.encode())
        manifest.write_bytes(original + b"\n# Edited while dependency resolution was in progress.\n")
        result = subprocess.run([publisher_worker, "--lock-root", project / ".grimoire/lock-writer",
                                 "--", project, request.relative_to(project)], env={}, capture_output=True, timeout=35)
        assert result.returncode and b"changed during locking" in result.stderr, result
        assert path.read_text() == text
        manifest.write_bytes(original)
        request.unlink()
        request.parent.rmdir()
    pause.set()
    with subprocess.Popen(invocation, cwd=project.parent, env=env, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as process:
        try:
            assert waiting.wait(20), "locking did not reach the delayed registry request"
            process.terminate()
            output, error = process.communicate(timeout=8)
            assert process.returncode == 143 and not output, (process.returncode, output, error)
            assert path.read_text() == text
            assert not list((project / ".grimoire").glob("lock-update.*"))
        finally:
            pause.clear()
            resume.set()
            if process.poll() is None:
                process.kill()
    print("Installed Grimoire published, refreshed and preserved an exact signed TUF lock")
    return text


def check_installed(binary, project, manifest_text, lock_text, policy, state, sdk, requests,
                    pause, waiting, resume):
    source = project / "src"
    source.mkdir()
    (source / "packages").mkdir()
    helper = source / "packages/helper.wy"
    # The private copy of the project holds what its sources embed, wherever that is.
    (project / "notes/deep").mkdir(parents=True)
    (project / "notes/deep/note.txt").write_text("embedded by the helper\n")
    proved = ('embed NOTE = "../../notes/deep/note.txt"\n\n'
              "pub fn note() -> &'static str:\n    return NOTE\n\n"
              "pub fn extra() -> U64:\n    ensures result == 0\n"
              "    proof:\n        auto\n    return 0\n")
    helper.write_text(proved)
    main = source / "main.wy"
    program = ('import "@lib"\nimport "packages/helper.wy"\nimport console\n\n'
               'fn main(out: Console<Write>):\n    out.print_int(lib.answer() + helper.extra())\n')
    main.write_text(program)
    control = source / "main.policy"
    reviewed_policy = policy + "packages/helper.wy: nothing\n"
    control.write_text(reviewed_policy)
    (project / "witchy.toml").write_text(manifest_text.replace('"main.wy"', '"src/main.wy"'))
    (project / "witchy.lock").write_text(lock_text)
    (project / "launch.toml").write_text("[launch]\nversion = 1\n")
    tmp = project.parent / "runs"
    tmp.mkdir()
    env = {**sdk, "XDG_STATE_HOME": str(state), "PATH": "/usr/bin:/bin", "TMPDIR": str(tmp)}
    command = [binary, "build", project.name]

    def build():
        return subprocess.run(command, cwd=project.parent,
                              env=env, capture_output=True, timeout=125)

    result = build()
    assert (result.returncode, result.stdout, result.stderr) == (0, b"target/main\n", b""), result
    artifact = project / "target/main"
    prior = artifact.read_bytes()
    assert subprocess.check_output([artifact], env={}, timeout=8) == b"42\n"

    def refuses(message):
        result = build()
        assert result.returncode and not result.stdout and message in result.stderr, result
        assert artifact.read_bytes() == prior
        assert list(artifact.parent.iterdir()) == [artifact]

    count = len(requests)
    listing = source / "main.packages"
    listing.write_text("local: packages/helper.wy\n")
    refuses(b"cannot also list local packages")
    listing.unlink()
    control.unlink()
    refuses(b"requires a readable policy")
    control.write_text(reviewed_policy)
    assert len(requests) == count

    control.write_text(reviewed_policy.replace(" ; digest sha384:", " ; digest sha384:1", 1))
    refuses(b"digest sha384:<96 lowercase hex digits>")
    control.write_text(reviewed_policy)
    main.write_text(f'import "{project / "src/packages/helper.wy"}"\n' + program)
    refuses(b"crosses its resolved owner")
    main.write_text(program)
    helper.write_text(proved.replace("return 0", "return 1"))
    refuses(b"proof did not go through")
    helper.write_text(proved)

    pause.set()
    with subprocess.Popen(command, cwd=project.parent, env=env, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as running:
        try:
            assert waiting.wait(20), "installed build did not reach the delayed registry request"
            running.terminate()
            output, error = running.communicate(timeout=8)
            assert running.returncode == 143 and not output, (running.returncode, output, error)
            assert artifact.read_bytes() == prior
            assert list(artifact.parent.iterdir()) == [artifact]
        finally:
            resume.set()
            if running.poll() is None:
                running.kill()
    print("Installed Grimoire built a frozen HTTPS project and preserved its artifact on refusal")
    pause.clear()
    waiting.clear()
    resume.clear()

    # The launcher must run in the project, with the checked stdin and Args
    # modes. The data file is deliberately absent from the build snapshot.
    (project / "data").mkdir()
    (project / "data/token").write_text("project-data")
    main.write_text(program.split("\n\n")[0] + """
import args
import fs
import string

fn main(args: Args, input: Console<Read>, out: Console<Write>, assets: Dir<Read>, allocator: Allocator) -> Result<(), U64>:
    let Ok(word): String = args.get(&allocator, 0) else Err(_):
        return Err(21)
    out.line(word.as_str())
    word.close()
    let Ok(data): String = assets.read_text(&allocator, "token") else Err(_):
        return Err(22)
    out.line(data.as_str())
    data.close()
    let Ok(byte) = input.read_byte() else Err(_):
        return Err(23)
    out.print_byte(byte)
    out.print_int(lib.answer() + helper.extra())
    return Ok(())
""")
    control.write_text(reviewed_policy.replace("main.wy: Console<Write>", "main.wy: Allocator, Args, Console<Read>, Console<Write>, Dir<Read>"))
    grant_path = project / "launch.toml"
    grants = """[launch]
version = 1
[args]
args = { count = 1, max-bytes = 256 }
[input]
input = { stdin = true }
[dirs]
assets = { root = { from = "cwd", path = "data" }, rights = ["Read"] }
"""
    grant_path.write_text(grants)
    expected = b"lead \nproject-data\n!42\n"

    def invoke(*args, input=None):
        return subprocess.run([binary, *args], cwd=project.parent, env=env, input=input,
                              capture_output=True, timeout=125)

    result = invoke("run", project.name, "--", "lead ", input=b"!")
    assert (result.returncode, result.stdout, result.stderr) == (0, expected, b""), result
    assert not list(tmp.iterdir()) and artifact.read_bytes() == prior

    project_control = project / "witchy.toml"
    with project_control.open("a") as document:
        for name in ("first", "second"):
            document.write(f'\n[[test]]\nname = "{name}"\nproject = "."\nargs = ["lead "]\n'
                           'stdin = "!"\nstdout = "lead \\nproject-data\\n!42\\n"\n')
    before = requests.count("/metadata/timestamp.json")
    result = invoke("test", project.name)
    assert (result.returncode, result.stdout, result.stderr) == (0, b"ok first\nok second\n", b""), result
    assert requests.count("/metadata/timestamp.json") == before + 1
    assert not list(tmp.iterdir()) and artifact.read_bytes() == prior

    package_test = project / "test.wy"
    package_test.write_text('''import "@lib"
import "src/packages/helper.wy"
import testing

test fn answer() -> Result<(), Failure>:
    return testing.eq_u64(lib.answer() + helper.extra(), 42)
''')
    test_policy = project / "test.policy"
    test_policy.write_text(policy.replace("main.wy: Console<Write>", "test.wy: nothing")
                           + "src/packages/helper.wy: nothing\n")
    before = requests.count("/metadata/timestamp.json")
    result = invoke("test", "--package", project.name)
    assert (result.returncode, result.stdout, result.stderr) == (
        0, b"ok test.wy::answer\nok first\nok second\n", b"",
    ), result
    assert requests.count("/metadata/timestamp.json") == before + 2
    assert not list(tmp.iterdir()) and artifact.read_bytes() == prior
    test_policy.write_text("".join(
        line for line in test_policy.read_text().splitlines(keepends=True)
        if not line.startswith("@lib")
    ))
    result = invoke("test", project.name)
    assert result.returncode and not result.stdout and b"@lib is in no line of the policy" in result.stderr, result
    assert not list(tmp.iterdir()) and artifact.read_bytes() == prior
    package_test.unlink()
    test_policy.unlink()

    grant_path.write_text(grants.replace('from = "cwd"', 'from = "home"'))
    count = len(requests)
    for verb in ("run", "test"):
        result = invoke(verb, project.name)
        assert result.returncode and not result.stdout and b"requires a local launch plan" in result.stderr, result
        assert not list(tmp.iterdir()) and artifact.read_bytes() == prior
    assert len(requests) == count
    grant_path.write_text(grants)

    pause.set()
    with subprocess.Popen([binary, "run", project.name, "--", "lead "], cwd=project.parent,
                          env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as running:
        try:
            assert waiting.wait(20), "run did not reach the delayed registry request"
            running.terminate()
            output, error = running.communicate(timeout=8)
            assert running.returncode == 143 and not output, (running.returncode, output, error)
            assert not list(tmp.iterdir()) and artifact.read_bytes() == prior
        finally:
            resume.set()
            if running.poll() is None:
                running.kill()
    print("Installed Grimoire ran and tested the frozen project with checked arguments, stdin and directory scope")


if __name__ == "__main__":
    import argparse

    parser = argparse.ArgumentParser()
    parser.add_argument("resolver")
    parser.add_argument("builder")
    parser.add_argument("fixture")
    parser.add_argument("installed", nargs="?", type=Path)
    parser.add_argument("--creator", type=Path)
    parser.add_argument("--lock-command", type=Path)
    args = parser.parse_args()
    resolver, builder, fixture = args.resolver, args.builder, args.fixture
    build_tool = None if builder == "--stage-only" else Path(builder).resolve()
    command = args.installed.resolve() if args.installed else None
    creator = args.creator.resolve() if args.creator else None
    lock_command = args.lock_command.resolve() if args.lock_command else None
    with TemporaryDirectory(prefix="grimoire-native-frozen-witness-") as directory:
        check(Path(resolver).resolve(), build_tool, Path(fixture).resolve(), Path(directory).resolve(),
              command, creator, lock_command)
