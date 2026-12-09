#!/usr/bin/env bash
# Generate and build Somewhere for iPadOS / iOS with the G5 versioning contract (ADR-006):
#   CFBundleShortVersionString = 0.2.0 (Info.plist)
#   CFBundleVersion            = BUILD_NUMBER or `git rev-list --count HEAD` (numeric)
#   SWBuildSHA                 = short git SHA
#
# Usage: scripts/build-ios.sh [--simulator] [--sign]

set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "build-ios.sh only runs on macOS." >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
IOS_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
DESTINATION="generic/platform=iOS"
SIGNING=(CODE_SIGNING_ALLOWED=NO)

while [[ $# -gt 0 ]]; do
  case "$1" in
    --simulator) DESTINATION="generic/platform=iOS Simulator"; shift ;;
    --sign) SIGNING=(); shift ;;
    -h|--help) sed -n '2,8p' "$0"; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

if [[ ! -d "$IOS_DIR/vendor/PluggedInAppleSurface" ]]; then
  echo "Missing vendor/PluggedInAppleSurface. Run ../scripts/build-mobile-deps.sh --ios first." >&2
  exit 1
fi
command -v xcodegen >/dev/null 2>&1 || { echo "xcodegen is required (brew install xcodegen)." >&2; exit 1; }

BUILD_NUMBER="${BUILD_NUMBER:-$(git -C "$IOS_DIR" rev-list --count HEAD 2>/dev/null || echo 1)}"
if ! [[ "$BUILD_NUMBER" =~ ^[0-9]+$ ]] || [[ "$BUILD_NUMBER" -lt 1 ]]; then
  echo "BUILD_NUMBER '$BUILD_NUMBER' must be a positive integer for CFBundleVersion." >&2
  exit 1
fi
SW_BUILD_SHA="$(git -C "$IOS_DIR" rev-parse --short HEAD 2>/dev/null || echo dev)"

cd "$IOS_DIR"
xcodegen generate --spec project.yml
xcodebuild \
  -project Somewhere.xcodeproj \
  -scheme Somewhere \
  -configuration Release \
  -destination "$DESTINATION" \
  CURRENT_PROJECT_VERSION="$BUILD_NUMBER" \
  SW_BUILD_SHA="$SW_BUILD_SHA" \
  ${SIGNING[@]+"${SIGNING[@]}"} \
  build

echo "Built Somewhere 0.2.0 build $BUILD_NUMBER ($SW_BUILD_SHA)"
