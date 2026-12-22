"""C code in a package needs the reader's approval, and again whenever the C changes."""

import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

WARNING = b"@peek includes C code that Witchy can't check"


def exercise(grimoire):
    with TemporaryDirectory() as directory:
        project = Path(directory).resolve() / "project"
        (project / "peek/c").mkdir(parents=True)
        (project / "witchy.toml").write_text('[run]\nentry = "main.wy"\n\n[grants]\ndocument = "launch.toml"\n')
        (project / "launch.toml").write_text("[launch]\nversion = 1\n")
        (project / "main.packages").write_text("peek: peek/peek.wy\n")
        (project / "main.wy").write_text(
            'import "@peek"\nimport console\n\nfn main(out: Console<Write>):\n    out.print_int(peek.peek_one())\n')
        (project / "peek/witchy.toml").write_text('[package]\nname = "peek"\nversion = "0.1.0"\nsource = "peek.wy"\n')
        (project / "peek/peek.wy").write_text("pub trusted extern fn peek_one() -> U64\n")
        code = project / "peek/c/peek.c"
        code.write_text("#include <stdint.h>\nuint64_t peek_one(void) { return 1; }\n")
        policy = project / "main.policy"
        env = {"PATH": "/usr/bin:/bin", "HOME": directory, "TMPDIR": directory}
        for name in ("WITCHY_WASM_LEAN_ROOT", "WITCHY_WASM_READY_BINDING", "WITCHY_PROOF_CACHE", "WITCHY_TEST_PROOF_CACHE"):
            if name in os.environ:
                env[name] = os.environ[name]

        def grim(*words, status=0):
            result = subprocess.run([grimoire, *words], cwd=project, env=env, capture_output=True, timeout=120)
            assert result.returncode == status, (words, result)
            return result

        draft = grim("review", status=1)
        assert WARNING in draft.stdout and b"@peek: nothing ; c ; digest sha384:" in draft.stdout, draft
        grim("review", "--write-policy")
        assert "@peek: nothing ; c ; digest sha384:" in policy.read_text()
        assert grim("run").stdout == b"1\n"

        # The approval is of that C, not of the package.
        code.write_text(code.read_text().replace("return 1", "return 2"))
        refused = grim("build", status=1)
        assert b"@peek has changed since its line was reviewed" in refused.stderr, refused
        grim("review", "--accept")
        assert grim("run").stdout == b"2\n"

        # Accepting digests is not approving C.
        policy.write_text(policy.read_text().replace(" ; c ;", " ;"))
        unapproved = policy.read_bytes()
        for words in (("review",), ("review", "--accept"), ("build",)):
            refused = grim(*words, status=1)
            assert WARNING in refused.stdout + refused.stderr, refused
        assert policy.read_bytes() == unapproved
    print("Review warned of C code, and a changed or unapproved C file did not build")


if __name__ == "__main__":
    exercise(Path(sys.argv[1]).resolve())
