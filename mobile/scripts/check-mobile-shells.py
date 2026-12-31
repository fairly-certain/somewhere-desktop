#!/usr/bin/env python3
"""Static guard for the Somewhere mobile shells under mobile/ (ADR-006 G5 + iPadOS multitasking).

Checks, with no Xcode, Gradle or network:
- iOS Info.plist: CFBundleShortVersionString equals the root Cargo.toml version, CFBundleVersion
  comes from a numeric CURRENT_PROJECT_VERSION, SWBuildSHA is present, Stage Manager / Split
  View multitasking is on, and the `sw` URL scheme is registered.
- Android app/build.gradle.kts: versionName equals the Cargo version, versionCode is the numeric
  build number, JNI libraries stay uncompressed (16 KB page alignment), SW_BUILD_SHA is exported,
  and the manifest handles sw://pair deep links.
- No Rust crate under mobile/ joins the desktop root workspace.
- mobile/ffi (somewhere-app-ffi): version matches, one staticlib + cdylib, every git dependency
  pinned to a 40-hex `rev`, a committed Cargo.lock, and the Android build keeps 16 KB pages and
  the `libplugged_in_ffi.so` SONAME that PluggedInNativeBridge loads.
"""

from __future__ import annotations

import plistlib
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MOBILE = ROOT / "mobile"
SEMVER = re.compile(r"^\d+\.\d+\.\d+$")
IPAD_ORIENTATIONS = {
    "UIInterfaceOrientationPortrait",
    "UIInterfaceOrientationPortraitUpsideDown",
    "UIInterfaceOrientationLandscapeLeft",
    "UIInterfaceOrientationLandscapeRight",
}
IOS_SOURCES = [
    "SomewhereMobileApp.swift",
    "SomewhereRemote.swift",
    "SecureEnclaveP256Signer.swift",
    "PairUriScannerView.swift",
    "WorkspaceAndSeatPickerView.swift",
    "LiveScreenSessionView.swift",
]
ANDROID_SOURCES = [
    "AndroidKeystoreP256Signer.java",
    "SomewhereRemote.java",
    "SeatsModel.java",
    "MainActivity.java",
    "ScreenViewerActivity.java",
]


def cargo_version() -> str:
    with (ROOT / "Cargo.toml").open("rb") as f:
        manifest = tomllib.load(f)
    version = manifest["package"]["version"]
    if isinstance(version, dict) and version.get("workspace") is True:
        return manifest["workspace"]["package"]["version"]
    return version


def check_ios(version: str) -> list[str]:
    errors: list[str] = []
    ios = MOBILE / "ios"
    plist_path = ios / "Somewhere/Info.plist"
    with plist_path.open("rb") as f:
        info = plistlib.load(f)
    rel = plist_path.relative_to(ROOT)
    if info.get("CFBundleShortVersionString") != version:
        errors.append(f"{rel}: CFBundleShortVersionString must be {version!r}")
    if info.get("CFBundleVersion") != "$(CURRENT_PROJECT_VERSION)":
        errors.append(f"{rel}: CFBundleVersion must be $(CURRENT_PROJECT_VERSION)")
    if "SWBuildSHA" not in info:
        errors.append(f"{rel}: missing SWBuildSHA")
    if info.get("UIRequiresFullScreen") is not False:
        errors.append(f"{rel}: UIRequiresFullScreen must be false for Stage Manager / Split View")
    if info.get("CADisableMinimumFrameDurationOnPhone") is not True:
        errors.append(f"{rel}: CADisableMinimumFrameDurationOnPhone must be true for 120 Hz ProMotion")
    if set(info.get("UISupportedInterfaceOrientations~ipad", [])) != IPAD_ORIENTATIONS:
        errors.append(f"{rel}: UISupportedInterfaceOrientations~ipad must list all 4 orientations")
    if "UIApplicationSceneManifest" not in info:
        errors.append(f"{rel}: missing UIApplicationSceneManifest")
    schemes = [s for t in info.get("CFBundleURLTypes", []) for s in t.get("CFBundleURLSchemes", [])]
    if "sw" not in schemes:
        errors.append(f"{rel}: CFBundleURLSchemes must include 'sw' for sw://pair links")

    spec = (ios / "project.yml").read_text(encoding="utf-8")
    m = re.search(r'CURRENT_PROJECT_VERSION:\s*"?(\S+?)"?\s*$', spec, re.MULTILINE)
    if not m or not m.group(1).isdigit():
        errors.append("mobile/ios/project.yml: CURRENT_PROJECT_VERSION must be numeric")
    m = re.search(r'MARKETING_VERSION:\s*"?([^"\s]+)"?', spec)
    if not m or m.group(1) != version:
        errors.append(f"mobile/ios/project.yml: MARKETING_VERSION must be {version!r}")
    if "product: SomewhereAppFFI" not in spec:
        errors.append("mobile/ios/project.yml: the app must link the SomewhereAppFFI product")
    if re.search(r"^\s+info:\s*$", spec, re.MULTILINE):
        errors.append("mobile/ios/project.yml: `info:` would make XcodeGen overwrite Info.plist")
    for name in IOS_SOURCES:
        if not (ios / "Somewhere/Sources" / name).is_file():
            errors.append(f"mobile/ios/Somewhere/Sources/{name}: missing")

    ios_sources = ios / "Somewhere/Sources"
    live_view = (ios_sources / "LiveScreenSessionView.swift").read_text(encoding="utf-8")
    mobile_app = (ios_sources / "SomewhereMobileApp.swift").read_text(encoding="utf-8")
    models = (ios_sources / "SomewhereModels.swift").read_text(encoding="utf-8")
    if 'status = "Locked down"' in live_view:
        errors.append("mobile/ios/Somewhere/Sources/LiveScreenSessionView.swift: must not assign 'Locked down' before host confirmation")
    if 'Viewer stopped · lockdown pending' not in live_view:
        errors.append("mobile/ios/Somewhere/Sources/LiveScreenSessionView.swift: must show pending state while awaiting lockdown confirmation")
    if "LockdownOutcome" not in models or 'root["locked"] as? Bool' not in models:
        errors.append("mobile/ios/Somewhere/Sources/SomewhereModels.swift: must decode explicit boolean 'locked' into LockdownOutcome")
    if "LockdownOutcome.fromReplyJson" not in mobile_app:
        errors.append("mobile/ios/Somewhere/Sources/SomewhereMobileApp.swift: lockdown() must settle via LockdownOutcome.fromReplyJson")
    if "accessibilityReduceMotion" not in live_view:
        errors.append("mobile/ios/Somewhere/Sources/LiveScreenSessionView.swift: must respect accessibilityReduceMotion")
    if "minWidth: 44, minHeight: 44" not in live_view:
        errors.append("mobile/ios/Somewhere/Sources/LiveScreenSessionView.swift: emergency lockdown control must keep >= 44 pt touch target")
    if "touchModeButton" not in live_view or "toggleZoom()" not in live_view:
        errors.append("mobile/ios/Somewhere/Sources/LiveScreenSessionView.swift: must expose pointer mode toggle and zoom toggle")
    if "typeKeyboardButton" not in live_view or not (ios_sources / "RemoteSoftwareKeyboard.swift").is_file():
        errors.append("mobile/ios/Somewhere/Sources: must expose native software keyboard (RemoteSoftwareKeyboard.swift)")
    return errors


def check_android(version: str) -> list[str]:
    errors: list[str] = []
    app = MOBILE / "android/app"
    gradle = (app / "build.gradle.kts").read_text(encoding="utf-8")
    m = re.search(r'val swVersionName = "([^"]+)"', gradle)
    if not m or m.group(1) != version:
        errors.append(f"mobile/android/app/build.gradle.kts: versionName must be {version!r}")
    for needle, why in [
        ("versionCode = swVersionCode", "versionCode must use the numeric build number"),
        ('"rev-list", "--count", "HEAD"', "build number must default to git rev-list --count HEAD"),
        ("useLegacyPackaging = false", "jniLibs.useLegacyPackaging must be false (16 KB alignment)"),
        ('"SW_BUILD_SHA"', "BuildConfig must export SW_BUILD_SHA"),
        ('kotlin.srcDir("vendor/uniffi")', "the UniFFI Kotlin bindings must be a Kotlin source dir"),
        ("net.java.dev.jna:jna:", "UniFFI Kotlin needs JNA"),
    ]:
        if needle not in gradle:
            errors.append(f"mobile/android/app/build.gradle.kts: {why}")
    manifest = (app / "src/main/AndroidManifest.xml").read_text(encoding="utf-8")
    if not re.search(r'android:scheme="sw"\s+android:host="pair"', manifest):
        errors.append("mobile/android/app/src/main/AndroidManifest.xml: missing sw://pair intent filter")
    src = app / "src/main/java/dev/fairlycertain/somewhere"
    for name in ANDROID_SOURCES:
        if not (src / name).is_file():
            errors.append(f"{(src / name).relative_to(ROOT)}: missing")

    seats_model = (src / "SeatsModel.java").read_text(encoding="utf-8")
    screen_viewer = (src / "ScreenViewerActivity.java").read_text(encoding="utf-8")
    main_activity = (src / "MainActivity.java").read_text(encoding="utf-8")
    if "parseLockdownConfirmed" not in seats_model:
        errors.append("mobile/android/.../SeatsModel.java: missing parseLockdownConfirmed")
    for fname, content in [
        ("ScreenViewerActivity.java", screen_viewer),
        ("MainActivity.java", main_activity),
    ]:
        if "parseLockdownConfirmed" not in content:
            errors.append(f"mobile/android/.../{fname}: lockdown must confirm boolean 'locked' via SeatsModel.parseLockdownConfirmed")
        if "setMinHeight(" not in content or "setMinWidth(" not in content:
            errors.append(f"mobile/android/.../{fname}: buttons must enforce >= 48dp minimum touch targets")
    if "Viewer stopped · lockdown pending" not in screen_viewer:
        errors.append("mobile/android/.../ScreenViewerActivity.java: must show pending state while awaiting lockdown confirmation")
    if "toggleTouchMode" not in screen_viewer or "toggleZoom()" not in screen_viewer:
        errors.append("mobile/android/.../ScreenViewerActivity.java: must expose pointer mode toggle and zoom toggle")
    if "toggleSoftKeyboard" not in screen_viewer or not (src / "RemoteKeyboardInputView.java").is_file():
        errors.append("mobile/android/...: must expose native software keyboard (RemoteKeyboardInputView.java)")
    return errors


def check_workspace() -> list[str]:
    errors: list[str] = []
    with (ROOT / "Cargo.toml").open("rb") as f:
        excluded = set(tomllib.load(f).get("workspace", {}).get("exclude", []))
    for manifest in MOBILE.rglob("Cargo.toml"):
        rel = manifest.parent.relative_to(ROOT).as_posix()
        if not any(rel == e or rel.startswith(e + "/") for e in excluded):
            errors.append(f"{rel}/Cargo.toml: mobile crates must be listed in [workspace] exclude")
    if "mobile/ffi" not in excluded:
        errors.append("Cargo.toml: [workspace] exclude must contain 'mobile/ffi'")
    return errors


def check_ffi(version: str) -> list[str]:
    errors: list[str] = []
    ffi = MOBILE / "ffi"
    rel = "mobile/ffi/Cargo.toml"
    with (ffi / "Cargo.toml").open("rb") as f:
        manifest = tomllib.load(f)
    pkg = manifest.get("package", {})
    if pkg.get("name") != "somewhere-app-ffi":
        errors.append(f"{rel}: package must be somewhere-app-ffi")
    if pkg.get("version") != version:
        errors.append(f"{rel}: version must be {version!r}")
    if "workspace" not in manifest:
        errors.append(f"{rel}: needs its own [workspace] so it never joins the desktop graph")
    crate_types = set(manifest.get("lib", {}).get("crate-type", []))
    if not {"staticlib", "cdylib"} <= crate_types:
        errors.append(f"{rel}: [lib] crate-type must include staticlib (iOS) and cdylib (Android)")
    deps = manifest.get("dependencies", {})
    for name in ("sw-client-core", "sw-client-remote", "plugged-in-ffi"):
        if name not in deps:
            errors.append(f"{rel}: missing dependency {name}")
    for name, dep in deps.items():
        if isinstance(dep, dict) and "git" in dep:
            if not re.fullmatch(r"[0-9a-f]{40}", str(dep.get("rev", ""))) or {"branch", "tag"} & dep.keys():
                errors.append(f"{rel}: {name} must pin a 40-hex git rev")
    if not (ffi / "Cargo.lock").is_file():
        errors.append("mobile/ffi/Cargo.lock: missing (the FFI graph must be locked)")
    script = (MOBILE / "scripts/build-mobile-deps.sh").read_text(encoding="utf-8")
    for needle, why in [
        ("max-page-size=16384", "Android link must use 16 KB max-page-size"),
        ("-soname,libplugged_in_ffi.so", "Android .so must keep the libplugged_in_ffi.so SONAME"),
        ("2**14", "Android build must verify 16 KB LOAD alignment"),
    ]:
        if needle not in script:
            errors.append(f"mobile/scripts/build-mobile-deps.sh: {why}")
    return errors


def main() -> int:
    version = cargo_version()
    if not SEMVER.match(version):
        print(f"check-mobile-shells: Cargo.toml version {version!r} is not MAJOR.MINOR.PATCH", file=sys.stderr)
        return 1
    errors = check_ios(version) + check_android(version) + check_workspace() + check_ffi(version)
    if errors:
        for err in errors:
            print(f"check-mobile-shells: {err}", file=sys.stderr)
        return 1
    print(f"check-mobile-shells: ok (iOS + Android + somewhere-app-ffi {version})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
