# Somewhere mobile companions (0.2.0)

Controller apps for iPadOS / iOS and Android. They pair with a host through a single-use
`sw://pair?...` link, hold a hardware-bound `P-256` controller key, sign every 60 s seat request,
open screen sessions on enrolled hosts and running workspaces (for example `int-9709`), and can
trigger Emergency Seat Lockdown. See [ADR-006](https://github.com/fairly-certain/fairly-certain-internal/blob/main/decisions/plugged-in/ADR-006-zero-trust-custody-sovereign-iroh-and-capped-recovery.md) in the private suite repository.

Both apps drive the host's `swd` through `RemoteSomewhereController` from **`somewhere-app-ffi`**
(`ffi/`), one native library per platform that folds together:

| Crate | Source | Gives the apps |
| --- | --- | --- |
| `sw-client-core` | somewhere (pinned rev in `ffi/Cargo.toml`) | UniFFI client core |
| `sw-client-remote` | somewhere (pinned rev in `ffi/Cargo.toml`) | `RemoteSomewhereController`, `HardwareP256SignerFfi`, `RelayDescriptorFfi` (host store, route validation, parallel-raced failover, priority lockdown, short verification code) |
| `plugged-in-ffi` | plugged-in (pinned rev in `ffi/Cargo.toml`) | `plugged_in_ios_*` C ABI and `PluggedInNativeBridge` JNI (including camera-capture gating and `CAMF` flip) |

They share one Tokio runtime, one iroh stack and one aws-lc-rs provider (no `ring`), so nothing
is linked twice.

Nothing here is part of the desktop Cargo graph. The root `Cargo.toml` excludes `mobile/ffi`,
which has its own `[workspace]` and `Cargo.lock`, and `make check` runs
`mobile/scripts/check-mobile-shells.py` to keep that true.

## Layout

| Path | What |
| --- | --- |
| `ffi/Cargo.toml` | `somewhere-app-ffi` (`staticlib` + `cdylib`), git `rev` pins only |
| `ffi/bindgen/` | Host-only `uniffi-bindgen` at the same UniFFI version (`=0.32.2`) |
| `ffi/linux-stubs/ashpd/` | Stand-in for plugged-in's Linux-only portal crate (see below) |
| `ios/project.yml` | XcodeGen spec (iOS 16+, iPhone and iPad) |
| `ios/Somewhere/Info.plist` | `0.2.0`, numeric `CFBundleVersion`, `SWBuildSHA`, Stage Manager / Split View, `sw` scheme |
| `ios/Somewhere/Sources/` | SwiftUI app, Secure Enclave signer, `SomewhereRemote`, pairing, seats and workspaces, live session |
| `ios/scripts/build-ios.sh` | `xcodegen generate` + `xcodebuild`, signing and `devicectl` install |
| `android/` | Gradle project (AGP 8.7, Kotlin 2.1, compileSdk 35, minSdk 30, arm64-v8a) |
| `android/app/src/main/java/dev/fairlycertain/somewhere/` | Keystore signer, `SomewhereRemote`, home screen, live viewer |
| `scripts/build-mobile-deps.sh` | Builds `somewhere-app-ffi`, generates bindings, vendors everything |
| `scripts/check-mobile-shells.py` | Static versioning, packaging and pin guard (`make mobile`) |

## Wave 6 wiring

| Contract item | iOS / iPadOS | Android |
| --- | --- | --- |
| Pairing `sw://pair?daemon&token&tls_pin&addrs&iroh&relays` | `redeemPairUri(pairUri:label:)`; hint `ssh <host> sw admin seat pair` | same |
| Verification code | `controllerShortCode()` (`XXXX-XXXX-XXXX`, 60 bits) | same |
| Hardware signer | `SecureEnclaveP256Signer: HardwareP256SignerFfi` | `AndroidKeystoreP256Signer implements HardwareP256SignerFfi` (StrongBox, else TEE) |
| Host store & failover | `savedHostsJson()`, `importLegacyHostsJson(...)`, `forgetHost(...)`, `forgetAllHosts()`, `connectWithFailover(irohOnly:)`, `refreshWithFailover(forceRefresh:irohOnly:)` (parallel-raced direct HTTPS, sovereign iroh fallback, never fails over on `AuthRefused`) | same |
| Network change | `NWPathMonitor` → `PluggedInViewerSession.notifyNetworkChange` | `ConnectivityManager.NetworkCallback` → `PluggedInViewerSession.notifyNetworkChange` |
| Seats and workspaces | `seats_json` (`local`, `peers`, `sources`, `relay_descriptor`), `machines_json` | same |
| Signed access request | `requestPeerAccessSignedJson(peerDaemon:label:)` (`sw-seat-access-request-v1`) | same |
| Signed screen start | `preparePinnedViewer()` VO / VI node ids → `startScreenSignedJson(...)` → `viewer_grant` → `startPinnedViewer` | same |
| Stop and priority lockdown | `stopScreenJson(sessionId)` on leave; `engageLockdownForHostJson(targetDaemon:irohOnly:)` on a dedicated priority queue | `stopScreenJson(sessionId)` on leave; `engageLockdownForHostJson(targetDaemon, irohOnly)` on a dedicated priority executor |
| Camera gating | `MobileCameraCapturer` gated on `cameraCaptureWanted()` (`.live` only) | `MobileCameraCapturer` gated on `isCameraCaptureWanted()` (`LIVE` only) |
| HUD & relay warning | Always-visible `Relayed · Low-Bandwidth` pill outside collapsible `PluggedInWaterfallHudOverlay` | Always-visible `Relayed · Low-Bandwidth` pill outside collapsible `PluggedInHudOverlayView` |

## Versioning (G5)

- Marketing version: `0.2.0` everywhere (`CFBundleShortVersionString`, Android `versionName`,
  `somewhere-app-ffi`).
- Build number: `BUILD_NUMBER` from CI, else `git rev-list --count HEAD`. It is always a positive
  integer (`CFBundleVersion`, Android `versionCode`).
- Commit: `SWBuildSHA` in `Info.plist`, `BuildConfig.SW_BUILD_SHA` on Android.

## Build

```sh
# somewhere-app-ffi for iOS (device + simulator) and Android, plus bindings and surfaces
mobile/scripts/build-mobile-deps.sh --ios --android

# iOS / iPadOS (needs Xcode and `brew install xcodegen`)
mobile/ios/scripts/build-ios.sh --simulator
mobile/ios/scripts/build-ios.sh --install --udid <device-udid>   # signed, then devicectl install

# Android (needs JDK 17 or 21, Gradle 8.9+ and the Android SDK + NDK 27.1)
cd mobile/android && gradle :app:assembleRelease
adb install -r app/build/outputs/apk/release/app-release.apk
```

`build-ios.sh --install` signs with Apple Development (automatic signing) for `--team`, or the
team of a local wildcard development profile. Android release builds sign with
`SW_ANDROID_KEYSTORE` when set, else the local debug keystore.

### Outputs (git-ignored)

- `ios/vendor/PluggedInAppleSurface/`: Swift package with `PluggedInAppleSurface` (from the
  plugged-in rev), `SomewhereAppFFI` (generated Swift) and `PluggedInFFI.xcframework`
  (`ios-arm64` + `ios-arm64-simulator` `libsomewhere_app_ffi.a`; clang modules `PluggedInFFI` and
  `SomewhereAppFFIC`).
- `android/app/src/main/jniLibs/arm64-v8a/libplugged_in_ffi.so`: the combined library, SONAME
  `libplugged_in_ffi.so`, loaded once by `PluggedInNativeBridge` (JNI) and by the UniFFI Kotlin
  bindings (JNA). The script checks 16 KB `LOAD` alignment with `llvm-objdump -p`.
- `android/app/vendor/`: `dev.pluggedin.surface` sources and `uniffi.sw_client_{core,remote}`.

The Android build keeps JNI libraries uncompressed (`jniLibs.useLegacyPackaging = false`), so AGP
aligns them to 16 KB pages for Android 15+ devices.

## Workarounds for the pinned revs

- **`ashpd` stub.** plugged-in-platform depends on `ashpd 0.14` under `cfg(target_os = "linux")`,
  which needs `tokio >= 1.54.1`, while sw-client-remote pins `tokio = 1.53.3`. Cargo resolves
  every target, so `ffi/linux-stubs/ashpd` stands in for it. It never builds for iOS or Android.
- **Seeded lockfile.** `ffi/Cargo.lock` starts from somewhere's lock because somewhere pins
  `serde = 1.0.229`, which crates.io has yanked.
- **Generated-code fixes** in `build-mobile-deps.sh`: sw-client-core names a UniFFI argument
  `signed` (a C keyword) and an error field `message` (clashes with Kotlin `Throwable.message`);
  the script renames both in the vendored header and Kotlin. Neither changes the ABI.

## Key custody

| Platform | Primary | Fallback | Reported as |
| --- | --- | --- | --- |
| iOS / iPadOS | `CryptoKit.SecureEnclave.P256.Signing` | Keychain software key (Simulator) | `secure_enclave` / `software` |
| Android | Keystore EC `secp256r1` in StrongBox | Keystore in the TEE | `strongbox` / `tee` |

Controller id: `p256:<sha256(SubjectPublicKeyInfo DER)>`.
