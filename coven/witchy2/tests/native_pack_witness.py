"""Compare pack through the installed native launcher with the release codec."""

import hashlib
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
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
