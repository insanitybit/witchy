"""Place the host's linked macOS crypto library beside the executable."""

import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory


def crypto_library(host, release):
    """The crypto library the host is linked against by `@rpath`, where the build left it."""
    listed = subprocess.run(["otool", "-L", str(host)], capture_output=True, text=True, check=True).stdout
    names = re.findall(r"@rpath/(libaws_lc_fips_[A-Za-z0-9_]+_crypto\.dylib)", listed)
    if len(names) != 1:
        sys.exit(f"{host}: expected one @rpath crypto library in otool -L, found {names}")
    name = names[0]
    # Cargo names a build script's directory `aws-lc-fips-sys-HASH`; MBX `aws-lc-fips-sys/HASH`.
    built = [*release.glob(f"build/aws-lc-fips-sys-*/out/build/artifacts/{name}"),
             *release.glob(f"build/aws-lc-fips-sys/*/out/build/artifacts/{name}")]
    candidates = [path for path in [release / name, *sorted(built)] if path.is_file()]
    if not candidates:
        sys.exit(f"{name}: not in the build ({release}, or build/aws-lc-fips-sys[-/]*/out/build/artifacts/)")
    # Several builds of it (other features, an older build): only if they are one file.
    if len({path.read_bytes() for path in candidates}) != 1:
        sys.exit(f"{name}: the build holds different copies ({', '.join(map(str, candidates))}); use a new target directory")
    return candidates[0]


release = Path(sys.argv[1])
library = crypto_library(release / "witchy-wasmtime-host", release)
destination = release / library.name
if library != destination:
    with TemporaryDirectory(dir=release) as staging:
        staged = Path(staging) / library.name
        shutil.copyfile(library, staged)
        os.replace(staged, destination)
