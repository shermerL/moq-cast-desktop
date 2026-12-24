#!/bin/bash

set -euo pipefail

script_directory=$(cd "$(dirname "$0")" && pwd)
workflow=${1:-"$script_directory/../../.github/workflows/macos.yml"}

if [[ ! -f "$workflow" ]]; then
    echo "missing macOS workflow: $workflow" >&2
    exit 1
fi

require_text() {
    local expected=$1
    if ! grep -Fq -- "$expected" "$workflow"; then
        echo "macOS workflow is missing: $expected" >&2
        exit 1
    fi
}

reject_pattern() {
    local pattern=$1
    if grep -Eq -- "$pattern" "$workflow"; then
        echo "macOS workflow contains forbidden pattern: $pattern" >&2
        exit 1
    fi
}

require_release_job() {
    local job=$1 runner=$2 target=$3
    local section expected
    section=$(sed -n "/^  $job:$/,/^  [^ ]/p" "$workflow" | sed 's/^[[:space:]]*//')
    for expected in \
        "runs-on: $runner" \
        "RELEASE_TARGET: $target" \
        'rustc -vV | grep -Fx "host: $RELEASE_TARGET"' \
        'bash shared/software-codecs/prepare.sh "$RELEASE_TARGET" "$RUNNER_TEMP/codec-build"' \
        'run: cargo build --locked --release --target "$RELEASE_TARGET"' \
        'MOQCAST_BUILD_IDENTITY: macos-universal2-adhoc' \
        'MOQCAST_PROVENANCE_OUTPUT: target/${{ env.RELEASE_TARGET }}/release/moqcast-build-info.txt' \
        'MOQCAST_SOURCE_COMMIT: ${{ github.sha }}' \
        'name: MoQCast-macOS-binary-${{ env.RELEASE_TARGET }}' \
        '${{ github.workspace }}/mac/target/${{ env.RELEASE_TARGET }}/release/moqcast-macos' \
        '${{ github.workspace }}/mac/target/${{ env.RELEASE_TARGET }}/release/moqcast-build-info.txt'; do
        if ! grep -Fxq -- "$expected" <<< "$section"; then
            echo "macOS workflow job $job is missing: $expected" >&2
            exit 1
        fi
    done
}

require_release_job verify macos-15 aarch64-apple-darwin
require_release_job build-release macos-15-intel x86_64-apple-darwin
require_text "package:"
require_text "needs: [verify, build-release]"
require_text "permissions:"
require_text "contents: read"
require_text 'group: ${{ github.workflow }}-${{ github.ref }}'
require_text "cancel-in-progress: true"
require_text "name: Verify shared diagnostics"
require_text "working-directory: shared/diagnostics"
require_text "name: Verify build provenance generator"
require_text "working-directory: shared/build-provenance"
require_text "name: Check formatting"
require_text "run: cargo fmt --all --check"
require_text "working-directory: linux/vendor/moq-video"
require_text "cargo test --locked --no-default-features --lib -- encode::backend::videotoolbox::tests::h264_"
require_text "name: Run default-feature tests"
require_text "cargo test --locked --all-targets"
require_text "cargo test --locked --no-default-features --features network --lib network::txt"
require_text "name: Run no-default-features contract tests"
require_text "cargo test --locked --no-default-features --lib"
require_text "name: Run default-feature Clippy"
require_text "cargo clippy --locked --all-targets -- -D warnings"
require_text "MoQCast-macOS-binary-aarch64-apple-darwin"
require_text "MoQCast-macOS-binary-x86_64-apple-darwin"
require_text 'path: ${{ runner.temp }}/moqcast-binary/aarch64-apple-darwin'
require_text 'path: ${{ runner.temp }}/moqcast-binary/x86_64-apple-darwin'
require_text "uses: actions/download-artifact@d3f86a106a0bac45b974a628896c90dbdf5c8093"
require_text "uses: actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02"
require_text '"$RUNNER_TEMP/moqcast-binary/aarch64-apple-darwin/moqcast-macos"'
require_text '"$RUNNER_TEMP/moqcast-binary/aarch64-apple-darwin/moqcast-build-info.txt"'
require_text '"$RUNNER_TEMP/moqcast-binary/x86_64-apple-darwin/moqcast-macos"'
require_text '"$RUNNER_TEMP/moqcast-binary/x86_64-apple-darwin/moqcast-build-info.txt"'
require_text "./scripts/package-app.sh"
require_text 'cmp "../shared/vendor/moq-tokio/$license" "$app/Contents/Resources/licenses/moq-tokio-$license.txt"'
require_text "iconutil -c iconset"
require_text 'lipo "$binary" -verify_arch arm64 x86_64'
require_text 'codesign --verify --deep --strict "$app"'
require_text 'shasum -a 256 -c "$(basename "$archive").sha256"'
require_text 'grep -Fxq "dependency_identity=moq-dev/moq@${moq_revision};vendored/moq-video@${moq_revision};vendored/moq-tokio@${moq_revision}+mdns-app-txt" "$build_info"'
reject_pattern 'MoQCast-macOS-binary-\*'
reject_pattern '^[[:space:]]*uses: [^ ]+@v[0-9]'
reject_pattern 'moq-dev/moq@[0-9a-f]{40}'

if ! grep -Eq '^[[:space:]]+name: MoQCast-macOS$' "$workflow"; then
    echo "macOS workflow is missing the final app artifact" >&2
    exit 1
fi
