"""Common launch expectations for the native fixture runners."""
from dataclasses import dataclass


# The Wasm host meters these resources. Native runs get their wall
# deadline from the parent process because the launcher has no timer.
METERING = ('--unmetered', '--fuel=', '--memory-pages=', '--module-bytes=',
            '--input-bytes=', '--output-bytes=')


@dataclass(frozen=True)
class Launch:
    words: tuple
    status: int
    timeout: float

    def arguments(self, fixture, scratch):
        if self.words:
            scratch.mkdir(exist_ok=True)
        return [word.replace('{dir}', str(fixture.parent.resolve())).replace('{scratch}', str(scratch))
                for word in self.words]


def launch(fixture, limit):
    """Read a shared run line once, before expanding per-attempt scratch paths."""
    flags = fixture.with_suffix('.flags')
    words = []
    status = deadline = None
    if flags.exists():
        for line in flags.read_text().splitlines():
            kind, _, value = line.partition(':')
            if kind.strip() == 'status':
                if status is not None or not value.strip().isdecimal() or int(value) > 255:
                    raise ValueError(f'{flags}: expected one exit status from 0 through 255')
                status = int(value)
            if kind.strip() == 'run':
                for word in value.split():
                    if word.startswith('--deadline-ms='):
                        ms = word.partition('=')[2]
                        if deadline is not None or not ms.isdecimal() or int(ms) == 0:
                            raise ValueError(f'{flags}: expected one positive deadline in milliseconds')
                        deadline = int(ms)
                    elif not word.startswith(METERING):
                        words.append(word)
    timeout = limit if deadline is None else min(limit * 1000, deadline) / 1000
    return Launch(tuple(words), status or 0, timeout)
