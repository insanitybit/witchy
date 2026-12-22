"""Compare pack through the installed native launcher with the release codec."""

import hashlib
import os
import shutil
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from witchy_release import pack


def check(binary, workspace):
    project = workspace / "project with spaces"
    project.mkdir()
    dependencies = {"first": "2.0.0", "other": "1.0.0"}
    contents = b"pub fn value() -> U64:\n    return 42\n"

    def manifest(source):
        control = project / "witchy.toml"
        control.write_text(
            '[package]\nname = "sample"\nversion = "1.2.3"\nsource = "'
            + source + '"\n[dependencies]\nother = "1.0.0"\nfirst = "2.0.0"\n'
        )
        return control

    def invoke(*args):
        env = {"PATH": "/usr/bin:/bin"}
        runner_pin = os.environ.get("COVEN_CI_RUNNER_EXECUTABLES_PIN")
        if runner_pin:
            env["COVEN_CI_RUNNER_EXECUTABLES_PIN"] = runner_pin
        return subprocess.run(
            [binary, "pack", *args], cwd=workspace, env=env,
            capture_output=True, timeout=30, check=False,
        )

    def matches(entry, files, *args):
        expected = pack("sample", "1.2.3", dependencies, entry, files)
        result = invoke(*args)
        assert (result.returncode, result.stdout, result.stderr) == (0, expected, b""), result

    def refused(*args):
        result = invoke(*args)
        assert result.returncode and not result.stdout, result

    manifest("one entry")
    (project / "one entry").write_bytes(contents)
    matches("one entry", {"one entry": contents}, project)
    control = manifest("alias.wy")
    (project / "src").mkdir()
    (project / "alias.wy").symlink_to("src/main.wy")
    entry = b'import "./dep.wy"\nimport "@first"\n'
    (project / "src/main.wy").write_bytes(entry)
    dependency = project / "src/dep.wy"
    dependency.write_bytes(contents)
    files = {"main.wy": entry, "dep.wy": contents}
    matches("main.wy", files, project)
    pin = "sha384:" + hashlib.sha384(control.read_bytes()).hexdigest()
    matches("main.wy", files, "--manifest-pin", pin, control)
    refused("--manifest-pin", "sha384:" + "0" * 96, control)
    refused("--manifest-pin", pin, project)

    # A file that a source embeds is a file of the release, and names nothing itself.
    listing = project / "src/data"
    listing.mkdir()
    embedding = b'import "./dep.wy"\n// text\nembed WORDS = "data/words.txt"\nembed MORE = "./data/more-1.txt"\n'
    (project / "src/main.wy").write_bytes(embedding)
    (listing / "words.txt").write_bytes(b'import "./absent.wy"\n')
    refused(project)
    (listing / "more-1.txt").write_bytes("é\n".encode())
    (listing / "unused.txt").write_bytes(b"not packed")
    embedded = {"main.wy": embedding, "dep.wy": contents,
                "data/words.txt": b'import "./absent.wy"\n', "data/more-1.txt": "é\n".encode()}
    matches("main.wy", embedded, project)
    release = workspace / "embedded.coven"
    release.write_bytes(pack("sample", "1.2.3", dependencies, "main.wy", embedded))
    inspected = subprocess.run([binary, "inspect", str(release)], cwd=workspace, env={"PATH": "/usr/bin:/bin"},
                               capture_output=True, timeout=30, check=False)
    assert inspected.returncode == 0 and b"data/words.txt" in inspected.stdout, inspected
    (listing / "more-1.txt").write_bytes(b"\xff")
    refused(project)
    # C code beside the entry is packed whole, though nothing names it. A `.wy` file there is
    # packed only when it is imported.
    (listing / "more-1.txt").write_bytes("é\n".encode())
    code = project / "src/c"
    (code / "inner").mkdir(parents=True)
    c_files = {"c/shim.c": b'#include "inner/one.h"\n', "c/inner/one.h": b"#define ONE 1\n", "c/flags": b"-DNAME\n"}
    for name, data in c_files.items():
        (project / "src" / name).write_bytes(data)
    (code / "unused.wy").write_bytes(contents)
    matches("main.wy", embedded | c_files, project)
    for name in ("Upper.c", ".hidden"):
        (code / name).write_bytes(b"")
        refused(project)
        (code / name).unlink()
    (code / "linked.c").symlink_to("shim.c")
    refused(project)
    (code / "linked.c").unlink()
    (code / "binary.c").write_bytes(b"\xff")
    refused(project)
    (code / "binary.c").write_bytes(b" " * (1 << 20))
    assert b"1 MiB" in invoke(project).stderr
    refused(project)
    (code / "binary.c").unlink()
    # A single source with C code is two files.
    (project / "src/main.wy").write_bytes(contents)
    matches("main.wy", {"main.wy": contents} | c_files, project)
    shutil.rmtree(code)
    matches("main.wy", {"main.wy": contents}, project)
    (listing / "more-1.txt").write_bytes(b"\xff")
    # Data cannot be imported, and every file must be reached.
    (project / "src/main.wy").write_bytes(b'import "./dep.wy"\nimport "data/words.txt"\n')
    refused(project)
    (project / "src/main.wy").write_bytes(entry)

    dependency.unlink()
    dependency.symlink_to("../one entry")
    refused(project)
    dependency.unlink()
    os.link(project / "one entry", dependency)
    refused(project)
    (project / "test.wy").write_bytes(contents)
    manifest("test.wy")
    refused(project)
    manifest("../outside.wy")
    (workspace / "outside.wy").write_bytes(contents)
    refused(project)


if __name__ == "__main__":
    with TemporaryDirectory(prefix="coven-native-pack-") as directory:
        check(Path(sys.argv[1]).resolve(), Path(directory).resolve())
    print("Native Coven pack matched both canonical formats and refused ungranted sources")
