# Mobile Viewport Zoom & Touch Ergonomics Plan

Designed in consultation with Claude Opus 5.6 for the Somewhere Android and iOS screen-share viewers (`plugged-in` native surfaces + `somewhere-desktop` mobile apps).

## Architecture Decision

Put all viewport maths and multi-touch gesture arbitration in **Rust (`plugged-in-core`, `#![forbid(unsafe_code)]`, zero hot-path allocations)** rather than splitting state across Swift, Java, and Rust. Both native surfaces become thin adapters that submit whole touch frames + layout/insets + monotonic timestamps, render the returned `(ox, oy, cw, ch, zoom)` transform, and fire platform haptics / tick loops only when requested.

### Key UX Defaults
- **Two-finger rule:** two-finger parallel drag always scrolls the remote desktop; two-finger pinch always zooms and pans the local viewport. Locked per gesture until all fingers lift, with zero remote events emitted before disambiguation.
- **Default mode:** Trackpad on phones, Direct on tablets, saved per device, with a one-tap **Touch / Trackpad** toggle and **Zoom (`Fit` / `2.0×`)** toggle as the first two buttons in the viewer toolbar.
- **Direct mode:** tap = left click (300 ms / 24 pt double-tap coordinate snapping, double `MouseAbs` before click), 1-finger drag = pan whenever zoomed or occluded (else hover), 400 ms hold + haptic = drag arm (move > 6 pt drags with edge auto-pan; lift without moving = right click), letterbox taps ignored.
- **Trackpad mode:** 1-finger drag = relative cursor scaled by `1 / (F·z)` with deadzone cursor-follow (`min(20%, 96 pt)`), tap = left click with 180 ms tap-then-drag release window, two-finger tap = right click, letterbox usable as trackpad.
- **Insets & zoom range:** `1.0×` to `clamp(videoPx / fit, 4.0, 10.0)`, snap-to-`1.0×` below `1.08×`, hard edge clamps incorporating toolbar, Code Keys bar, safe areas, and IME/keyboard height so the bottom taskbar/terminal is always reachable.

## Phases

### Phase 0: Foundational Input & Host Fixes (`plugged-in`)
- Unify input sequence counters across touch gestures and mouse/Pencil/scroll/keyboard in `plugged-in-ffi` (`apple.rs`, `android.rs`) so mixing inputs never drops clicks.
- Add macOS `kCGMouseEventClickState` tracking in `plugged-in-platform/src/macos/inject.rs` so double-click works reliably on Mac hosts.
- Fix `TouchGestureEngine::set_mode` to cancel active gestures cleanly.
- **Testable outcome:** unit tests prove mixed gesture + direct pointer sequences stay strictly monotonic and macOS double-click state increments properly; `make check` passes.

### Phase 1: Rust Viewport & Unified Touch Engine (`plugged-in-core` + `plugged-in-ffi`)
- Add `plugged-in-core/src/viewport.rs` (`ViewportLayout`, `ViewportInsets`, `ViewportState`, `ViewportTouchEngine`) with full forward/inverse projection, focal-point pinch, inset-aware clamping, rotation/resolution rules, deadzone cursor-follow, edge auto-pan, double-tap snapping, hold-drag, and tap-drag.
- Expose UI-thread viewport FFI (`plugged-in-ffi/src/viewport.rs`, `apple.rs`, `android.rs`, `plugged_in_ffi.h`, `PluggedInNativeBridge.java`) plus Android video-size publication from `on_surface_rendered`.
- **Testable outcome:** deterministic + 100k-step randomized fuzz tests in `plugged-in-core` pass all invariants (no scroll/button leak on pinch, zero held buttons when idle/cancelled, balanced scroll `Began`/`Ended`, round-trip maths, all 4 edges reachable with any insets, zero hot-path allocs); `make check` and `phase6_multispeed_hillclimb` pass.

### Phase 2: iOS Metal Surface (`plugged-in/packages/apple-surface`)
- Update `PluggedInMetalRenderer.swift`: retain last `IOSurface` with `IOSurfaceIncrementUseCount` / `DecrementUseCount`, render 4-vertex quad placed from `(ox, oy, cw, ch)` over full drawable viewport, add 2×2 luma downsample (`< 0.75×`) and sharp-bilinear luma (`> 2.0×`), and support static-frame redraw without inflating presentation telemetry.
- Update `PluggedInMetalVideoView.swift` & `PluggedInViewerSession.swift`: bind UI-thread viewport handle, submit whole coalesced touch frames with real timestamps, run on-demand `CADisplayLink`, trigger haptics, fix I-beam cursor contrast, and keep cursor + viewport synchronised.
- **Testable outcome:** Swift unit tests verify quad placement, static redraw without telemetry inflation, and cursor alignment; `PluggedInAppleSurface` builds cleanly for iOS Simulator.

### Phase 3: Android Surface (`plugged-in/packages/android-surface`)
- Update `PluggedInSurfaceView.java`, `PluggedInCursorOverlayView.java`, `PluggedInViewerSession.java`, `PluggedInNativeBridge.java`:
  - Read live decoded video dimensions from native bridge and update aspect-fit layout (fixing 16:10 / ultrawide stretching).
  - Apply `(ox, oy, scale)` via `SurfaceView` pivot `(0,0)` + `setScaleX/Y` + `setTranslationX/Y` without resizing `LayoutParams` (zero `surfaceChanged` churn, zero-copy `AMediaCodec`).
  - Move touch/generic-motion listeners to the parent `PluggedInSurfaceView` container, deduplicate `TOOL_TYPE_MOUSE`, submit whole historical touch frames with real timestamps, run on-demand `Choreographer` tick + haptics, and recompute cursor on every viewport or `PICR` update.
- **Testable outcome:** JVM unit tests cover touch/viewport adapter logic and packing; Android surface compiles cleanly with zero warnings.

### Phase 4: Mobile App Controls & Ergonomics (`somewhere-desktop/mobile/`)
- **iOS (`LiveScreenSessionView.swift`, `WorkspaceAndSeatPickerView.swift`, `CodeKeysKeyboardBar.swift`, `Info.plist`):**
  - Add `CADisableMinimumFrameDurationOnPhone`, switch viewer presentation to `fullScreenCover` + explicit Close + `defersSystemGestures`, add Touch/Trackpad & Zoom toolbar buttons first, transient zoom badge, live inset reporting (bars + safe areas + keyboard), compact landscape Code Keys, and VoiceOver zoom/pan actions.
- **Android (`ScreenViewerActivity.java`, `CodeKeysBarView.java`):**
  - Sticky immersive bars, Back closes keys first then confirms exit, click-blocking toolbar containers, Touch/Trackpad & Zoom toolbar buttons first (`>= 48dp`), transient zoom badge, live IME + bar inset reporting, compact landscape Code Keys, and TalkBack zoom actions.
- **Testable outcome:** `check-mobile-shells.py` (extended with new guards) passes; Android and iOS UI logic unit tests pass.

### Phase 5: Pin, Cross-Platform Build, Verification & Adversarial Review
- Commit and push `plugged-in` `main`; pin the new 40-hex rev in `somewhere-desktop/mobile/ffi/Cargo.toml` + `Cargo.lock`.
- Build & test Android (`build-mobile-deps.sh --android`, `gradle :app:testDebugUnitTest :app:assembleRelease`) on Linux.
- Build & test iOS (`build-mobile-deps.sh --ios`, `build-ios.sh --simulator`, Swift XCTest) on Mac (`ssh mac`).
- Run final adversarial code review with Claude Opus 5.6 across all changes, fix any findings, and push `somewhere-desktop` `main`.

### Phase 6: Native On-Screen Software Keyboard (`somewhere-desktop/mobile/`)
- **Android (`SoftKeyboardMapper.java`, `RemoteKeyboardInputView.java`, `CodeKeysBarView.java`, `ScreenViewerActivity.java`, `AndroidManifest.xml`):**
  - Hidden 1×1 IME anchor (`NO_SUGGESTIONS | VISIBLE_PASSWORD`, `NO_FULLSCREEN | NO_EXTRACT_UI | NO_PERSONALIZED_LEARNING`), `setDecorFitsSystemWindows(false)` + `stateAlwaysHidden|adjustResize`, `insets.isVisible(WindowInsets.Type.ime())` detection, single-row modifier + arrow + `Done` accessory strip above the IME (main toolbar hidden while typing), host-projected `ComposingBuffer` diffing (handling unmapped characters, UTF-16 vs code-point deletions, long compositions, and latched modifiers cleanly), and pure-JVM `routeKeyEvent` fallback forwarding without premature `restartInput()`.
- **iOS (`RemoteSoftwareKeyboard.swift`, `LiveScreenSessionView.swift`):**
  - Invisible 1×1 `UIKeyInput` proxy (`asciiCapable`, terminal-safe `UITextInputTraits`), self-sizing `UIInputView` accessory bar (`Esc`, `Tab`, `Ctrl`, `Alt`, `Cmd`, `Shift`, arrows, `Home`, `End`, `Del`, `Done`, 44 pt touch targets, safe-area inset aware), focus hold so touching/panning the remote desktop does not dismiss the keyboard, automatic first-responder handback to `PluggedInMetalVideoView` on dismiss/foreground return, and floating/undocked keyboard height filtering.
- **Testable outcome:** `check-mobile-shells.py`, Android `:app:testDebugUnitTest :app:assembleRelease` (including `SoftKeyboardMapperTest` host-sim and AOSP deactivation regression tests), iOS Simulator build (`build-ios.sh --simulator`), and Claude Opus 5.6 adversarial sign-off all pass.

## What's Next (Device Checks & Follow-ups)
- Confirm iPad hardware-keyboard-only accessory bar safe-area layout and iPadOS built-in keyboard dismiss key on a physical iPad.
- Optional future enhancement: Unicode text injection channel for non-ASCII accented characters (such as Irish fadas) beyond US-ANSI USB HID.
