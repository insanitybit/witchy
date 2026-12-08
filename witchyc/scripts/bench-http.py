#!/usr/bin/env python3
"""The HTTP server example under load, beside the echo task server on the same host.

  scripts/bench-http.py --compiler BIN [--runtime HOST] [--native] [--binding FILE]
      [--proof-cache DIR] [--repeat N]

Without --native the servers are Wasm modules run by HOST; with it they are native
executables for this machine. Measured (docs/design-qualification.md names the thresholds):

- echo: examples/echo/tasks.wy, 32 connections x 1000 round trips x 64 bytes.
- http: examples/http/users.wy, `GET /users/1` on 32 keep-alive connections x 1000.
  A native process holds 16 streams (docs/native-backend.md): there, pass
  `--connections=15 --idle=15`, which leaves one for the request that stops the server.
- fair: the same with one more connection open and silent throughout.
- idle: resident memory with no connection and with 48 idle keep-alive connections
  (each has made one request), native only.
- stop: `POST /stop` answered to process exit, with 32 idle keep-alive connections.
- half: a connection that sends half a request head, until the server closes it.

Rates and latencies are the median of the repetitions.
"""
import argparse, os, socket, subprocess, sys, tempfile, time
from pathlib import Path

BODY = '{"id":1,"name":"Ada"}'


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--compiler', type=Path, required=True)
    p.add_argument('--runtime', type=Path)
    p.add_argument('--native', action='store_true')
    p.add_argument('--binding', type=Path)
    p.add_argument('--proof-cache', type=Path)
    p.add_argument('--repeat', type=int, default=5)
    p.add_argument('--connections', type=int, default=32, help='connections under load, and idle ones held at the stop')
    p.add_argument('--idle', type=int, default=48, help='idle connections for the memory figure')
    a = p.parse_args()
    if not a.native and not a.runtime: p.error('--runtime or --native')
    repo = Path(__file__).resolve().parents[1]
    env = dict(os.environ)
    if a.binding: env['WITCHY_WASM_READY_BINDING'] = str(a.binding.resolve())
    if a.proof_cache: env['WITCHY_PROOF_CACHE'] = str(a.proof_cache.resolve())
    with tempfile.TemporaryDirectory(prefix='witchy-http-b-') as scratch:
        scratch = Path(scratch)
        programs = {}
        for name, source, pages in [('echo', 'echo/tasks.wy', 64), ('users', 'http/users.wy', 256)]:
            out = scratch / (name if a.native else f'{name}.wasm')
            flags = ['--target=native'] if a.native else [f'--heap-pages={pages}']
            built = subprocess.run([a.compiler, 'build', repo / 'examples' / source, '-o', out, *flags], env=env, capture_output=True, text=True)
            if built.returncode != 0: sys.exit(f'{source} did not compile:\n{built.stderr}')
            programs[name] = out
        goenv = dict(env, GOCACHE=str(scratch / 'gocache'), GOPATH=str(scratch / 'gopath'), GOFLAGS='-mod=mod')
        clients = {}
        for name, source in [('echo', 'echo/go-client'), ('http', 'http/go-client')]:
            work = scratch / f'go-{name}'
            work.mkdir()
            (work / 'main.go').write_text((repo / 'examples' / source / 'main.go').read_text())
            (work / 'go.mod').write_text(f'module client\n\ngo 1.21\n')
            done = subprocess.run(['go', 'build', '-o', work / 'bin', '.'], cwd=work, env=goenv, capture_output=True, text=True)
            if done.returncode != 0: sys.exit(f'go build {name} failed:\n{done.stderr}')
            clients[name] = work / 'bin'

        def free_port():
            with socket.socket() as probe:
                probe.bind(('127.0.0.1', 0))
                return probe.getsockname()[1]

        def launch(name, *extra):
            port = free_port()
            if a.native:
                argv = [programs[name], '--output', '--allocator', f'--listen=127.0.0.1:{port}',
                        *(['--clock'] if name == 'users' else []), '--deadline-ms=600000', '--net-bytes=1073741824', *extra]
            else:
                argv = [a.runtime, programs[name], '--output', '--allocator', *(['--clock'] if name == 'users' else []),
                        '--unmetered', '--deadline-ms=600000', '--memory-pages=512', '--module-bytes=1048576', '--net-bytes=1073741824',
                        f'--listen=127.0.0.1:{port}', *extra]
            child = subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
            for _ in range(300):
                try:
                    probe = socket.create_connection(('127.0.0.1', port), timeout=1)
                    return child, port, probe
                except OSError:
                    if child.poll() is not None: sys.exit(f'{name} ended: {child.returncode} {child.stderr.read()[-400:]}')
                    time.sleep(0.02)
            sys.exit(f'{name} did not listen')

        def exchange(conn, wire):
            conn.sendall(wire)
            data = b''
            while b'\r\n\r\n' not in data or not data.endswith((BODY.encode(), b'stopping')):
                chunk = conn.recv(65536)
                if not chunk: break
                data += chunk
            return data

        def get(port):
            return f'GET /users/1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n'.encode()

        def stop(child, port, conn=None):
            conn = conn or socket.create_connection(('127.0.0.1', port), timeout=5)
            reply = exchange(conn, f'POST /stop HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\n\r\n'.encode())
            answered = time.monotonic()
            assert b' 200 ' in reply, reply
            child.wait(timeout=30)
            return time.monotonic() - answered

        def rss(child):
            return int(subprocess.run(['ps', '-o', 'rss=', '-p', str(child.pid)], capture_output=True, text=True).stdout) * 1024

        def load(client, port, *words):
            ran = subprocess.run([clients[client], f'127.0.0.1:{port}', *map(str, words)], capture_output=True, text=True, timeout=300)
            if ran.returncode != 0: sys.exit(f'{client} client: {ran.stderr.strip()}')
            return tuple(map(float, ran.stdout.split()))[1:]

        runs = {'echo': [], 'http': [], 'fair': []}
        for _ in range(a.repeat):
            child, port, probe = launch('echo', f'--grant=Load.connections={a.connections + 1}')
            runs['echo'].append(load('echo', port, a.connections, 1000, 64))
            probe.close()
            child.communicate(timeout=60)
            child, port, probe = launch('users')
            probe.close()
            runs['http'].append(load('http', port, a.connections, 1000, '/users/1', BODY))
            stop(child, port)
            child, port, probe = launch('users')
            probe.close()
            runs['fair'].append(load('http', port, a.connections, 1000, '/users/1', BODY, 1))
            stop(child, port)
        median = lambda rows, k: sorted(row[k] for row in rows)[len(rows) // 2]
        print(f"{'case':8} {'per second':>12} {'p50 us':>8} {'p99 us':>8}")
        for name, rows in runs.items():
            print(f'{name:8} {median(rows, 0):12.0f} {median(rows, 1):8.0f} {median(rows, 2):8.0f}')
        print(f"http/echo rate {median(runs['http'], 0) / median(runs['echo'], 0):.2f}, "
              f"p99 {median(runs['http'], 2) / max(median(runs['echo'], 2), 1):.2f}; "
              f"fair p99/echo p99 {median(runs['fair'], 2) / max(median(runs['echo'], 2), 1):.2f}")

        idle, stops, halves = [], [], []
        for _ in range(a.repeat):
            child, port, probe = launch('users')
            probe.close()
            time.sleep(0.3)
            empty = rss(child)
            held = [socket.create_connection(('127.0.0.1', port), timeout=5) for _ in range(a.idle)]
            for conn in held: assert BODY.encode() in exchange(conn, get(port))
            time.sleep(0.3)
            idle.append((empty, (rss(child) - empty) / a.idle))
            for conn in held[a.connections:]: conn.close()
            time.sleep(0.2)
            stops.append(stop(child, port))
            for conn in held[:a.connections]: conn.close()
            child, port, probe = launch('users')
            probe.close()
            half = socket.create_connection(('127.0.0.1', port), timeout=10)
            began = time.monotonic()
            half.sendall(b'GET /users/1 HTT')
            half.settimeout(10)
            while half.recv(65536): pass
            halves.append(time.monotonic() - began)
            stop(child, port)
        mid = lambda values: sorted(values)[len(values) // 2]
        if a.native:
            print(f'idle: {mid([e for e, _ in idle]) / 1048576:.1f} MiB with no connection, {mid([per for _, per in idle]) / 1024:.1f} KiB for each idle connection')
        print(f'stop: {mid(stops) * 1000:.0f} ms from the answer to exit, {min(a.connections, a.idle)} idle connections open')
        print(f'half: closed {mid(halves) * 1000:.0f} ms after half a head (exchange_ms is 2000)')


if __name__ == '__main__':
    main()
