"""Qualify native repository preparation against a signed generation with large objects."""

from argparse import ArgumentParser
from pathlib import Path
from tempfile import TemporaryDirectory
from hashlib import sha384
import subprocess

from native_extract_witness import exercise
from native_selector_witness import generate

def check_preparation(worker, extractor, library):
    with TemporaryDirectory() as temporary:
        root = Path(temporary).resolve()
        exercise(extractor, library, root / 'release')
        generated = root / 'signed'
        generated.mkdir()
        generate(generated, library, root / 'release')
        source = root / 'source'
        source.mkdir(mode=0o700)
        (source / 'published').mkdir()
        incoming = source / 'incoming'
        metadata = incoming / 'metadata'
        metadata.mkdir(parents=True)
        active = generated / 'cache-2'
        for src, repo in (('targets.json','1.targets.json'), ('lib.json','2.lib.json'),
                          ('snapshot.json','2.snapshot.json'), ('timestamp.json','timestamp.json'),
                          ('root_history/2.root.json','2.root.json')):
            (metadata / repo).write_bytes((active / src).read_bytes())
        (source / 'initial-root.json').write_bytes((generated / 'root').read_bytes())
        (source / 'release-trust.json').write_bytes((generated / 'trust').read_bytes())
        target = (generated / 'target').read_bytes()
        target_name = sha384(target).hexdigest() + '.1.0.0.coven'
        package = incoming / 'targets' / 'lib'
        package.mkdir(parents=True)
        (package / target_name).write_bytes(target)
        pins = sha384((generated / 'root').read_bytes()).digest() + sha384((generated / 'trust').read_bytes()).digest()

        def run(name):
            spool = root / name
            spool.mkdir(mode=0o700)
            done = subprocess.run([worker, '--source', source, '--spool', spool], input=pins,
                                  env={}, capture_output=True, timeout=30)
            assert not done.returncode and not done.stderr, done
            return spool, done.stdout

        spool, result = run('accepted')
        assert result == b'verified 2 2 1\n', result
        assert (spool / 'targets' / 'lib' / target_name).read_bytes() == target
        snapshot = (active / 'snapshot.json').read_bytes()
        assert len(snapshot) > 1 << 20 and len(target) > 1 << 20
        assert (spool / 'metadata' / '2.snapshot.json').read_bytes() == snapshot
        assert (spool / 'metadata' / 'timestamp.json').read_bytes() == (active / 'timestamp.json').read_bytes()
        (package / target_name).write_bytes(b'x' * len(target))
        refused, result = run('refused')
        assert result.startswith(b'refused: ') and not (refused / 'metadata' / 'timestamp.json').exists(), result
        print('Native publication staged exact multi-megabyte release metadata and refused a corrupt target before staging the timestamp')


if __name__ == '__main__':
    parser = ArgumentParser(description=__doc__)
    parser.add_argument('worker', type=Path)
    parser.add_argument('extractor', type=Path)
    parser.add_argument('aws_lc_library', type=Path)
    args = parser.parse_args()
    check_preparation(args.worker.resolve(), args.extractor.resolve(), args.aws_lc_library.resolve())
