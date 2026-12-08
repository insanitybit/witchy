#!/usr/bin/env python3
"""Focused actual Vec constructor proofs/refusals and Wasmtime execution; reserve host first."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import time


def sha(data):
    return hashlib.sha256(data).hexdigest()

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--compiler', type=Path, required=True)
p.add_argument('--binding', type=Path, required=True)
p.add_argument('--runtime', type=Path, required=True)
p.add_argument('--out', type=Path, required=True)
p.add_argument('--case', choices=['positive', 'negative', 'renamed', 'pop-outcomes', 'pop-negative', 'get-outcomes', 'get-negative'], required=True)
p.add_argument('--reference', type=Path)
a = p.parse_args()
repo = Path(__file__).resolve().parents[1]
assert shutil.disk_usage(a.out.parent).free >= 10 * 2**30, '10 GiB launch floor'
a.out.mkdir()
library = (repo / 'library/wasm-vec.wy').read_text()
client = (repo / ('tests/fixtures/vec-constructor/pop-outcomes.wy' if a.case in ['pop-outcomes', 'pop-negative'] else 'tests/fixtures/vec-constructor/roundtrip.wy')).read_text()
if a.case in ['get-outcomes', 'get-negative']:
    client += '\n    get_cases(&console, &allocator)\n'
    client = (repo / 'tests/fixtures/vec-constructor/get-outcomes.wy').read_text() + client
source = library + client
program, output = a.out / 'program.wy', a.out / 'program.wasm'
env = {k: v for k, v in os.environ.items()
       if not k.startswith(('WITCHY_', 'LEAN_', 'LAKE_', 'NODE_', 'DYLD_', 'LD_'))}
env.update(WITCHY_WASM_READY_BINDING=str(a.binding), WITCHY_WASMTIME_HOST=str(a.runtime))
report = dict(status='running', case=a.case, commands=[], controls=[],
              source_sha256=sha(source.encode()), compiler_sha256=sha(a.compiler.read_bytes()))

def save():
    pending = a.out / 'results.pending'
    pending.write_text(json.dumps(report, indent=2) + '\n')
    pending.replace(a.out / 'results.json')


def invoke(args, name):
    assert shutil.disk_usage(a.out).free >= 10 * 2**30, '10 GiB launch floor'
    census = subprocess.check_output(['/bin/ps', '-axo', 'pid=,comm='], text=True).splitlines()
    heavy = [row for row in census if Path(row.split(None, 1)[1]).name in
             {'rustc', 'cargo', 'mbx', 'lean', 'leanc', 'proof-session-helper',
              'witchyc', 'compiler.bin', 'witchy-wasmtime-host'}]
    assert not heavy, 'host is not quiet: ' + repr(heavy)
    (a.out / (name + '.census')).write_text('\n'.join(census) + '\n')
    stdout, stderr = a.out / (name + '.stdout'), a.out / (name + '.stderr')
    started = time.monotonic()
    child = None
    with stdout.open('wb') as out, stderr.open('wb') as err:
        try:
            child = subprocess.Popen(list(map(str, args)), env=env,
                                     stdin=subprocess.DEVNULL, stdout=out, stderr=err,
                                     start_new_session=True)
            while child.poll() is None:
                assert shutil.disk_usage(a.out).free >= 4 * 2**30, '4 GiB live floor'
                assert time.monotonic() - started < 60, 'focused command deadline'
                assert stdout.stat().st_size < 2**20 and stderr.stat().st_size < 2**20
                time.sleep(.05)
            child.wait(timeout=5)
        finally:
            if child is not None:
                if child.poll() is None:
                    os.killpg(child.pid, signal.SIGTERM)
                    try:
                        child.wait(timeout=2)
                    except subprocess.TimeoutExpired:
                        os.killpg(child.pid, signal.SIGKILL)
                        child.wait(timeout=5)
                # Production helpers inherit this newly owned process group.
                try:
                    os.killpg(child.pid, 0)
                except ProcessLookupError:
                    pass
                else:
                    raise AssertionError('owned group remains; keep host reservation')
    report['commands'].append(dict(name=name, argv=list(map(str, args)),
        exit=child.returncode, seconds=time.monotonic() - started,
        pid=child.pid, owned_group_absent=True))
    save()
    return child.returncode, stdout.read_bytes(), stderr.read_text()


def compile_text(text, name):
    program.write_text(text)
    (a.out / (name + '.wy')).write_text(text)
    return invoke([a.compiler, 'wasm-checked', program, '-o', output], name)


def execute(name):
    code, data, errors = invoke([a.runtime, output,
                                '--output', '--allocator'], name)
    expected = [73, 18446744073709551615, 1, 73, 4294967296, 2, 0, 80]
    if a.case in ['pop-outcomes', 'pop-negative']:
        expected = [0, 0, 37, 1, 2, 0, 11, 99, 0, 2]
    if a.case in ['get-outcomes', 'get-negative']:
        expected += [1, 0, 2, 73, 1, 2, 37, 73, 1, 2, 1, 1, 2, 1, 1, 2]
    assert code == 0 and not errors and data.decode() == ''.join(f'{v}\n' for v in expected), (code, data, errors)
    report['runtime_output_lines'] = len(expected)


def alter_method(start, end, old, new):
    first = library.index(start)
    last = library.index(end, first)
    original = library[first:last]
    changed = original.replace(old, new, 1)
    assert original != changed, (start, old)
    return library[:first] + changed + library[last:] + client


try:
    save()
    if a.case in ['positive', 'renamed', 'pop-outcomes', 'get-outcomes']:
        if a.case == 'renamed':
            source = source.replace('Vec', 'Parcel').replace('vec_', 'parcel_')
            report['source_sha256'] = sha(source.encode())
        code, data, errors = compile_text(source, 'positive')
        assert code == 0 and not errors, (code, errors)
        receipt = json.loads(data)
        assert receipt['source_sha256'] == sha(program.read_bytes())
        assert receipt['wasm_sha256'] == sha(output.read_bytes())
        assert receipt['proof_admission'] is False
        obligations = receipt['obligations']
        assert all(g['outcome'] == 'fresh_kernel_checked' for g in obligations)
        names = (['Parcel.new', 'independent_storage', 'Parcel.take_last'] if a.case == 'renamed' else
                 ['Vec.with_capacity', 'Vec.take_last'] if a.case == 'pop-outcomes' else
                 ['Vec.with_capacity', 'independent_storage', 'Vec.take_last'])
        for name in names:
            assert any(g['function'] == name and g['goal_kind'] == 'function_body' and
                       g.get('source_model') == 'witchy.checked-storage-record.v5' for g in obligations)
        if a.case != 'pop-outcomes':
            assert any(g.get('callee') == names[0] and g['function'] == 'roundtrip' for g in obligations)
        if a.case == 'get-outcomes':
            assert any(g['function'] == 'Vec.get' and g['goal_kind'] == 'function_body' and
                       g.get('source_model') == 'witchy.proof-required-memory.v5' for g in obligations)
        assert {entry['theorem'] for entry in receipt['selected_generation_kernel_checks']['audited_dependencies']} == {
            goal['theorem'] for goal in obligations}
        report['obligations'] = obligations
        report['selected_generation_kernel_checks'] = receipt['selected_generation_kernel_checks']
        report['wasm_sha256'] = receipt['wasm_sha256']
        execute('wasmtime')
    else:
        assert a.reference and a.reference.is_file()
        reference = a.reference.read_bytes()
        output.write_bytes(reference)
        if a.case == 'pop-negative':
            def change(old, new):
                return alter_method('pub fn take_last(', 'fn memory_move_prefix', old, new)
            tests = [
                ('pop-false-length', change('out.vector.length + 1 == old(input.length)',
                                            'out.vector.length == old(input.length)'), 'W0402'),
                ('pop-false-empty-refusal', change('back.length == 0', 'back.length > 0'), 'W0402'),
            ]
        elif a.case == 'get-negative':
            def change(old, new):
                return alter_method('pub fn get(', '// A reference to an element in place.', old, new)
            tests = [
                ('get-false-error', change('code == 1', 'code == 2'), 'W0402'),
                ('get-false-index', change('index >= value.length', 'index < value.length'), 'W0402'),
            ]
        else:
            def change(old, new):
                return alter_method('pub fn new(', 'pub fn len(', old, new)
            tests = [
                ('changed-capacity', change('output.capacity == requested',
                                            'output.capacity == 0'), 'W0402'),
                ('fake-failure-code', change('Err(code):\n                true',
                                             'Err(code):\n                code == 0'), 'W0402'),
            ]
        for name, text, diagnostic in tests:
            code, data, errors = compile_text(text, name)
            assert code != 0 and not data and diagnostic in errors, (name, code, errors)
            assert output.read_bytes() == reference, name + ' overwrote previous output'
            control = dict(name=name, diagnostic=diagnostic, old_output_preserved=True)
            if diagnostic == 'W0402':
                raw = Path(re.findall(r'native diagnostic raw evidence: (.+)', errors)[-1])
                lines = (raw / 'stdout').read_text().splitlines()
                assert any(reason in '\n'.join(lines) for reason in ['unsolved goals', 'simp_all made no progress', 'omega could not prove',
                    'There are no additional binders or `let` bindings in the goal to introduce'])
                frames = [json.loads(line.split(':', 1)[1]) for line in lines if line.startswith('WITCHY_RESIDENT_V2:')]
                failed = [f for f in frames if f.get('status') == 'error']
                assert failed and all(
                    any(f.get('status') == 'begin' and f.get('seq') == bad.get('seq') for f in frames)
                    and not any(f.get('status') == 'ok' and f.get('seq') == bad.get('seq') for f in frames)
                    for bad in failed)
                shutil.copytree(raw, a.out / (name + '-native'))
                control.update(actual_kernel_failure=True, failed_frames=failed)
            report['controls'].append(control)
            save()
        execute('preserved-wasmtime')
        report['old_output_preserved'] = True
    report['status'] = 'passed'
    save()
except BaseException as error:
    report.update(status='failed', error=repr(error))
    save()
    raise
