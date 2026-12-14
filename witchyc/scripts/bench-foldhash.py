"""Measure fixed-seed byte hashing with the canonical native compiler."""
import argparse
import platform
import statistics
import subprocess
import tempfile
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "benchmarks"))
from native_timing import launch

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("witchyc", type=Path)
    parser.add_argument("--include-sandbox", action="store_true",
                        help="use full launches for older Witchy compilers")
    args = parser.parse_args()
    print("Hash estimates include sandbox startup." if args.include_sandbox else
          "Hash estimates exclude sandbox startup from both launches.")
    target = {"Darwin": "macos-arm64", "Linux": "linux-arm64"}[platform.system()]
    source_bytes = "".join(chr(65 + (i * 7 + 11) % 26) for i in range(1025))
    with tempfile.TemporaryDirectory() as tmp:
        for size in (17, 1024):
            binaries = []
            for count in (0, 1_000_000):
                source = Path(tmp) / f"hash{size}_{count}.wy"
                binary = source.with_suffix("")
                source.write_text(f'''import foldhash
fn main(console: Console<Write>):
    let a: &str = "{source_bytes[:size]}"
    let b: &str = "{source_bytes[1:size+1]}"
    let mut total: U64 = 0
    for i in 0..{count}:
        if (i & 1) == 0:
            total = U64.wrapping_add(total, foldhash(a.as_bytes()))
        else:
            total = U64.wrapping_add(total, foldhash(b.as_bytes()))
    console.print_int(total)
''')
                subprocess.run([args.witchyc, "build", source, "-o", binary,
                                f"--target={target}", "--profile=release"], check=True)
                binaries.append(binary)
            samples, launches, controls = [], [], []
            expected = {0: b"0\n"}
            for sample in range(-1, 5):
                durations = {}
                for i in ((0, 1) if sample % 2 == 0 else (1, 0)):
                    durations[i] = launch([binaries[i], "--output"], measure_sandbox=not args.include_sandbox)
                    result = durations[i].stdout
                    if (int(result) == 0) != (i == 0) or result != expected.setdefault(i, result):
                        raise ValueError(f"unexpected hash total {result!r}")
                if sample < 0:
                    continue  # Keep the first launch of both new binaries out of the pairs.
                launches.append(durations[1].launch_ms)
                controls.append(durations[0].launch_ms)
                # Milliseconds for a million hashes equal nanoseconds per hash.
                samples.append(durations[1].comparison_ms - durations[0].comparison_ms)
            estimate = statistics.median(samples)
            per_hash = f"{estimate:.1f} ns/hash" if estimate > 0 else "ns/hash unresolved"
            print(f"{size} bytes, {per_hash}, "
                  f"{statistics.median(launches):.2f} ms launch to exit for 1M hashes, "
                  f"{statistics.median(controls):.2f} ms zero-iteration control")

if __name__ == "__main__":
    main()
