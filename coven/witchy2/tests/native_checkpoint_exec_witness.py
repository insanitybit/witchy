"""Relay the largest history inputs through a native Exec grant."""

import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import monotonic

from native_checkpoint_witness import pin


SOURCE = """import console
import console_bytes
import discard
import exec
import fs
import vec

fn main(exec: Exec, cache: Dir<Write>, input: Console<Read>, out: Console<Write>, allocator: Allocator):
    let Ok(allocated): Vec<U8> = Vec.filled(&allocator, PAYLOAD_SIZE, 0) else Err(code):
        cache.close()
        out.line("allocation failed")
        return
    using var payload: Vec<U8> = move allocated:
        if let Err(reason) = input.read_exact_to_end(payload.as_mut_slice()):
            cache.close()
            out.line("read failed")
            return
        let response = exec.command("history").input(payload.as_slice()).cwd_writable(move cache).deadline_ms(12000).run()
        match move response:
            Ok(run):
                out.print_int(run.code())
                var next = run.raw_out_byte()
                while next < 256:
                    out.print_byte(U8.truncate(next))
                    next = run.raw_out_byte()
                next = run.raw_err_byte()
                while next < 256:
                    out.print_byte(U8.truncate(next))
                    next = run.raw_err_byte()
            Err(TooLarge):
                out.line("too large")
            Err(_):
                out.line("Exec failed")
"""


def check(compiler, fixture, work):
    release = fixture / "cache-2"
    root = (release / "root_history/2.root.json").read_bytes().ljust(512000, b" ")
    stamp = (release / "timestamp.json").read_bytes().ljust(16384, b" ")
    snapshot = (release / "snapshot.json").read_bytes().ljust(2 << 20, b" ")
    version = (1 << 53) - 1
    header = {"root_version": version, "root_size": len(root), "root": pin(root),
              "timestamp_size": len(stamp), "timestamp": pin(stamp),
              "snapshot_size": len(snapshot), "snapshot": pin(snapshot)}
    request = json.dumps(header, sort_keys=True, separators=(",", ":")).encode() + b"\n" + root + stamp + snapshot
    assert len(request) > 2 << 20
    expected = f"{version}\n{pin(root)}\n{len(stamp)}\n".encode() + stamp + snapshot

    def build(source, manifest, output):
        subprocess.run([compiler, "build", source, "-o", output, "--target=native",
                        f"--manifest={manifest}"], check=True, timeout=40)

    coven = Path(__file__).resolve().parents[1]
    tools = work / "bin"
    tools.mkdir()
    build(coven / "tuf_checkpoint_history.wy", coven / "tuf_checkpoint_history.native.grants.toml", tools / "history")
    source = work / "relay.wy"
    source.write_text(SOURCE.replace("PAYLOAD_SIZE", str(len(request))))
    manifest = work / "relay.toml"
    base = f"""[launch]
version = 1

[flags]
cache-dir = {{ type = "path" }}

[dirs]
cache = {{ root = {{ from = "arg", name = "cache-dir" }}, rights = ["Write"], lock-ms = 0 }}

[exec]
exec = {{ dir = {json.dumps(str(tools))}, programs = ["history"] }}

[input]
input = {{ stdin = true }}

[limits]
heap-bytes = 16777216
input-bytes = {len(request)}
exec-bytes = 1024
exec-deadline-ms = 12000
deadline-ms = 20000
"""
    cache = work / "cache"
    cache.mkdir(mode=0o700)
    history = cache / "coven-fetch-history"
    for limit in (None, len(request) - 1, len(request)):
        manifest.write_text(base if limit is None else base + f"exec-request-bytes = {limit}\n")
        relay = work / f"relay-{limit}"
        build(source, manifest, relay)
        start = monotonic()
        result = subprocess.run([relay, "--cache-dir", cache], env={}, input=request,
                                capture_output=True, timeout=22)
        if limit == len(request):
            elapsed = monotonic() - start
            assert (result.returncode, result.stdout, result.stderr) == (0, b"0\nsaved\n", b""), result
            assert history.read_bytes() == expected
            print(f"Native Exec stored the exact checkpoint from a {len(request)}-byte request in {elapsed:.3f} s")
        else:
            assert (result.returncode, result.stdout, result.stderr) == (0, b"too large\n", b""), result
            assert not history.exists()


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: native_checkpoint_exec_witness.py WITCHYC SELECTOR_FIXTURE")
    compiler, fixture = (Path(value).resolve() for value in sys.argv[1:])
    with TemporaryDirectory(prefix="coven-native-checkpoint-exec-") as directory:
        check(compiler, fixture, Path(directory).resolve())
