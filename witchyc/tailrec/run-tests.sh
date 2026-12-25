#!/bin/sh
set -eu
cd "$(dirname "$0")"
lake build witchy-tailrec >/dev/null
./.lake/build/bin/witchy-tailrec
