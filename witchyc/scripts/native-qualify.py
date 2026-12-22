#!/usr/bin/env python3
"""Qualify native fixtures on the host of a target, with fresh Lean checks.

    scripts/native-qualify.py --compiler BIN --target linux-arm64 --lean-root DIR [--jobs N] FIXTURE.wy...

scripts/native-checked.py is the macOS ARM64 runner: it needs a ready proof binding, whose
helper is built only there, and it also checks the emitted code three ways. This is the
plain form for a host without the binding (Linux): each fixture is built for the target by
the compiler on that host and run there.

- `name.wy` is built, run with its `run:` flags (the Wasm host's metering flags left out,
  as native-checked.py leaves them), and its output compared with `name.native.expected` when
  present or `name.expected` otherwise. Its exit code must match `status:` (default 0).
- `name.refused.wy` must not build, and every line of `name.refused.expected` must be in
  the compiler's messages.
- `name.traps.wy` is not run here.

A build the target does not support is reported apart from a failure: `unsupported`, with
the compiler's message. The exit status is 0 when nothing failed.
"""
import argparse, concurrent.futures, os, re, subprocess, sys, tempfile
from pathlib import Path

p = argparse.ArgumentParser()
p.add_argument('--compiler', type=Path, required=True)
p.add_argument('--target', required=True)
p.add_argument('--lean-root', type=Path, required=True)
p.add_argument('--jobs', type=int, default=os.cpu_count() or 1)
p.add_argument('fixtures', nargs='+', type=Path)
a = p.parse_args()

METERING = ('--unmetered', '--fuel=', '--memory-pages=', '--module-bytes=')
env = {k: v for k, v in os.environ.items() if not k.startswith(('WITCHY_', 'LEAN_', 'LAKE_'))}
env['WITCHY_WASM_LEAN_ROOT'] = str(a.lean_root.resolve())

def run_flags(fixture, scratch):
    words = []
    status = None
    flags = fixture.with_suffix('.flags')
    if flags.exists():
        for line in flags.read_text().splitlines():
            kind, _, rest = line.partition(':')
            if kind.strip() == 'status':
                if status is not None or not rest.strip().isdecimal() or int(rest) > 255:
                    raise ValueError(f'{flags}: expected one exit status from 0 through 255')
                status = int(rest)
            if kind.strip() == 'run':
                scratch.mkdir(exist_ok=True)
                words += rest.replace('{dir}', str(fixture.parent.resolve())).replace('{scratch}', str(scratch)).split()
    return [word for word in words if not word.startswith(METERING)], status or 0

def messages(stderr):
    return '\n'.join(re.findall(r'W\d{4}(?: \d+\.\.\d+| \([^)]*\))?: (.*)', stderr)
                     + [line for line in stderr.splitlines() if line.startswith(('proof failed: ', '  not proved: '))])

def one(index, fixture, scratch):
    name = f'{fixture.parent.name}/{fixture.name}'
    if fixture.name.endswith('.traps.wy'):
        return 'skipped', f'skipped     {name} (a trap fixture)'
    expected = fixture.with_suffix('.expected')
    native = fixture.with_suffix('.native.expected')
    if not fixture.name.endswith('.refused.wy') and native.is_file():
        expected = native
    if not expected.exists():
        return 'skipped', f'skipped     {name} (no .expected)'
    exe = Path(scratch) / f'{index}.exe'
    try:
        built = subprocess.run([a.compiler, 'build', fixture, '-o', exe, f'--target={a.target}'],
                               env=env, capture_output=True, text=True, timeout=900)
    except subprocess.TimeoutExpired:
        return 'fail', f'FAIL        {name}: the build timed out'
    if fixture.name.endswith('.refused.wy'):
        missing = [line for line in expected.read_text().splitlines() if line not in messages(built.stderr)]
        if built.returncode != 0 and not exe.exists() and not missing:
            return 'pass', f'ok refused  {name}'
        return 'fail', f'FAIL        {name}: exit {built.returncode}, missing {missing}\n{built.stderr[:600]}'
    if built.returncode != 0 or not exe.is_file():
        said = messages(built.stderr) or built.stderr.strip()
        if 'native target' in said or 'native' in said and 'requires' in said:
            return 'unsupported', f'unsupported {name}: {said.splitlines()[0][:200]}'
        return 'fail', f'FAIL        {name}: the build failed\n{built.stderr[:600]}'
    asks = re.search(r'fn main\([^)]*Allocator', fixture.read_text())
    try:
        flags, status = run_flags(fixture, Path(scratch) / f'{index}.files')
        ran = subprocess.run([exe, '--output', *(['--allocator'] if asks else []), *flags],
                             env=env, capture_output=True, timeout=120)
    except subprocess.TimeoutExpired:
        return 'fail', f'FAIL        {name}: the run timed out'
    if ran.returncode == status and ran.stdout == expected.read_bytes() and (not status or not ran.stderr):
        return 'pass', f'ok runs     {name}'
    if ran.returncode == 2 and not ran.stdout and ran.stderr.strip():
        return 'unsupported', f'unsupported {name}: the launcher refused: {ran.stderr.decode(errors="replace").strip().splitlines()[-1][:200] if ran.stderr.strip() else ""}'
    return 'fail', f'FAIL        {name}: exit {ran.returncode}\n--- expected\n{expected.read_text()[:400]}--- actual\n{ran.stdout.decode(errors="replace")[:400]}--- stderr\n{ran.stderr.decode(errors="replace")[:400]}'

counts = {}
with tempfile.TemporaryDirectory(prefix='witchy-qualify-') as scratch:
    with concurrent.futures.ThreadPoolExecutor(a.jobs) as pool:
        for outcome, line in pool.map(lambda pair: one(pair[0], pair[1], scratch), enumerate(a.fixtures)):
            counts[outcome] = counts.get(outcome, 0) + 1
            print(line, flush=True)
print(f'{a.target}: ' + ', '.join(f'{counts.get(kind, 0)} {kind}' for kind in ('pass', 'fail', 'unsupported', 'skipped')))
sys.exit(1 if counts.get('fail') else 0)
