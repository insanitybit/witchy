#!/bin/sh
# The AWS-LC FIPS module (aws-lc-fips-sys 0.14.4) for Linux aarch64, built offline from the
# crate's sources in the local Cargo cache. Use an ARM64 build image with Rust,
# MBX, CMake, a C compiler, Perl, and Go. One job bounds memory use during delocation.
#
#   docker run --rm --network none --entrypoint sh -v ~/.cargo/registry:/registry:ro \
#     -v TESTS:/qualification:ro -v WORK:/lc "$linux_build_image" /qualification/build-aws-lc.sh
#
# The archive is .../out/build/artifacts/libaws_lc_fips_0_14_4_crypto.a and the headers .../out/include:
# copy them to PREFIX/lib and PREFIX/include and build witchyc with WITCHY_NATIVE_AWS_LC_ROOT=PREFIX.
set -e
export CARGO_HOME=/cargo GOCACHE=/tmp/gocache GOFLAGS=-mod=mod GOTOOLCHAIN=local GOPROXY=off CARGO_TARGET_DIR=/lc/target
mkdir -p /cargo && ln -sfn /registry /cargo/registry
go version; cmake --version | head -1; gcc --version | head -1
fixtures=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
mkdir -p /lc/proj/src
cp "$fixtures/aws-lc-probe.toml" /lc/proj/Cargo.toml
cp "$fixtures/aws-lc-probe.lock" /lc/proj/Cargo.lock
printf 'fn main() {}\n' > /lc/proj/src/main.rs
cd /lc/proj
CMAKE_BUILD_PARALLEL_LEVEL=1 GOMAXPROCS=1 GOGC=25 mbx build --release --locked --offline -j 1
archive=$(find -L "$CARGO_TARGET_DIR" -name 'libaws_lc_fips_0_14_4_crypto.a' -print -quit)
test -n "$archive"
printf '%s\n' "$archive"
