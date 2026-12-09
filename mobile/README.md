# Somewhere mobile companions (0.2.0)

Controller apps for iPadOS / iOS and Android. They pair with a host through a one-time
`sw://pair?...` link, hold a hardware-bound `P-256` controller key, sign every 60 s
`SeatSessionRequest`, open screen sessions on enrolled hosts and running workspaces (for
example `int-9709`), and can trigger Emergency Seat Lockdown. See ADR-006 in
`plugged-in-internal/docs/proposals/`.

Nothing here is part of the desktop Cargo graph. The root `Cargo.toml` excludes `mobile/ffi`, and
`make check` runs `mobile/scripts/check-mobile-shells.py` to keep that true.

## Layout

| Path | What |
| --- | --- |
| `ios/project.yml` | XcodeGen spec (iOS 16+, iPhone and iPad) |
| `ios/Somewhere/Info.plist` | `0.2.0`, numeric `CFBundleVersion`, `SWBuildSHA`, Stage Manager / Split View, `sw` scheme |
| `ios/Somewhere/Sources/` | SwiftUI app, Secure Enclave signer, pairing, host and workspace picker, live session |
| `ios/scripts/build-ios.sh` | `xcodegen generate` + `xcodebuild` with the numeric build number and SHA |
| `android/` | Gradle project (AGP 8.7, compileSdk 35, minSdk 30, arm64-v8a) |
| `android/app/src/main/java/dev/fairlycertain/somewhere/` | Keystore signer, home screen, live viewer, waterfall HUD |
| `scripts/build-mobile-deps.sh` | Builds and vendors the pinned native libraries |
| `scripts/check-mobile-shells.py` | Static versioning and packaging guard (`make mobile`) |

## Versioning (G5)

- Marketing version: `0.2.0` everywhere (`CFBundleShortVersionString`, Android `versionName`).
- Build number: `BUILD_NUMBER` from CI, else `git rev-list --count HEAD`. It is always a positive
  integer (`CFBundleVersion`, Android `versionCode`).
- Commit: `SWBuildSHA` in `Info.plist`, `BuildConfig.SW_BUILD_SHA` on Android.

## Build

```sh
# Native libraries from the plugged-in / somewhere revs pinned in ../Cargo.toml
mobile/scripts/build-mobile-deps.sh --ios --android

# iOS / iPadOS (needs Xcode and `brew install xcodegen`)
mobile/ios/scripts/build-ios.sh --simulator

# Android (needs JDK 17 or 21 and the Android SDK)
cd mobile/android && gradle :app:assembleRelease
```

The Android build keeps JNI libraries uncompressed (`jniLibs.useLegacyPackaging = false`), so AGP
aligns `libplugged_in_ffi.so` to 16 KB pages for Android 15+ devices.

## Key custody

| Platform | Primary | Fallback | Reported as |
| --- | --- | --- | --- |
| iOS / iPadOS | `CryptoKit.SecureEnclave.P256.Signing` | Keychain software key (Simulator) | `secure_enclave` / `software` |
| Android | Keystore EC `secp256r1` in StrongBox | Keystore in the TEE | `strongbox` / `tee` |

Controller id: `p256:<sha256(SubjectPublicKeyInfo DER)>`.

## Not wired yet

- The apps call `swd` over HTTPS (`GET /v1/devices/seats`, `POST /v1/devices/pair`,
  `POST /v1/devices/screen/start`, `POST /v1/devices/seat/lockdown`). Pairing, lockdown and the
  signed screen-start body need a `somewhere` daemon that serves ADR-006. With no gateway URL
  set, both apps show fixture hosts.
- `somewhere-app-ffi.aar` (sw-client-core UniFFI bindings) is optional until `somewhere` ships
  an Android packaging script. The deps script says so when it skips it.
