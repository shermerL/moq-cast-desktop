#!/usr/bin/env bash
# Build target-specific archives outside the checkout. Source env.sh before invoking Cargo.
set -euo pipefail
target=${1:?pass a Rust target triple}
cache=${2:?pass a build cache directory}
mkdir -p "$cache"
cache=$(cd "$cache" && pwd)
work="$cache/$target"
prefix="$work/install"
mkdir -p "$work"
fetch() {
    local name=$1 url=$2 digest=$3
    local archive="$cache/$name.tar.gz"
    if [[ ! -f "$archive" ]]; then
        local temporary
        temporary=$(mktemp "$cache/download-XXXXXXXX")
        curl --fail --location --silent --show-error "$url" -o "$temporary"
        mv "$temporary" "$archive"
    fi
    if command -v sha256sum >/dev/null; then
        echo "$digest  $archive" | sha256sum -c -
    else
        echo "$digest  $archive" | shasum -a 256 -c -
    fi
    if [[ ! -d "$work/$name" ]]; then tar -xzf "$archive" -C "$work"; fi
}

fetch libaom-3.14.1 https://storage.googleapis.com/aom-releases/libaom-3.14.1.tar.gz 44bf90dbd23e734d50e70a8c41c285193922938bd0d3bc2ee56764d181d55ef5
fetch libvpx-1.16.0 https://codeload.github.com/webmproject/libvpx/tar.gz/refs/tags/v1.16.0 7a479a3c66b9f5d5542a4c6a1b7d3768a983b1e5c14c60a9396edc9b649e015c
aom="$work/libaom-3.14.1"
vpx="$work/libvpx-1.16.0"
cmake_args=(-DCMAKE_BUILD_TYPE=Release)
vpx_args=(--enable-pic)
case "$target" in
    aarch64-apple-darwin|x86_64-apple-darwin)
        arch=${target%%-*}
        [[ $arch != aarch64 ]] || arch=arm64
        cmake_args+=("-DCMAKE_TOOLCHAIN_FILE=$aom/cmake/toolchains/$arch-macos.cmake" -DCMAKE_OSX_DEPLOYMENT_TARGET=14.2)
        export MACOSX_DEPLOYMENT_TARGET=14.2
        vpx_target="$arch-darwin24-gcc"
        [[ $arch != x86_64 ]] || vpx_args+=(--as=nasm)
        ;;
    x86_64-unknown-linux-gnu)
        vpx_target=x86_64-linux-gcc
        vpx_args+=(--as=nasm)
        ;;
    x86_64-pc-windows-msvc)
        cmake_args+=(-A x64 -DCMAKE_POLICY_DEFAULT_CMP0091=NEW -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL)
        vpx_target=x86_64-win64-vs17
        vpx_args+=(--as=nasm)
        ;;
    *) echo "unsupported desktop codec target $target" >&2; exit 1 ;;
esac

cmake -S "$aom" -B "$work/aom-build" "${cmake_args[@]}" \
    -DBUILD_SHARED_LIBS=OFF -DCONFIG_AV1_HIGHBITDEPTH=0 \
    -DENABLE_DOCS=OFF -DENABLE_EXAMPLES=OFF -DENABLE_TESTS=OFF -DENABLE_TOOLS=OFF \
    "-DCMAKE_INSTALL_PREFIX=$prefix"
cmake --build "$work/aom-build" --config Release --target aom --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-4}"
mkdir -p "$prefix/lib" "$prefix/include/aom" "$work/vpx-build"
cp "$aom"/aom/*.h "$prefix/include/aom/"
if [[ $target == *-msvc ]]; then
    cp "$work/aom-build/Release/aom.lib" "$prefix/lib/aom.lib"
else
    cp "$work/aom-build/libaom.a" "$prefix/lib/libaom.a"
fi
(
    cd "$work/vpx-build"
    "$vpx/configure" --target="$vpx_target" "${vpx_args[@]}" --prefix="$prefix" \
        --disable-shared --disable-examples --disable-tools --disable-docs \
        --disable-unit-tests --disable-webm-io --disable-libyuv
    if [[ $target == *-msvc ]]; then
        # The default solution build also compiles Debug and the standalone rate-control library.
        make NO_LAUNCH_DEVENV=1
        msbuild.exe vpx.sln -t:vpx -p:Configuration=Release -p:Platform=x64
        mkdir -p "$prefix/include/vpx"
        cp "$vpx"/vpx/*.h "$prefix/include/vpx/"
        cp x64/Release/vpxmd.lib "$prefix/lib/vpx.lib"
    else
        make -j"${CMAKE_BUILD_PARALLEL_LEVEL:-4}"
        make install
    fi
)
if [[ $target == *-msvc ]]; then prefix=$(cygpath -am "$prefix"); fi
{
    printf 'export MOQCAST_CODEC_PREFIX=%q\n' "$prefix"
    printf 'export VPX_LIB_DIR=%q\n' "$prefix/lib"
    echo 'export VPX_VERSION=1.16.0 VPX_STATIC=1'
} > "$work/env.sh"
if [[ -n ${GITHUB_ENV:-} ]]; then
    printf 'MOQCAST_CODEC_PREFIX=%s\nVPX_LIB_DIR=%s/lib\nVPX_STATIC=1\nVPX_VERSION=1.16.0\n' \
        "$prefix" "$prefix" >> "$GITHUB_ENV"
fi
echo "Source $work/env.sh for local Cargo builds."
