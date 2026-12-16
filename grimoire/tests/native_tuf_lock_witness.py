"""Verify native frozen-lock planning, including refusal before any receipt."""

from hashlib import sha384
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


def pin(char):
    return "sha384:" + char * 96


REGISTRY = {"url": "https://registry.example", "id": "example.1",
            "root-pin": pin("1"), "trust-pin": pin("2"), "ca-pin": pin("3")}


def fields(values):
    return "".join(f"{key} = {json.dumps(value)}\n" for key, value in values.items())


def manifest(roots, registry):
    return ("[dependencies]\n" + fields(roots) + "\n[registry]\n"
            + fields({"protocol": "tuf", "root": "metadata/root.json", "trust": "metadata/trust.json",
                      **registry}))


def row(name, version, requires=()):
    return {"name": name, "version": version, "digest": pin("a"), "requires": list(requires),
            "publisher": pin("b"), "target": pin("c")}


def lockfile(rows, registry, version=17):
    return ("[tuf]\n" + fields({**registry, "snapshot": pin("4"), "snapshot-version": version})
            + "".join("\n[[package]]\n" + fields(package) for package in rows))


def digest(text):
    return "sha384:" + sha384(text.encode()).hexdigest()


def exercise(worker):
    with TemporaryDirectory() as path:
        project = Path(path).resolve()

        def run(project_text, lock_text):
            (project / "witchy.toml").write_text(project_text)
            (project / "witchy.lock").write_text(lock_text)
            return subprocess.run(
                [worker, "--project-root", project], env={}, capture_output=True, timeout=8,
            )

        def verify(project_text, lock_text, rows, version=17):
            result = run(project_text, lock_text)
            expected = [f"manifest {digest(project_text)}", f"lock {digest(lock_text)}",
                        f"snapshot {pin('4')} {version}"]
            for package in rows:
                requirements = [f"requires {requirement}" for requirement in package["requires"]]
                edge_pin = digest("".join(line + "\n" for line in requirements))
                columns = [package[key] for key in ("name", "version", "digest", "publisher", "target")]
                expected.append("package " + " ".join([*columns, edge_pin]))
                expected.extend(requirements)
            assert result.returncode == 0 and not result.stderr, result
            assert result.stdout.decode().splitlines() == expected + ["end"], result.stdout

        def refuse(project_text, lock_text):
            invalid = run(project_text, lock_text)
            assert invalid.returncode != 0 and not invalid.stdout and invalid.stderr, invalid

        roots = {"app": "1.0.0", "tools": "1.0.0", "core": "2.0.0"}
        rows = [row("core", "2.0.0", ["base 3.0.0"]), row("tools", "1.0.0", ["core 2.0.0"]),
                row("base", "3.0.0"), row("app", "1.0.0", ["base 3.0.0", "core 2.0.0"])]
        project_text = manifest(roots, REGISTRY)
        normal_lock = lockfile(rows, REGISTRY)
        verify(project_text, normal_lock, rows)

        # An older valid HTTPS lock can omit its optional CA pin.
        no_ca = {key: value for key, value in REGISTRY.items() if key != "ca-pin"}
        verify(project_text, lockfile(rows, no_ca, 2**53 - 1), rows, 2**53 - 1)
        loopback = dict(no_ca, url="http://127.0.0.1:4181")
        verify(manifest(roots, loopback), lockfile(rows, loopback), rows)

        for changes in ({"url": "https://other.example"}, {"id": "different"},
                        {"root-pin": pin("5")}, {"trust-pin": pin("6")}, {"ca-pin": pin("7")},
                        {"unexpected": "field"}):
            refuse(project_text, lockfile(rows, dict(REGISTRY, **changes)))
        refuse(manifest(roots, no_ca), normal_lock)
        refuse(project_text + "\n[owners]\n", normal_lock)
        refuse(project_text, normal_lock + "\n[snapshot]\n")
        refuse(project_text, lockfile(rows, REGISTRY, 0))
        refuse(project_text, lockfile(rows, REGISTRY, 2**53))
        refuse(project_text, normal_lock.replace(pin("4"), pin("A")))
        refuse(project_text, lockfile(rows, dict(REGISTRY, url="http://remote.invalid")))
        refuse(manifest(dict(roots, app="9.0.0"), REGISTRY), normal_lock)

        for modified in (
            rows[:-1], rows + [rows[0]], rows + [row("unused", "1.0.0")],
            [dict(rows[0], requires=["base 3.0.1"]), *rows[1:]],
            [*rows[:2], dict(rows[2], requires=["app 1.0.0"]), rows[3]],
            [*rows[:3], dict(rows[3], requires=["core 2.0.0", "base 3.0.0"])],
            [*rows[:3], dict(rows[3], requires=["core 2.0.0", "core 2.0.0"])],
            [*rows[:3], dict(rows[3], requires=[0])],
            [*rows[:3], dict(rows[3], requires=["missing 1.0.0"])],
            [dict(rows[0], target="unverified"), *rows[1:]],
        ):
            refuse(project_text, lockfile(modified, REGISTRY))

        chain = [row(f"pkg{i}", "1.0.0", [f"pkg{i+1} 1.0.0"] if i < 255 else [])
                 for i in range(256)]
        verify(manifest({"pkg0": "1.0.0"}, REGISTRY), lockfile(chain, REGISTRY), chain)
    print("Native TUF lock planning bound registry evidence and admitted only the exact acyclic package graph")


def exercise_pipeline(reader, stager, builder):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "coven/witchy2/tests"))
    import witchy_release

    with TemporaryDirectory() as path:
        root = Path(path).resolve()
        prepared, payload_file = root / "prepared", root / "payload"
        staged = prepared / "packages/dependency"
        staged.mkdir(parents=True)
        source = b"pub fn quantity() -> U64:\n    return 42\n"
        payload = witchy_release.pack("dependency", "1.2.3", {}, "root.wy", {"root.wy": source})
        payload_file.write_bytes(payload)
        package = dict(row("dependency", "1.2.3"), digest=witchy_release.digest_of(payload))
        (prepared / "witchy.toml").write_text(
            manifest({"dependency": "1.2.3"}, REGISTRY)
            + '\n[run]\nentry = "main.wy"\n[grants]\ndocument = "launch.toml"\n'
        )
        (prepared / "witchy.lock").write_text(lockfile([package], REGISTRY))
        planned = subprocess.check_output([reader, "--project-root", prepared], env={}, timeout=8)
        _, _, _, package_line, end = planned.decode().splitlines()
        tag, name, version, locked_digest, _, _, requires_pin = package_line.split()
        assert tag == "package" and end == "end"
        entry = subprocess.check_output(
            [stager, "--payload-file", payload_file, "--stage-root", staged, "--", name, version, locked_digest, requires_pin],
            env={}, timeout=8,
        ).decode().strip()
        (prepared / "main.packages").write_text(f"{name} {version}: packages/{name}/{entry} ; requires\n")
        (prepared / "main.policy").write_text(
            "<standard>/: *\nmain.wy: Console<Write>\n"
            f"@{name}: nothing ; no unchecked ; digest {witchy_release.digest_of(source)}\n"
        )
        (prepared / "launch.toml").write_text("[launch]\nversion = 1\n")
        (prepared / "main.wy").write_text(
            'import "@dependency"\nimport console\n\n'
            'fn main(out: Console<Write>):\n    out.print_int(dependency.quantity())\n'
        )
        subprocess.run(
            [builder, "--project-root", prepared, "--", "program"],
            env={"WITCHY_WASM_LEAN_ROOT": os.environ["WITCHY_WASM_LEAN_ROOT"]},
            check=True, timeout=125,
        )
        assert subprocess.check_output([prepared / "program"], env={}, timeout=8) == b"42\n"
        # Altering the lock can still describe a well-formed graph and keep
        # the correct payload pin. The authentic release has no such edge.
        wrong = dict(package, requires=["phantom 1.0.0"])
        (prepared / "witchy.lock").write_text(lockfile([wrong, row("phantom", "1.0.0")], REGISTRY))
        altered = subprocess.check_output([reader, "--project-root", prepared], env={}, timeout=8)
        altered_pin = altered.decode().splitlines()[3].split()[-1]
        rejected_stage = root / "rejected-stage"
        rejected_stage.mkdir()
        refused = subprocess.run(
            [stager, "--payload-file", payload_file, "--stage-root", rejected_stage,
             "--", name, version, locked_digest, altered_pin],
            env={}, timeout=8, capture_output=True,
        )
        assert refused.returncode == 5 and b"requirements differ" in refused.stderr, refused
        assert not refused.stdout and not list(rejected_stage.iterdir()), refused
    print("Native lock planning drove staging and compilation and rejected a substituted dependency graph")


if __name__ == "__main__":
    if len(sys.argv) not in (2, 4):
        raise SystemExit("usage: native_tuf_lock_witness.py LOCK_READER [STAGER BUILDER]")
    executables = tuple(Path(arg).resolve() for arg in sys.argv[1:])
    exercise(executables[0])
    if len(executables) == 3:
        exercise_pipeline(*executables)
