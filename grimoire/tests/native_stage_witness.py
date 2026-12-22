"""Check native release staging against the shipped canonical release format."""

from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "coven/witchy2/tests"))
import witchy_release


def staged_files(root):
    return {path.relative_to(root).as_posix(): path.read_bytes()
            for path in root.rglob("*") if path.is_file()}


def requirements_pin(requires):
    return witchy_release.digest_of(
        "".join(f"requires {name} {version}\n" for name, version in sorted(requires.items())).encode()
    )


def exercise(binary):
    with TemporaryDirectory() as directory:
        workspace = Path(directory).resolve()
        payload_path = workspace / "payload"
        name, version = "fixture-package", "1.2.3"

        def run(root, payload, *, lock_name=name, lock_version=version, pin=None,
                requires_pin=None):
            return subprocess.run(
                [binary, "--payload-file", payload_path, "--stage-root", root, "--",
                 lock_name, lock_version, pin or witchy_release.digest_of(payload),
                 requires_pin or requirements_pin({"peer": "0.1.0"} if payload == second else {})],
                env={}, capture_output=True, timeout=5,
            )

        def folder(name):
            path = workspace / name
            path.mkdir()
            return path

        opaque = b"\x00\xff\x01"
        first = witchy_release.pack(name, version, {}, "only.wy", {"only.wy": opaque})
        sources = {
            "main.wy": b'import "lib/deep/helper.wy"\nimport "@peer"\n',
            "lib/deep/helper.wy": b"// a reached module\n",
        }
        second = witchy_release.pack(name, version, {"peer": "0.1.0"}, "main.wy", sources)
        with_c = witchy_release.pack(name, version, {}, "main.wy", {
            "main.wy": b"pub trusted extern fn one() -> U64\n", "c/flags": b"-DONE=1\n",
            "c/deep/one.h": b"// one\n", "c/one.c": b'#include "deep/one.h"\n'})
        empty = witchy_release.pack(name, version, {}, "only.wy", {"only.wy": b""})
        maximum = empty + bytes(witchy_release.PAYLOAD_BYTES - len(empty))
        for label, payload in [("single", first), ("empty-body", empty), ("maximum", maximum), ("multiple", second), ("c", with_c)]:
            root = folder(label)
            payload_path.write_bytes(payload)
            legacy = witchy_release.parse_payload(payload)
            result = run(root, payload)
            assert (result.returncode, result.stdout, result.stderr) == (
                0, f"files/{legacy.entry}\n".encode(), b"",
            ), result
            expected = dict(legacy.files)
            assert staged_files(root / "files") == expected
            refused = run(root, payload)
            assert refused.returncode == 3 and not refused.stdout, refused
            assert staged_files(root / "files") == expected
            assert list(root.iterdir()) == [root / "files"]

        root = folder("refused")
        payload_path.write_bytes(second)
        for options in [
            {"pin": witchy_release.digest_of(first)},
            {"lock_name": "different-package"},
            {"lock_version": "1.2.4"},
        ]:
            refused = run(root, second, **options)
            assert refused.returncode == 1 and not refused.stdout and not list(root.iterdir()), refused

        wrong_edges = run(root, second, requires_pin=requirements_pin({}))
        assert wrong_edges.returncode == 5 and b"requirements differ" in wrong_edges.stderr, wrong_edges
        assert not wrong_edges.stdout and not list(root.iterdir()), wrong_edges

        # Updating the outer digest cannot paper over invalid inner file
        # evidence or hide an unreferenced file in the release.
        unreferenced = witchy_release.record(
            name, version, {"peer": "0.1.0"}, "main.wy",
            [("extra.wy", 1, witchy_release.digest_of(b"x"))] +
            witchy_release.parse_payload(second).listing(),
        ) + b"x" + witchy_release.parse_payload(second).body
        embedding = b'embed WORDS = "words.txt"\n'

        def raw(*files):
            return witchy_release.record(
                name, version, {}, "main.wy",
                [(path, len(data), witchy_release.digest_of(data)) for path, data in files],
            ) + b"".join(data for _, data in files)

        # Data that no source embeds, data that is not text, and data that is imported.
        bad_data = [
            raw(("main.wy", b""), ("words.txt", b"a\n")),
            raw(("main.wy", embedding), ("words.txt", b"\xff")),
            raw(("main.wy", b'import "words.txt"\n'), ("words.txt", b"a\n")),
            # C code is only what is in `c/`. A Witchy source there is imported, like any other.
            raw(("main.wy", b""), ("shim.c", b"")),
            raw(("main.wy", b""), ("src/c/shim.c", b"")),
            raw(("c/extra.wy", b""), ("main.wy", b"")),
            raw(("c/shim.c", b"\xff"), ("main.wy", b"")),
        ]
        traversal = second.replace(b"file lib/deep/helper.wy ", b"file ../outside.wy ", 1)
        for altered in [second[:-1] + b"!", unreferenced, traversal, *bad_data]:
            payload_path.write_bytes(altered)
            refused = run(root, altered)
            assert refused.returncode == 1 and not refused.stdout and not list(root.iterdir()), refused

        oversized = first + bytes(1 << 20)
        payload_path.write_bytes(oversized)
        refused = run(root, oversized)
        assert refused.returncode == 1 and not refused.stdout and not list(root.iterdir()), refused

        payload_path.write_bytes(second)
        root = folder("symlink")
        marker = folder("outside")
        (root / "files").symlink_to(marker, target_is_directory=True)
        refused = run(root, second)
        assert refused.returncode == 3 and not refused.stdout, refused
        assert (root / "files").is_symlink() and not list(marker.iterdir())
        assert list(root.iterdir()) == [root / "files"]

        root = folder("concurrent")
        with ThreadPoolExecutor(2) as pool:
            results = list(pool.map(lambda _: run(root, second), range(2)))
        assert sorted(result.returncode for result in results) == [0, 3], results
        assert list(root.iterdir()) == [root / "files"]
        assert staged_files(root / "files") == sources

        root = folder("closed")
        root.chmod(0o500)
        refused = run(root, second)
        assert refused.returncode == 3 and not refused.stdout and not list(root.iterdir()), refused
    print("Native release staging matched both formats, rejected invalid releases and preserved prior trees")


def exercise_build(stager, builder):
    with TemporaryDirectory() as directory:
        root = Path(directory).resolve()
        bundle, prepared = root / "payload", root / "prepared"
        staged = prepared / "packages/fixture-package"
        staged.mkdir(parents=True)
        name, version = "fixture-package", "1.2.3"
        sources = {
            "main.wy": b'import "lib/helper.wy"\n\npub fn answer() -> U64:\n    return helper.number()\n',
            "lib/helper.wy": b'embed WORDS = "words.txt"\n\npub fn number() -> U64:\n    return WORDS.byte_len() + 36\n',
            "lib/words.txt": b"six...",
        }
        payload = witchy_release.pack(name, version, {}, "main.wy", sources)
        bundle.write_bytes(payload)
        admitted = subprocess.run(
            [stager, "--payload-file", bundle, "--stage-root", staged,
             "--", name, version, witchy_release.digest_of(payload), requirements_pin({})],
            env={}, capture_output=True, timeout=5,
        )
        assert (admitted.returncode, admitted.stdout, admitted.stderr) == (0, b"files/main.wy\n", b""), admitted

        (prepared / "witchy.toml").write_text('[run]\nentry = "main.wy"\n[grants]\ndocument = "launch.toml"\n')
        (prepared / "launch.toml").write_text("[launch]\nversion = 1\n")
        (prepared / "main.wy").write_text(
            'import "@fixture-package"\nimport console\n\n'
            'fn main(out: Console<Write>):\n    out.print_int(fixture_package.answer())\n'
        )
        entry = admitted.stdout.decode().strip()
        (prepared / "main.packages").write_text(f"{name} {version}: packages/{name}/{entry} ; requires\n")
        # A line covers what its source embeds as well as the source.
        helper_pin = witchy_release.policy_pins(sources)["lib/helper.wy"]
        assert helper_pin != witchy_release.digest_of(sources["lib/helper.wy"])
        (prepared / "main.policy").write_text(
            "<standard>/: *\nmain.wy: Console<Write>\n"
            f"@{name}: nothing ; no unchecked ; digest {witchy_release.digest_of(sources['main.wy'])}\n"
            f"@{name}/lib/helper.wy: nothing ; no unchecked ; digest {helper_pin}\n"
        )

        def build():
            return subprocess.run(
                [builder, "--project-root", prepared, "--", "program"],
                env={"WITCHY_WASM_LEAN_ROOT": os.environ["WITCHY_WASM_LEAN_ROOT"]},
                capture_output=True, timeout=125,
            )

        built = build()
        assert built.returncode == 0, built
        program = prepared / "program"
        assert subprocess.check_output([program], env={}, timeout=5) == b"42\n"
        original = program.read_bytes()
        words = staged / "files/lib/words.txt"
        for changed, text in [(words, "seven.."), (staged / "files/lib/helper.wy", "pub fn number() -> U64:\n    return 43\n")]:
            before = changed.read_bytes()
            changed.unlink()
            changed.write_text(text)
            refused = build()
            assert refused.returncode != 0 and b"digest" in refused.stderr, refused
            assert program.read_bytes() == original
            changed.unlink()
            changed.write_bytes(before)
    print("The prepared builder compiled the staged package and preserved output after a policy mismatch")


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3):
        raise SystemExit("usage: native_stage_witness.py STAGER [BUILD_PREPARED]")
    tools = tuple(Path(arg).resolve() for arg in sys.argv[1:])
    exercise(tools[0])
    if len(tools) == 2:
        exercise_build(*tools)
