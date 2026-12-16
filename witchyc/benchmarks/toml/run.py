#!/usr/bin/env python3
"""Time one TOML parse: Witchy against toml-spanner, toml and toml_edit.

    run.py --witchy EXE [--rust rust/target/release/toml-compare] [--go go/toml-go] [--rounds 9] [--seconds 0.3]

EXE is bench.wy built for the native target (`witchyc build bench.wy -o EXE --target=...`);
the Rust program is `cargo build --release` in rust/, the Go one `go build -o toml-go .` in go/
(pelletier/go-toml v2 and BurntSushi/toml, each into a `map[string]any`). Either may be left out. Each input is parsed `count` times in one
process, with `count` chosen so a run takes about `--seconds`. Every round runs each parser
once and its baseline once, one after the other (Witchy's baseline copies the text and does
not parse it; the Rust one reads the file and does not parse it), so drift in the machine's
load falls on all of them alike. The time of a parse is the median over rounds of
(run - baseline) / count. Exclude each Witchy launch's own sandbox setup
from that estimate. Also report the raw launch and baseline medians.
"""
import argparse, os, shutil, statistics, sys, tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from native_timing import launch

p = argparse.ArgumentParser()
p.add_argument('--witchy', required=True); p.add_argument('--rust'); p.add_argument('--go')
p.add_argument('--rounds', type=int, default=9); p.add_argument('--seconds', type=float, default=0.3)
p.add_argument('--inputs', nargs='*', default=['zed', 'zed-lock', 'extask', 'devsm', 'big'])
p.add_argument('--include-sandbox', action='store_true', help='use full launches for older Witchy executables')
a = p.parse_args()
if a.rounds < 1 or a.seconds <= 0:
    p.error("rounds and seconds must be positive")
here = os.path.dirname(os.path.abspath(__file__))
PARSERS = ['witchy'] + (['spanner', 'toml', 'toml_edit'] if a.rust else []) + (['go_pelletier', 'go_ast', 'go_burntsushi'] if a.go else [])
BASIS = 'go_pelletier' if a.go else 'spanner' if a.rust else None

def timed(parser, command):
    sample = launch(command, measure_sandbox=parser == 'witchy' and not a.include_sandbox)
    if not sample.stdout.strip().isdigit():
        raise SystemExit(f'unexpected parser output from {command}: {sample.stdout[:120]!r}')
    return sample

def pair(parser, run, base, control_first=False):
    if control_first:
        control, elapsed = timed(parser, base), timed(parser, run)
    else:
        elapsed, control = timed(parser, run), timed(parser, base)
    seconds = (elapsed.comparison_ms - control.comparison_ms) / 1000
    return seconds, elapsed.launch_ms, control.launch_ms

def commands(parser, source, count, work):
    """The run that parses and the run that does everything but parse."""
    if parser == 'witchy':
        both = []
        for kind in ('parse', 'copy'):
            folder = os.path.join(work, kind); os.makedirs(folder, exist_ok=True)
            shutil.copy(source, os.path.join(folder, 'input.toml'))
            open(os.path.join(folder, 'count'), 'w').write(str(count))
            if kind == 'copy': open(os.path.join(folder, 'copy-only'), 'w').write('')
            both.append([a.witchy, '--output', '--allocator', f'--dir={folder}'])
        return both
    if parser.startswith('go_'):
        return [[a.go, parser[3:], source, str(count)], [a.go, 'none', source, str(count)]]
    return [[a.rust, parser, source, str(count)], [a.rust, 'none', source, str(count)]]

totals = []
print('Witchy parse estimates include sandbox startup.\n' if a.include_sandbox else
      'Witchy parse estimates exclude sandbox startup from both launches.\n')
print('| input | bytes | ' + ' | '.join(PARSERS) + (f' | witchy / {BASIS} |' if BASIS else ' |'))
print('|---|---|' + '---|' * (len(PARSERS) + int(bool(BASIS))))
for name in a.inputs:
    source = os.path.join(here, 'data', name + '.toml')
    work = os.path.realpath(tempfile.mkdtemp(prefix='toml-bench-'))
    plan = {}
    for parser in PARSERS:
        count = 4
        # The first launch of a freshly linked executable can cost more
        # than the entire target interval. Warm both paths before sizing.
        folder = os.path.join(work, parser)
        for command in commands(parser, source, count, folder):
            timed(parser, command)
        while True:  # enough parses for the run to take about `seconds`
            run, base = commands(parser, source, count, folder)
            took, _, _ = pair(parser, run, base)
            if count >= 1 << 24: break
            if took >= a.seconds / 2:
                # Confirm the estimate with the control first.
                took, _, _ = pair(parser, run, base, control_first=True)
                if took >= a.seconds / 2: break
            factor = min(16, max(2, a.seconds / max(took, 1e-4)))
            count = min(1 << 24, int(count * factor))
        plan[parser] = (count, run, base)
    samples = {parser: [] for parser in PARSERS}
    launches = {parser: [] for parser in PARSERS}
    controls = {parser: [] for parser in PARSERS}
    for trial in range(a.rounds):
        for parser in PARSERS:
            count, run, base = plan[parser]
            took, elapsed_ms, control_ms = pair(parser, run, base, control_first=trial % 2)
            samples[parser].append(took / count * 1e6)
            launches[parser].append(elapsed_ms)
            controls[parser].append(control_ms)
    for parser in PARSERS:
        totals.append(f'| {name} | {parser} | {plan[parser][0]} | '
                      f'{statistics.median(launches[parser]):.2f} | {statistics.median(controls[parser]):.2f} |')
    shutil.rmtree(work)
    median = {parser: statistics.median(samples[parser]) for parser in PARSERS}
    cells = ' | '.join(f'{median[p]:.1f} µs' if median[p] > 0 else 'unresolved' for p in PARSERS)
    ratio = ''
    if BASIS:
        ratio = f' {median["witchy"] / median[BASIS]:.2f} |' if min(median["witchy"], median[BASIS]) > 0 else ' — |'
    print(f'| {name} | {os.path.getsize(source)} | {cells} |{ratio}', flush=True)

print('\n| input | parser | parses | launch to exit ms | no-parse control ms |')
print('|---|---|---|---|---|')
print(*totals, sep='\n')
