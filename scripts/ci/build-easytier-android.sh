#!/usr/bin/env bash
# Build the upstream shared library used by WorkrPi's Android APK.
set -euo pipefail

project_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
ndk=${ANDROID_NDK_HOME:-${ANDROID_HOME:?Set ANDROID_HOME}/ndk/28.2.13676358}
build_dir=$(mktemp -d "${TMPDIR:-${RUNNER_TEMP:-/tmp}}/work-easytier-android.XXXXXX")
trap 'rm -rf -- "$build_dir"' EXIT
source_dir="$build_dir/source"
mkdir "$source_dir"
version=v2.6.4
revision=8428a89d2dabc94c97d370ec607c6ca142473626
curl --fail --location --retry 3 --output "$build_dir/source.tar.gz" \
  "https://api.github.com/repos/EasyTier/EasyTier/tarball/$revision"
tar -xzf "$build_dir/source.tar.gz" --strip-components=1 -C "$source_dir"
(cd "$source_dir" && git apply "$project_root/scripts/ci/easytier-ffi-secure-mode.patch")

case "$(uname -s)" in
  Darwin) host=darwin-x86_64 ;;
  Linux) host=linux-x86_64 ;;
  *) echo 'The EasyTier Android build requires Linux or macOS.' >&2; exit 1 ;;
esac
llvm="$ndk/toolchains/llvm/prebuilt/$host"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$llvm/bin/aarch64-linux-android24-clang"
export CC_aarch64_linux_android="$CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"
export AR_aarch64_linux_android="$llvm/bin/llvm-ar"
export BINDGEN_EXTRA_CLANG_ARGS="--sysroot=$llvm/sysroot -isystem $llvm/sysroot/usr/include/aarch64-linux-android"
export CARGO_NET_GIT_FETCH_WITH_CLI=true
: "${PROTOC:=$(command -v protoc)}"
export PROTOC

cargo +stable build --locked --release --manifest-path "$source_dir/Cargo.toml" \
  --target-dir "$build_dir/target" --target aarch64-linux-android -p easytier-ffi
output="$project_root/apps/work-mobile/android/app/src/main/jniLibs/arm64-v8a"
mkdir -p "$output"
install -m 0644 "$build_dir/target/aarch64-linux-android/release/libeasytier_ffi.so" "$output/libeasytier_ffi.so"
notice="$project_root/apps/work-mobile/android/app/src/main/assets/easytier"
mkdir -p "$notice"
install -m 0644 "$source_dir/LICENSE" "$notice/LICENSE"
printf '%s\n' "EasyTier $version" "https://github.com/EasyTier/EasyTier/tree/$version" > "$notice/SOURCE.txt"
