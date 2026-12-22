"""Qualify native repository preparation against a signed generation with large objects."""

from argparse import ArgumentParser
import fcntl
from hashlib import sha384
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import subprocess
from time import monotonic, sleep

from native_extract_witness import exercise
from native_selector_witness import generate

def lay_out(generated, incoming):
    """Put a signed generation where `coven tuf publish` takes it, and return its bundle's path."""
    metadata = incoming / 'metadata'
    metadata.mkdir(parents=True)
    active = generated / 'cache-2'
    for src, repo in (('targets.json','1.targets.json'), ('lib.json','2.lib.json'),
                      ('snapshot.json','2.snapshot.json'), ('timestamp.json','timestamp.json'),
                      ('root_history/2.root.json','2.root.json')):
        (metadata / repo).write_bytes((active / src).read_bytes())
    target = (generated / 'target').read_bytes()
    package = incoming / 'targets' / 'lib'
    package.mkdir(parents=True)
    path = package / (sha384(target).hexdigest() + '.1.0.0.coven')
    path.write_bytes(target)
    return path


def check_preparation(worker, extractor, library, packer=None, committer=None, coven=None):
    with TemporaryDirectory() as temporary:
        root = Path(temporary).resolve()
        exercise(extractor, library, root / 'release')
        generated = root / 'signed'
        generated.mkdir()
        generate(generated, library, root / 'release')
        source = root / 'source'
        source.mkdir(mode=0o700)
        incoming = root / 'incoming'
        active = generated / 'cache-2'
        (source / 'initial-root.json').write_bytes((generated / 'root').read_bytes())
        (source / 'release-trust.json').write_bytes((generated / 'trust').read_bytes())
        target = (generated / 'target').read_bytes()
        published_target = lay_out(generated, incoming)
        package, target_name = published_target.parent, published_target.name
        pins = ['sha384:' + sha384((generated / name).read_bytes()).hexdigest() for name in ('root', 'trust')]
        published = root / 'published'
        published.mkdir()
        published.chmod(0o755)
        identity = published.stat()

        def run(name):
            spool = root / name
            spool.mkdir(mode=0o700)
            done = subprocess.run([worker, '--source', source, '--incoming', incoming, '--published', published,
                                   '--mirror-id', f'{identity.st_dev}:{identity.st_ino}', '--spool', spool, '--', *pins],
                                  env={}, capture_output=True, timeout=30)
            return spool, done

        spool, result = run('accepted')
        assert (result.returncode, result.stderr) == (0, b''), result
        # The baseline of an empty mirror, then the receipt.
        assert result.stdout == b'-\n{"snapshot":2,"targets":1,"timestamp":2}\n', result
        assert (spool / 'targets' / 'lib' / target_name).read_bytes() == target
        snapshot = (active / 'snapshot.json').read_bytes()
        assert len(snapshot) > 1 << 20 and len(target) > 1 << 20
        assert (spool / 'metadata' / '2.snapshot.json').read_bytes() == snapshot
        assert (spool / 'metadata' / 'timestamp.json').read_bytes() == (active / 'timestamp.json').read_bytes()
        if packer and committer:
            check_commit(packer, committer, root, spool)
        if coven:
            check_publish_cli(coven, root, source, incoming, spool, package / target_name)
            (package / target_name).write_bytes(target)
        (package / target_name).write_bytes(b'x' * len(target))
        refused, result = run('refused')
        assert result.returncode == 1 and not result.stdout and result.stderr.startswith(b'coven: '), result
        assert not (refused / 'metadata' / 'timestamp.json').exists(), result
        print('Native publication staged exact multi-megabyte release metadata and refused a corrupt target before staging the timestamp')


def check_commit(packer, committer, root, spool):
    mirror = root / 'public mirror'
    mirror.mkdir()
    mirror.chmod(0o755)
    packed = subprocess.run([packer, '--spool', spool, '--', '-'], env={}, capture_output=True, timeout=30)
    assert not packed.returncode and not packed.stderr, packed
    identity = mirror.stat()
    installed = subprocess.run([committer, '--mirror', mirror, '--mirror-id', f'{identity.st_dev}:{identity.st_ino}'],
                               input=packed.stdout, env={},
                               capture_output=True, timeout=30)
    assert (installed.returncode, installed.stdout, installed.stderr) == (0, b'committed\n', b''), installed
    for source in spool.rglob('*'):
        if source.is_file():
            destination = mirror / source.relative_to(spool)
            assert destination.read_bytes() == source.read_bytes(), destination
            assert destination.stat().st_mode & 0o777 == 0o644
    print('The native mirror committed the exact signed generation with public file permissions')


def check_publish_cli(coven, root, source, incoming, spool, target):
    mirror = root / 'installed public mirror'
    mirror.mkdir(mode=0o755)
    root_file = source / 'initial-root.json'
    trust_file = source / 'release-trust.json'
    command = [coven, 'tuf', 'publish', '--mirror', mirror, '--root', root_file,
               '--root-pin', 'sha384:' + sha384(root_file.read_bytes()).hexdigest(),
               '--trust', trust_file, '--trust-pin', 'sha384:' + sha384(trust_file.read_bytes()).hexdigest()]

    environment = {'PATH': '/nonexistent', 'TMPDIR': str(root)}

    def publish(candidate):
        return subprocess.run([*command, '--incoming', candidate],
                              env=environment, capture_output=True, timeout=60)

    same = publish(mirror)
    assert same.returncode and not same.stdout and not list(mirror.iterdir()), same
    accepted = publish(incoming)
    assert not accepted.returncode and not accepted.stderr, accepted
    assert json.loads(accepted.stdout) == {'snapshot': 2, 'timestamp': 2, 'targets': 1}, accepted
    artifacts = {item.relative_to(spool): item.read_bytes() for item in spool.rglob('*') if item.is_file()}
    assert all((mirror / item).read_bytes() == body for item, body in artifacts.items())
    assert all((mirror / item).stat().st_mode & 0o777 == 0o644 for item in artifacts)
    again = publish(incoming)
    assert (again.returncode, again.stdout, again.stderr) == (0, accepted.stdout, b''), again
    check_cancelled_publish(command, incoming, root, mirror, environment)
    check_replaced_mirror(command, incoming, root, mirror, environment)
    target.write_bytes(b'corrupt')
    corrupt = publish(incoming)
    assert corrupt.returncode and not corrupt.stdout, corrupt
    assert all((mirror / item).read_bytes() == body for item, body in artifacts.items())
    assert not list(root.glob('coven-publish.*')), list(root.iterdir())
    print('Native Coven published signed bytes, preserved them on refusal, and cleaned its work')


def await_preparation(pending, root):
    deadline = monotonic() + 10
    while not list(root.glob('coven-publish.*/spool')):
        assert pending.poll() is None and monotonic() < deadline
        sleep(0.01)


def check_cancelled_publish(command, incoming, root, mirror, environment):
    held = os.open(mirror, os.O_RDONLY | os.O_DIRECTORY)
    timestamp = mirror / 'metadata' / 'timestamp.json'
    previous = timestamp.read_bytes()
    try:
        fcntl.flock(held, fcntl.LOCK_EX)
        with subprocess.Popen([*command, '--incoming', incoming], env=environment,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as pending:
            try:
                await_preparation(pending, root)
                pending.terminate()
                output, error = pending.communicate(timeout=10)
                assert pending.returncode and not output, (output, error)
                assert timestamp.read_bytes() == previous
                assert not list(root.glob('coven-publish.*'))
            finally:
                if pending.poll() is None:
                    pending.kill()
                    pending.communicate(timeout=5)
    finally:
        os.close(held)


def check_replaced_mirror(command, incoming, root, mirror, environment):
    held = os.open(mirror, os.O_RDONLY | os.O_DIRECTORY)
    previous = root / 'original public mirror'
    try:
        fcntl.flock(held, fcntl.LOCK_EX)
        with subprocess.Popen([*command, '--incoming', incoming], env=environment,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as pending:
            try:
                await_preparation(pending, root)
                mirror.rename(previous)
                mirror.mkdir(mode=0o755)
                fcntl.flock(held, fcntl.LOCK_UN)
                output, error = pending.communicate(timeout=15)
                assert pending.returncode and not output and b'DEVICE:INODE' in error, (output, error)
                assert not list(mirror.iterdir())
            finally:
                if pending.poll() is None:
                    pending.kill()
                    pending.communicate(timeout=5)
    finally:
        os.close(held)
        if previous.exists():
            mirror.rmdir()
            previous.rename(mirror)

if __name__ == '__main__':
    parser = ArgumentParser(description=__doc__)
    parser.add_argument('worker', type=Path)
    parser.add_argument('extractor', type=Path)
    parser.add_argument('aws_lc_library', type=Path)
    parser.add_argument('--packer', type=Path)
    parser.add_argument('--committer', type=Path)
    parser.add_argument('--coven', type=Path)
    args = parser.parse_args()
    if (args.packer is None) != (args.committer is None):
        parser.error('--packer and --committer must be given together')
    check_preparation(args.worker.resolve(), args.extractor.resolve(), args.aws_lc_library.resolve(),
                      args.packer.resolve() if args.packer else None,
                      args.committer.resolve() if args.committer else None,
                      args.coven.resolve() if args.coven else None)
