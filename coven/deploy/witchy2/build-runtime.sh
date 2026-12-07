#!/bin/bash
# Build a Coven service archive on the trusted build machine.
set -euo pipefail
umask 022

if [[ $# == 2 && ( "$1" == mirror || "$1" == mirror-native ) ]]; then
    role=mirror-native
    output=$2
elif [[ $# == 2 && ( "$1" == publisher || "$1" == publisher-native ) ]]; then
    role=publisher-native
    output=$2
elif [[ $# == 2 && ( "$1" == release || "$1" == release-native ) ]]; then
    role=release-native
    output=$2
elif [[ $# == 2 && ( "$1" == ci-native || "$1" == review-native || "$1" == recovery-native ) ]]; then
    role=$1
    output=$2
elif [[ $# == 2 && ( "$1" == runner || "$1" == runner-native ) ]]; then
    role=runner-native
    output=$2
elif [[ $# == 3 && ( "$1" == mirror || "$1" == private || "$1" == runner || "$1" == publisher || "$1" == release ) ]]; then
    role=$1
    host=$2
    output=$3
else
    echo "usage: WITCHYC=/path/to/witchyc $0 mirror|publisher|release|ci-native|review-native|recovery-native|runner NEW_OUTPUT_DIRECTORY" >&2
    echo "usage: WITCHYC=/path/to/witchyc $0 mirror|private|runner|publisher|release LINUX_WASMTIME_HOST NEW_OUTPUT_DIRECTORY" >&2
    exit 2
fi
deploy=$(cd -- "$(dirname -- "$0")" && pwd -P)
src=$(cd -- "$deploy/../../witchy2" && pwd -P)
compiler=${WITCHYC:-witchyc}
if [[ "$role" == *-native ]]; then
    case $(uname -sm) in
        'Linux aarch64') native_target=linux-arm64 ;;
        'Linux x86_64') native_target=linux-x86-64 ;;
        *) echo "build the native bundle on its Linux target" >&2; exit 2 ;;
    esac
else
    if [[ ! -f "$host" || ! -x "$host" ]]; then
        echo "supply the executable Linux Witchy Wasmtime host from the matching toolchain" >&2
        exit 2
    fi
    case $(LC_ALL=C file -bL -- "$host") in
        'ELF 64-bit LSB '*aarch64* | 'ELF 64-bit LSB '*x86-64*) ;;
        *) echo "Coven deployment requires a Linux ARM64 or x86-64 ELF host" >&2; exit 2 ;;
    esac
fi

hash() {
    if command -v sha384sum >/dev/null 2>&1; then
        sha384sum "$@"
    else
        shasum -a 384 "$@"
    fi
}

mkdir -- "$output"
output=$(cd -- "$output" && pwd -P)
stage=$(mktemp -d "$output/.build.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
tree="$stage/tree"
prefix="$tree/opt/coven"
mkdir -p "$prefix/libexec" "$tree/systemd" "$tree/pins"
if [[ "$role" != *-native ]]; then
    mkdir -p "$prefix/bin" "$prefix/libexec/coven"
    install -m 0755 "$host" "$prefix/bin/witchy-wasmtime-host"
    install -m 0755 "$src/coven" "$prefix/libexec/coven/coven"
    install -m 0644 "$src"/coven_*.py "$src"/witchy_{compiler,release}.py "$prefix/libexec/coven/"
    ln -s ../libexec/coven/coven "$prefix/bin/coven"
fi

build() {
    local entry=$1 destination=$2 pages=$3 stack=$4
    "$compiler" wasm-caps --policy "$src/$entry.policy" "$src/$entry.wy"
    "$compiler" build "$src/$entry.wy" -o "$destination" \
        --heap-pages="$pages" --stack-bytes="$stack"
    chmod 0644 "$destination"
}

pin() {
    local checksum
    checksum=$(hash "$1")
    printf '%s=sha384:%s\n' "$2" "${checksum%% *}"
}

if [[ "$role" == mirror-native ]]; then
    install -m 0644 "$deploy/coven-mirror-native.service" "$tree/systemd/coven-mirror.service"
    install -m 0644 "$deploy"/coven-public.{service,socket} "$tree/systemd/"
    install -m 0755 "$deploy/coven-mirror-native-launch" "$prefix/libexec/"
    install -m 0755 "$deploy/coven-tls-prepare" "$prefix/libexec/"
    "$compiler" build "$src/mirror_https.wy" -o "$prefix/libexec/coven-mirror" \
        "--target=$native_target" "--manifest=$src/mirror-https.native.grants.toml"
    "$compiler" build "$src/mirror_tls_check.wy" -o "$prefix/libexec/coven-mirror-tls-check" \
        "--target=$native_target" "--manifest=$src/mirror-tls-check.native.grants.toml"
    "$compiler" build "$src/tls_prepare_native.wy" -o "$prefix/libexec/coven-tls-verify" \
        "--target=$native_target" "--manifest=$src/tls-prepare.native.grants.toml"
    "$compiler" build "$src/tls_publish_native.wy" -o "$prefix/libexec/coven-tls-publish" \
        "--target=$native_target" "--manifest=$src/tls-publish.native.grants.toml"
    "$compiler" build "$src/mirror_check.wy" -o "$prefix/libexec/mirror-check-native" \
        "--target=$native_target" "--manifest=$src/mirror-check.native.grants.toml"
    install -m 0755 "$src/coven-native-mirror-check" "$prefix/libexec/coven-mirror-check"
    pin "$prefix/libexec/mirror-check-native" COVEN_MIRROR_CHECK_EXECUTABLE_PIN > "$tree/pins/probe.env"
    {
        pin "$prefix/libexec/coven-mirror" COVEN_MIRROR_EXECUTABLE_PIN
        pin "$prefix/libexec/coven-mirror-tls-check" COVEN_MIRROR_TLS_CHECK_PIN
    } > "$tree/pins/mirror.env"
    {
        pin "$prefix/libexec/coven-tls-verify" COVEN_TLS_VERIFY_PIN
        pin "$prefix/libexec/coven-tls-publish" COVEN_TLS_PUBLISH_PIN
    } > "$tree/pins/tls.env"
elif [[ "$role" == mirror ]]; then
    install -m 0644 "$deploy"/coven-{mirror.service,public.service,public.socket} "$tree/systemd/"
    build mirror_https "$prefix/libexec/coven-mirror.wasm" 9 16384
    build mirror_tls_check "$prefix/libexec/coven-mirror-tls-check.wasm" 48 65536
    build mirror_check "$prefix/libexec/coven-mirror-check.wasm" 48 65536
    pin "$prefix/libexec/coven-mirror-check.wasm" COVEN_MIRROR_CHECK_PIN > "$tree/pins/probe.env"
    {
        pin "$prefix/libexec/coven-mirror.wasm" COVEN_MIRROR_MODULE_PIN
        pin "$prefix/libexec/coven-mirror-tls-check.wasm" COVEN_MIRROR_TLS_CHECK_PIN
    } > "$tree/pins/mirror.env"
elif [[ "$role" == ci-native ]]; then
    compiler=$(realpath -- "$(command -v "$compiler")")
    relay=${WITCHY_LOCAL_RELAY:-$(dirname -- "$compiler")/witchy-local-relay}
    [[ -x "$relay" ]] || { echo 'build witchy-local-relay with t/bootstrap-native or set WITCHY_LOCAL_RELAY' >&2; exit 2; }
    workers="$prefix/libexec/coven-ci"
    "$src/../../t/build-coven-ci-native" "$compiler" "$relay" "$workers"
    chmod 0755 "$workers"
    launchers=(coven-native-ci-serve coven-native-ci-dispatch)
    entries=(witchy-local-relay ci-serve-native ci_configuration_native ci_challenge_native ci_frame_native ci_reply_native
             ci-check-schema ci-stage ci-receipt)
    (cd -- "$workers" && chmod 0755 "${entries[@]}" && chmod 0644 "${launchers[@]}" &&
        hash "${entries[@]}" "${launchers[@]}" > WORKERS.sha384)
    pin "$workers/WORKERS.sha384" COVEN_CI_EXECUTABLES_PIN > "$tree/pins/ci.env"
    install -m 0755 "$deploy/coven-ci-native-launch" "$prefix/libexec/"
    install -m 0644 "$deploy/coven-ci-native.service" "$tree/systemd/coven-ci.service"
    install -m 0644 "$deploy/coven-private-ingress@.service" "$tree/systemd/"
    install -m 0644 "$deploy/coven-private-ingress@ci.socket" "$tree/systemd/"
elif [[ "$role" == review-native ]]; then
    compiler=$(realpath -- "$(command -v "$compiler")")
    relay=${WITCHY_LOCAL_RELAY:-$(dirname -- "$compiler")/witchy-local-relay}
    [[ -x "$relay" ]] || { echo 'build witchy-local-relay with t/bootstrap-native or set WITCHY_LOCAL_RELAY' >&2; exit 2; }
    workers="$prefix/libexec/coven-review"
    "$src/../../t/build-coven-review-native" "$compiler" "$relay" "$workers" /opt/coven/libexec/coven-review
    launchers=(coven-native-review-serve coven-native-review-dispatch)
    entries=(witchy-local-relay review-serve-native review_service_configuration_native review_browser_request_native
             review_comparison_native review_checkpoint_native tuf_review_baseline review-challenge-policy review-provenance-schema
             review-read-challenge review-inspection-snapshot review-legacy-inspection-snapshot review-inspect review-snapshot review-commit)
    assets=(review-web/review.mjs review-web/review.css review-web/enroll.mjs)
    chmod 0755 "$workers" "$workers/review-web"
    (cd -- "$workers" && chmod 0755 "${entries[@]}" && chmod 0644 "${launchers[@]}" "${assets[@]}" &&
        hash "${entries[@]}" "${launchers[@]}" "${assets[@]}" > WORKERS.sha384)
    pin "$workers/WORKERS.sha384" COVEN_REVIEW_EXECUTABLES_PIN > "$tree/pins/review.env"
    install -m 0755 "$deploy/coven-review-native-launch" "$prefix/libexec/"
    install -m 0644 "$deploy/coven-review-native.service" "$tree/systemd/coven-review.service"
    install -m 0644 "$deploy/coven-private-ingress@.service" "$tree/systemd/"
    install -m 0644 "$deploy/coven-private-ingress@review.socket" "$tree/systemd/"
elif [[ "$role" == recovery-native ]]; then
    compiler=$(realpath -- "$(command -v "$compiler")")
    relay=${WITCHY_LOCAL_RELAY:-$(dirname -- "$compiler")/witchy-local-relay}
    [[ -x "$relay" ]] || { echo 'build witchy-local-relay with t/bootstrap-native or set WITCHY_LOCAL_RELAY' >&2; exit 2; }
    workers="$prefix/libexec/coven-recovery"
    "$src/../../t/build-coven-recovery-native" "$compiler" "$relay" "$workers" /opt/coven/libexec/coven-recovery
    entries=(witchy-local-relay witchy-staging-sqlite staging_backup_archive_native staging_backup_capture_native
             staging_backup_manifest staging-recovery-check staging-recovery-clear)
    chmod 0755 "$workers"
    (cd -- "$workers" && chmod 0755 "${entries[@]}" && chmod 0644 coven-native-staging-recovery &&
        hash "${entries[@]}" coven-native-staging-recovery > WORKERS.sha384)
    pin "$workers/WORKERS.sha384" COVEN_RECOVERY_EXECUTABLES_PIN > "$tree/pins/recovery.env"
    install -m 0755 "$deploy/coven-recovery-native-launch" "$prefix/libexec/"
elif [[ "$role" == private ]]; then
    install -m 0644 "$deploy"/coven-{ci.service,review.service,private-ingress@.service,private-ingress@ci.socket,private-ingress@review.socket} "$tree/systemd/"
    mkdir -p "$prefix/libexec/coven/release_web" "$prefix/libexec/coven-private"
    install -m 0644 "$src"/release_web/*.{mjs,css} "$prefix/libexec/coven/release_web/"
    modules="$prefix/libexec/coven-private"
    build ci_https "$modules/ci-https.wasm" 32 65536
    build ci_identity "$modules/ci-identity.wasm" 128 65536
    build ci_commit "$modules/ci-commit.wasm" 128 65536
    build review_https "$modules/review.wasm" 352 65536
    build review_read_challenge "$modules/review-challenge.wasm" 128 65536
    build review_inspect "$modules/review-inspect.wasm" 64 65536
    build review_commit "$modules/review-commit.wasm" 64 65536
    build tuf_review_baseline "$modules/review-baseline.wasm" 448 65536
    build staging_schema "$modules/staging-schema.wasm" 4 32768
    build review_set_policy "$modules/review-set-policy.wasm" 128 65536
    build staging_backup_manifest "$modules/staging-backup-manifest.wasm" 16 32768
    build staging_recovery "$modules/staging-recovery.wasm" 4 32768
    {
        pin "$modules/ci-https.wasm" COVEN_CI_LISTENER_PIN
        pin "$modules/ci-identity.wasm" COVEN_CI_IDENTITY_PIN
        pin "$modules/ci-commit.wasm" COVEN_CI_STORAGE_PIN
    } > "$tree/pins/ci.env"
    {
        pin "$modules/review.wasm" COVEN_REVIEW_LISTENER_PIN
        pin "$modules/review-challenge.wasm" COVEN_REVIEW_CHALLENGE_PIN
        pin "$modules/review-inspect.wasm" COVEN_REVIEW_INSPECT_PIN
        pin "$modules/review-commit.wasm" COVEN_REVIEW_COMMIT_PIN
        pin "$modules/review-baseline.wasm" COVEN_REVIEW_BASELINE_PIN
    } > "$tree/pins/review.env"
    {
        pin "$modules/staging-schema.wasm" COVEN_STAGING_SCHEMA_PIN
        pin "$modules/review-set-policy.wasm" COVEN_REVIEW_POLICY_MODULE_PIN
    } > "$tree/pins/provision.env"
    {
        pin "$modules/staging-backup-manifest.wasm" COVEN_STAGING_BACKUP_MANIFEST_PIN
        pin "$modules/staging-recovery.wasm" COVEN_STAGING_RECOVERY_PIN
    } > "$tree/pins/recovery.env"
elif [[ "$role" == runner-native ]]; then
    workers="$prefix/libexec/coven-runner"
    mkdir -p "$prefix/bin" "$workers"
    install -m 0755 "$deploy/coven-runner-native-launch" "$prefix/bin/coven"
    launchers=(coven-native-launch coven-native-pack coven-native-ci)
    for entry in "${launchers[@]}"; do
        install -m 0644 "$src/$entry" "$workers/"
    done
    for entry in pack_release_native ci_ca_native; do
        "$compiler" build "$src/$entry.wy" -o "$workers/$entry" \
            "--target=$native_target" "--manifest=$src/$entry.native.grants.toml"
    done
    for entry in ci-sign ci-post; do
        "$compiler" wasm-caps --policy "$src/${entry/-/_}.policy" "$src/${entry/-/_}.wy"
        "$compiler" build "$src/${entry/-/_}.wy" -o "$workers/$entry-native" \
            "--target=$native_target" "--manifest=$src/$entry.native.grants.toml"
    done
    sed 's|{ from = "home", path = ".local/witchy/bin" }|"/opt/coven/libexec/coven-runner"|' \
        "$src/coven_ci_native.native.grants.toml" > "$stage/runner.grants.toml"
    "$compiler" build "$src/coven_ci_native.wy" -o "$workers/coven_ci_native" \
        "--target=$native_target" "--manifest=$stage/runner.grants.toml"
    entries=(pack_release_native ci_ca_native ci-sign-native ci-post-native coven_ci_native)
    (cd -- "$workers" && chmod 0755 "${entries[@]}" && hash "${launchers[@]}" "${entries[@]}" > WORKERS.sha384)
    pin "$workers/WORKERS.sha384" COVEN_CI_RUNNER_EXECUTABLES_PIN > "$tree/pins/runner.env"
elif [[ "$role" == runner ]]; then
    modules="$prefix/libexec/coven-runner"
    mkdir -p "$modules"
    build ci_sign "$modules/ci-sign.wasm" 32 65536
    build ci_post "$modules/ci-post.wasm" 48 65536
    {
        pin "$modules/ci-sign.wasm" COVEN_CI_SIGNER_PIN
        pin "$modules/ci-post.wasm" COVEN_CI_TRANSPORT_PIN
    } > "$tree/pins/runner.env"
elif [[ "$role" == publisher-native ]]; then
    workers="$prefix/libexec/coven-publisher"
    mkdir -p "$prefix/bin" "$workers"
    install -m 0755 "$deploy/coven-publisher-native-launch" "$prefix/bin/coven"
    install -m 0644 "$src/coven-native-publish" "$workers/"
    for entry in tuf_delegate_capture_native tuf_prepare_repository_native \
        tuf_pack_repository_commit tuf_commit_repository; do
        "$compiler" build "$src/$entry.wy" -o "$workers/$entry" \
            "--target=$native_target" "--manifest=$src/$entry.native.grants.toml"
    done
    {
        pin "$workers/tuf_delegate_capture_native" COVEN_TUF_CAPTURE_EXECUTABLE_PIN
        pin "$workers/tuf_prepare_repository_native" COVEN_TUF_PREPARE_EXECUTABLE_PIN
        pin "$workers/tuf_pack_repository_commit" COVEN_TUF_PACK_EXECUTABLE_PIN
        pin "$workers/tuf_commit_repository" COVEN_TUF_COMMIT_EXECUTABLE_PIN
    } > "$tree/pins/publisher.env"
elif [[ "$role" == publisher ]]; then
    modules="$prefix/libexec/coven-publisher"
    mkdir -p "$modules"
    build tuf_prepare_repository "$modules/tuf-prepare-repository.wasm" 256 65536
    pin "$modules/tuf-prepare-repository.wasm" COVEN_TUF_PUBLICATION_PIN > "$tree/pins/publisher.env"
elif [[ "$role" == release-native ]]; then
    workers="$prefix/libexec/coven-release"
    mkdir -p "$prefix/bin" "$workers"
    install -m 0755 "$deploy/coven-release-native-launch" "$prefix/bin/coven"
    launchers=(coven-native-launch coven-native-seal coven-native-authorize coven-native-rotate-policy)
    for entry in "${launchers[@]}"; do
        install -m 0644 "$src/$entry" "$workers/"
    done
    entries=(tuf_publisher_sign_native tuf_witness_seal tuf_seal_capture_native tuf_seal_records_native
             tuf_delegate_capture_native tuf_delegate_records_native tuf_delegate_prepare tuf_delegate_sign
             tuf_delegate_finalize_native tuf_rotate_policy tuf_rotate_publish_native)
    for entry in "${entries[@]}"; do
        "$compiler" build "$src/$entry.wy" -o "$workers/$entry" \
            "--target=$native_target" "--manifest=$src/$entry.native.grants.toml"
    done
    "$src/../../t/build-coven-sqlite-workers" "$compiler" "$stage/sqlite" tuf-seal-snapshot tuf-seal-publish
    mv -- "$stage/sqlite/tuf-seal-snapshot" "$stage/sqlite/tuf-seal-publish" "$workers/"
    (cd -- "$workers" && hash "${launchers[@]}" "${entries[@]}" tuf-seal-snapshot tuf-seal-publish > WORKERS.sha384)
    pin "$workers/WORKERS.sha384" COVEN_RELEASE_EXECUTABLES_PIN > "$tree/pins/release.env"
else
    modules="$prefix/libexec/coven-release"
    mkdir -p "$modules"
    build tuf_publisher_sign "$modules/publisher-sign.wasm" 96 65536
    build tuf_witness_seal "$modules/witness-seal.wasm" 256 65536
    build tuf_seal_snapshot "$modules/seal-snapshot.wasm" 64 65536
    build tuf_delegate_prepare "$modules/delegate-prepare.wasm" 448 65536
    build tuf_delegate_sign "$modules/delegate-sign.wasm" 448 65536
    build tuf_delegate_finalize "$modules/delegate-finalize.wasm" 448 65536
    build tuf_rotate_policy "$modules/rotate-policy.wasm" 256 65536
    {
        pin "$modules/publisher-sign.wasm" COVEN_TUF_PUBLISHER_SIGN_PIN
        pin "$modules/witness-seal.wasm" COVEN_TUF_WITNESS_SEAL_PIN
        pin "$modules/seal-snapshot.wasm" COVEN_TUF_SEAL_SNAPSHOT_PIN
        pin "$modules/delegate-prepare.wasm" COVEN_TUF_DELEGATE_PREPARE_PIN
        pin "$modules/delegate-sign.wasm" COVEN_TUF_DELEGATE_SIGN_PIN
        pin "$modules/delegate-finalize.wasm" COVEN_TUF_DELEGATE_FINALIZE_PIN
        pin "$modules/rotate-policy.wasm" COVEN_TUF_ROTATE_POLICY_PIN
    } > "$tree/pins/release.env"
fi

if [[ "$role" == mirror || "$role" == private ]]; then
    build tls_prepare "$prefix/libexec/coven-tls-prepare.wasm" 48 65536
    pin "$prefix/libexec/coven-tls-prepare.wasm" COVEN_TLS_PREPARE_PIN > "$tree/pins/tls.env"
fi

archive="coven-$role.tar"
COPYFILE_DISABLE=1 tar --format=ustar -cf "$stage/$archive" -C "$tree" opt systemd pins
(cd -- "$stage" && hash "$archive" > SHA384SUMS)
mv -- "$stage/$archive" "$stage/SHA384SUMS" "$output/"
printf '%s\n' "$output/$archive"
