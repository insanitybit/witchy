#!/usr/bin/env python3
"""Focused real Witchy/Lean memory proofs and Wasmtime execution; exclusive host only."""
import argparse, hashlib, json, os, shutil, signal, subprocess, time
from pathlib import Path

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--compiler', type=Path, required=True)
p.add_argument('--binding', type=Path, required=True)
p.add_argument('--runtime', type=Path, required=True)
p.add_argument('--out', type=Path, required=True)
p.add_argument('--case', choices=['positive', 'negative'], required=True)
p.add_argument('--suite', choices=['get', 'init', 'ordinary', 'migration', 'cleanup', 'reserve'], default='get')
p.add_argument('--reference', type=Path)
p.add_argument('--only', action='append', help='Run named negative controls when resuming focused validation')
a = p.parse_args()
signal.signal(signal.SIGTERM, signal.default_int_handler)
assert shutil.disk_usage(a.out.parent).free >= 10 * 2**30, '10 GiB launch floor'
a.out.mkdir()
repo = Path(__file__).resolve().parents[1]
fixtures = {
    'get': 'proof-memory-get.wy',
    'init': 'proof-memory-init.wy',
    'ordinary': 'ordinary-proof-vec.wy',
    'migration': 'vec-migration.wy',
    'cleanup': 'proof-memory-cleanup.wy',
    'reserve': 'vec-reserve.wy',
}
client = (repo / 'tests/fixtures' / fixtures[a.suite]).read_text()
if a.suite == 'cleanup':
    assert a.case == 'positive'
source, output = a.out/'program.wy', a.out/'program.wasm'
env = dict(PATH=os.environ.get('PATH', '/usr/bin:/bin'), WITCHY_WASM_READY_BINDING=str(a.binding),
           WITCHY_WASMTIME_HOST=str(a.runtime))
report = dict(status='running', case=a.case, commands=[])
def sha(data): return hashlib.sha256(data).hexdigest()
def save():
    tmp = a.out/'results.pending'; tmp.write_text(json.dumps(report, indent=2)+'\n'); tmp.replace(a.out/'results.json')
def absent(pid):
    try: os.kill(pid, 0)
    except ProcessLookupError: return True
    return False
def invoke(args, name):
    stdout, stderr = a.out/(name+'.stdout'), a.out/(name+'.stderr')
    helpers = set(); child = None; started = time.monotonic()
    with stdout.open('wb') as out, stderr.open('wb') as err:
        try:
            child = subprocess.Popen(list(map(str, args)), env=env, stdin=subprocess.DEVNULL,
                                     stdout=out, stderr=err, start_new_session=True)
            while child.poll() is None:
                assert shutil.disk_usage(a.out).free >= 4 * 2**30, '4 GiB live floor'
                assert time.monotonic()-started < 40, 'focused command deadline'
                assert stdout.stat().st_size < 2**20 and stderr.stat().st_size < 2**20, 'output bound'
                rows = subprocess.check_output(['/bin/ps', '-axo', 'pid=,ppid='], text=True)
                for pid, parent in map(str.split, rows.splitlines()):
                    if int(parent) == child.pid: helpers.add(int(pid))
                time.sleep(.02)
            child.wait(timeout=5)
        finally:
            if child is not None:
                if child.poll() is None: os.killpg(child.pid, signal.SIGKILL)
                child.wait(timeout=5)
                assert all(absent(pid) for pid in helpers), 'owned helper unresolved: reservation must stay held'
    row = dict(name=name, exit=child.returncode, seconds=time.monotonic()-started,
               pid=child.pid, helpers=sorted(helpers), helpers_absent=True)
    report['commands'].append(row); save()
    return child.returncode, stdout.read_bytes(), stderr.read_text()
def compile_text(text, name):
    source.write_text(text)
    (a.out/(name+'.wy')).write_text(text)
    return invoke([a.compiler, 'wasm-checked', source, '-o', output], name)
def execute(name):
    code, data, errors = invoke([a.runtime, output, '--output', '--allocator'], name)
    values = {
        'get': [7, 10, 11, 12, 13, 14, 18446744073709551615, 1, 9, 4294967296, 15, 16],
        'init': [10] + [7] * 10 + [99, 10, 20, 9, 18446744073709551615, 2, 1,
                                        4294967296, 18446744073709551615, 30],
        'ordinary': [3, 3, 99, 7, 18446744073709551615, 9, 4294967296, 11, 17, 1],
        'migration': [1, 8, 1, 73],
        'cleanup': [1, 0, 0, 1],
        'reserve': [1, 2, 1, 2, 80, 73],
    }
    expected = ''.join(f'{value}\n' for value in values[a.suite])
    assert code == 0 and data.decode() == expected and not errors, (code, data, errors)

def require_goal(goals, function, callee=None):
    kind = 'call_precondition' if callee else 'function_body'
    assert any(goal['function'] == function and goal.get('callee') == callee
               and goal['goal_kind'] == kind and goal['outcome'] == 'fresh_kernel_checked'
               for goal in goals), (function, callee, kind)

try:
    save()
    if a.case == 'positive':
        code, data, errors = compile_text(client, 'positive')
        assert code == 0 and not errors, (code, errors)
        receipt = json.loads(data)
        if a.suite == 'cleanup':
            assert receipt['source_sha256'] == sha(source.read_bytes())
        assert receipt['wasm_sha256'] == sha(output.read_bytes())
        memory = [g for g in receipt['obligations'] if g.get('source_model') == 'witchy.proof-required-memory.v5']
        records = [g for g in receipt['obligations'] if g.get('source_model') == 'witchy.checked-storage-record.v5']
        assert memory
        assert all(g['outcome'] == 'fresh_kernel_checked' for g in memory + records)
        if a.suite == 'cleanup':
            require_goal(memory, 'clear_prefix')
            require_goal(memory, 'memory_check_empty_from')
            require_goal(memory, 'memory_clear', 'clear_prefix')
        if a.suite == 'get':
            require_goal(memory, 'Vec.get')
            require_goal(memory, 'main', 'Vec.get')
        if a.suite == 'init':
            require_goal(memory, 'Vec.push_spare_mut')
            require_goal(memory, 'Vec.replace_mut')
            require_goal(memory, 'seed', 'Vec.push_spare_mut')
            require_goal(memory, 'init_if_empty', 'Vec.replace_mut')
        if a.suite == 'ordinary':
            require_goal(records, 'Vec.push_spare')
            require_goal(records, 'Vec.push', 'Vec.push_spare')
            require_goal(records, 'three', 'Vec.push')
        if a.suite in ('migration', 'reserve'):
            require_goal(memory, 'memory_move_prefix')
            require_goal(memory, 'Vec.reserve', 'memory_move_prefix')
            require_goal(records, 'Vec.reserve')
            require_goal(records, 'main', 'Vec.reserve')
            require_goal(records, 'Vec.reserve', 'prefix_release_empty')
        if a.suite == 'migration':
            require_goal(records, 'Vec.take_last')
        if a.suite == 'reserve':
            require_goal(records, 'Vec.close')
        checks = receipt['selected_generation_kernel_checks']
        assert checks['source_sha256'] == receipt['source_sha256']
        assert {entry['theorem'] for entry in checks['audited_dependencies']} == {
            goal['theorem'] for goal in receipt['obligations']}
        report['memory_obligations'] = memory
        report['record_obligations'] = records
        report['source_sha256'] = receipt['source_sha256']
        report['wasm_sha256'] = receipt['wasm_sha256']
        execute('actual-wasmtime')
    else:
        assert a.reference and a.reference.is_file()
        reference = a.reference.read_bytes()
        output.write_bytes(reference)
        controls = {
            'get': ('false-lookup-postcondition', '    if index >= 3:'),
            'init': ('false-init-postcondition', '    let Ok(entry) = entries.get(index) else Err(code):'),
            'ordinary': ('false-construction-postcondition', '    let made:'),
            'migration': ('false-owner-postcondition', '    let made:'),
            'reserve': ('false-capacity-postcondition', '    ensures result == size'),
        }
        name, marker = controls[a.suite]
        assert not a.only or a.only == [name], (a.only, name)
        claim = '    ensures result == size + 1' if a.suite == 'reserve' else (
            '    ensures false\n    proof:\n        auto\n' + marker)
        invalid = client.replace(marker, claim, 1)
        assert invalid != client
        code, data, errors = compile_text(invalid, name)
        assert code != 0 and not data and 'W0402' in errors, (name, code, errors)
        assert output.read_bytes() == reference, name + ' overwrote old output'
        execute('preserved-output-wasmtime')
        report['old_output_preserved'] = True
    report['status'] = 'passed'; save()
except BaseException as error:
    report.update(status='failed', error=repr(error)); save(); raise
