"""Check `grimoire generate`, and the build script's run before build, run, test and review."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

MANIFEST = """[build]
script = "build.wy"
inputs = ["schema", "words.txt"]
env = ["PROFILE", "UNSET_ONE"]

[run]
entry = "main.wy"

[grants]
document = "launch.toml"
"""

# One function for each `NAME NUMBER` line, and what the script was told.
SCRIPT = '''import env
import fs
import span
import string
import "helper.wy"

fn write(inputs: &Dir<Read>, output: &Dir<Write>, env: &Env, err: &Stderr, allocator: &Allocator) -> Result<(), U64>:
    let Ok(schema): String = inputs.read_text(allocator, "schema/numbers.txt") else Err(_):
        return Err(3)
    using text: String = schema:
        using mut made: String = String.from_str(allocator, helper.header())?:
            let mut lines = text.span().lines()
            while let Some(line) = lines.next():
                if let Ok(halves) = line.split(32):
                    made.push_text(allocator, "pub fn ")?
                    made.push_utf8_slice(allocator, halves.head.as_bytes())?
                    made.push_text(allocator, "() -> U64:\\n    return ")?
                    made.push_utf8_slice(allocator, halves.tail.as_bytes())?
                    made.push_text(allocator, "\\n\\n")?
            made.push_text(allocator, "pub fn profile() -> Text:\\n    return \\"")?
            if let Ok(profile) = env.get(allocator, "PROFILE"):
                made.push_string(allocator, &profile)?
                profile.discard()
            else:
                made.push_text(allocator, "none")?
            made.push_text(allocator, "\\"\\n")?
            if let Ok(value) = env.get(allocator, "UNSET_ONE"):
                value.discard()
                return Err(5)
            if let Ok(value) = env.get(allocator, "HOME"):
                value.discard()
                return Err(6)
            let Ok(target): String = env.get(allocator, "WITCHY_TARGET") else Err(_):
                return Err(7)
            target.discard()
            // Only the listed files are there.
            if inputs.exists("secret.txt") || inputs.exists("witchy.toml") || !inputs.exists("words.txt"):
                return Err(8)
            if let Err(_) = output.make_dir("deep"):
                return Err(4)
            if let Err(_) = output.write_text("deep/numbers.wy", &made):
                return Err(4)
            return Ok(())

fn main(inputs: Dir<Read>, output: Dir<Write>, env: Env, err: Stderr, allocator: Allocator) -> Result<(), U64>:
    return write(&inputs, &output, &env, &err, &allocator)
'''

MAIN = '''import "generated/deep/numbers.wy"
import console

fn main(out: Console<Write>):
    out.print_int(numbers.answer())
    out.line(numbers.profile())
'''


def exercise(grimoire):
    with TemporaryDirectory() as directory:
        workspace = Path(directory).resolve()
        project = workspace / "project"
        (project / "schema").mkdir(parents=True)
        (project / "witchy.toml").write_text(MANIFEST)
        (project / "launch.toml").write_text("[launch]\nversion = 1\n")
        (project / "build.wy").write_text(SCRIPT)
        (project / "helper.wy").write_text('pub fn header() -> Text:\n    return "// Made by build.wy.\\n"\n')
        (project / "main.wy").write_text(MAIN)
        (project / "schema/numbers.txt").write_text("answer 42\n")
        (project / "words.txt").write_text("a\n")
        (project / "secret.txt").write_text("not an input\n")
        made = project / "generated/deep/numbers.wy"
        stamp = project / "target/build-script/stamp"
        base = {"PATH": "/usr/bin:/bin", "HOME": str(workspace), "TMPDIR": str(workspace)}
        # These programs are for this run only, so they may reuse proofs that earlier runs kept.
        for name in ("WITCHY_WASM_LEAN_ROOT", "WITCHY_WASM_READY_BINDING", "WITCHY_PROOF_CACHE", "WITCHY_TEST_PROOF_CACHE"):
            if name in os.environ:
                base[name] = os.environ[name]

        def grim(*words, status=0, says=b"", **variables):
            result = subprocess.run([grimoire, *words], cwd=project, env=base | variables,
                                    capture_output=True, timeout=120)
            assert result.returncode == status and says in result.stderr, (words, result)
            left = [path.name for path in (project / "target").glob(".grimoire-generate*")]
            assert not left, left
            return result

        def ran(*words, **variables):
            """Whether the command replaced the output, which carries the inode of a new run."""
            before = made.stat().st_ino if made.exists() else None
            text = stamp.read_text() if stamp.exists() else None
            grim(*words, **variables)
            return made.stat().st_ino != before or stamp.read_text() != text

        # The program needs what the script makes, and build makes it.
        assert grim("run").stdout == b"42\nnone\n"
        assert made.read_text().startswith("// Made by build.wy.\npub fn answer() -> U64:")
        assert not ran("build") and not ran("generate"), "ran with nothing changed"
        assert grim("generate").stdout == b"generated\n"
        grim("generate", "--check")

        # Every kind of input causes a run.
        (project / "schema/numbers.txt").write_text("answer 43\n")
        grim("generate", "--check", status=1, says=b"generated/deep/numbers.wy is out of date")
        assert "return 42" in made.read_text(), "--check changed the project"
        assert ran("build") and grim("run").stdout == b"43\nnone\n"
        assert ran("generate", PROFILE="fast") and "fast" in made.read_text()
        assert not ran("generate", PROFILE="fast")
        assert ran("generate", PROFILE=""), "empty is not unset"
        assert ran("generate")
        (project / "helper.wy").write_text('pub fn header() -> Text:\n    return "// Changed.\\n"\n')
        assert ran("generate") and made.read_text().startswith("// Changed.")
        (project / "words.txt").write_text("b\n")
        assert ran("generate"), "a listed file that changes nothing is still an input"
        (project / "schema/empty").mkdir()
        assert ran("generate"), "so is an empty directory"
        (project / "secret.txt").write_text("changed\n")
        assert not ran("generate"), "a file that is not listed is no input"
        made.write_text("edited by hand\n")
        assert ran("generate") and made.read_text().startswith("// Changed.")

        # A policy beside the script holds it.
        (project / "build.policy").write_text("<standard>/: *\nbuild.wy: nothing\nhelper.wy: nothing\n")
        good = made.read_bytes()
        grim("generate", status=1, says=b"policy")
        (project / "build.policy").unlink()
        grim("generate")

        # A script that fails, or asks for more, leaves the last output.
        (project / "schema/numbers.txt").rename(project / "schema/moved.txt")
        grim("build", status=1, says=b"build.wy failed; generated is unchanged")
        assert made.read_bytes() == good
        (project / "schema/moved.txt").rename(project / "schema/numbers.txt")
        (project / "build.wy").write_text(SCRIPT.replace("allocator: Allocator) -> Result<(), U64>:\n    return write", "net: Net, allocator: Allocator) -> Result<(), U64>:\n    return write"))
        grim("generate", status=1, says=b"net")
        assert made.read_bytes() == good
        (project / "build.wy").write_text(SCRIPT)
        grim("generate")

        # A file nobody made there is not deleted.
        note = project / "generated/note.txt"
        note.write_text("mine\n")
        grim("generate", status=1, says=b"generated/note.txt was not made by the build script")
        assert note.read_text() == "mine\n" and made.read_bytes() == good
        note.unlink()
        grim("generate", "--check")
        # The last run's own files are, when a run no longer makes them.
        (project / "build.wy").write_text(SCRIPT.replace("deep/numbers.wy", "deep/other.wy"))
        grim("generate")
        assert not made.exists() and (project / "generated/deep/other.wy").exists()
        (project / "build.wy").write_text(SCRIPT)
        grim("generate")

        # A clean checkout that holds the output checks without a stamp.
        shutil.rmtree(project / "target")
        grim("generate", "--check")
        assert not stamp.exists()
        grim("generate")
        # The same key and another answer.
        key, _ = stamp.read_text().splitlines()
        stamp.write_text(f"{key}\nsha384:{'0' * 96}\n")
        grim("generate", "--check", status=1, says=b"two answers for one input")
        grim("generate")

        # Links are not followed, in inputs or to the output.
        (project / "schema/link").symlink_to(project / "secret.txt")
        grim("generate", status=1, says=b"schema/link: not a readable file")
        (project / "schema/link").unlink()
        shutil.rmtree(project / "generated")
        elsewhere = workspace / "elsewhere"
        elsewhere.mkdir()
        (project / "generated").symlink_to(elsewhere)
        grim("generate", status=1)
        assert not list(elsewhere.iterdir()) and (project / "generated").is_symlink()
        (project / "generated").unlink()
        grim("generate")

        # Too long, and too much.
        (project / "build.wy").write_text(SCRIPT.replace(
            "    using text: String = schema:\n",
            "    schema.close()\n    for index in 0..513:\n        using mut name: String = String.new(allocator)?:\n"
            "            name.push_decimal(allocator, index)?\n            if let Err(_) = output.write_text_path(&name, &name):\n                return Err(9)\n"
            "    return Ok(())\n\nfn rest(inputs: &Dir<Read>, output: &Dir<Write>, env: &Env, schema: String, allocator: &Allocator) -> Result<(), U64>:\n    using text: String = schema:\n"))
        grim("generate", status=1, says=b"too many files")
        assert made.read_bytes() == good
        (project / "build.wy").write_text(SCRIPT)

        # `[build]` that could take a project's own files is refused before anything runs.
        for old, new, says in [
            ('"words.txt"]', '"../outside"]', b"[build].inputs"),
            ('"words.txt"]', '"target"]', b"[build].inputs"),
            ('"words.txt"]', '"words.txt", "schema/numbers.txt"]', b"[build].inputs"),
            ('"words.txt"]', '"/etc/passwd"]', b"[build].inputs"),
            ('"build.wy"', '"build.txt"', b"[build].script"),
            ('env = [', 'env = ["WITCHY_TARGET", ', b"[build].env"),
            ('env = [', 'output = "Schema"\nenv = [', b"[build].output"),
            ('env = [', 'output = "main.wy"\nenv = [', b"[build].output"),
            ('env = [', 'output = "tests/made"\nenv = [', b"[build].output"),
            ('env = [', 'output = ".git/hooks"\nenv = [', b"[build].output"),
            ('env = [', 'network = true\nenv = [', b"[build] takes"),
        ]:
            assert old in MANIFEST
            (project / "witchy.toml").write_text(MANIFEST.replace(old, new, 1))
            grim("build", status=2, says=says)
        # A nested output.
        (project / "witchy.toml").write_text(MANIFEST.replace("env = [", 'output = "src/made"\nenv = [', 1))
        assert grim("generate").stdout == b"src/made\n"
        assert (project / "src/made/deep/numbers.wy").read_bytes() == good
        (project / "witchy.toml").write_text(MANIFEST)

        # Review and package tests bring the output up to date too.
        (project / "schema/numbers.txt").write_text("answer 44\n")
        reviewed = grim("review", "--write-policy")
        assert b"main.policy" in reviewed.stdout and "return 44" in made.read_text()
        (project / "test.wy").write_text(
            'import "generated/deep/numbers.wy"\nimport testing\n\n'
            "test fn made() -> Result<(), Failure>:\n    return testing.eq_u64(numbers.answer(), 45)\n")
        (project / "test.policy").write_text("<standard>/: *\n<runtime>/: *\ntest.wy: nothing\ngenerated/deep/numbers.wy: nothing\n")
        (project / "schema/numbers.txt").write_text("answer 45\n")
        tested = grim("test")
        assert "return 45" in made.read_text(), tested

        # A project without `[build]` has nothing to generate.
        (project / "witchy.toml").write_text(MANIFEST[MANIFEST.index("[run]"):])
        grim("generate", status=2, says=b"witchy.toml has no [build]")
        grim("generate", "--check", "--check", status=2, says=b"usage: grimoire generate")
        (project / "main.policy").unlink()
        assert grim("run").stdout == b"45\nnone\n"
    print("Build scripts ran only when an input changed, saw only their inputs, and never lost the project's files")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: native_build_script_witness.py GRIMOIRE")
    exercise(Path(sys.argv[1]).resolve())
