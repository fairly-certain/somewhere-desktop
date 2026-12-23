import AVFAudio
import AVFoundation
import Network
import PluggedInAppleSurface
import SwiftUI

/// Live zero-copy screen session: `PluggedInAppleSurface` video, the plugged-in Waterfall HUD
/// (carrier tier, `Relayed · Low-Bandwidth` pill, 10 Hz encode / wire / decode / present /
/// to-vsync waterfall, stress presets, Flight-Recorder bundle export), floating Pro Toolbar
/// (Sound, Mic, Camera, Flip, Quality Preset, Code Keys, HUD, Emergency Seat Lockdown),
/// Wi-Fi <-> cellular rebinds, and Emergency Seat Lockdown.
struct LiveScreenSessionView: View {
    let target: SeatTarget

    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @StateObject private var session = PluggedInViewerSession()
    @StateObject private var network = NetworkPathObserver()
    @StateObject private var codeKeys = CodeKeysController()
    @State private var cameraCapturer = MobileCameraCapturer()
    @State private var showHud = false
    @State private var showCodeKeys = false
    @State private var showSoftKeyboard = false
    @State private var status = "Connecting…"
    /// The host was reached at least once in this session, so losing it means the session ended.
    @State private var hostReached = false
    @State private var sessionEnded = false
    @State private var soundErrorNotice: String?
    @State private var mediaErrorNotice: String?
    @State private var displayedSoundState: PluggedInSoundState = .unavailable
    @State private var displayedMicState: PluggedInMicState = .unavailable
    @State private var displayedCameraState: PluggedInCameraState = .unavailable
    @State private var displayedCameraFacing: PluggedInCameraFacing = .front
    @State private var permissionGeneration: UInt64 = 0
    @State private var connectGeneration: UInt64 = 0
    @State private var lockdownOutcome: LockdownOutcome?
    @State private var lockdownTarget: PairedHost?
    @State private var sessionId: String?
    @State private var bundle: URL?
    @State private var topChromeHeight: CGFloat = 56
    @State private var bottomChromeHeight: CGFloat = 76
    @State private var keyboardHeight: CGFloat = 0
    @State private var lastKeyboardFrame: CGRect = .zero
    @State private var containerFullFrame: CGRect = .zero
    @State private var safeAreaInsets: EdgeInsets = EdgeInsets()
    @State private var showZoomBadge = false
    @State private var zoomBadgeHideTask: Task<Void, Never>?
    @State private var keyboardCancelBus = RemoteKeyboardCancelBus()
    @State private var shownAsciiOnlyNotice = false

    private static let touchModeDefaultsKey = "somewhere.mobile.touchMode"

    private static func savedTouchMode() -> PluggedInTouchMode {
        if let raw = UserDefaults.standard.object(forKey: touchModeDefaultsKey) as? Int {
            return raw == Int(PluggedInTouchMode.trackpad.rawValue) ? .trackpad : .direct
        }
        // Default Trackpad on phones (fingertips cannot hit 16 px targets at fit); Direct on iPad.
        return UIDevice.current.userInterfaceIdiom == .phone ? .trackpad : .direct
    }

    private func saveTouchMode(_ mode: PluggedInTouchMode) {
        UserDefaults.standard.set(Int(mode.rawValue), forKey: Self.touchModeDefaultsKey)
    }

    private func recomputeKeyboardHeight() {
        guard !lastKeyboardFrame.isEmpty, containerFullFrame.height > 0 else {
            keyboardHeight = 0
            return
        }
        // Ignore floating / undocked iPad keyboards (narrow or detached from bottom edge) so they
        // do not shrink the docked viewport safe area.
        let isDockedWidth = lastKeyboardFrame.width >= containerFullFrame.width * 0.85
        let isDockedBottom = lastKeyboardFrame.maxY >= containerFullFrame.maxY - 8
        guard isDockedWidth && isDockedBottom else {
            keyboardHeight = 0
            return
        }
        keyboardHeight = max(0, containerFullFrame.maxY - lastKeyboardFrame.minY)
    }

    private func updateContainerFrame(_ proxy: GeometryProxy) {
        let frame = proxy.frame(in: .global)
        containerFullFrame = CGRect(
            x: frame.minX - proxy.safeAreaInsets.leading,
            y: frame.minY - proxy.safeAreaInsets.top,
            width: frame.width + proxy.safeAreaInsets.leading + proxy.safeAreaInsets.trailing,
            height: frame.height + proxy.safeAreaInsets.top + proxy.safeAreaInsets.bottom
        )
    }

    private func updateViewportInsets() {
        let topInset = max(safeAreaInsets.top, topChromeHeight)
        let bottomChrome = showSoftKeyboard ? 0 : bottomChromeHeight
        let bottomInset = max(safeAreaInsets.bottom, max(bottomChrome, keyboardHeight))
        session.setViewportInsets(
            top: topInset,
            bottom: bottomInset,
            left: safeAreaInsets.leading,
            right: safeAreaInsets.trailing
        )
    }

    private func flashZoomBadge() {
        zoomBadgeHideTask?.cancel()
        if !showZoomBadge {
            if reduceMotion {
                showZoomBadge = true
            } else {
                withAnimation(.easeOut(duration: 0.12)) {
                    showZoomBadge = true
                }
            }
        }
        guard !session.isPinching else { return }
        zoomBadgeHideTask = Task { @MainActor in
            try? await Task.sleep(nanoseconds: 1_200_000_000)
            guard !Task.isCancelled, !session.isPinching else { return }
            if reduceMotion {
                showZoomBadge = false
            } else {
                withAnimation(.easeOut(duration: 0.22)) {
                    showZoomBadge = false
                }
            }
        }
    }

    var body: some View {
        GeometryReader { proxy in
            ZStack(alignment: .topLeading) {
                Color.black.ignoresSafeArea()
                RemoteSoftwareKeyboardBridge(
                    isPresented: $showSoftKeyboard,
                    isSceneActive: scenePhase == .active,
                    codeKeys: codeKeys,
                    cancelBus: keyboardCancelBus,
                    sendKey: { hid, pressed in
                        session.sendKey(hidUsage: hid, pressed: pressed)
                    },
                    supportsTextCommit: {
                        session.supportsTextCommit
                    },
                    sendTextCommit: { text in
                        session.sendTextCommit(text)
                    },
                    cancelTextCommits: {
                        session.cancelPendingTextCommits()
                    },
                    onAsciiOnlySkipped: {
                        guard !shownAsciiOnlyNotice else { return }
                        shownAsciiOnlyNotice = true
                        mediaErrorNotice = "This host supports ASCII keyboard input only"
                    }
                )
                .frame(width: 1, height: 1)
                .allowsHitTesting(false)
                PluggedInVideoSurface(session: session)
                    .ignoresSafeArea()
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel("Remote desktop \(target.title)")
                    .accessibilityValue(
                        session.viewportZoomLabel == "Fit"
                            ? "Fit to screen"
                            : "Zoom \(session.viewportZoomLabel.replacingOccurrences(of: "×", with: "x"))"
                    )
                    .accessibilityAction(named: "Zoom In") {
                        session.zoomBy(1.5)
                        flashZoomBadge()
                    }
                    .accessibilityAction(named: "Zoom Out") {
                        session.zoomBy(1.0 / 1.5)
                        flashZoomBadge()
                    }
                    .accessibilityAction(named: "Reset Zoom") {
                        session.resetZoom()
                        flashZoomBadge()
                    }
                    .accessibilityAction(named: "Pan Left") { session.panBy(dx: 120, dy: 0) }
                    .accessibilityAction(named: "Pan Right") { session.panBy(dx: -120, dy: 0) }
                    .accessibilityAction(named: "Pan Up") { session.panBy(dx: 0, dy: 120) }
                    .accessibilityAction(named: "Pan Down") { session.panBy(dx: 0, dy: -120) }

                if sessionEnded {
                    sessionEndedCard
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }

                if showZoomBadge {
                    HStack {
                        Spacer()
                        Text(session.viewportZoomLabel)
                            .font(.subheadline.monospacedDigit().weight(.semibold))
                            .foregroundStyle(.white)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 6)
                            .background(.ultraThinMaterial, in: Capsule())
                            .overlay(Capsule().stroke(Color.white.opacity(0.24), lineWidth: 1))
                            .padding(.top, max(safeAreaInsets.top, topChromeHeight) + 8)
                        Spacer()
                    }
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
                    .transition(reduceMotion ? .identity : .opacity)
                }

                VStack(alignment: .leading, spacing: 0) {
                    VStack(alignment: .leading, spacing: 4) {
                        statusBar
                            .padding(.horizontal, 12)
                            .padding(.top, 8)
                        // ADR-006 §5 (S4): always-visible warning pill outside the collapsible HUD.
                        if session.isRunning && session.wanHud.isRelayedLowBandwidth {
                            Pill(
                                text: session.wanHud.pillLabel ?? "Relayed · Low-Bandwidth",
                                tint: .orange
                            )
                            .padding(.horizontal, 12)
                            .accessibilityLabel("Connection warning")
                            .accessibilityValue("Relayed low-bandwidth connection")
                        }
                        if let soundErrorNotice {
                            Pill(text: soundErrorNotice, tint: .red)
                                .padding(.horizontal, 12)
                                .accessibilityLabel("Sound error")
                                .accessibilityValue(soundErrorNotice)
                                .accessibilityHint("Tap Sound to retry.")
                        }
                        if session.isRunning && session.stats.controlElsewhere {
                            Pill(text: "Another device is in control", tint: .orange)
                                .padding(.horizontal, 12)
                                .accessibilityHint("You can take over when it stops.")
                        }
                        if let mediaErrorNotice {
                            Pill(text: mediaErrorNotice, tint: .orange)
                                .padding(.horizontal, 12)
                                .accessibilityLabel("Media notice")
                                .accessibilityValue(mediaErrorNotice)
                        }
                    }
                    .background(
                        GeometryReader { barProxy in
                            Color.clear.preference(
                                key: TopChromeHeightKey.self,
                                value: barProxy.size.height + proxy.safeAreaInsets.top
                            )
                        }
                    )

                    if showHud {
                        PluggedInWaterfallHudOverlay(session: session, isExpanded: $showHud) { json in
                            saveBundle(json)
                        }
                        .frame(maxWidth: 460, alignment: .leading)
                    }

                    Spacer(minLength: 0)

                    if !showSoftKeyboard {
                        VStack(spacing: 8) {
                            proToolbar
                            if showCodeKeys {
                                CodeKeysKeyboardBar(
                                    controller: codeKeys,
                                    compact: verticalSizeClass == .compact
                                ) { hid, pressed in
                                    session.sendKey(hidUsage: hid, pressed: pressed)
                                }
                                .transition(reduceMotion ? .identity : .move(edge: .bottom).combined(with: .opacity))
                            }
                        }
                        .padding(.horizontal, 12)
                        .padding(.bottom, 10)
                        .background(
                            GeometryReader { barProxy in
                                Color.clear.preference(
                                    key: BottomChromeHeightKey.self,
                                    value: barProxy.size.height + proxy.safeAreaInsets.bottom
                                )
                            }
                        )
                    }
                }
            }
            .onAppear {
                session.hudExpanded = showHud
                safeAreaInsets = proxy.safeAreaInsets
                updateContainerFrame(proxy)
                recomputeKeyboardHeight()
                updateViewportInsets()
            }
            .onChange(of: proxy.safeAreaInsets) { newInsets in
                safeAreaInsets = newInsets
                updateContainerFrame(proxy)
                recomputeKeyboardHeight()
                updateViewportInsets()
            }
            .onChange(of: proxy.size) { _ in
                updateContainerFrame(proxy)
                recomputeKeyboardHeight()
                updateViewportInsets()
            }
        }
        .onPreferenceChange(TopChromeHeightKey.self) { height in
            topChromeHeight = height
            updateViewportInsets()
        }
        .onPreferenceChange(BottomChromeHeightKey.self) { height in
            bottomChromeHeight = height
            updateViewportInsets()
        }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillChangeFrameNotification)) { note in
            if let frame = note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect {
                lastKeyboardFrame = frame
                recomputeKeyboardHeight()
                updateViewportInsets()
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillHideNotification)) { _ in
            // Only clear docked keyboard height here — iPadOS also posts `keyboardWillHide` when
            // floating/undocking or rotating; actual dismissal comes from `resignFirstResponder()`.
            lastKeyboardFrame = .zero
            keyboardHeight = 0
            updateViewportInsets()
        }
        .onChange(of: showSoftKeyboard) { visible in
            if !visible {
                codeKeys.releaseAllModifiers { hid, pressed in
                    session.sendKey(hidUsage: hid, pressed: pressed)
                }
            }
            updateViewportInsets()
        }
        .onChange(of: session.isPinching) { pinching in
            if pinching {
                flashZoomBadge()
            } else if showZoomBadge {
                flashZoomBadge()
            }
        }
        .onChange(of: session.viewportZoomLabel) { _ in
            if session.isPinching {
                flashZoomBadge()
            }
        }
        .onChange(of: showHud) { expanded in
            session.hudExpanded = expanded
        }
        .onChange(of: reduceMotion) { enabled in
            session.setReduceMotion(enabled)
        }
        .defersSystemGestures(on: .all)
        .statusBarHidden(verticalSizeClass == .compact)
        .sheet(item: $bundle) { url in
            ShareLink(item: url) {
                Label("Share \(url.lastPathComponent)", systemImage: "square.and.arrow.up")
            }
            .presentationDetents([.height(160)])
        }
        .confirmationDialog(
            lockdownTarget.map { "Lock down \($0.label) (\($0.daemon))?" } ?? "Lock down host?",
            isPresented: Binding(
                get: { lockdownTarget != nil },
                set: { if !$0 { lockdownTarget = nil } }
            ),
            titleVisibility: .visible
        ) {
            if let confirmed = lockdownTarget {
                Button("Lock Down \(confirmed.label)", role: .destructive) {
                    let targetDaemon = confirmed.daemon
                    lockdownTarget = nil
                    triggerLockdown(targetDaemon: targetDaemon)
                }
            }
            Button("Cancel", role: .cancel) {
                lockdownTarget = nil
            }
        } message: {
            if let confirmed = lockdownTarget {
                Text("This stops the viewer, ends every active screen session, and revokes all unattended access on \(confirmed.daemon).")
            }
        }
        .task {
            session.touchMode = Self.savedTouchMode()
            session.setReduceMotion(reduceMotion)
            session.onRemotePointerAction = { [keyboardCancelBus] in
                keyboardCancelBus.cancelPendingPaste()
            }
            syncDisplayedMediaStates()
            network.start { kind, interface in
                session.notifyNetworkChange(kind, interfaceName: interface)
            }
            await start()
        }
        .onDisappear {
            connectGeneration &+= 1
            zoomBadgeHideTask?.cancel()
            network.stop()
            stop()
        }
        .onChange(of: scenePhase) { phase in
            if phase != .active {
                showSoftKeyboard = false
                // Only actual backgrounding invalidates an in-flight system permission alert;
                // transient `.inactive` occurs while the iOS permission sheet itself is displayed.
                if phase == .background {
                    permissionGeneration &+= 1
                }
                _ = session.setMicEnabled(false)
                _ = session.setCameraEnabled(false)
                cameraCapturer.stop()
                syncDisplayedMediaStates()
                codeKeys.releaseAllModifiers { hid, pressed in
                    session.sendKey(hidUsage: hid, pressed: pressed)
                }
            }
            session.handleScenePhase(phase)
        }
        .onChange(of: showCodeKeys) { visible in
            if !visible {
                codeKeys.releaseAllModifiers { hid, pressed in
                    session.sendKey(hidUsage: hid, pressed: pressed)
                }
            }
        }
        .onChange(of: session.soundState) { state in
            displayedSoundState = state
            if state == .receiving {
                soundErrorNotice = nil
            }
        }
        .onChange(of: session.micState) { state in
            displayedMicState = state
            if state == .live {
                mediaErrorNotice = nil
            }
        }
        .onChange(of: session.cameraState) { state in
            displayedCameraState = state
            reconcileCameraCapture()
        }
        .onChange(of: session.stats) { stats in
            showLinkStatus(stats)
        }
        .onChange(of: session.isRunning) { _ in
            reconcileCameraCapture()
        }
        .onChange(of: session.cameraFacing) { newFacing in
            displayedCameraFacing = newFacing
            if cameraCapturer.active && cameraCapturer.targetFacing != newFacing {
                cameraCapturer.switchFacing(to: newFacing)
            }
        }
    }

    private var statusTint: Color {
        if let outcome = lockdownOutcome {
            return outcome.isConfirmed ? .green : .red
        }
        return session.isRunning && status == "Live" ? .green : .orange
    }

    /// Keep the status pill true for the whole session. The last picture stays up after it ends.
    private func showLinkStatus(_ stats: PluggedInViewerStats) {
        guard session.isRunning, sessionId != nil, lockdownOutcome == nil, !sessionEnded else { return }
        if stats.peerAddr != nil {
            hostReached = true
        } else if hostReached {
            status = "Disconnected"
            sessionEnded = true
            showSoftKeyboard = false
            return
        }
        switch stats.status {
        case "live", "idle_skipping", "degraded":
            status = "Live"
        case "reconnecting":
            status = "Reconnecting…"
        default:
            status = "Waiting for picture…"
        }
    }

    private var sessionEndedCard: some View {
        VStack(spacing: 12) {
            Text("Screen sharing stopped")
                .font(.headline)
            Text("\(target.title) ended this session, or the connection was lost.")
                .font(.subheadline)
                .multilineTextAlignment(.center)
                .foregroundStyle(.secondary)
            Button("Reconnect") {
                stop()
                Task { await start() }
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.large)
        }
        .padding(24)
        .frame(maxWidth: 360)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 20))
        .padding(24)
    }

    private var soundPresentation: SoundPresentation {
        SoundPresentation(state: displayedSoundState)
    }

    private var micPresentation: MicPresentation {
        MicPresentation(state: displayedMicState)
    }

    private var cameraPresentation: CameraPresentation {
        CameraPresentation(state: displayedCameraState)
    }

    private var proToolbar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                touchModeButton
                zoomButton
                typeKeyboardButton
                soundButton
                micButton
                cameraButton
                flipCameraButton
                qualityMenu
                keysToggleButton
                hudToggleButton
                lockdownButton
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 6)
        }
        .background(.ultraThinMaterial, in: Capsule())
        .overlay(Capsule().stroke(Color.white.opacity(0.18), lineWidth: 1))
    }

    private var touchModeButton: some View {
        let isTrackpad = session.touchMode == .trackpad
        return Button {
            let next: PluggedInTouchMode = isTrackpad ? .direct : .trackpad
            session.touchMode = next
            saveTouchMode(next)
        } label: {
            toolbarItemLabel(
                title: isTrackpad ? "Trackpad" : "Touch",
                systemImage: isTrackpad ? "rectangle.and.hand.point.up.left.filled" : "hand.tap",
                tint: isTrackpad ? .accentColor : .white
            )
        }
        .accessibilityLabel("Pointer mode")
        .accessibilityValue(isTrackpad ? "Trackpad" : "Direct touch")
        .accessibilityHint("Double-tap to switch between Trackpad and Direct touch.")
    }

    private var zoomButton: some View {
        let label = session.viewportZoomLabel
        let zoomed = label != "Fit"
        return Button {
            session.toggleZoom()
            flashZoomBadge()
        } label: {
            toolbarItemLabel(
                title: label,
                systemImage: zoomed ? "arrow.down.right.and.arrow.up.left" : "plus.magnifyingglass",
                tint: zoomed ? .accentColor : .white
            )
        }
        .accessibilityLabel("Viewport zoom")
        .accessibilityValue(
            zoomed
                ? "\(label.replacingOccurrences(of: "×", with: "")) times"
                : "Fit to screen"
        )
        .accessibilityHint(zoomed ? "Double-tap to reset to fit." : "Double-tap to zoom in.")
    }

    private var typeKeyboardButton: some View {
        Button {
            showCodeKeys = false
            showSoftKeyboard.toggle()
            updateViewportInsets()
        } label: {
            toolbarItemLabel(
                title: "Type",
                systemImage: "character.cursor.ibeam",
                tint: showSoftKeyboard ? .accentColor : .white
            )
        }
        .accessibilityLabel("Software keyboard")
        .accessibilityValue(showSoftKeyboard ? "Shown" : "Hidden")
        .accessibilityHint("Double-tap to type using the phone keyboard.")
    }

    private var soundButton: some View {
        let presentation = soundPresentation
        return Button {
            handleSoundTap()
        } label: {
            toolbarItemLabel(
                title: "Sound",
                systemImage: presentation.systemImage,
                tint: presentation.isInteractive ? presentation.tint : .secondary
            )
        }
        .disabled(!presentation.isInteractive)
        .accessibilityLabel("Sound")
        .accessibilityValue(
            soundErrorNotice.map { "\(presentation.accessibilityValue). \($0)" }
                ?? presentation.accessibilityValue
        )
        .accessibilityHint(presentation.accessibilityHint)
        .animation(reduceMotion ? nil : .default, value: displayedSoundState)
    }

    private var micButton: some View {
        let presentation = micPresentation
        return Button {
            handleMicTap()
        } label: {
            toolbarItemLabel(
                title: presentation.title,
                systemImage: presentation.systemImage,
                tint: presentation.isInteractive ? presentation.tint : .secondary
            )
        }
        .disabled(!presentation.isInteractive)
        .accessibilityLabel(presentation.accessibilityLabel)
        .accessibilityValue(presentation.accessibilityValue)
        .accessibilityHint(presentation.accessibilityHint)
        .animation(reduceMotion ? nil : .default, value: displayedMicState)
    }

    private var cameraButton: some View {
        let presentation = cameraPresentation
        return Button {
            handleCameraTap()
        } label: {
            toolbarItemLabel(
                title: presentation.title,
                systemImage: presentation.systemImage,
                tint: presentation.isInteractive ? presentation.tint : .secondary
            )
        }
        .disabled(!presentation.isInteractive)
        .accessibilityLabel(presentation.accessibilityLabel)
        .accessibilityValue(presentation.accessibilityValue)
        .accessibilityHint(presentation.accessibilityHint)
        .animation(reduceMotion ? nil : .default, value: displayedCameraState)
    }

    private var flipCameraButton: some View {
        let facingText = displayedCameraFacing == .back ? "Back" : "Front"
        let enabled = session.isRunning && displayedCameraState != .captureFailed
        return Button {
            handleFlipCameraTap()
        } label: {
            toolbarItemLabel(
                title: "Flip",
                systemImage: "arrow.triangle.2.circlepath.camera",
                tint: enabled ? .white : .secondary
            )
        }
        .disabled(!enabled)
        .accessibilityLabel("Flip camera")
        .accessibilityValue(facingText)
        .accessibilityHint("Double-tap to switch between front and back camera.")
    }

    private var qualityMenu: some View {
        let preset = session.qualityPreset
        return Menu {
            ForEach(PluggedInQualityPreset.allCases, id: \.rawValue) { option in
                Button {
                    _ = session.setQualityPreset(option)
                } label: {
                    if option == preset {
                        Label(shortQualityLabel(option), systemImage: "checkmark")
                    } else {
                        Text(shortQualityLabel(option))
                    }
                }
            }
        } label: {
            toolbarItemLabel(
                title: shortQualityLabel(preset),
                systemImage: "slider.horizontal.3",
                tint: session.isRunning ? .white : .secondary
            )
        }
        .disabled(!session.isRunning)
        .accessibilityLabel("Quality preset")
        .accessibilityValue(preset.label)
        .accessibilityHint("Double-tap to choose Auto, Crisp, or Motion.")
    }

    private var keysToggleButton: some View {
        Button {
            if reduceMotion {
                showCodeKeys.toggle()
            } else {
                withAnimation(.easeInOut(duration: 0.18)) {
                    showCodeKeys.toggle()
                }
            }
        } label: {
            toolbarItemLabel(
                title: "Keys",
                systemImage: "keyboard",
                tint: showCodeKeys ? .accentColor : .white
            )
        }
        .accessibilityLabel("Code keys keyboard")
        .accessibilityValue(showCodeKeys ? "Shown" : "Hidden")
        .accessibilityHint("Double-tap to show or hide programmer keys.")
    }

    private var hudToggleButton: some View {
        Button {
            showHud.toggle()
        } label: {
            toolbarItemLabel(
                title: "HUD",
                systemImage: "waveform.path.ecg",
                tint: showHud ? .accentColor : .white
            )
        }
        .accessibilityLabel("Waterfall HUD")
        .accessibilityValue(showHud ? "Shown" : "Hidden")
    }

    private var lockdownButton: some View {
        Button(role: .destructive) {
            if let active = model.connectedHost ?? model.pairedHost {
                lockdownTarget = active
            }
        } label: {
            Label("Emergency Seat Lockdown", systemImage: "lock.shield")
                .labelStyle(.iconOnly)
                .font(.body.weight(.semibold))
                .foregroundStyle(.red)
                .frame(minWidth: 44, minHeight: 44)
        }
        .disabled(model.lockdownBusy)
        .accessibilityLabel("Emergency Seat Lockdown")
        .accessibilityHint("Double-tap to stop the viewer and lock down the remote seat.")
    }

    private func toolbarItemLabel(title: String, systemImage: String, tint: Color) -> some View {
        VStack(spacing: 2) {
            Image(systemName: systemImage)
                .font(.callout.weight(.semibold))
            Text(title)
                .font(.caption2.weight(.medium))
                .lineLimit(1)
        }
        .foregroundStyle(tint)
        .padding(.horizontal, 6)
        .frame(minWidth: 44, minHeight: 44)
        .contentShape(Rectangle())
    }

    private func shortQualityLabel(_ preset: PluggedInQualityPreset) -> String {
        switch preset {
        case .auto: return "Auto"
        case .crispText: return "Crisp"
        case .lowLatencyMotion: return "Motion"
        }
    }

    private var statusBar: some View {
        let sound = soundPresentation
        return ViewThatFits(in: .horizontal) {
            HStack(spacing: 8) {
                closeButton
                Pill(text: status, tint: statusTint)
                if let route = model.route {
                    Pill(text: route.label, tint: .blue)
                }
                Pill(text: sound.pillText, tint: sound.tint)
                    .accessibilityHidden(true)
                Spacer(minLength: 0)
                metricsText
            }
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 8) {
                    closeButton
                    Pill(text: status, tint: statusTint)
                    if let route = model.route {
                        Pill(text: route.label, tint: .blue)
                    }
                    Spacer(minLength: 0)
                }
                HStack(spacing: 8) {
                    Pill(text: sound.pillText, tint: sound.tint)
                        .accessibilityHidden(true)
                    Spacer(minLength: 0)
                    metricsText
                }
            }
        }
        .animation(reduceMotion ? nil : .default, value: status)
        .animation(reduceMotion ? nil : .default, value: displayedSoundState)
    }

    private var closeButton: some View {
        Button {
            connectGeneration &+= 1
            stop()
            dismiss()
        } label: {
            Image(systemName: "xmark")
                .font(.callout.weight(.semibold))
                .foregroundStyle(.white)
                .frame(minWidth: 44, minHeight: 44)
                .background(.ultraThinMaterial, in: Circle())
                .overlay(Circle().stroke(Color.white.opacity(0.2), lineWidth: 1))
        }
        .accessibilityLabel("Close screen session")
        .accessibilityHint("Double-tap to return to the host list.")
    }

    private var metricsText: some View {
        Text(String(format: "%.0f fps · %.2f Mbps · %.1f ms", session.stats.fps, session.stats.bitrateMbps, session.stats.rttMs))
            .font(.caption.monospacedDigit())
            .foregroundStyle(.white.opacity(0.85))
            .lineLimit(1)
    }

    private func syncDisplayedMediaStates() {
        displayedSoundState = session.soundState
        displayedMicState = session.micState
        displayedCameraState = session.cameraState
        displayedCameraFacing = session.cameraFacing
    }

    private func audioSessionNoticeIfPresent() -> String? {
        guard let notice = session.stats.notice,
              notice.localizedCaseInsensitiveContains("audio session")
        else {
            return nil
        }
        return notice
    }

    private func handleSoundTap() {
        switch displayedSoundState {
        case .off, .muted, .timedOut:
            let ok = session.setAudioMuted(false)
            if ok {
                soundErrorNotice = nil
            } else {
                soundErrorNotice = audioSessionNoticeIfPresent()
                    ?? "Could not enable sound. Tap Sound to retry."
            }
        case .awaitingHost, .waiting:
            _ = session.cancelSoundRequest()
            soundErrorNotice = audioSessionNoticeIfPresent()
        case .receiving:
            _ = session.setAudioMuted(true)
            soundErrorNotice = audioSessionNoticeIfPresent()
        case .unavailable, .outputFailed, .captureFailed, .interrupted, .stopped:
            break
        }
        displayedSoundState = session.soundState
    }

    private func handleMicTap() {
        switch displayedMicState {
        case .awaitingHost, .live:
            _ = session.setMicEnabled(false)
            displayedMicState = session.micState
        case .off, .muted:
            let gen = permissionGeneration
            Task { @MainActor in
                let granted = await requestMicrophonePermission()
                guard gen == permissionGeneration, scenePhase != .background else { return }
                guard granted else {
                    mediaErrorNotice = "Microphone permission denied. Enable it in Settings."
                    return
                }
                guard session.isRunning else { return }
                let ok = session.setMicEnabled(true)
                displayedMicState = session.micState
                mediaErrorNotice = ok ? nil : (audioSessionNoticeIfPresent() ?? "Could not enable microphone.")
            }
        case .unavailable, .captureFailed:
            break
        }
    }

    private func handleCameraTap() {
        switch displayedCameraState {
        case .awaitingHost, .live:
            stopCameraCapture(disableSession: true)
        case .off, .muted:
            let gen = permissionGeneration
            Task { @MainActor in
                let granted = await AVCaptureDevice.requestAccess(for: .video)
                guard gen == permissionGeneration, scenePhase != .background else { return }
                guard granted else {
                    mediaErrorNotice = "Camera permission denied. Enable it in Settings."
                    return
                }
                guard session.isRunning else { return }
                let ok = session.setCameraEnabled(true)
                displayedCameraState = session.cameraState
                guard ok else {
                    cameraCapturer.stop()
                    mediaErrorNotice = "Could not enable camera."
                    return
                }
                mediaErrorNotice = nil
                reconcileCameraCapture()
            }
        case .unavailable, .captureFailed:
            break
        }
    }

    private func reconcileCameraCapture() {
        // P4: only start AVCaptureSession when native reports cameraCaptureWanted() == true (.live).
        guard session.isRunning, session.cameraCaptureWanted() else {
            if cameraCapturer.active {
                cameraCapturer.stop()
            }
            return
        }
        let facing = session.cameraFacing
        displayedCameraFacing = facing
        if !cameraCapturer.active {
            guard AVCaptureDevice.authorizationStatus(for: .video) == .authorized else {
                mediaErrorNotice = "Camera permission required."
                stopCameraCapture(disableSession: true)
                return
            }
            cameraCapturer.start(
                facing: facing,
                onFrame: { frame in
                    guard frame.generation == cameraCapturer.currentGeneration else { return }
                    frame.y.withUnsafeBytes { yRaw in
                        frame.uv.withUnsafeBytes { uvRaw in
                            guard let yPtr = yRaw.bindMemory(to: UInt8.self).baseAddress,
                                  let uvPtr = uvRaw.bindMemory(to: UInt8.self).baseAddress else { return }
                            _ = session.pushCameraNv12(
                                y: yPtr,
                                yLen: frame.y.count,
                                uv: uvPtr,
                                uvLen: frame.uv.count,
                                width: frame.width,
                                height: frame.height,
                                yStride: frame.yStride,
                                uvStride: frame.uvStride,
                                facing: frame.facing,
                                rotationDeg: frame.rotationDeg,
                                captureTsUs: frame.captureTsUs
                            )
                        }
                    }
                },
                onError: { message in
                    mediaErrorNotice = message
                    stopCameraCapture(disableSession: true)
                }
            )
        } else if cameraCapturer.targetFacing != facing {
            cameraCapturer.switchFacing(to: facing)
        }
    }

    private func handleFlipCameraTap() {
        guard session.isRunning else { return }
        if displayedCameraFacing != session.cameraFacing {
            let authoritative = session.cameraFacing
            displayedCameraFacing = authoritative
            if cameraCapturer.active {
                cameraCapturer.switchFacing(to: authoritative)
            }
            return
        }
        if session.flipCamera() {
            let nextFacing = session.cameraFacing
            displayedCameraFacing = nextFacing
            if cameraCapturer.active {
                cameraCapturer.switchFacing(to: nextFacing)
            }
        }
    }

    private func stopCameraCapture(disableSession: Bool) {
        cameraCapturer.stop()
        if disableSession {
            _ = session.setCameraEnabled(false)
            displayedCameraState = session.cameraState
        }
    }

    private func requestMicrophonePermission() async -> Bool {
        if #available(iOS 17.0, *) {
            return await AVAudioApplication.requestRecordPermission()
        } else {
            return await withCheckedContinuation { continuation in
                AVAudioSession.sharedInstance().requestRecordPermission { granted in
                    continuation.resume(returning: granted)
                }
            }
        }
    }

    private func triggerLockdown(targetDaemon: String) {
        connectGeneration &+= 1
        showSoftKeyboard = false
        permissionGeneration &+= 1
        soundErrorNotice = nil
        mediaErrorNotice = nil
        _ = session.setMicEnabled(false)
        _ = session.setCameraEnabled(false)
        cameraCapturer.stop()
        codeKeys.releaseAllModifiers { hid, pressed in
            session.sendKey(hidUsage: hid, pressed: pressed)
        }
        session.stop()
        syncDisplayedMediaStates()
        sessionId = nil
        lockdownOutcome = nil
        status = "Viewer stopped · lockdown pending"
        Task {
            let outcome = await model.lockdown(targetDaemon: targetDaemon)
            lockdownOutcome = outcome
            status = outcome.statusText
        }
    }

    private func start() async {
        connectGeneration &+= 1
        let gen = connectGeneration
        status = "Connecting…"
        hostReached = false
        sessionEnded = false
        guard let ready = session.preparePinnedViewer() else {
            if gen == connectGeneration && !Task.isCancelled {
                status = "Could not bind viewer endpoints"
            }
            return
        }
        let prepId = ready.preparationId
        do {
            let started = try await model.startScreen(
                target,
                viewerVoPin: ready.controlNodeId,
                viewerViPin: ready.mediaNodeId
            )
            guard gen == connectGeneration, !Task.isCancelled else {
                session.cancelPreparedPinnedViewer(preparationId: prepId)
                Task { await model.stopScreen(sessionId: started.sessionId) }
                return
            }
            let flight = FileManager.default.temporaryDirectory.appendingPathComponent("somewhere-flight.bin").path
            if session.startPinnedViewer(grantJson: started.grantJson, flightPath: flight, preparationId: prepId) {
                sessionId = started.sessionId
                status = "Waiting for picture…"
                syncDisplayedMediaStates()
            } else {
                status = "Viewer failed to start"
                sessionId = nil
                await model.stopScreen(sessionId: started.sessionId)
            }
        } catch {
            session.cancelPreparedPinnedViewer(preparationId: prepId)
            guard gen == connectGeneration else { return }
            status = SomewhereRemote.describe(error)
        }
    }

    private func stop() {
        connectGeneration &+= 1
        showSoftKeyboard = false
        permissionGeneration &+= 1
        soundErrorNotice = nil
        mediaErrorNotice = nil
        _ = session.setMicEnabled(false)
        _ = session.setCameraEnabled(false)
        cameraCapturer.stop()
        codeKeys.releaseAllModifiers { hid, pressed in
            session.sendKey(hidUsage: hid, pressed: pressed)
        }
        session.stop()
        syncDisplayedMediaStates()
        if let id = sessionId {
            sessionId = nil
            Task { await model.stopScreen(sessionId: id) }
        }
    }

    private func saveBundle(_ json: String) {
        let stamp = Int(Date().timeIntervalSince1970)
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("somewhere-flight-\(stamp).json")
        do {
            try Data(json.utf8).write(to: url, options: .atomic)
            bundle = url
        } catch {
            status = "Export failed: \(error.localizedDescription)"
        }
    }
}

extension URL: @retroactive Identifiable {
    public var id: String { absoluteString }
}

/// `NWPathMonitor` → `PluggedInViewerSession.notifyNetworkChange` so a Wi-Fi <-> cellular move
/// rebinds both the Quinn and iroh media legs at once.
@MainActor
final class NetworkPathObserver: ObservableObject {
    private var monitor: NWPathMonitor?
    private var last: (PluggedInNetworkKind, String?)?

    func start(_ onChange: @escaping @MainActor (PluggedInNetworkKind, String?) -> Void) {
        stop()
        let monitor = NWPathMonitor()
        monitor.pathUpdateHandler = { [weak self] path in
            let kind: PluggedInNetworkKind
            if path.status != .satisfied {
                kind = .offline
            } else if path.usesInterfaceType(.wifi) {
                kind = .wifi
            } else if path.usesInterfaceType(.cellular) {
                kind = .cellular
            } else if path.usesInterfaceType(.wiredEthernet) {
                kind = .ethernet
            } else {
                kind = .wifi
            }
            let interface = path.availableInterfaces.first?.name
            Task { @MainActor [weak self] in
                guard let self else { return }
                defer { self.last = (kind, interface) }
                guard let last = self.last, last.0 != kind || last.1 != interface else { return }
                onChange(kind, interface)
            }
        }
        monitor.start(queue: DispatchQueue(label: "dev.fairlycertain.somewhere.path"))
        self.monitor = monitor
    }

    func stop() {
        monitor?.cancel()
        monitor = nil
        last = nil
    }
}

private struct SoundPresentation: Equatable {
    let pillText: String
    let systemImage: String
    let tint: Color
    let isInteractive: Bool
    let accessibilityValue: String
    let accessibilityHint: String

    init(state: PluggedInSoundState) {
        switch state {
        case .off:
            pillText = "Sound off"
            systemImage = "speaker.slash.fill"
            tint = .gray
            isInteractive = true
            accessibilityValue = "Off"
            accessibilityHint = "Double-tap to turn sound on."
        case .muted:
            pillText = "Sound muted"
            systemImage = "speaker.slash.fill"
            tint = .gray
            isInteractive = true
            accessibilityValue = "Muted"
            accessibilityHint = "Double-tap to turn sound on."
        case .timedOut:
            pillText = "Sound timed out"
            systemImage = "speaker.slash.fill"
            tint = .orange
            isInteractive = true
            accessibilityValue = "Timed out"
            accessibilityHint = "Double-tap to retry turning sound on."
        case .awaitingHost:
            pillText = "Waiting for host"
            systemImage = "xmark.circle"
            tint = .orange
            isInteractive = true
            accessibilityValue = "Waiting for host"
            accessibilityHint = "Double-tap to cancel sound request."
        case .waiting:
            pillText = "Connecting sound"
            systemImage = "xmark.circle"
            tint = .orange
            isInteractive = true
            accessibilityValue = "Connecting sound"
            accessibilityHint = "Double-tap to cancel sound request."
        case .receiving:
            pillText = "Sound live"
            systemImage = "speaker.wave.2.fill"
            tint = .green
            isInteractive = true
            accessibilityValue = "Live"
            accessibilityHint = "Double-tap to mute sound."
        case .unavailable:
            pillText = "Sound unavailable"
            systemImage = "speaker.slash"
            tint = .gray
            isInteractive = false
            accessibilityValue = "Unavailable"
            accessibilityHint = ""
        case .outputFailed:
            pillText = "Audio output failed"
            systemImage = "speaker.slash"
            tint = .red
            isInteractive = false
            accessibilityValue = "Audio output failed"
            accessibilityHint = ""
        case .captureFailed:
            pillText = "Host audio failed"
            systemImage = "speaker.slash"
            tint = .red
            isInteractive = false
            accessibilityValue = "Host audio capture failed"
            accessibilityHint = ""
        case .interrupted:
            pillText = "Sound interrupted"
            systemImage = "speaker.slash"
            tint = .orange
            isInteractive = false
            accessibilityValue = "Interrupted"
            accessibilityHint = ""
        case .stopped:
            pillText = "Sound stopped"
            systemImage = "speaker.slash"
            tint = .gray
            isInteractive = false
            accessibilityValue = "Stopped"
            accessibilityHint = ""
        }
    }
}

private struct MicPresentation: Equatable {
    let title: String
    let systemImage: String
    let tint: Color
    let isInteractive: Bool
    let accessibilityLabel: String
    let accessibilityValue: String
    let accessibilityHint: String

    init(state: PluggedInMicState) {
        switch state {
        case .off:
            title = "Mic"
            systemImage = "mic.slash"
            tint = .gray
            isInteractive = true
            accessibilityLabel = "Microphone"
            accessibilityValue = "Off"
            accessibilityHint = "Double-tap to turn microphone on."
        case .muted:
            title = "Mic"
            systemImage = "mic.slash.fill"
            tint = .gray
            isInteractive = true
            accessibilityLabel = "Microphone"
            accessibilityValue = "Muted"
            accessibilityHint = "Double-tap to unmute microphone."
        case .awaitingHost:
            title = "Mic"
            systemImage = "mic.badge.plus"
            tint = .orange
            isInteractive = true
            accessibilityLabel = "Microphone"
            accessibilityValue = "Waiting for host"
            accessibilityHint = "Double-tap to turn microphone off."
        case .live:
            title = "Mic"
            systemImage = "mic.fill"
            tint = .green
            isInteractive = true
            accessibilityLabel = "Microphone"
            accessibilityValue = "Live"
            accessibilityHint = "Double-tap to turn microphone off."
        case .captureFailed:
            title = "Mic failed"
            systemImage = "mic.slash"
            tint = .red
            isInteractive = false
            accessibilityLabel = "Microphone capture failed. Reconnect the session to retry."
            accessibilityValue = ""
            accessibilityHint = ""
        case .unavailable:
            title = "Mic"
            systemImage = "mic.slash"
            tint = .gray
            isInteractive = false
            accessibilityLabel = "Microphone"
            accessibilityValue = "Unavailable"
            accessibilityHint = ""
        }
    }
}

private struct CameraPresentation: Equatable {
    let title: String
    let systemImage: String
    let tint: Color
    let isInteractive: Bool
    let accessibilityLabel: String
    let accessibilityValue: String
    let accessibilityHint: String

    init(state: PluggedInCameraState) {
        switch state {
        case .off:
            title = "Camera"
            systemImage = "video.slash"
            tint = .gray
            isInteractive = true
            accessibilityLabel = "Camera"
            accessibilityValue = "Off"
            accessibilityHint = "Double-tap to turn camera on."
        case .muted:
            title = "Camera"
            systemImage = "video.slash.fill"
            tint = .gray
            isInteractive = true
            accessibilityLabel = "Camera"
            accessibilityValue = "Muted"
            accessibilityHint = "Double-tap to turn camera on."
        case .awaitingHost:
            title = "Waiting for host…"
            systemImage = "video.badge.ellipsis"
            tint = .orange
            isInteractive = true
            accessibilityLabel = "Camera"
            accessibilityValue = "Waiting for host…"
            accessibilityHint = "Double-tap to turn camera off."
        case .live:
            title = "Camera live"
            systemImage = "video.fill"
            tint = .green
            isInteractive = true
            accessibilityLabel = "Camera"
            accessibilityValue = "Camera live"
            accessibilityHint = "Double-tap to turn camera off."
        case .captureFailed:
            title = "Cam failed"
            systemImage = "video.slash"
            tint = .red
            isInteractive = false
            accessibilityLabel = "Camera capture failed. Reconnect the session to retry."
            accessibilityValue = ""
            accessibilityHint = ""
        case .unavailable:
            title = "Camera"
            systemImage = "video.slash"
            tint = .gray
            isInteractive = false
            accessibilityLabel = "Camera"
            accessibilityValue = "Unavailable"
            accessibilityHint = ""
        }
    }
}

private struct TopChromeHeightKey: PreferenceKey {
    static var defaultValue: CGFloat = 56
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) {
        value = max(value, nextValue())
    }
}

private struct BottomChromeHeightKey: PreferenceKey {
    static var defaultValue: CGFloat = 76
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) {
        value = max(value, nextValue())
    }
}

private struct Pill: View {
    let text: String
    let tint: Color

    var body: some View {
        Text(text)
            .font(.caption.weight(.semibold))
            .lineLimit(1)
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(tint.opacity(0.2), in: Capsule())
            .overlay(Capsule().stroke(tint.opacity(0.6), lineWidth: 1))
            .foregroundStyle(tint)
    }
}
