#!/usr/bin/env python3
"""Native fixtures as the compiler emits them, against checked mode.

    scripts/native-checked.py --compiler BIN --binding READY [--proof-cache DIR | --private-proof-cache] [--jobs N] [--measure] [--fast] [--linker PATH] [--timings-from LOG] [--parallel-fixture FIXTURE]
                              [--no-control] [--write-list FILE] FIXTURE.wy...

A fixture is a FIXTURE.wy with a FIXTURE.expected beside it (a .wy without one is a file other
fixtures import, and is only counted). Each is built for the native target three times: as
the compiler emits it; in checked mode (WITCHY_NATIVE_CHECKED=1, src/compiler/native/mod.rs:
proof-derived checks are retained); and observed (WITCHY_NATIVE_OBSERVED=1, direct array
accesses also check the generated address against independent runtime state).
What each must do is decided by its name and by scripts/native-checked.list, never by the
builds agreeing ("both builds" below is all three):

  FIXTURE.wy            all builds exit with the .flags status (default 0) and empty
                        standard error. Output must equal
                        FIXTURE.native.expected if present, otherwise FIXTURE.expected.
  FIXTURE.traps.wy      both builds are accepted and stop with a trap (SIGILL or SIGTRAP on
                        macOS) having printed nothing. A native trap says nothing of its
                        cause, so this does not tell the intended trap from another.
  FIXTURE.refused.wy    the build is refused, no executable is written, and every line of
                        FIXTURE.expected is in the diagnostics (one build: a refusal comes
                        before any code is emitted).

A line of the list names a fixture the native target does not run as the Wasm host does, the
way it must fail and a text its message must hold; it is checked to fail that way in both
builds, reported apart, and never counted as passed:

  PATH build-refused TEXT   the native build is refused with TEXT in its diagnostics
  PATH launch-refused TEXT  the executable is built and its launcher exits 2 before the
                            program runs, with TEXT on standard error and nothing printed
  PATH killed SIGNAL        the executable is built and the launcher's own limit ends the run
                            with SIGNAL (SIGALRM: its deadline) and nothing printed
  PATH differs TEXT         a known difference of the native target (TEXT says which): both
                            builds must exit 0 and print the same, which is not FIXTURE.expected
  PATH accepted TEXT        a .refused.wy the native target accepts (TEXT says why): both
                            builds must exit 0 and print the same
  PATH skipped TEXT         not built or run (TEXT says why: an outcome that varies from run
                            to run); counted as skipped

A listed fixture that does what an unlisted one must is a failure too (the line is stale). A
build or run that reaches its time limit is reported as a timeout and fails the run. A run
whose launcher refuses to start it (`native I/O requires ...`: a broker, or a listening port
not yet free) is started again after a wait, and the line says so; a program that ran and
failed is not run again.

Unless --no-control is given, the runner also submits three false contracts
for fresh proof checking. Each must be refused without publishing an executable.
"""
import collections, select, shlex, threading
import argparse, concurrent.futures, os, re, signal, subprocess, sys, tempfile, time
from pathlib import Path

p = argparse.ArgumentParser()
p.add_argument('--compiler', type=Path, required=True)
p.add_argument('--binding', type=Path, required=True)
cache_options = p.add_mutually_exclusive_group()
cache_options.add_argument('--proof-cache', type=Path)
cache_options.add_argument('--private-proof-cache', action='store_true',
                           help='share a fresh private proof cache across fixture builds')
p.add_argument('--measure', action='store_true', help='print build, run and retry timings to stderr')
p.add_argument('--jobs', type=int)
p.add_argument('--fast', action='store_true', help='reuse compiler workers and identical links on macOS ARM64')
p.add_argument('--linker', type=Path, help='use this Mach-O linker for --fast worker builds')
p.add_argument('--timings-from', type=Path, help='schedule longest fixtures first using a prior --measure log')
p.add_argument('--parallel-fixture', metavar='FIXTURE',
               help='run modes concurrently for a fixture with no launcher flags, relative to tests/fixtures')
p.add_argument('--target', default='macos-arm64')
p.add_argument('--list', type=Path, default=Path(__file__).with_name('native-checked.list'))
p.add_argument('--no-control', action='store_true', help='run only the requested fixtures')
p.add_argument('--write-list', type=Path, help='write a list line for each unlisted fixture that fails in a way a line can describe')
p.add_argument('fixtures', nargs='*', type=Path)
a = p.parse_args()
if a.jobs is None:
    a.jobs = 7 if a.fast else 4
if a.jobs < 1:
    p.error('--jobs must be positive')
if a.fast and (sys.platform != 'darwin' or a.target != 'macos-arm64'):
    p.error('--fast requires macOS ARM64')
if a.linker is not None:
    if not a.fast:
        p.error('--linker requires --fast')
    # The invocation name selects Mach-O mode in linkers such as ld64.mold.
    a.linker = a.linker.expanduser().absolute()
    if not a.linker.is_file() or not os.access(a.linker, os.X_OK):
        p.error(f'--linker requires an executable file: {a.linker}')
repo = Path(__file__).resolve().parents[1]
compiler = a.compiler.resolve()
base = {k: v for k, v in os.environ.items() if not k.startswith(('WITCHY_', 'LEAN_', 'LAKE_'))}
base['WITCHY_WASM_READY_BINDING'] = str(a.binding.resolve())
cached = dict(base)
if a.proof_cache:
    a.proof_cache.mkdir(parents=True, exist_ok=True)
    cached['WITCHY_PROOF_CACHE'] = str(a.proof_cache.resolve())
WAYS = (('default', {}), ('checked', {'WITCHY_NATIVE_CHECKED': '1'}), ('observed', {'WITCHY_NATIVE_OBSERVED': '1'}))
TRAPS = (-signal.SIGILL, -signal.SIGTRAP)

listed = {}
for number, line in enumerate(a.list.read_text().splitlines() if a.list.exists() else [], 1):
    if not line.strip() or line.startswith('#'):
        continue
    words = line.split(None, 2)
    if len(words) != 3 or words[1] not in ('build-refused', 'launch-refused', 'killed', 'differs', 'accepted', 'skipped'):
        sys.exit(f'{a.list}:{number}: expected `PATH build-refused|launch-refused|killed|differs|accepted|skipped TEXT`')
    if words[1] == 'killed' and not isinstance(getattr(signal, words[2].split()[0], None), signal.Signals):
        sys.exit(f'{a.list}:{number}: `{words[2].split()[0]}` is not a signal')
    if not (repo / 'tests/fixtures' / words[0]).is_file():
        sys.exit(f'{a.list}:{number}: no fixture {words[0]}')
    listed[words[0]] = (words[1], words[2])

def name(fixture):
    return str(fixture.resolve().relative_to(repo / 'tests/fixtures'))

# The native launcher takes the fixture's input path, but only the Wasm
# host accepts these resource limits.
METERING = ('--unmetered', '--fuel=', '--memory-pages=', '--module-bytes=',
            '--input-bytes=', '--output-bytes=')

def run_flags(fixture, scratch):
    words = []
    flags = fixture.with_suffix('.flags')
    if flags.exists():
        for line in flags.read_text().splitlines():
            kind, _, rest = line.partition(':')
            if kind.strip() == 'run':
                scratch.mkdir(exist_ok=True)
                words += rest.replace('{dir}', str(fixture.parent.resolve())).replace('{scratch}', str(scratch)).split()
    return [word for word in words if not word.startswith(METERING)]

def expected_status(fixture):
    """A Result entry point may return Err(code) after writing output."""
    flags = fixture.with_suffix('.flags')
    if not flags.exists():
        return 0
    values = [line.partition(':')[2].strip() for line in flags.read_text().splitlines()
              if line.partition(':')[0].strip() == 'status']
    if not values:
        return 0
    if len(values) != 1 or not values[0].isdecimal() or int(values[0]) > 255:
        raise ValueError(f'{flags}: expected one exit status from 0 through 255')
    return int(values[0])

def messages(stderr):
    # As scripts/run-fixtures.py: only the messages count, not the path or the source line.
    return '\n'.join(re.findall(r'W\d{4}(?: \d+\.\.\d+| \([^)]*\))?: (.*)', stderr)
                     + [line for line in stderr.splitlines() if line.startswith(('proof failed: ', '  not proved: '))])

def qualification_link_plan(scratch):
    root = Path(scratch) / 'qualification'
    root.mkdir(mode=0o700)
    (root / 'links').mkdir(mode=0o700)
    with tempfile.TemporaryDirectory(dir=root) as probe:
        for name in ('libwitchy_runtime.a', 'program.o'):
            (Path(probe) / name).touch()
        linker_flag = [f'--ld-path={a.linker}'] if a.linker is not None else []
        traced = subprocess.run(['/usr/bin/clang', '-###', '-arch', 'arm64', '-Wl,-dead_strip',
                                 *linker_flag, 'libwitchy_runtime.a', 'program.o', '-o', 'image'],
                                cwd=probe, env=base, capture_output=True, text=True, timeout=30, check=True)
    commands = [shlex.split(line) for line in traced.stderr.splitlines() if line.startswith(' "')]
    if len(commands) != 1:
        sys.exit('cannot determine a single macOS linker command from Clang')
    selected = Path(commands[0][0])
    if not selected.is_absolute() or (selected != a.linker if a.linker is not None else selected.name != 'ld'):
        sys.exit(f'unexpected macOS linker selected by Clang: {selected}')
    (root / 'link-plan').write_bytes(b'\0'.join(word.encode() for word in commands[0]))
    return root

workers = []
worker_state = threading.local()

def kill_worker(worker):
    if worker.poll() is None:
        try:
            os.killpg(worker.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    worker.wait()

def close_workers():
    for worker in workers:
        if worker.poll() is None:
            worker.stdin.close()
    for worker in workers:
        try:
            worker.wait(timeout=1)
        except subprocess.TimeoutExpired:
            kill_worker(worker)

def resident_build(fixture, exe, extra):
    if not hasattr(worker_state, 'modes'):
        worker_state.modes = {}
    key = tuple(extra.items())
    worker = worker_state.modes.get(key)
    if worker is None or worker.poll() is not None:
        worker = subprocess.Popen([compiler, 'qualification-worker', qualification_root],
                                  env={**cached, **extra}, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE,
                                  bufsize=0, start_new_session=True)
        workers.append(worker)
        worker_state.modes[key] = worker
    wire = f'{fixture}\t{exe}\n'.encode()
    if wire.count(b'\t') != 1 or wire.count(b'\n') != 1:
        raise ValueError('qualification paths cannot contain tabs or newlines')
    worker.stdin.write(wire)
    received = bytearray()
    expires = time.monotonic() + 600
    while True:
        remaining = expires - time.monotonic()
        if remaining <= 0 or not select.select([worker.stdout], [], [], remaining)[0]:
            kill_worker(worker)
            raise subprocess.TimeoutExpired(worker.args, 600)
        chunk = os.read(worker.stdout.fileno(), 8192)
        if not chunk:
            raise RuntimeError(f'qualification compiler stopped during build of {fixture}')
        received.extend(chunk)
        if received.endswith(b'\n') and b'qualification-response\t' in received:
            output, response = received.rsplit(b'qualification-response\t', 1)
            status, diagnostics = response.rstrip(b'\n').split(b'\t', 1)
            return subprocess.CompletedProcess(worker.args, int(status),
                                               output.decode(), bytes.fromhex(diagnostics.decode()).decode())

def build(fixture, exe, extra, env=None):
    """('built',), ('refused', stderr) or ('timeout',)."""
    try:
        started = time.monotonic()
        if a.fast and env is None:
            built = resident_build(fixture, exe, extra)
        else:
            built = subprocess.run([compiler, 'build', fixture, '-o', exe, f'--target={a.target}',
                                    *(['--measure'] if a.measure else [])],
                                   env={**(env or cached), **extra}, capture_output=True, text=True, timeout=600)
    except subprocess.TimeoutExpired:
        if a.measure:
            print(f'build {fixture} {exe.name} timeout {time.monotonic() - started:.6f}s',
                  file=sys.stderr, flush=True)
        return ('timeout',)
    if a.measure:
        print(f'build {fixture} {exe.name} status={built.returncode} {time.monotonic() - started:.6f}s',
              file=sys.stderr, flush=True)
        if built.returncode == 0 and built.stdout:
            print(f'phases {fixture} {exe.name} {built.stdout.strip()}', file=sys.stderr, flush=True)
    if built.returncode == 0 and exe.is_file():
        return ('built',)
    if exe.exists():
        return ('refused', 'the build failed and left an executable\n' + built.stderr)
    return ('refused', built.stderr)

def execute(fixture, exe, scratch):
    """(status, stdout, stderr) or ('timeout',)."""
    asks = re.search(r'fn main\([^)]*Allocator', fixture.read_text())
    try:
        ran = subprocess.run([exe, '--output', *(['--allocator'] if asks else []), *run_flags(fixture, scratch)],
                             env=base, capture_output=True, timeout=60)
    except subprocess.TimeoutExpired:
        return ('timeout',)
    # A listener on port 0 is announced on standard error, as the Wasm host announces it.
    said = b''.join(line for line in ran.stderr.splitlines(keepends=True) if not line.startswith(b'witchy: listening on '))
    return (ran.returncode, ran.stdout, said.replace(str(exe).encode(), b'EXE'))

def show(result):
    return str(result)[:500]

def one(index, fixture, scratch):
    """(outcome, line, suggestion): outcome is pass, fail, timeout or the list's kind."""
    key = name(fixture)
    kind = 'refused' if fixture.name.endswith('.refused.wy') else 'traps' if fixture.name.endswith('.traps.wy') else 'runs'
    native = fixture.with_suffix('.native.expected')
    expected_file = native if kind == 'runs' and native.is_file() else fixture.with_suffix('.expected')
    expected = expected_file.read_bytes()
    rule = listed.get(key)
    if rule and rule[0] == 'skipped':
        return 'skipped', f'skipped        {key} ({rule[1]})', None
    def run_mode(pair, prepared=None):
        way, extra = pair
        retried = []
        exe = Path(scratch) / f'{index}.{way}'
        built = build(fixture, exe, extra) if prepared is None else prepared
        if built[0] == 'timeout':
            return None, 'build', retried
        if built[0] == 'refused':
            result = built
        else:
            # The native launcher cannot listen again on a port a run has just closed until the
            # system frees it (about 30 s on macOS), and each build's run uses the fixture's port.
            waits = (5, 15, 30) if re.search(r'--listen=\S+:[1-9]', ' '.join(run_flags(fixture, Path(scratch) / f'{index}.flags'))) else (1, 2)
            for attempt in range(len(waits) + 1):
                started = time.monotonic()
                result = execute(fixture, exe, Path(scratch) / f'{index}.{way}.{attempt}.files')
                if a.measure:
                    print(f'run {key} {way} attempt {attempt + 1} status={result[0]} '
                          f'{time.monotonic() - started:.6f}s',
                          file=sys.stderr, flush=True)
                if result[0] == 'timeout':
                    return None, 'run', retried
                # Only the launcher's own refusal to start is tried again: a program that ran
                # and failed has failed.
                busy = result[0] == 2 and result[1] == b'' and b'native I/O requires' in result[2]
                if not busy or attempt == len(waits):
                    break
                retried.append(way)
                started = time.monotonic()
                time.sleep(waits[attempt])
                if a.measure:
                    print(f'retry {key} {way} {time.monotonic() - started:.6f}s', file=sys.stderr, flush=True)
        return result, None, retried

    results, retried = {}, []
    if key == a.parallel_fixture:
        with concurrent.futures.ThreadPoolExecutor(max_workers=3) as modes:
            measured_modes = list(modes.map(run_mode, WAYS))
    elif a.fast and kind == 'runs' and not rule and not fixture.with_suffix('.flags').exists():
        # Build one variant ahead. Launches stay serial and use distinct paths.
        measured_modes = []
        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as launches:
            previous = None
            for pair in WAYS:
                way, extra = pair
                exe = Path(scratch) / f'{index}.{way}'
                built = build(fixture, exe, extra)
                if previous is not None:
                    completed = previous.result()
                    measured_modes.append(completed)
                    if completed[1]:
                        break
                if built[0] == 'timeout':
                    measured_modes.append((None, 'build', []))
                    break
                previous = launches.submit(run_mode, pair, built)
            else:
                measured_modes.append(previous.result())
    else:
        measured_modes = map(run_mode, WAYS)
    for (way, _), (result, timed_out, retries) in zip(WAYS, measured_modes):
        if timed_out:
            return 'timeout', f'TIMEOUT {key}: the {way} {timed_out}', None
        results[way] = result
        retried.extend(retries)
        if kind == 'refused' and result[0] == 'refused' and not rule:
            break
    def all_ways(test):
        return len(results) == len(WAYS) and all(test(r) for r in results.values())
    refusal = lambda text: lambda r: r[0] == 'refused' and text in r[1]
    ran = lambda r: r[0] == 0 and r[2] == b''
    # What the fixture's name asks of it.
    if kind == 'refused':
        first = results['default']
        missing = [line for line in expected.decode().splitlines() if line not in messages(first[1])] if first[0] == 'refused' else None
        natural = first[0] == 'refused' and not missing
    elif kind == 'traps':
        natural = all_ways(lambda r: r[0] in TRAPS and r[1] == b'')
    else:
        status = expected_status(fixture)
        natural = all_ways(lambda r: r[0] == status and r[1] == expected and r[2] == b'')
    if rule:
        how, text = rule
        if natural:
            return 'fail', f'FAIL {key}: listed `{how}` but does what its name asks: remove the line', None
        if how == 'build-refused':
            ok = all_ways(refusal(text))
        elif how == 'launch-refused':
            ok = all_ways(lambda r: r[0] == 2 and r[1] == b'' and text.encode() in r[2])
        elif how == 'killed':
            ok = all_ways(lambda r: r[0] == -getattr(signal, text.split()[0], 0) and r[1] == b'')
        else:  # differs, accepted: both builds run, and print the same
            ok = all_ways(ran) and len({r[1] for r in results.values()}) == 1 and (how == 'accepted') == (kind == 'refused')
        if ok:
            return how, f'{how:14} {key} ({text})', None
        return 'fail', f'FAIL {key}: listed `{how} {text}`\n' + '\n'.join(f'  {w}: {show(r)}' for w, r in results.items()), None
    if natural:
        return 'pass', f'pass {kind:7} {key}' + (f' (launch tried again: {", ".join(retried)})' if retried else ''), None
    # A line the list could hold for this failure, for --write-list (to be read before it is kept).
    suggestion = None
    texts = {r[1] if r[0] == 'refused' else r[2].decode(errors='replace') if r[0] == 2 else None for r in results.values()}
    if kind != 'refused' and all_ways(lambda r: r[0] == 'refused'):
        found = re.search(r'W\d{4}[^:]*: ((?:macos-arm64 native target: )?[^`\n]{0,60})', results['default'][1])
        if found: suggestion = f'{key} build-refused {found.group(1).strip()}'
    elif kind != 'refused' and all_ways(lambda r: r[0] == 2 and r[1] == b'' and r[2].strip()) and len(texts) == 1:
        suggestion = f'{key} launch-refused {next(iter(texts)).strip().splitlines()[0][:60].strip()}'
    elif all_ways(ran) and len({r[1] for r in results.values()}) == 1:
        suggestion = f"{key} {'accepted' if kind == 'refused' else 'differs'} REASON"
    detail = f'missing {missing}' if kind == 'refused' and missing else ''
    return 'fail', f'FAIL {kind} {key} {detail}\n' + '\n'.join(f'  {w}: {show(r)}' for w, r in results.items()), suggestion

# Use the current fixture expectations, including the proof diagnostic.
CONTROL_FIXTURES = (
    'buffer/fill-range-past-capacity.refused.wy',
    'scalar/overflow.refused.wy',
    'scalar/array-slice-overflow.refused.wy',
)

def run_controls(scratch):
    results = []
    for index, name in enumerate(CONTROL_FIXTURES):
        fixture = repo / 'tests/fixtures' / name
        expected = fixture.with_suffix('.expected').read_text().splitlines()
        executable = Path(scratch) / f'proof-refusal-{index}'
        result = build(fixture, executable, {}, base)
        if result[0] == 'refused':
            diagnostics = result[1]
            missing = [line for line in expected if line not in messages(diagnostics)]
            ok = not executable.exists() and not missing and 'W0402' in diagnostics
            detail = 'refused before publication' if ok else (
                f'missing {missing}, executable exists={executable.exists()}: {show(result)}')
        else:
            ok, detail = False, f'expected proof refusal: {show(result)}'
        results.append((name, ok, detail))
    return results

counts, suggestions, failed = {}, [], False
missing = [str(f) for f in a.fixtures if not f.is_file()]
if missing or not a.fixtures and a.no_control:
    sys.exit('no such fixture: ' + ', '.join(missing) if missing else 'nothing to check')
fixtures = [f for f in a.fixtures if f.with_suffix('.expected').exists()]
with tempfile.TemporaryDirectory(prefix='witchy-checked-') as scratch:
    scratch = str(Path(scratch).resolve())  # a directory grant names its real path
    if a.private_proof_cache:
        proof_cache = Path(scratch) / 'proofs'
        proof_cache.mkdir(mode=0o700)
        cached['WITCHY_PROOF_CACHE'] = str(proof_cache)
    if a.fast:
        qualification_root = qualification_link_plan(scratch)
    if a.parallel_fixture:
        key = a.parallel_fixture
        fixture = next((fixture for fixture in fixtures if name(fixture) == key), None)
        if (fixture is None or key.endswith('.refused.wy') or key in listed
                or run_flags(fixture, Path(scratch) / 'parallel-flags')):
            p.error(f'parallel fixture must run without launcher flags: {key}')
    if a.timings_from:
        durations = collections.Counter()
        for line in a.timings_from.read_text().splitlines():
            words = line.split()
            if words and words[0] in ('build', 'run', 'retry'):
                key = words[1].split('tests/fixtures/')[-1]
                durations[key] += float(words[-1].removesuffix('s'))
        fixtures.sort(key=lambda fixture: -durations[name(fixture)])
    try:
        with concurrent.futures.ThreadPoolExecutor(max_workers=a.jobs) as pool:
            controls = pool.submit(run_controls, scratch) if a.fast and not a.no_control else None
            for outcome, line, suggestion in pool.map(lambda pair: one(pair[0], pair[1], scratch), enumerate(fixtures)):
                counts[outcome] = counts.get(outcome, 0) + 1
                if suggestion: suggestions.append(suggestion)
                print(line, flush=True)
        if not a.no_control:
            for control_name, ok, detail in (controls.result() if controls else run_controls(scratch)):
                print(f"{'pass' if ok else 'FAIL'} proof refusal control, {control_name}: {detail}", flush=True)
                failed |= not ok
    finally:
        close_workers()
if a.write_list and suggestions:
    a.write_list.write_text('\n'.join(sorted(suggestions)) + '\n')
get = lambda k: counts.get(k, 0)
print(f"{get('pass')} passed, {get('fail')} failed, {get('timeout')} timed out; not run as on Wasm and not counted as passed: "
      f"{get('build-refused')} build-refused, {get('launch-refused')} launch-refused, {get('killed')} killed, {get('differs')} differ, {get('accepted')} accepted, {get('skipped')} skipped; "
      f"{len(a.fixtures) - len(fixtures)} files without .expected not run")
sys.exit(1 if failed or get('fail') or get('timeout') else 0)
