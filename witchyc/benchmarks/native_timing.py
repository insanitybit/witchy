"""Native benchmark clock. Keep each confinement interval with its own launch."""
import subprocess
import time
from typing import NamedTuple, Optional


class Launch(NamedTuple):
    stdout: bytes
    stderr: bytes
    elapsed_ns: int
    sandbox_ns: Optional[int]

    @property
    def launch_ms(self):
        return self.elapsed_ns / 1e6

    @property
    def comparison_ms(self):
        return (self.elapsed_ns - (self.sandbox_ns or 0)) / 1e6


def launch(command, stdin=None, *, measure_sandbox=False, env=None):
    """Request timing only on Witchy executables with a stdout grant."""
    if measure_sandbox:
        command = [*command, "--measure-sandbox"]
    start = time.perf_counter_ns()
    result = subprocess.run(command, input=stdin, capture_output=True, env=env)
    elapsed = time.perf_counter_ns() - start
    if result.returncode:
        error = result.stderr.decode(errors="replace")[-500:]
        if measure_sandbox and "usage: executable" in error:
            error += "For older compilers, use --include-sandbox to compare full launches."
        raise ValueError(f"{command[0]} exited {result.returncode}. {error}")
    if not measure_sandbox:
        return Launch(result.stdout, result.stderr, elapsed, None)

    # Binary workloads can end in any byte. Consume only the trailing report.
    stdout, label, field = result.stdout.rpartition(b"witchy sandbox ns ")
    if not label or not field.endswith(b"\n") or len(field) > 21 or not field[:-1].isdigit():
        raise ValueError(f"{command[0]} missing or malformed sandbox time")
    sandbox = int(field[:-1])
    if not 0 < sandbox < elapsed:
        raise ValueError(f"{command[0]} invalid sandbox time {sandbox} ns in {elapsed} ns launch")
    return Launch(stdout, result.stderr, elapsed, sandbox)
