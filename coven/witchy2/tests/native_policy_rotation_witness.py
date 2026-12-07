"""Qualify native release trust rotation against an exact witnessed bundle."""

from argparse import ArgumentParser
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from native_extract_witness import exercise, pin, wire


def check_rotation(worker, extractor, library, coven=None):
    with TemporaryDirectory() as temporary:
        root = Path(temporary).resolve()
        export = root / 'fixture'
        exercise(extractor, library, export)
        trust = (export / 'request').read_bytes().split(b'\n', 1)[1]
        policy = json.loads(trust)['policy']
        next_policy = wire(dict(policy, revision=policy['revision'] + 1, credentials={}))
        target = (export / 'target').read_bytes()
        stage = root / 'private stage'
        stage.mkdir(mode=0o700)
        (stage / 'trust.json').write_bytes(trust)
        (stage / 'policy.json').write_bytes(next_policy)
        (stage / 'target-0').write_bytes(target)
        (stage / 'target-1').write_bytes(target)
        command = [worker, '--stage', stage, '--stage-bytes', str(len(target) * 2 + len(trust) + len(next_policy))]

        def rotate(parent_pin):
            result = subprocess.run(command, input=wire({'trust': parent_pin, 'count': 2}) + b'\n',
                                    env={}, capture_output=True, timeout=20)
            assert result.returncode == 0 and not result.stderr, result
            return result.stdout

        assert rotate(pin(b'wrong release trust')) == b'refused pin\n'
        accepted = rotate(pin(trust))
        verdict, receipt, rotated = accepted.split(b'\n', 2)
        expected = json.loads(trust)
        expected['policy'] = json.loads(next_policy)
        expected['policy_history'] = [{'policy': policy, 'targets': [pin(target)]}]
        assert verdict == b'rotated' and rotated == wire(expected)
        assert json.loads(receipt) == {'archived_targets': 1, 'digest': pin(rotated), 'revision': policy['revision'] + 1}

        if coven is not None:
            output = root / 'rotated trust.json'
            cli = [coven, 'tuf', 'rotate-policy', '--trust', stage / 'trust.json', '--trust-pin', pin(trust),
                   '--policy', stage / 'policy.json', '--out', output, '--', stage / 'target-0', stage / 'target-1']
            environment = {'PATH': '/nonexistent', 'TMPDIR': str(root)}
            accepted = subprocess.run(cli, env=environment, capture_output=True, timeout=30)
            assert (accepted.returncode, accepted.stdout, accepted.stderr) == (0, receipt + b'\n', b''), accepted
            assert output.read_bytes() == rotated
            occupied = subprocess.run(cli, env=environment, capture_output=True, timeout=30)
            assert occupied.returncode and output.read_bytes() == rotated, occupied
            assert not list(root.glob('coven-rotate-policy.*'))

        (stage / 'target-1').write_bytes(b'{"bad":"target"}')
        assert rotate(pin(trust)) == b'refused target\n'
        (stage / 'policy.json').write_bytes(wire(policy))
        assert rotate(pin(trust)) == b'refused revision\n'
        print('Prepared exact native rotated trust and refused an incorrect pin, target, and revision')


if __name__ == '__main__':
    parser = ArgumentParser(description=__doc__)
    parser.add_argument('worker', type=Path)
    parser.add_argument('extractor', type=Path)
    parser.add_argument('aws_lc_library', type=Path)
    parser.add_argument('--coven', type=Path)
    args = parser.parse_args()
    check_rotation(args.worker.resolve(), args.extractor.resolve(), args.aws_lc_library.resolve(),
                   args.coven.resolve() if args.coven else None)
