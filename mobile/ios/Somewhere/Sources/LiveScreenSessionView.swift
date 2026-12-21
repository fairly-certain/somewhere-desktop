import Network
import PluggedInAppleSurface
import SwiftUI

/// Live zero-copy screen session: `PluggedInAppleSurface` video, the plugged-in Waterfall HUD
/// (carrier tier, `Relayed · Low-Bandwidth` pill, 10 Hz encode / wire / decode / present /
/// to-vsync waterfall, stress presets, Flight-Recorder bundle export), Wi-Fi <-> cellular rebinds,
/// and Emergency Seat Lockdown.
struct LiveScreenSessionView: View {
    let target: SeatTarget

    @EnvironmentObject private var model: AppModel
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @StateObject private var session = PluggedInViewerSession()
    @StateObject private var network = NetworkPathObserver()
    @State private var showHud = true
    @State private var status = "Connecting…"
    @State private var soundErrorNotice: String?
    @State private var lockdownOutcome: LockdownOutcome?
    @State private var sessionId: String?
    @State private var bundle: URL?

    var body: some View {
        ZStack(alignment: .topLeading) {
            Color.black.ignoresSafeArea()
            PluggedInVideoSurface(session: session)
                .ignoresSafeArea(edges: .bottom)
            VStack(alignment: .leading, spacing: 0) {
                statusBar
                    .padding(.horizontal, 12)
                    .padding(.top, 8)
                if let soundErrorNotice {
                    Pill(text: soundErrorNotice, tint: .red)
                        .padding(.horizontal, 12)
                        .padding(.top, 4)
                        .accessibilityLabel("Sound error")
                        .accessibilityValue(soundErrorNotice)
                        .accessibilityHint("Tap Sound to retry.")
                }
                PluggedInWaterfallHudOverlay(session: session, isExpanded: $showHud) { json in
                    saveBundle(json)
                }
                .frame(maxWidth: 460, alignment: .leading)
            }
        }
        .navigationTitle(target.title)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItemGroup(placement: .primaryAction) {
                soundButton
                Button {
                    showHud.toggle()
                } label: {
                    Label("Waterfall", systemImage: "waveform.path.ecg")
                }
                Button(role: .destructive) {
                    soundErrorNotice = nil
                    session.stop()
                    sessionId = nil
                    lockdownOutcome = nil
                    status = "Viewer stopped · lockdown pending"
                    Task {
                        let outcome = await model.lockdown()
                        lockdownOutcome = outcome
                        status = outcome.statusText
                    }
                } label: {
                    Label("Emergency Seat Lockdown", systemImage: "lock.shield")
                        .frame(minWidth: 44, minHeight: 44)
                }
                .disabled(model.lockdownBusy)
            }
        }
        .sheet(item: $bundle) { url in
            ShareLink(item: url) {
                Label("Share \(url.lastPathComponent)", systemImage: "square.and.arrow.up")
            }
            .presentationDetents([.height(160)])
        }
        .task {
            network.start { kind, interface in
                session.notifyNetworkChange(kind, interfaceName: interface)
            }
            await start()
        }
        .onDisappear {
            network.stop()
            stop()
        }
        .onChange(of: scenePhase) { phase in session.handleScenePhase(phase) }
        .onChange(of: session.soundState) { state in
            if state == .receiving {
                soundErrorNotice = nil
            }
        }
    }

    private var statusTint: Color {
        if let outcome = lockdownOutcome {
            return outcome.isConfirmed ? .green : .red
        }
        return session.isRunning ? .green : .orange
    }

    private var soundPresentation: SoundPresentation {
        SoundPresentation(state: session.soundState)
    }

    private var soundButton: some View {
        let presentation = soundPresentation
        return Button {
            handleSoundTap()
        } label: {
            Label(presentation.buttonTitle, systemImage: presentation.systemImage)
                .foregroundStyle(presentation.isInteractive ? presentation.tint : .secondary)
                .frame(minWidth: 44, minHeight: 44)
        }
        .disabled(!presentation.isInteractive)
        .accessibilityLabel("Sound")
        .accessibilityValue(
            soundErrorNotice.map { "\(presentation.accessibilityValue). \($0)" }
                ?? presentation.accessibilityValue
        )
        .accessibilityHint(presentation.accessibilityHint)
        .animation(reduceMotion ? nil : .default, value: session.soundState)
    }

    private var statusBar: some View {
        let sound = soundPresentation
        return ViewThatFits(in: .horizontal) {
            HStack(spacing: 8) {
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
        .animation(reduceMotion ? nil : .default, value: session.soundState)
    }

    private var metricsText: some View {
        Text(String(format: "%.0f fps · %.2f Mbps · %.1f ms", session.stats.fps, session.stats.bitrateMbps, session.stats.rttMs))
            .font(.caption.monospacedDigit())
            .foregroundStyle(.white.opacity(0.85))
            .lineLimit(1)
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
        switch session.soundState {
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
    }

    private func start() async {
        // Bind the viewer's VO (control) + VI (media) endpoints; their node ids are the pins the
        // signed seat request carries.
        guard let ready = session.preparePinnedViewer() else {
            status = "Could not bind viewer endpoints"
            return
        }
        do {
            let started = try await model.startScreen(
                target,
                viewerVoPin: ready.controlNodeId,
                viewerViPin: ready.mediaNodeId
            )
            sessionId = started.sessionId
            let flight = FileManager.default.temporaryDirectory.appendingPathComponent("somewhere-flight.bin").path
            if session.startPinnedViewer(grantJson: started.grantJson, flightPath: flight) {
                status = "Live"
            } else {
                status = "Viewer failed to start"
                await model.stopScreen(sessionId: started.sessionId)
                sessionId = nil
            }
        } catch {
            session.cancelPreparedPinnedViewer()
            status = SomewhereRemote.describe(error)
        }
    }

    private func stop() {
        soundErrorNotice = nil
        session.stop()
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
                // The first callback is the current path, not a change.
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
    let buttonTitle: String
    let systemImage: String
    let tint: Color
    let isInteractive: Bool
    let accessibilityValue: String
    let accessibilityHint: String

    init(state: PluggedInSoundState) {
        switch state {
        case .off:
            pillText = "Sound off"
            buttonTitle = "Turn sound on"
            systemImage = "speaker.slash.fill"
            tint = .gray
            isInteractive = true
            accessibilityValue = "Off"
            accessibilityHint = "Double-tap to turn sound on."
        case .muted:
            pillText = "Sound muted"
            buttonTitle = "Turn sound on"
            systemImage = "speaker.slash.fill"
            tint = .gray
            isInteractive = true
            accessibilityValue = "Muted"
            accessibilityHint = "Double-tap to turn sound on."
        case .timedOut:
            pillText = "Sound timed out"
            buttonTitle = "Retry sound"
            systemImage = "speaker.slash.fill"
            tint = .orange
            isInteractive = true
            accessibilityValue = "Timed out"
            accessibilityHint = "Double-tap to retry turning sound on."
        case .awaitingHost:
            pillText = "Waiting for host"
            buttonTitle = "Cancel sound"
            systemImage = "xmark.circle"
            tint = .orange
            isInteractive = true
            accessibilityValue = "Waiting for host"
            accessibilityHint = "Double-tap to cancel sound request."
        case .waiting:
            pillText = "Connecting sound"
            buttonTitle = "Cancel sound"
            systemImage = "xmark.circle"
            tint = .orange
            isInteractive = true
            accessibilityValue = "Connecting sound"
            accessibilityHint = "Double-tap to cancel sound request."
        case .receiving:
            pillText = "Sound live"
            buttonTitle = "Mute sound"
            systemImage = "speaker.wave.2.fill"
            tint = .green
            isInteractive = true
            accessibilityValue = "Live"
            accessibilityHint = "Double-tap to mute sound."
        case .unavailable:
            pillText = "Sound unavailable"
            buttonTitle = "Sound unavailable"
            systemImage = "speaker.slash"
            tint = .gray
            isInteractive = false
            accessibilityValue = "Unavailable"
            accessibilityHint = ""
        case .outputFailed:
            pillText = "Audio output failed"
            buttonTitle = "Audio output failed"
            systemImage = "speaker.slash"
            tint = .red
            isInteractive = false
            accessibilityValue = "Audio output failed"
            accessibilityHint = ""
        case .captureFailed:
            pillText = "Host audio failed"
            buttonTitle = "Host audio failed"
            systemImage = "speaker.slash"
            tint = .red
            isInteractive = false
            accessibilityValue = "Host audio capture failed"
            accessibilityHint = ""
        case .interrupted:
            pillText = "Sound interrupted"
            buttonTitle = "Sound interrupted"
            systemImage = "speaker.slash"
            tint = .orange
            isInteractive = false
            accessibilityValue = "Interrupted"
            accessibilityHint = ""
        case .stopped:
            pillText = "Sound stopped"
            buttonTitle = "Sound stopped"
            systemImage = "speaker.slash"
            tint = .gray
            isInteractive = false
            accessibilityValue = "Stopped"
            accessibilityHint = ""
        }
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
