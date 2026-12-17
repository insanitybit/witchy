#!/bin/sh
set -eu
script_dir=${0%/*}
[ "$script_dir" != "$0" ] || script_dir=.
root=$(CDPATH= cd -- "$script_dir/.." && pwd)
version=4.37.0
if [ -n "${WITCHY_LEAN_BIN:-}" ]; then
    bin=$WITCHY_LEAN_BIN
else
    case "$(uname -sm)" in
        'Darwin arm64')
            platform=darwin_aarch64
            expected=c2873ef9f2c3432ce57ae33a5a177cc5bb3a1e7d566c154ba3af5b85f0c68676 ;;
        'Linux aarch64')
            platform=linux_aarch64
            expected=fa099aaa5180a3fe5ee9765eacab0db88f4c7c510b39fe01d03095643fef0483 ;;
        'Linux x86_64')
            platform=linux
            expected=7b808df6098591a7f3ce1d473e7a6d55043683fc9fb35242db744ce871f25a43 ;;
        *) echo 'Set WITCHY_LEAN_BIN to the bin directory of Lean 4.37.0 for this platform.' >&2; exit 1 ;;
    esac
    package="lean-$version-$platform"
    # One installation per user, shared by every worktree (t/dev-cache-dir).
    tools=$("$root/../t/dev-cache-dir")
    bin="$tools/$package/bin"
    if [ ! -x "$bin/lean" ]; then
        stage=$(mktemp -d "$tools/lean-$version.XXXXXX")
        trap 'rm -rf "$stage"' EXIT
        trap 'exit 1' HUP INT TERM
        archive="$stage/sdk.tar.zst"
        curl -q --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL "https://github.com/leanprover/lean4/releases/download/v$version/$package.tar.zst" -o "$archive" >&2
        case "$platform" in
            darwin_aarch64) sum=$(shasum -a 256 "$archive") ;;
            *) sum=$(sha256sum "$archive") ;;
        esac
        actual=${sum%% *}
        [ "$actual" = "$expected" ] || { echo 'Lean archive checksum mismatch' >&2; exit 1; }
        tar --zstd -xf "$archive" -C "$stage"
        [ -x "$stage/$package/bin/lean" ] || { echo 'Lean archive has no executable bin/lean' >&2; exit 1; }
        mv -n "$stage/$package" "$tools/"
    fi
fi
reported_version=$("$bin/lean" --version)
case "$reported_version" in
    *"version $version,"*) ;;
    *) echo 'Wrong Lean version' >&2; exit 1 ;;
esac
printf '%s\n' "$bin"
