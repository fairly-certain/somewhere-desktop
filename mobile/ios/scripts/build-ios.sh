#!/usr/bin/env bash
# Generate and build Somewhere for iPadOS / iOS with the G5 versioning contract (ADR-006):
#   CFBundleShortVersionString = 0.2.0 (Info.plist)
#   CFBundleVersion            = BUILD_NUMBER or `git rev-list --count HEAD` (numeric)
#   SWBuildSHA                 = short git SHA
#
# Usage: scripts/build-ios.sh [--simulator | --device] [--install] [--team ID] [--udid UDID]
#   --simulator  unsigned iOS Simulator build
#   --device     signed iphoneos build (Apple Development, automatic signing)
#   --install    install on --udid (or the first paired device) with `xcrun devicectl`
#   --team ID    DEVELOPMENT_TEAM (default: the team of a local wildcard provisioning profile)
# With no flag it builds an unsigned iphoneos binary (CI compile check).

set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "build-ios.sh only runs on macOS." >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
IOS_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
MODE=unsigned
INSTALL=0
TEAM="${DEVELOPMENT_TEAM:-}"
UDID="${IOS_DEVICE_UDID:-}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --simulator) MODE=simulator; shift ;;
    --device|--sign) MODE=device; shift ;;
    --install) MODE=device; INSTALL=1; shift ;;
    --team) TEAM="$2"; shift 2 ;;
    --udid) UDID="$2"; shift 2 ;;
    -h|--help) sed -n '2,13p' "$0"; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

if [[ ! -d "$IOS_DIR/vendor/PluggedInAppleSurface/Sources/SomewhereAppFFI" ]]; then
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

# Team of the first local wildcard (`<TEAM>.*`) development profile, as plugged-in's
# build-ios-probe.sh does; restricted to profiles that list $UDID when one is given.
detect_team() {
  local dir profile plist
  for dir in "$HOME/Library/Developer/Xcode/UserData/Provisioning Profiles" \
    "$HOME/Library/MobileDevice/Provisioning Profiles"; do
    [[ -d "$dir" ]] || continue
    for profile in "$dir"/*.mobileprovision; do
      [[ -f "$profile" ]] || continue
      plist="$(security cms -D -i "$profile" 2>/dev/null || true)"
      [[ -z "$UDID" ]] || grep -q "$UDID" <<<"$plist" || continue
      if [[ "$(plutil -extract Entitlements.application-identifier raw -o - - <<<"$plist" 2>/dev/null)" == *".*" ]]; then
        plutil -extract TeamIdentifier.0 raw -o - - <<<"$plist" 2>/dev/null && return 0
      fi
    done
  done
  return 1
}

DERIVED="$IOS_DIR/build/DerivedData"
ARGS=(
  -project Somewhere.xcodeproj
  -scheme Somewhere
  -configuration Release
  -derivedDataPath "$DERIVED"
  CURRENT_PROJECT_VERSION="$BUILD_NUMBER"
  SW_BUILD_SHA="$SW_BUILD_SHA"
)
case "$MODE" in
  simulator)
    # PluggedInFFI.xcframework ships ios-arm64-simulator only (Apple silicon hosts).
    ARGS+=(-destination "generic/platform=iOS Simulator" ARCHS=arm64 CODE_SIGNING_ALLOWED=NO)
    PRODUCTS="$DERIVED/Build/Products/Release-iphonesimulator"
    ;;
  unsigned)
    ARGS+=(-destination "generic/platform=iOS" ARCHS=arm64 CODE_SIGNING_ALLOWED=NO)
    PRODUCTS="$DERIVED/Build/Products/Release-iphoneos"
    ;;
  device)
    [[ -n "$TEAM" ]] || TEAM="$(detect_team || true)"
    [[ -n "$TEAM" ]] || { echo "No DEVELOPMENT_TEAM; pass --team or install a wildcard development profile." >&2; exit 1; }
    echo "Signing with DEVELOPMENT_TEAM=$TEAM (Apple Development, automatic)"
    ARGS+=(-destination "generic/platform=iOS" ARCHS=arm64 DEVELOPMENT_TEAM="$TEAM" CODE_SIGN_STYLE=Automatic -allowProvisioningUpdates)
    [[ -z "$UDID" ]] || ARGS+=(-allowProvisioningDeviceRegistration)
    PRODUCTS="$DERIVED/Build/Products/Release-iphoneos"
    ;;
esac

cd "$IOS_DIR"
xcodegen generate --spec project.yml
xcodebuild "${ARGS[@]}" build

APP="$PRODUCTS/Somewhere.app"
echo "Built $APP: Somewhere 0.2.0 build $BUILD_NUMBER ($SW_BUILD_SHA)"
/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' -c 'Print :CFBundleVersion' -c 'Print :SWBuildSHA' "$APP/Info.plist"

if [[ "$INSTALL" -eq 1 ]]; then
  if [[ -z "$UDID" ]]; then
    UDID="$(xcrun devicectl list devices 2>/dev/null | awk '/available \(paired\)|connected/ { for (i = 1; i <= NF; i++) if ($i ~ /^[0-9A-F]{8}-[0-9A-F]{16}$/) { print $i; exit } }' || true)"
  fi
  [[ -n "$UDID" ]] || { echo "No paired iOS device found; pass --udid." >&2; exit 1; }
  codesign --verify --deep --strict "$APP"
  xcrun devicectl device install app --device "$UDID" "$APP"
fi
