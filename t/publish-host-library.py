"""Place the host's linked macOS crypto library beside the executable."""

import os
from pathlib import Path
import shutil
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "grimoire"))
from install import InstallError, crypto_library


release = Path(sys.argv[1])
try:
    library = crypto_library(release / "witchy-wasmtime-host", release)
except InstallError as error:
    sys.exit(str(error))

destination = release / library.name
if library != destination:
    with TemporaryDirectory(dir=release) as staging:
        staged = Path(staging) / library.name
        shutil.copyfile(library, staged)
        os.replace(staged, destination)
