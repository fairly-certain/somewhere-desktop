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
                Button {
                    showHud.toggle()
                } label: {
                    Label("Waterfall", systemImage: "waveform.path.ecg")
                }
                Button(role: .destructive) {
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
    }

    private var statusTint: Color {
        if let outcome = lockdownOutcome {
            return outcome.isConfirmed ? .green : .red
        }
        return session.isRunning ? .green : .orange
    }

    private var statusBar: some View {
        HStack(spacing: 8) {
            Pill(text: status, tint: statusTint)
            if let route = model.route {
                Pill(text: route.label, tint: .blue)
            }
            Spacer(minLength: 0)
            Text(String(format: "%.0f fps · %.2f Mbps · %.1f ms", session.stats.fps, session.stats.bitrateMbps, session.stats.rttMs))
                .font(.caption.monospacedDigit())
                .foregroundStyle(.white.opacity(0.85))
        }
        .animation(reduceMotion ? nil : .default, value: status)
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
