import Combine
import PluggedInAppleSurface
import SwiftUI

/// Live zero-copy screen session: `PluggedInAppleSurface` video, carrier badge,
/// `Relayed · Low-Bandwidth` pill, 10 Hz Waterfall & Stress HUD, and Flight-Recorder export.
struct LiveScreenSessionView: View {
    let host: EnrolledHost
    let workspace: Workspace?

    @EnvironmentObject private var model: AppModel
    @Environment(\.scenePhase) private var scenePhase
    @StateObject private var session = PluggedInViewerSession()
    @State private var waterfall = WaterfallBuffer()
    @State private var showWaterfall = false
    @State private var status = "Connecting…"
    @State private var flightRecording: URL?

    private let tick = Timer.publish(every: 0.1, on: .main, in: .common).autoconnect()

    private var route: LinkRoute { LinkRoute(transport: session.stats.transport) }

    var body: some View {
        ZStack(alignment: .top) {
            Color.black.ignoresSafeArea()
            PluggedInVideoSurface(session: session)
                .ignoresSafeArea(edges: .bottom)
            VStack(alignment: .leading, spacing: 8) {
                statusBar
                if showWaterfall {
                    WaterfallHUD(buffer: waterfall, route: route)
                        .transition(.opacity)
                }
            }
            .padding(12)
        }
        .navigationTitle(workspace?.id ?? host.name)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItemGroup(placement: .primaryAction) {
                Button {
                    showWaterfall.toggle()
                } label: {
                    Label("Waterfall", systemImage: "waveform.path.ecg")
                }
                Button {
                    exportFlightRecorder()
                } label: {
                    Label("Flight Recorder", systemImage: "square.and.arrow.up")
                }
                Button(role: .destructive) {
                    session.stop()
                    Task { await model.lockdown(host: host) }
                } label: {
                    Label("Lockdown", systemImage: "lock.shield")
                }
            }
        }
        .sheet(item: $flightRecording) { url in
            ShareLink(item: url) {
                Label("Share \(url.lastPathComponent)", systemImage: "square.and.arrow.up")
            }
            .presentationDetents([.height(160)])
        }
        .task { await start() }
        .onDisappear { session.stop() }
        .onReceive(tick) { _ in sample() }
        .onChange(of: scenePhase) { phase in session.handleScenePhase(phase) }
    }

    private var statusBar: some View {
        HStack(spacing: 8) {
            Pill(text: status, tint: session.isRunning ? .green : .orange)
            Pill(text: route.tier.label, tint: route.relayed ? .orange : (route.tier == .directLan ? .green : .blue))
            if let pill = route.recoveryPill {
                Pill(text: pill, tint: .orange)
            }
            Spacer(minLength: 0)
            Text(String(format: "%.0f fps · %.2f Mbps · %.1f ms", session.stats.fps, session.stats.bitrateMbps, session.stats.rttMs))
                .font(.caption.monospacedDigit())
                .foregroundStyle(.white.opacity(0.85))
        }
    }

    private func sample() {
        let stats = session.stats
        waterfall.record(fps: stats.fps, bitrateMbps: stats.bitrateMbps, rttMs: stats.rttMs, capped: route.cappedRecovery)
    }

    private func start() async {
        guard let signer = model.signer else {
            status = "No controller key"
            return
        }
        guard let ready = session.preparePinnedViewer() else {
            status = "Could not bind viewer endpoints"
            return
        }
        do {
            let request = try signer.signedSeatRequest(
                hostDeviceId: host.id,
                workspaceId: workspace?.id,
                sourceMode: model.sourceMode,
                interactive: model.interactive,
                sessionBindingToken: SecureEnclaveP256Signer.randomHex(bytes: 16)
            )
            let grantJson = try await model.api.startScreen(request: request, viewerReadyJson: ready.rawJson)
            let flight = FileManager.default.temporaryDirectory.appendingPathComponent("somewhere-flight.bin").path
            status = session.startPinnedViewer(grantJson: grantJson, flightPath: flight) ? "Live" : "Start failed"
        } catch {
            session.cancelPreparedPinnedViewer()
            status = error.localizedDescription
        }
    }

    private func exportFlightRecorder() {
        let stamp = Int(Date().timeIntervalSince1970)
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("somewhere-flight-\(stamp).bin")
        session.dumpFlightRecorder(to: url.path, reason: "ios_share_sheet")
        if FileManager.default.fileExists(atPath: url.path) {
            flightRecording = url
        } else {
            status = "Flight recorder is empty"
        }
    }
}

extension URL: @retroactive Identifiable {
    public var id: String { absoluteString }
}

private struct Pill: View {
    let text: String
    let tint: Color

    var body: some View {
        Text(text)
            .font(.caption.weight(.semibold))
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(tint.opacity(0.2), in: Capsule())
            .overlay(Capsule().stroke(tint.opacity(0.6), lineWidth: 1))
            .foregroundStyle(tint)
    }
}

/// 10 Hz Waterfall & Stress HUD: bitrate, frame rate and RTT lanes plus cap verdict.
private struct WaterfallHUD: View {
    let buffer: WaterfallBuffer
    let route: LinkRoute

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text("Waterfall & Stress").font(.subheadline.weight(.semibold))
                Spacer()
                Pill(text: buffer.capBreaches == 0 ? "Caps Held" : "Cap Breach", tint: buffer.capBreaches == 0 ? .green : .red)
            }
            if route.cappedRecovery {
                Text("CappedRecovery on: ≤ 1.5 Mbps · ≤ 30 fps · 0.0 Mbps idle skip · clipboard paused")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
            lane("Mbps", scale: route.cappedRecovery ? 2.25 : 25) { $0.bitrateMbps }
            lane("fps", scale: route.cappedRecovery ? 45 : 120) { $0.fps }
            lane("RTT ms", scale: 200) { $0.rttMs }
            Text(String(
                format: "%d bins · peak %.2f Mbps · RTT p50 %.1f / p99 %.1f ms · idle %d · breaches %d",
                buffer.samples.count, buffer.peakMbps, buffer.rttPercentile(0.5), buffer.rttPercentile(0.99),
                buffer.idleBins, buffer.capBreaches
            ))
            .font(.caption2.monospacedDigit())
        }
        .padding(10)
        .frame(maxWidth: 420, alignment: .leading)
        .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 10))
    }

    private func lane(_ title: String, scale: Double, _ metric: @escaping (WaterfallSample) -> Double) -> some View {
        HStack(alignment: .bottom, spacing: 1) {
            Text(title).font(.caption2).frame(width: 44, alignment: .leading)
            ForEach(buffer.samples) { s in
                Rectangle()
                    .fill(s.breachesCap ? Color.red : Color.accentColor)
                    .frame(width: 4, height: max(1, CGFloat(min(metric(s) / scale, 1)) * 24))
            }
        }
        .frame(height: 24, alignment: .bottom)
    }
}
