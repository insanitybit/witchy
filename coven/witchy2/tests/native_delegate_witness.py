"""Qualify native delegated TUF workers against a witnessed release and two independent keys."""

from argparse import ArgumentParser
from base64 import b64encode
from datetime import datetime, timedelta, timezone
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from textwrap import fill
import time

from native_extract_witness import SigningOracle, exercise, pin, wire

def check_delegation(workers, extractor, library, coven):
    with TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        export = root / 'fixture'
        stage = root / 'stage'
        stage.mkdir(mode=0o700)
        exercise(extractor, library, export, coven=coven)
        trust = (export / 'request').read_bytes().split(b'\n', 1)[1]
        target = (export / 'target').read_bytes()
        target_pin = pin(target)[7:]
        (stage / ('target-' + target_pin)).write_bytes(target)
        (stage / 'bundles.txt').write_text(target_pin + '\n')
        (stage / 'trust.json').write_bytes(trust)
        oracle = SigningOracle(library)
        seeds = {}
        keys = {}
        for n in range(2):
            seed = os.urandom(32)
            key, public = oracle.key(seed)
            oracle.free(key)
            der = bytes.fromhex('30820a32300b060960864801650304031303820a2100') + public
            pem = '-----BEGIN PUBLIC KEY-----\n' + fill(b64encode(der).decode(), width=64) + '\n-----END PUBLIC KEY-----\n'
            metadata = {'keytype': 'ml-dsa', 'scheme': 'ml-dsa-87/1', 'keyval': {'public': pem}}
            # TUF canonical JSON includes literal newlines inside the PEM string when hashing the key ID.
            key_id = sha256(wire(metadata).replace(b"\\n", b"\n")).hexdigest()
            keys[key_id] = metadata
            path = root / ('seed' + str(n))
            with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'wb') as file:
                file.write(seed)
            seeds[key_id] = path
        parent = wire({'signatures': [], 'signed': {'_type': 'targets', 'version': 1, 'spec_version': '1.0.31',
            'expires': (datetime.now(timezone.utc) + timedelta(days=2)).strftime('%Y-%m-%dT%H:%M:%SZ'), 'targets': {},
            'delegations': {'keys': keys, 'roles': [{'name': 'lib', 'keyids': sorted(keys), 'threshold': 2,
                'terminating': True, 'paths': ['lib/*']}]}}})
        (stage / 'parent.json').write_bytes(parent)
        request = {'role': 'lib', 'parent_pin': pin(parent), 'trust_pin': pin(trust)}
        def run(worker, params, *flags):
            (stage / 'request.json').write_bytes(wire(params))
            result = subprocess.run([workers / ('tuf_delegate_' + worker), '--stage', stage, *flags],
                                    env={}, capture_output=True, timeout=15)
            assert result.returncode == 0 and not result.stderr, result
            return result.stdout
        assert run('prepare', dict(request, count=1, version=1, valid_days=1, parent_pin=pin(b'other parent'))) == b'refused pin\n'
        prepared = run('prepare', dict(request, count=1, version=1, valid_days=1))
        assert prepared.startswith(b'prepared\n'), prepared[:100]
        unsigned = prepared.split(b'\n', 1)[1]
        (stage / 'unsigned.json').write_bytes(unsigned)
        signatures = []
        for expected, seed in sorted(seeds.items()):
            signed = run('sign', request, '--key', seed).splitlines()
            assert len(signed) == 2, signed
            key, signature = signed
            assert key.decode() == expected and len(signature) == 9254, (key, signature[:20])
            signatures.append({'keyid': expected, 'sig': signature.decode()})
        (stage / 'request.json').write_bytes(wire({'role': 'lib', 'parent_pin': pin(parent)}))
        (stage / 'signatures.json').write_bytes(wire(signatures[:1]))
        finalized = root / 'finalized.json'
        def finalize():
            return subprocess.run([workers / 'tuf_delegate_finalize_native', '--stage', stage, '--out', finalized],
                                  env={}, capture_output=True, timeout=15)
        refused = finalize()
        assert refused.returncode == 2 and not refused.stdout and b'threshold not met' in refused.stderr, refused
        assert not finalized.exists()
        (stage / 'signatures.json').write_bytes(wire(signatures))
        approved = finalize()
        assert (approved.returncode, approved.stdout, approved.stderr) == (0, b'', b''), approved
        wanted = wire({'signed': json.loads(unsigned)['signed'], 'signatures': signatures})
        assert finalized.read_bytes() == wanted
        listed = json.loads(wanted)['signed']['targets']['lib/1.0.0.coven']
        assert listed['length'] == len(target) and listed['hashes'] == {'sha384': target_pin}, listed
        if coven:
            check_authorize_cli(coven, root, target, parent, trust, seeds, json.loads(wanted)['signed'])
        print('Prepared, signed and finalized the exact native delegated metadata with two independent signing keys')


def check_authorize_cli(coven, root, target, parent, trust, seeds, expected):
    bundle = root / 'witnessed release.coven'
    parent_file = root / 'parent metadata.json'
    trust_file = root / 'release trust.json'
    output = root / 'delegated metadata.json'
    for path, data in ((bundle, target), (parent_file, parent), (trust_file, trust)):
        path.write_bytes(data)
    command = [coven, 'tuf', 'authorize', '--role=lib', '--parent', parent_file, '--trust', trust_file,
               '--trust-pin', pin(trust), '--version', '1', '--valid-days', '1', '--out', output]
    keys = [seeds[key] for key in sorted(seeds, reverse=True)]

    environment = {'PATH': '/nonexistent', 'TMPDIR': str(root)}

    def invocation(parent_pin, keys, bundles):
        flags = [arg for seed in keys for arg in ('--key', seed)]
        return [*command, '--parent-pin', parent_pin, *flags, '--', *bundles]

    def run(parent_pin, keys, *bundles):
        return subprocess.run(invocation(parent_pin, keys, bundles), env=environment, capture_output=True, timeout=30)

    for parent_pin, selected_keys, bundles in ((pin(parent), keys[:1], (bundle,)),
                                               (pin(parent), [keys[0]] * 2, (bundle,)),
                                               (pin(parent), keys, (bundle, bundle)),
                                               (pin(b'other parent'), keys, (bundle,))):
        refused = run(parent_pin, selected_keys, *bundles)
        assert refused.returncode and not refused.stdout and not output.exists(), refused
    accepted = run(pin(parent), keys, bundle)
    assert (accepted.returncode, accepted.stdout, accepted.stderr) == (0, b'', b''), accepted
    document = output.read_bytes()
    metadata = json.loads(document)
    assert [signature['keyid'] for signature in metadata['signatures']] == sorted(seeds)
    assert wire(metadata) == document
    assert {k: v for k, v in metadata['signed'].items() if k != 'expires'} == {
        k: v for k, v in expected.items() if k != 'expires'
    }, metadata
    occupied = run(pin(parent), keys, bundle)
    assert occupied.returncode and output.read_bytes() == document, occupied

    with subprocess.Popen(invocation(pin(parent), keys, [bundle] * 32), env=environment,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as pending:
        try:
            deadline = time.monotonic() + 5
            while not list(root.glob('coven-authorize.*/parent.json')):
                assert pending.poll() is None and time.monotonic() < deadline
                time.sleep(0.005)
            pending.terminate()
            pending.communicate(timeout=5)
            assert pending.returncode and output.read_bytes() == document
        finally:
            if pending.poll() is None:
                pending.kill()
                pending.communicate(timeout=5)
    assert not list(root.glob('coven-authorize.*')), list(root.iterdir())


if __name__ == '__main__':
    parser = ArgumentParser(description=__doc__)
    parser.add_argument('workers', type=Path)
    parser.add_argument('extractor', type=Path)
    parser.add_argument('aws_lc_library', type=Path)
    parser.add_argument('--coven', type=Path)
    args = parser.parse_args()
    check_delegation(args.workers.resolve(), args.extractor.resolve(), args.aws_lc_library.resolve(),
                     args.coven.resolve() if args.coven else None)
