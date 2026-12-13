#!/bin/sh
set -eu
script_dir=${0%/*}
[ "$script_dir" != "$0" ] || script_dir=.
root=$(CDPATH= cd -- "$script_dir/.." && pwd)
version=4.36.0
if [ -n "${WITCHY_LEAN_BIN:-}" ]; then
    bin=$WITCHY_LEAN_BIN
else
    case "$(uname -sm)" in
        'Darwin arm64')
            platform=darwin_aarch64
            expected=49acada8749ad1343eff1224a3d2510ac61ed53363d37b5e738e8c587e7deabd ;;
        'Linux aarch64')
            platform=linux_aarch64
            expected=35471998152191ef809418ce5bf61f8fc5f209e5e3be05b48bdc4949fdb3e726 ;;
        'Linux x86_64')
            platform=linux
            expected=2b7ab1ed8b92d2e6abfaf41344823b510064dbc9c0260cac73eb496ab2dea6eb ;;
        *) echo 'Set WITCHY_LEAN_BIN to the bin directory of Lean 4.36.0 for this platform.' >&2; exit 1 ;;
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
