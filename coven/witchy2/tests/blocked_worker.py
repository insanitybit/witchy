"""Wait until a command is held up in one of the workers it runs."""
import subprocess
import time


def wait_for_worker(pending, worker, seconds):
    """Return once PENDING runs WORKER and is still running the same one a moment later."""
    deadline = time.monotonic() + seconds
    seen = None
    while True:
        assert pending.poll() is None, f"the command ended before it waited in {worker}"
        assert time.monotonic() < deadline, f"the command never waited in {worker}"
        found = subprocess.run(["/usr/bin/pgrep", "-P", str(pending.pid), "-f", f"/{worker}( |$)"],
                               capture_output=True).stdout
        if found and found == seen:
            return
        seen = found
        time.sleep(0.2)
