#!/usr/bin/env bash
# Build somewhere-app-ffi (mobile/ffi) for iOS and Android, generate its UniFFI Swift and Kotlin
# bindings, and vendor them next to the plugged-in viewer surfaces from the exact revs pinned in
# mobile/ffi/Cargo.toml (Cargo's own git checkout of that rev, so no sibling clone is needed).
#
# One native library per platform carries sw-client-core, sw-client-remote and plugged-in-ffi:
#   iOS      libsomewhere_app_ffi.a (ios-arm64 + ios-arm64-simulator) in PluggedInFFI.xcframework,
#            exporting plugged_in_ios_* for PluggedInAppleSurface and uniffi_sw_client_* for Swift.
#   Android  libplugged_in_ffi.so (arm64-v8a, 16 KB ELF LOAD alignment, SONAME libplugged_in_ffi.so),
#            loaded once by PluggedInNativeBridge (JNI) and by the UniFFI Kotlin bindings (JNA).
#
# Usage:
#   mobile/scripts/build-mobile-deps.sh [--ios] [--android] [--debug]
#
# Environment:
#   CARGO_TARGET_DIR   Rust target dir (default: somewhere-desktop/target/mobile-ffi)
#   ANDROID_SDK_ROOT   Android SDK (default: ~/Library/Android/sdk)
#   ANDROID_NDK_HOME   Android NDK (default: newest of 27.1 / 29.0 / 27.0 under the SDK)
#
# Outputs (git-ignored):
#   mobile/ios/vendor/PluggedInAppleSurface/          Swift package: PluggedInAppleSurface +
#                                                     SomewhereAppFFI + PluggedInFFI.xcframework
#   mobile/android/app/src/main/jniLibs/arm64-v8a/libplugged_in_ffi.so
#   mobile/android/app/vendor/pluggedin-surface/      dev.pluggedin.surface Java sources
#   mobile/android/app/vendor/uniffi/                 uniffi.sw_client_{core,remote} Kotlin

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MOBILE_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
DESKTOP_DIR="$(cd "$MOBILE_DIR/.." && pwd)"
FFI_DIR="$MOBILE_DIR/ffi"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$DESKTOP_DIR/target/mobile-ffi}"

DO_IOS=0
DO_ANDROID=0
PROFILE_ARGS=(--release)
PROFILE_DIR=release
while [[ $# -gt 0 ]]; do
  case "$1" in
    --ios) DO_IOS=1; shift ;;
    --android) DO_ANDROID=1; shift ;;
    --debug) PROFILE_ARGS=(); PROFILE_DIR=debug; shift ;;
    -h|--help) sed -n '2,26p' "$0"; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done
if [[ "$DO_IOS" -eq 0 && "$DO_ANDROID" -eq 0 ]]; then
  DO_IOS=1
  DO_ANDROID=1
fi

cargo_ffi() {
  (cd "$FFI_DIR" && cargo "$@")
}

# Root of Cargo's checkout of the plugged-in rev pinned in mobile/ffi/Cargo.toml.
PLUGGED_IN_ROOT="$(cargo_ffi metadata --format-version 1 --locked 2>/dev/null | python3 -c '
import json, pathlib, sys
meta = json.load(sys.stdin)
for pkg in meta["packages"]:
    if pkg["name"] == "plugged-in-ffi":
        print(pathlib.Path(pkg["manifest_path"]).parents[2])
        break
')"
[[ -d "$PLUGGED_IN_ROOT/packages" ]] || { echo "Could not locate the pinned plugged-in checkout" >&2; exit 1; }
echo "plugged-in surfaces from $PLUGGED_IN_ROOT"

echo "==> Building uniffi-bindgen (host)"
cargo_ffi build --release --locked -p somewhere-app-ffi-bindgen
BINDGEN="$CARGO_TARGET_DIR/release/uniffi-bindgen"

ensure_target() {
  rustup target list --installed | grep -qx "$1" || rustup target add "$1"
}

if [[ "$DO_IOS" -eq 1 ]]; then
  [[ "$(uname -s)" == "Darwin" ]] || { echo "--ios needs macOS" >&2; exit 1; }
  export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-26.0}"
  LIBS=()
  for target in aarch64-apple-ios aarch64-apple-ios-sim; do
    ensure_target "$target"
    echo "==> Building libsomewhere_app_ffi.a ($target)"
    cargo_ffi build ${PROFILE_ARGS[@]+"${PROFILE_ARGS[@]}"} --locked -p somewhere-app-ffi --lib --target "$target"
    LIBS+=("$CARGO_TARGET_DIR/$target/$PROFILE_DIR/libsomewhere_app_ffi.a")
  done

  GEN="$CARGO_TARGET_DIR/bindings/swift"
  rm -rf "$GEN"
  (cd "$FFI_DIR" && "$BINDGEN" generate --library "${LIBS[0]}" --language swift --no-format --out-dir "$GEN")

  # One clang module for both UniFFI headers (they share UNIFFI_SHARED_H) next to PluggedInFFI.
  HEADERS="$CARGO_TARGET_DIR/bindings/xcframework-headers"
  rm -rf "$HEADERS"
  mkdir -p "$HEADERS"
  cp "$PLUGGED_IN_ROOT/packages/apple-surface/include/plugged_in_ffi.h" "$HEADERS/"
  # sw-client-core 8f890e2f exports `devices_seat_lockdown_signed_json(signed: ...)`; `signed`
  # is a C keyword, so rename C prototype parameters that collide (names are not ABI).
  for h in sw_client_coreFFI.h sw_client_remoteFFI.h; do
    perl -pe 's/\b(RustBuffer|uint64_t|int8_t|int32_t|int64_t) (signed|unsigned|const|volatile|register|default|char|int)\b/$1 $2_/g' \
      "$GEN/$h" > "$HEADERS/$h"
  done
  {
    cat "$PLUGGED_IN_ROOT/packages/apple-surface/include/module.modulemap"
    printf '\nmodule SomewhereAppFFIC {\n    header "sw_client_coreFFI.h"\n    header "sw_client_remoteFFI.h"\n    export *\n}\n'
  } > "$HEADERS/module.modulemap"

  for lib in "${LIBS[@]}"; do
    syms="$(nm -gU "$lib" 2>/dev/null || true)"
    for sym in _plugged_in_ios_start_pinned_viewer _plugged_in_ios_notify_network_change \
      _uniffi_sw_client_remote_fn_constructor_remotesomewherecontroller_new_with_hardware_signer \
      _ffi_sw_client_core_uniffi_contract_version; do
      grep -q " T $sym\$" <<<"$syms" || { echo "$lib is missing $sym" >&2; exit 1; }
    done
  done

  PKG="$MOBILE_DIR/ios/vendor/PluggedInAppleSurface"
  rm -rf "$PKG"
  mkdir -p "$PKG/Sources/SomewhereAppFFI"
  cp -R "$PLUGGED_IN_ROOT/packages/apple-surface/Sources/PluggedInAppleSurface" "$PKG/Sources/"
  for f in sw_client_core sw_client_remote; do
    sed -E 's/^(#if canImport\(|import )sw_client_(core|remote)FFI/\1SomewhereAppFFIC/' \
      "$GEN/$f.swift" > "$PKG/Sources/SomewhereAppFFI/$f.swift"
  done
  xcodebuild -create-xcframework \
    -library "${LIBS[0]}" -headers "$HEADERS" \
    -library "${LIBS[1]}" -headers "$HEADERS" \
    -output "$PKG/PluggedInFFI.xcframework" >/dev/null
  cat > "$PKG/Package.swift" <<'SWIFT'
// swift-tools-version: 5.9
// Generated by mobile/scripts/build-mobile-deps.sh. PluggedInFFI.xcframework holds the single
// libsomewhere_app_ffi.a (plugged-in-ffi + sw-client-core + sw-client-remote).
import PackageDescription

let package = Package(
    name: "PluggedInAppleSurface",
    platforms: [.iOS("26.0")],
    products: [
        .library(name: "PluggedInAppleSurface", targets: ["PluggedInAppleSurface"]),
        .library(name: "SomewhereAppFFI", targets: ["SomewhereAppFFI"]),
    ],
    targets: [
        .binaryTarget(name: "PluggedInFFI", path: "PluggedInFFI.xcframework"),
        .target(
            name: "PluggedInAppleSurface",
            dependencies: ["PluggedInFFI"],
            path: "Sources/PluggedInAppleSurface",
            linkerSettings: [
                .linkedFramework("AudioToolbox"),
                .linkedFramework("AVFAudio"),
                .linkedFramework("VideoToolbox"),
                .linkedFramework("CoreVideo"),
                .linkedFramework("CoreMedia"),
                .linkedFramework("IOSurface"),
                .linkedFramework("Metal"),
                .linkedFramework("QuartzCore"),
                .linkedFramework("Security"),
                .linkedFramework("SystemConfiguration"),
                .linkedFramework("Network"),
            ]
        ),
        .target(
            name: "SomewhereAppFFI",
            dependencies: ["PluggedInFFI"],
            path: "Sources/SomewhereAppFFI",
            linkerSettings: [
                .linkedFramework("Security"),
                .linkedFramework("SystemConfiguration"),
                .linkedLibrary("resolv"),
            ]
        ),
    ]
)
SWIFT
  echo "Vendored $PKG"
fi

if [[ "$DO_ANDROID" -eq 1 ]]; then
  TARGET=aarch64-linux-android
  API_LEVEL="${ANDROID_API_LEVEL:-30}"
  ANDROID_SDK_ROOT="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$HOME/Library/Android/sdk}}"
  ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-${ANDROID_NDK_LATEST_HOME:-}}"
  if [[ -z "${ANDROID_NDK_HOME:-}" ]]; then
    for candidate in 27.1.12297006 29.0.14206865 27.0.12077973; do
      if [[ -d "$ANDROID_SDK_ROOT/ndk/$candidate" ]]; then
        ANDROID_NDK_HOME="$ANDROID_SDK_ROOT/ndk/$candidate"
        break
      fi
    done
  fi
  [[ -d "${ANDROID_NDK_HOME:-}" ]] || { echo "Android NDK not found (set ANDROID_NDK_HOME)" >&2; exit 1; }
  case "$(uname -s)" in
    Darwin) HOST_TAG=darwin-x86_64 ;;
    Linux) HOST_TAG=linux-x86_64 ;;
    *) echo "unsupported host $(uname -s)" >&2; exit 1 ;;
  esac
  BIN="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$HOST_TAG/bin"
  CLANG="$BIN/${TARGET}${API_LEVEL}-clang"
  ensure_target "$TARGET"

  export ANDROID_NDK_HOME
  export CC_aarch64_linux_android="$CLANG"
  export CXX_aarch64_linux_android="$BIN/${TARGET}${API_LEVEL}-clang++"
  export AR_aarch64_linux_android="$BIN/llvm-ar"
  export RANLIB_aarch64_linux_android="$BIN/llvm-ranlib"
  export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CLANG"
  export CARGO_TARGET_AARCH64_LINUX_ANDROID_AR="$BIN/llvm-ar"
  # 16 KB pages (Android 15+), and the SONAME PluggedInNativeBridge loads ("plugged_in_ffi").
  export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384 -C link-arg=-Wl,-soname,libplugged_in_ffi.so"
  export CMAKE_TOOLCHAIN_FILE_aarch64_linux_android="$ANDROID_NDK_HOME/build/cmake/android.toolchain.cmake"
  export ANDROID_ABI=arm64-v8a
  export ANDROID_PLATFORM="android-$API_LEVEL"

  echo "==> Building libsomewhere_app_ffi.so ($TARGET, API $API_LEVEL)"
  cargo_ffi build ${PROFILE_ARGS[@]+"${PROFILE_ARGS[@]}"} --locked -p somewhere-app-ffi --lib --target "$TARGET"
  SO="$CARGO_TARGET_DIR/$TARGET/$PROFILE_DIR/libsomewhere_app_ffi.so"

  echo "==> Verifying 16 KB ELF LOAD alignment (llvm-objdump -p)"
  "$BIN/llvm-objdump" -p "$SO" | awk '/LOAD/ { print "  " $0 }'
  if ! "$BIN/llvm-objdump" -p "$SO" | awk '/LOAD/ { if ($NF != "2**14" && $NF != "2**16") bad = 1 } END { exit bad }'; then
    echo "error: $SO has LOAD segments below 16 KB alignment" >&2
    exit 1
  fi
  grep -q 'SONAME.*\[libplugged_in_ffi.so\]' <<<"$("$BIN/llvm-readelf" -d "$SO")" \
    || { echo "error: $SO SONAME is not libplugged_in_ffi.so" >&2; exit 1; }
  DYN="$("$BIN/llvm-nm" -D --defined-only "$SO")"
  JNI_COUNT="$(grep -c ' T Java_dev_pluggedin_surface_PluggedInNativeBridge_' <<<"$DYN" || true)"
  UNIFFI_COUNT="$(grep -c ' T uniffi_sw_client_remote_' <<<"$DYN" || true)"
  echo "  exports: $JNI_COUNT PluggedInNativeBridge JNI, $UNIFFI_COUNT uniffi_sw_client_remote"
  [[ "$JNI_COUNT" -gt 0 && "$UNIFFI_COUNT" -gt 0 ]] || { echo "error: missing JNI or UniFFI exports" >&2; exit 1; }

  APP="$MOBILE_DIR/android/app"
  JNI_DIR="$APP/src/main/jniLibs/arm64-v8a"
  rm -rf "$APP/src/main/jniLibs" "$APP/vendor"
  mkdir -p "$JNI_DIR" "$APP/vendor/pluggedin-surface" "$APP/vendor/uniffi"
  cp "$SO" "$JNI_DIR/libplugged_in_ffi.so"
  # Library mode names the JNA library after the file: "plugged_in_ffi", the same .so as JNI.
  (cd "$FFI_DIR" && "$BINDGEN" generate --library "$JNI_DIR/libplugged_in_ffi.so" --language kotlin --no-format --out-dir "$APP/vendor/uniffi")
  # sw-client-core 8f890e2f: CoreError::Refused has a field named `message`, which clashes with
  # Throwable.message in Kotlin. Rename it inside each sealed exception and its converter only.
  find "$APP/vendor/uniffi" -name '*.kt' -print0 | xargs -0 python3 -c '
import re, sys
for path in sys.argv[1:]:
    src = open(path, encoding="utf-8").read()
    for m in list(re.finditer(r"sealed class (\w+)Exception\b", src)):
        start = src.find(m.group(0))
        conv = src.find("object FfiConverterType%sError" % m.group(1), start)
        if conv < 0:
            continue
        end = src.find("\n}\n", conv)
        region = src[start:end].replace("`message`", "`messageText`")
        src = src[:start] + region + src[end:]
    open(path, "w", encoding="utf-8").write(src)
'
  cp -R "$PLUGGED_IN_ROOT/packages/android-surface/src/main/java/." "$APP/vendor/pluggedin-surface/"
  echo "Vendored $JNI_DIR/libplugged_in_ffi.so, Kotlin bindings and dev.pluggedin.surface sources"
fi
