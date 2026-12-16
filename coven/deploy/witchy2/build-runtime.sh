#!/bin/bash
# Build a Coven service archive on the trusted build machine.
set -euo pipefail
umask 022

usage() {
    echo "usage: WITCHYC=/path/to/witchyc $0 mirror|publisher|release|ci|review|recovery|private|runner NEW_OUTPUT_DIRECTORY" >&2
    exit 2
}
[[ $# == 2 ]] || usage
case $1 in
    mirror|publisher|release|ci|review|recovery|private|runner) role=$1 ;;
    *) usage ;;
esac
output=$2
deploy=$(cd -- "$(dirname -- "$0")" && pwd -P)
src=$(cd -- "$deploy/../../witchy2" && pwd -P)
compiler=${WITCHYC:-witchyc}
case $(uname -sm) in
    'Linux aarch64') native_target=linux-arm64 ;;
    'Linux x86_64') native_target=linux-x86-64 ;;
    *) echo "build the bundle on its Linux target" >&2; exit 2 ;;
esac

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

pin() {
    local checksum
    checksum=$(hash "$1")
    printf '%s=sha384:%s\n' "$2" "${checksum%% *}"
}

select_private_compiler() {
    compiler=$(realpath -- "$(command -v "$compiler")")
    relay=${WITCHY_LOCAL_RELAY:-$(dirname -- "$compiler")/witchy-local-relay}
    [[ -x "$relay" ]] || { echo 'build witchy-local-relay with t/bootstrap-native or set WITCHY_LOCAL_RELAY' >&2; exit 2; }
}

build_private_ci() {
    local workers
    local -a launchers entries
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
}

build_private_review() {
    local workers
    local -a launchers entries assets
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
}

build_private_recovery() {
    local workers
    local -a entries
    workers="$prefix/libexec/coven-recovery"
    "$src/../../t/build-coven-recovery-native" "$compiler" "$relay" "$workers" /opt/coven/libexec/coven-recovery
    entries=(witchy-local-relay witchy-staging-sqlite staging_backup_archive_native staging_backup_capture_native
             staging_backup_manifest staging-recovery-check staging-recovery-clear)
    chmod 0755 "$workers"
    (cd -- "$workers" && chmod 0755 "${entries[@]}" && chmod 0644 coven-native-staging-recovery &&
        hash "${entries[@]}" coven-native-staging-recovery > WORKERS.sha384)
    pin "$workers/WORKERS.sha384" COVEN_RECOVERY_EXECUTABLES_PIN > "$tree/pins/recovery.env"
    install -m 0755 "$deploy/coven-recovery-native-launch" "$prefix/libexec/"
}

build_private_staging() {
    local workers="$prefix/libexec/coven-staging" entry
    local -a launchers=(coven-native-staging coven-native-review)
    local -a entries=(witchy-local-relay staging_install_native staging_frame_native review_policy_frame_native
                     review_cli_native enrollment_cli_native review-snapshot review-commit)
    local -a sqlite_workers=(staging-schema stage-candidate review-policy-snapshot review-policy-install
                              review-staged-release review-issue-challenge review-receipt review-enrollment-policy
                              review-enrollment-snapshot review-enroll)

    mkdir -p "$prefix/bin" "$workers"
    install -m 0755 "$deploy/coven-private-native-launch" "$prefix/bin/coven"
    install -m 0755 "$relay" "$workers/witchy-local-relay"
    cp -- "$prefix/libexec/coven-review/"{review-snapshot,review-commit} "$workers/"
    for entry in "${launchers[@]}"; do
        install -m 0644 "$src/$entry" "$workers/"
    done
    for entry in staging_install_native staging_frame_native review_policy_frame_native review_cli_native enrollment_cli_native; do
        "$compiler" build "$src/$entry.wy" -o "$workers/$entry" \
            "--target=$native_target" "--manifest=$src/$entry.native.grants.toml"
    done
    "$src/../../t/build-coven-sqlite-workers" "$compiler" "$stage/staging-sqlite" "${sqlite_workers[@]}"
    for entry in "${sqlite_workers[@]}"; do mv -- "$stage/staging-sqlite/$entry" "$workers/"; done
    (cd -- "$workers" && chmod 0755 "${entries[@]}" "${sqlite_workers[@]}" &&
        hash "${entries[@]}" "${sqlite_workers[@]}" "${launchers[@]}" > WORKERS.sha384)
    pin "$workers/WORKERS.sha384" COVEN_STAGING_EXECUTABLES_PIN > "$tree/pins/provision.env"
}

install_native_tls() {
    install -m 0755 "$deploy/coven-tls-prepare" "$prefix/libexec/"
    "$compiler" build "$src/tls_prepare_native.wy" -o "$prefix/libexec/coven-tls-verify" \
        "--target=$native_target" "--manifest=$src/tls-prepare.native.grants.toml"
    "$compiler" build "$src/tls_publish_native.wy" -o "$prefix/libexec/coven-tls-publish" \
        "--target=$native_target" "--manifest=$src/tls-publish.native.grants.toml"
    {
        pin "$prefix/libexec/coven-tls-verify" COVEN_TLS_VERIFY_PIN
        pin "$prefix/libexec/coven-tls-publish" COVEN_TLS_PUBLISH_PIN
    } > "$tree/pins/tls.env"
}

if [[ "$role" == mirror ]]; then
    install -m 0644 "$deploy/coven-mirror.service" "$tree/systemd/coven-mirror.service"
    install -m 0644 "$deploy"/coven-public.{service,socket} "$tree/systemd/"
    install -m 0755 "$deploy/coven-mirror-native-launch" "$prefix/libexec/"
    "$compiler" build "$src/mirror_https.wy" -o "$prefix/libexec/coven-mirror" \
        "--target=$native_target" "--manifest=$src/mirror-https.native.grants.toml"
    "$compiler" build "$src/mirror_tls_check.wy" -o "$prefix/libexec/coven-mirror-tls-check" \
        "--target=$native_target" "--manifest=$src/mirror-tls-check.native.grants.toml"
    "$compiler" build "$src/mirror_check.wy" -o "$prefix/libexec/mirror-check-native" \
        "--target=$native_target" "--manifest=$src/mirror-check.native.grants.toml"
    install -m 0755 "$src/coven-native-mirror-check" "$prefix/libexec/coven-mirror-check"
    pin "$prefix/libexec/mirror-check-native" COVEN_MIRROR_CHECK_EXECUTABLE_PIN > "$tree/pins/probe.env"
    {
        pin "$prefix/libexec/coven-mirror" COVEN_MIRROR_EXECUTABLE_PIN
        pin "$prefix/libexec/coven-mirror-tls-check" COVEN_MIRROR_TLS_CHECK_PIN
    } > "$tree/pins/mirror.env"
    install_native_tls
elif [[ "$role" == ci || "$role" == review || "$role" == recovery || "$role" == private ]]; then
    select_private_compiler
    case "$role" in
        ci) build_private_ci ;;
        review) build_private_review ;;
        recovery) build_private_recovery ;;
        private)
            build_private_ci
            build_private_review
            build_private_recovery
            build_private_staging
            install_native_tls
            ;;
    esac
elif [[ "$role" == runner ]]; then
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
elif [[ "$role" == publisher ]]; then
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
elif [[ "$role" == release ]]; then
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
fi

archive=coven-$role.tar
COPYFILE_DISABLE=1 tar --format=ustar -cf "$stage/$archive" -C "$tree" opt systemd pins
(cd -- "$stage" && hash "$archive" > SHA384SUMS)
mv -- "$stage/$archive" "$stage/SHA384SUMS" "$output/"
printf '%s\n' "$output/$archive"
