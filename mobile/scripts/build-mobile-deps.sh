#!/usr/bin/env bash
# Vendor the native libraries the Somewhere mobile shells link against, from the exact
# plugged-in and somewhere revisions pinned in somewhere-desktop/Cargo.toml.
#
# Usage:
#   mobile/scripts/build-mobile-deps.sh [--ios] [--android]
#
# Environment:
#   PLUGGED_IN_DIR   plugged-in checkout (default: ../plugged-in next to somewhere-desktop)
#   SOMEWHERE_DIR    somewhere checkout  (default: ../somewhere next to somewhere-desktop)
#
# Outputs (git-ignored):
#   mobile/ios/vendor/PluggedInAppleSurface/          Swift package + PluggedInFFI.xcframework
#   mobile/android/app/libs/plugged-in-android-surface.aar
#   mobile/android/app/libs/somewhere-app-ffi.aar     sw-client-core UniFFI Kotlin + .so

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MOBILE_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
DESKTOP_DIR="$(cd "$MOBILE_DIR/.." && pwd)"
PLUGGED_IN_DIR="${PLUGGED_IN_DIR:-$DESKTOP_DIR/../plugged-in}"
SOMEWHERE_DIR="${SOMEWHERE_DIR:-$DESKTOP_DIR/../somewhere}"

DO_IOS=0
DO_ANDROID=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --ios) DO_IOS=1; shift ;;
    --android) DO_ANDROID=1; shift ;;
    -h|--help) sed -n '2,16p' "$0"; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done
if [[ "$DO_IOS" -eq 0 && "$DO_ANDROID" -eq 0 ]]; then
  DO_IOS=1
  DO_ANDROID=1
fi

pinned_rev() {
  # First 40-hex rev pinned for a git URL ending in "$1" in the desktop Cargo.toml.
  sed -n "s|.*git = \"https://github.com/fairly-certain/$1.git\", rev = \"\\([0-9a-f]\\{40\\}\\)\".*|\\1|p" \
    "$DESKTOP_DIR/Cargo.toml" | head -n 1
}

PLUGGED_IN_REV="$(pinned_rev plugged-in)"
SOMEWHERE_REV="$(pinned_rev somewhere)"
[[ -n "$PLUGGED_IN_REV" && -n "$SOMEWHERE_REV" ]] || { echo "Could not read pinned revs from Cargo.toml" >&2; exit 1; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/somewhere-mobile-deps.XXXXXX")"
trap 'git -C "$PLUGGED_IN_DIR" worktree remove --force "$WORK/plugged-in" >/dev/null 2>&1 || true; git -C "$SOMEWHERE_DIR" worktree remove --force "$WORK/somewhere" >/dev/null 2>&1 || true; rm -rf "$WORK"' EXIT

echo "plugged-in @ ${PLUGGED_IN_REV:0:12}, somewhere @ ${SOMEWHERE_REV:0:12}"
git -C "$PLUGGED_IN_DIR" worktree add --detach "$WORK/plugged-in" "$PLUGGED_IN_REV" >/dev/null

if [[ "$DO_IOS" -eq 1 ]]; then
  bash "$WORK/plugged-in/scripts/build-apple-xcframework.sh" --with-sim
  rm -rf "$MOBILE_DIR/ios/vendor/PluggedInAppleSurface"
  mkdir -p "$MOBILE_DIR/ios/vendor"
  cp -R "$WORK/plugged-in/packages/apple-surface" "$MOBILE_DIR/ios/vendor/PluggedInAppleSurface"
  echo "Vendored mobile/ios/vendor/PluggedInAppleSurface"
fi

if [[ "$DO_ANDROID" -eq 1 ]]; then
  bash "$WORK/plugged-in/scripts/build-android-aar.sh" --profile release
  mkdir -p "$MOBILE_DIR/android/app/libs"
  cp "$WORK/plugged-in/target-android/aar/plugged-in-android-surface.aar" "$MOBILE_DIR/android/app/libs/"
  echo "Vendored mobile/android/app/libs/plugged-in-android-surface.aar"
  # somewhere-app-ffi.aar (sw-client-core UniFFI) is built from the somewhere checkout once it
  # ships an Android packaging script; until then the app talks to swd over HTTPS only.
  if [[ -x "$SOMEWHERE_DIR/clients/core/scripts/build-android-aar.sh" ]]; then
    git -C "$SOMEWHERE_DIR" worktree add --detach "$WORK/somewhere" "$SOMEWHERE_REV" >/dev/null
    bash "$WORK/somewhere/clients/core/scripts/build-android-aar.sh" \
      --out "$MOBILE_DIR/android/app/libs/somewhere-app-ffi.aar"
  else
    echo "Skipped somewhere-app-ffi.aar: no clients/core/scripts/build-android-aar.sh in $SOMEWHERE_DIR"
  fi
fi
