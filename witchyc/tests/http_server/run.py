"""Drive the HTTP server examples over loopback, on Wasmtime or as a native executable.

    WITCHYC=... WITCHY_WASMTIME_HOST=... python3 tests/http_server/run.py [--native]

Pengi: one client stalls in the middle of its request, a second asks for a large answer and
does not read it, and a third is served meanwhile and sees the world all three share.
Users: typed path and JSON extraction, the refusals that never reach the store, a borrowed
answer, and the reply byte limit.
"""
import argparse
import json
import os
import select
from pathlib import Path
import socket
import subprocess
import tempfile
import time

EXAMPLES = Path(__file__).resolve().parents[2] / "examples"


def build(source, output, native, *flags):
    target = ["--target=native"] if native else list(flags)
    subprocess.run([os.environ["WITCHYC"], "build", source, "-o", output, *target],
                   check=True, stdout=subprocess.DEVNULL, timeout=600)


def start(program, native, *flags):
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    address = f"127.0.0.1:{port}"
    if native:
        # The native launcher takes its grants in this order.
        command = [program, "--output", "--allocator", f"--listen={address}", "--clock", "--deadline-ms=20000",
                   *(flag for flag in flags if flag.startswith("--net-bytes"))]
    else:
        command = [os.environ["WITCHY_WASMTIME_HOST"], program, "--output", "--allocator", "--clock",
                   f"--listen={address}", "--deadline-ms=20000", "--fuel=4000000000", "--module-bytes=1048576", *flags]
    child = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    for _ in range(300):
        try:
            socket.create_connection(("127.0.0.1", port), timeout=1).close()
            return child, address, port
        except OSError:
            assert child.poll() is None, (child.returncode, child.stderr.read())
            time.sleep(0.02)
    child.kill()
    raise AssertionError("the listener did not start")


def ask(port, wire):
    with socket.create_connection(("127.0.0.1", port), timeout=5) as conn:
        conn.sendall(wire)
        data = b""
        while chunk := conn.recv(65536):
            data += chunk
        return data


def call(address, port, method, path, body=None):
    extra = "" if body is None else f"Content-Type: application/json\r\nContent-Length: {len(body)}\r\n"
    wire = f"{method} {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n{extra}\r\n".encode() + (body or b"")
    raw = ask(port, wire)
    head, _, content = raw.partition(b"\r\n\r\n")
    return int(head.split(b" ", 2)[1]), content


def finish(child, expected):
    output, errors = child.communicate(timeout=10)
    assert (child.returncode, output) == (0, expected), (child.returncode, output, errors[-400:])


def check_pengi(work, native):
    program = work / ("pengi" if native else "pengi.wasm")
    build(EXAMPLES / "pengi" / "pengi.wy", program, native, "--heap-pages=900")
    child, address, port = start(program, native, "--memory-pages=1024", "--net-bytes=67108864")
    try:
        assert call(address, port, "GET", "/") == (200, b"Hello, Pengi!")
        assert json.loads(call(address, port, "GET", "/world")[1]) == {"x": 0, "y": 0, "moves": 0, "eaten": 0}
        assert call(address, port, "POST", "/move/east")[0] == 200
        assert call(address, port, "POST", "/move/up")[0] == 400
        assert call(address, port, "POST", "/move/north")[0] == 409
        assert call(address, port, "GET", "/nowhere")[0] == 404
        # A stalls in the middle of its request.
        stalled = socket.create_connection(("127.0.0.1", port), timeout=5)
        stalled.sendall(f"POST /move/east HTTP/1.1\r\nHost: {address}\r\nConn".encode())
        # B asks for megabytes and reads none of them.
        slow = socket.socket()
        slow.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 65536)
        slow.settimeout(5)
        slow.connect(("127.0.0.1", port))
        slow.sendall(f"GET /map/256 HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n".encode())
        time.sleep(0.3)
        # C is served meanwhile and sees the world the others share.
        began = time.monotonic()
        assert call(address, port, "POST", "/move/south")[0] == 200
        world = json.loads(call(address, port, "GET", "/world")[1])
        took = time.monotonic() - began
        assert world == {"x": 1, "y": 1, "moves": 2, "eaten": 0}, world
        assert took < 0.5, took
        # B reads now: its whole answer was kept for it.
        data = b""
        while chunk := slow.recv(65536):
            data += chunk
        slow.close()
        head, _, content = data.partition(b"\r\n\r\n")
        assert head.startswith(b"HTTP/1.1 200 ") and len(content) == (16 * 256 + 1) * 8 * 256, (head, len(content))
        # A never finishes: its own time limit answers 408, and its move never happened.
        late = stalled.recv(4096)
        stalled.close()
        assert late.startswith(b"HTTP/1.1 408 "), late
        assert json.loads(call(address, port, "GET", "/world")[1])["moves"] == 2
        assert call(address, port, "POST", "/stop") == (200, b"goodbye")
        finish(child, b"pengi: 8 commands, 13 connections, 2 moves\n")
    finally:
        child.kill()


def check_users(work, native):
    program = work / ("users" if native else "users.wasm")
    build(EXAMPLES / "http" / "users.wy", program, native, "--heap-pages=64")
    child, address, port = start(program, native, "--memory-pages=128")
    try:
        assert call(address, port, "GET", "/users/1") == (200, b'{"id":1,"name":"Ada"}')
        # Refused where the request is read: the store is never asked.
        assert call(address, port, "GET", "/users/one")[0] == 400
        assert call(address, port, "GET", "/users/%zz")[0] == 400
        assert call(address, port, "GET", "/users/99999999999999999999999")[0] == 400
        assert call(address, port, "POST", "/users", b'{"name": ')[0] == 400
        assert call(address, port, "POST", "/users", b'{"title": "Grace"}')[0] == 400
        assert call(address, port, "POST", "/users", b'{"name": 7}')[0] == 400
        assert call(address, port, "GET", "/users/2")[0] == 404
        assert call(address, port, "DELETE", "/users/1")[0] == 404
        status, made = call(address, port, "POST", "/users", b'{"name": "Grace \\"Amazing\\" Hopper"}')
        assert status == 201 and json.loads(made) == {"id": 2, "name": 'Grace "Amazing" Hopper'}, (status, made)
        assert json.loads(call(address, port, "GET", "/users/2")[1]) == json.loads(made)
        assert json.loads(call(address, port, "GET", "/users")[1]) == [{"id": 1, "name": "Ada"}, json.loads(made)]
        # Two requests on one connection.
        one = f"GET /users/1 HTTP/1.1\r\nHost: {address}\r\n\r\n"
        two = f"GET /users/2 HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
        both = ask(port, (one + two).encode())
        assert both.count(b"HTTP/1.1 200 ") == 2 and both.endswith(made), both
        # The list outgrows the reply limit: 500, and none of it is sent.
        for index in range(40):
            name = f"user-{index}-" + "x" * 100
            assert call(address, port, "POST", "/users", json.dumps({"name": name}).encode())[0] == 201
        status, content = call(address, port, "GET", "/users")
        assert status == 500 and b"user-" not in content, (status, content)
        assert call(address, port, "GET", "/users/42")[0] == 200
        # Refused by the framing, before any route is tried: another host, a body and a head
        # past their limits, a request line that is not one, and two lengths.
        def status(wire):
            return int(ask(port, wire).split(b" ", 2)[1])
        assert status(b"GET /users/1 HTTP/1.1\r\nHost: elsewhere.example\r\nConnection: close\r\n\r\n") == 421
        assert status(f"POST /users HTTP/1.1\r\nHost: {address}\r\nContent-Length: 70000\r\n\r\n".encode()) == 413
        # One byte more than the head limit and no more: a server that closes with bytes
        # unread resets the connection, and the answer can be lost with it.
        long_head = f"GET /users/1 HTTP/1.1\r\nHost: {address}\r\nX-Fill: ".encode()
        assert status(long_head + b"y" * (8193 - len(long_head))) == 431
        assert status(b"NOT A REQUEST\r\n\r\n") == 400
        assert status(f"POST /users HTTP/1.1\r\nHost: {address}\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\n{{}}".encode()) == 400
        # A client that leaves in the middle of a request takes nothing with it.
        gone = socket.create_connection(("127.0.0.1", port), timeout=5)
        gone.sendall(f"POST /users HTTP/1.1\r\nHost: {address}\r\nContent-Length: 40\r\n\r\n{{\"name\":".encode())
        gone.close()
        assert call(address, port, "GET", "/users/42")[0] == 200
        crowded = 0
        if not native:
            # More connections than the server's heap holds: the rest are answered 503, and
            # it serves again once they have gone. (A native process holds 16 streams, and
            # one more waits to be accepted instead.)
            crowd = [socket.create_connection(("127.0.0.1", port), timeout=5) for _ in range(48)]
            answers = []
            # A refused connection is answered without being asked anything.
            time.sleep(0.3)
            refused, _, _ = select.select(crowd, [], [], 0)
            for conn in crowd:
                if conn not in refused:
                    conn.sendall(f"GET /users/1 HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n".encode())
            for conn in crowd:
                data = b""
                while chunk := conn.recv(65536):
                    data += chunk
                answers.append(int(data.split(b" ", 2)[1]))
                conn.close()
            assert set(answers) == {200, 503} and answers[0] == 200, answers
            assert call(address, port, "GET", "/users/42")[0] == 200
            crowded = answers.count(200) + 1
        # A connection idle between requests and one that never sent anything do not hold
        # up a stop: the limit they would otherwise sit out is 2 seconds.
        idle = socket.create_connection(("127.0.0.1", port), timeout=5)
        idle.sendall(f"GET /users/1 HTTP/1.1\r\nHost: {address}\r\n\r\n".encode())
        first = b""
        while not first.endswith(b'"Ada"}'):
            first += idle.recv(65536)
        assert first.startswith(b"HTTP/1.1 200 "), first
        silent = socket.create_connection(("127.0.0.1", port), timeout=5)
        assert call(address, port, "POST", "/stop") == (200, b"stopping")
        asked = time.monotonic()
        finish(child, f"users: {52 + crowded} commands, 42 users\n".encode())
        assert time.monotonic() - asked < 1.0, time.monotonic() - asked
        ends = (idle.recv(65536), silent.recv(65536))
        assert ends == (b"", b""), ends
        idle.close()
        silent.close()
    finally:
        child.kill()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--native", action="store_true", help="use the native target of this machine")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temporary:
        check_users(Path(temporary), args.native)
        check_pengi(Path(temporary), args.native)
    print("HTTP server checks passed")
