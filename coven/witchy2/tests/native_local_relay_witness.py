"""Exercise descriptor isolation, bounded framing, readiness and cancellation."""

import os
from pathlib import Path
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory
import time


LISTENER = """
import os, pathlib, socket, sys
root = pathlib.Path(sys.argv[1])
def identity(info):
    return (info.st_dev, info.st_ino)
private = {identity((root / name).stat()) for name in ('boot', 'private key')}
for descriptor in range(256):
    try:
        opened = os.fstat(descriptor)
    except OSError:
        continue
    assert identity(opened) not in private, 'listener received a worker input'
root.joinpath('listener.pid').write_text(str(os.getpid()))
with socket.socket(fileno=9) as connection, connection.makefile('rb') as reader:
    print('READY', flush=True)
    def exchange(request):
        connection.sendall(len(request).to_bytes(4, 'big') + request)
        return reader.read(int.from_bytes(reader.read(4), 'big'))
    data = bytes(range(256)) * 4096
    assert exchange(data) == data
    if sys.argv[2] == 'large':
        assert exchange(b'maximum response') == b'x' * (20 << 20)
        assert exchange(b'excess response') == b'\\x02'
    assert exchange(b'long response') == b'\\x02'
    if sys.argv[2] == 'replace':
        root.joinpath('replacement').replace(root / 'private key')
        assert exchange(b'check') == b'\\x02'
        root.joinpath('refused').touch()
        assert not reader.read(1)
    else:
        connection.sendall(b'\\x00\\x00\\x00\\x04hold')
        assert not reader.read(1)
"""

HANDLER = """
import os, pathlib, sys, time
assert os.read(6, 4) == b'boot'
assert os.read(7, 32) == b'K' * 32
data = sys.stdin.buffer.read()
assert len(data) - 4 == int.from_bytes(data[:4], 'big')
request = data[4:]
if request == b'long response':
    sys.stdout.buffer.write(b'x' * ((20 << 20) + 1 if sys.argv[2] == 'large' else 1048577))
elif request == b'maximum response':
    sys.stdout.buffer.write(b'x' * (20 << 20))
elif request == b'excess response':
    sys.stdout.buffer.write(b'x' * ((20 << 20) + 1))
elif request == b'hold':
    pathlib.Path(sys.argv[1]).joinpath('handler.pid').write_text(str(os.getpid()))
    time.sleep(30)
else:
    sys.stdout.buffer.write(request)
"""


def exercise(relay, action):
    with TemporaryDirectory() as temporary:
        root = Path(temporary).resolve()
        listener, handler = root / "listener.py", root / "handler.py"
        listener.write_text(LISTENER)
        handler.write_text(HANDLER)
        boot, seed, replacement = root / "boot", root / "private key", root / "replacement"
        for file, bytes_ in ((boot, b"boot"), (seed, b"K" * 32), (replacement, b"Q" * 32)):
            file.write_bytes(bytes_)
            file.chmod(0o600)
        reply_limit = 20 << 20 if action == "large" else 1048576
        deadline = ["--worker-deadline-ms", "20000"] if action == "large" else []
        command = [relay, *deadline, "--private-input", "6", "1", "100", boot,
                   "--private-input", "7", "32", "32", seed, "1064960", str(reply_limit),
                   sys.executable, listener, root, action, "--", sys.executable, handler, root, action]
        if action == "large":
            refused = subprocess.run([relay, "--worker-deadline-ms", "20001", *command[3:]],
                                     env={}, capture_output=True, timeout=4)
            assert refused.returncode and b"invalid worker deadline" in refused.stderr, refused
        if action == "reject permissions":
            seed.chmod(0o644)
            refused = subprocess.run(command, env={}, capture_output=True, timeout=4)
            assert refused.returncode and b"private owner-only file" in refused.stderr, refused
            assert not (root / "listener.pid").exists()
            return
        readiness = root / "notify.sock"
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as notified:
            notified.bind(str(readiness))
            notified.settimeout(4)
            with subprocess.Popen(command, env={"NOTIFY_SOCKET": str(readiness)},
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
                try:
                    try:
                        assert notified.recv(16) == b"READY=1"
                    except TimeoutError as error:
                        if process.poll() is None:
                            process.kill()
                        output, diagnostics = process.communicate(timeout=2)
                        raise AssertionError((process.returncode, output, diagnostics)) from error
                    until = time.monotonic() + 4
                    gate = "refused" if action == "replace" else "handler.pid"
                    while not (root / gate).exists():
                        assert process.poll() is None and time.monotonic() < until
                        time.sleep(0.01)
                    pid_files = [root / "listener.pid"]
                    if action != "replace":
                        pid_files.append(root / "handler.pid")
                    pids = [int(file.read_text()) for file in pid_files]
                    process.terminate()
                    out, err = process.communicate(timeout=4)
                    assert (process.returncode, out, err) == (143, b"", b""), (process.returncode, out, err)
                    for pid in pids:
                        try:
                            os.kill(pid, 0)
                        except ProcessLookupError:
                            continue
                        raise AssertionError(f"relay failed to stop process {pid}")
                finally:
                    if process.poll() is None:
                        process.kill()


if __name__ == "__main__":
    for case in ("reject permissions", "replace", "cancel", "large"):
        exercise(Path(sys.argv[1]).resolve(), case)
    print("Native relay isolated descriptors, bounded replies, refused key replacement, and cancelled live workers")
