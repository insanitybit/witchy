#!/usr/bin/env python3
"""Run the pending fixtures: programs that state the verdict a feature not yet built must give.

  scripts/run-pending.py [--compiler BIN] [--runtime HOST] [--binding FILE] [--proof-cache DIR] [--jobs N] [PATH...]

tests/pending/ mirrors tests/fixtures/: the same naming (`name.wy` + `name.expected`,
`name.refused.wy` + `name.refused.expected`, optional `.flags` and `.policy`) and directories
named for where each fixture lands. The normal fixture run never reads it. Each PATH (default
tests/pending) is a pending fixture or a directory of them; each is checked exactly as
scripts/run-fixtures.py checks a fixture, and the run reports which already give their stated
verdict. A stage that builds the feature moves those into tests/fixtures (`git mv`, same
relative path) in the same change, so a fixture is never in both places.

Exits 0 whatever the pending fixtures do: failing is their normal state. It exits 1 only if a
pending fixture has a name in tests/fixtures already (moved without being deleted here).
"""
import argparse, os, re, subprocess, sys
from pathlib import Path

repo = Path(__file__).resolve().parents[1]
p = argparse.ArgumentParser()
p.add_argument('--compiler', default=os.environ.get('WITCHYC', 'witchyc'))
p.add_argument('--runtime', default=os.environ.get('WITCHY_WASMTIME_HOST', 'witchy-wasmtime-host'))
p.add_argument('--binding')
p.add_argument('--proof-cache')
p.add_argument('--jobs', default='1')
p.add_argument('paths', nargs='*', type=Path)
a = p.parse_args()
pending = repo / 'tests/pending'
fixtures = []
for path in a.paths or [pending]:
    path = path.resolve()
    found = sorted(path.rglob('*.wy')) if path.is_dir() else [path]
    fixtures += [f for f in found if f.with_suffix('.expected').exists()]
clash = [f for f in fixtures if (repo / 'tests/fixtures' / f.relative_to(pending)).exists()]
for f in clash:
    print(f'both pending and landed: {f.relative_to(pending)}')
command = [sys.executable, repo / 'scripts/run-fixtures.py', '--no-guarded-stores', '--jobs', a.jobs,
           '--compiler', a.compiler, '--runtime', a.runtime,
           *(['--binding', a.binding] if a.binding else []), *(['--proof-cache', a.proof_cache] if a.proof_cache else []),
           *map(str, fixtures)]
ran = subprocess.run(command, capture_output=True, text=True)
passing = [line for line in ran.stdout.splitlines() if line.startswith('ok ')]
for line in ran.stdout.splitlines():
    if line.startswith(('ok ', 'FAIL ')):
        name = re.sub(r'^(ok|FAIL)\s+', '', line).split(' (')[0]
        print(f"{'gives its verdict' if line.startswith('ok ') else 'pending          '} {Path(name).resolve().relative_to(pending)}")
print(f'{len(fixtures)} pending fixtures: {len(passing)} already give their stated verdict (move them into tests/fixtures), {len(fixtures) - len(passing)} do not yet')
sys.exit(1 if clash else 0)
