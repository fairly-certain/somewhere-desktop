import Foundation
import SomewhereAppFFI
import SwiftUI
import UIKit

@main
struct SomewhereMobileApp: App {
    @StateObject private var model = AppModel()

    var body: some Scene {
        WindowGroup {
            NavigationStack {
                WorkspaceAndSeatPickerView()
            }
            .environmentObject(model)
            .onOpenURL { url in model.acceptPairLink(url.absoluteString) }
            .task { await model.refresh() }
        }
    }
}

/// App-wide state: the Secure Enclave controller key, the paired host and its route, seats,
/// running workspaces, pairing and Emergency Seat Lockdown.
@MainActor
final class AppModel: ObservableObject {
    @Published private(set) var pairedHost: PairedHost? = PairedHost.load()
    @Published private(set) var route: ActiveRoute?
    @Published private(set) var busy = false
    @Published private(set) var seats: SeatsSnapshot?
    @Published private(set) var machines: [Machine] = []
    @Published var sourceMode: SourceMode = .auto
    @Published var interactive = true
    @Published var transport: TransportPreference {
        didSet { UserDefaults.standard.set(transport.rawValue, forKey: "transport") }
    }
    @Published var pendingPair: PairURI?
    @Published var pairingError: String?
    @Published private(set) var lockdownSummary: String?
    @Published var lastError: String?
    @Published private(set) var lockdownBusy = false

    let signer: SecureEnclaveP256Signer?
    let remote: SomewhereRemote?

    static var buildDescription: String {
        let info = Bundle.main.infoDictionary ?? [:]
        let version = info["CFBundleShortVersionString"] as? String ?? "?"
        let build = info["CFBundleVersion"] as? String ?? "?"
        let sha = info["SWBuildSHA"] as? String ?? "?"
        return "Somewhere \(version) (\(build), \(sha))"
    }

    init() {
        transport = TransportPreference(rawValue: UserDefaults.standard.string(forKey: "transport") ?? "") ?? .automatic
        var signer: SecureEnclaveP256Signer?
        var remote: SomewhereRemote?
        do {
            let key = try SecureEnclaveP256Signer()
            signer = key
            remote = try SomewhereRemote(signer: key)
        } catch {
            lastError = "Controller key unavailable: \(SomewhereRemote.describe(error))"
        }
        self.signer = signer
        self.remote = remote
    }

    var controllerSummary: String {
        guard let signer, let remote else { return "No controller key" }
        let custody = signer.custody == .secureEnclave ? "Secure Enclave" : "Software (Simulator)"
        return "\(remote.controllerKeyId.prefix(21))… · \(custody)"
    }

    /// The daemon id a host-seat session targets: the paired host's own id for `local`.
    func targetDaemon(for seat: Seat) -> String {
        seat.isSelf ? (pairedHost?.daemon ?? seat.daemon) : seat.daemon
    }

    /// Running workspaces owned by `seat`'s daemon (unowned rows go to the paired host).
    func workspaces(on seat: Seat) -> [Machine] {
        let known = Set(seats?.all.map(\.daemon) ?? [])
        return machines.filter { m in
            if let owner = m.owner, known.contains(owner) { return owner == seat.daemon }
            return seat.isSelf
        }
    }

    // MARK: Connection

    func connect() async {
        guard let remote, let host = pairedHost else { return }
        busy = true
        defer { busy = false }
        do {
            route = try await remote.connect(to: host, preference: transport)
            lastError = nil
        } catch {
            route = nil
            lastError = SomewhereRemote.describe(error)
        }
    }

    func refresh() async {
        guard let remote, pairedHost != nil else { return }
        if route == nil {
            await connect()
            guard route != nil else { return }
        }
        do {
            let seatsJson = try await remote.run { try $0.listSeatsJson() }
            seats = try SeatsSnapshot.decode(seatsJson)
            let machinesJson = try await remote.run { try $0.listMachinesJson() }
            machines = (try? Machine.decodeAll(machinesJson)) ?? []
            lastError = nil
        } catch {
            lastError = SomewhereRemote.describe(error)
            if case .NotConnected? = error as? RemoteFfiError { route = nil }
        }
    }

    func forgetHost() async {
        _ = try? await remote?.run { $0.disconnect() }
        PairedHost.forget()
        pairedHost = nil
        route = nil
        seats = nil
        machines = []
    }

    // MARK: Pairing

    /// `sw://pair?...` deep links, scans and pastes all land here.
    func acceptPairLink(_ raw: String) {
        do {
            pendingPair = try PairURI.parse(raw)
            pairingError = nil
        } catch {
            pendingPair = nil
            pairingError = error.localizedDescription
        }
    }

    /// Redeem the pending link with a signed body (`RemoteSomewhereController.redeemPairUri`).
    func redeemPendingPair() async {
        guard let uri = pendingPair, let remote else { return }
        busy = true
        defer { busy = false }
        let label = "Somewhere on \(UIDevice.current.name)"
        do {
            _ = try await remote.run { try $0.redeemPairUri(pairUri: uri.raw, label: label) }
            let host = uri.pairedHost
            host.save()
            pairedHost = host
            pendingPair = nil
            pairingError = nil
            route = nil
            await refresh()
        } catch {
            pairingError = SomewhereRemote.describe(error)
        }
    }

    // MARK: Screen sessions

    /// Signs a 60 s seat request over the viewer's `VO` / `VI` pins and starts the session.
    func startScreen(_ target: SeatTarget, viewerVoPin: String, viewerViPin: String) async throws -> ScreenStart {
        guard let remote else { throw SomewhereRemote.Failure.unreachable([]) }
        if route == nil { await connect() }
        let mode = sourceMode.rawValue
        let interactive = interactive
        let reply = try await remote.run {
            try $0.startScreenSignedJson(
                targetDaemon: target.daemon,
                targetSeat: target.seat,
                sourceMode: mode,
                interactive: interactive,
                viewerVoPin: viewerVoPin,
                viewerViPin: viewerViPin,
                viewerIrohJson: nil
            )
        }
        return try ScreenStart.decode(reply)
    }

    func stopScreen(sessionId: String) async {
        guard let remote, !sessionId.isEmpty else { return }
        do {
            _ = try await remote.run { try $0.stopScreenJson(sessionId: sessionId) }
        } catch {
            lastError = "Stop failed: \(SomewhereRemote.describe(error))"
        }
    }

    /// Emergency Seat Lockdown: a signed `sw-seat-lockdown-v1` request that closes every session
    /// and revokes every unattended lease on the host. Only the host's local socket clears it.
    @discardableResult
    func lockdown() async -> LockdownOutcome {
        guard let remote else {
            let reason = "controller unavailable"
            lastError = "Lockdown unconfirmed: \(reason)"
            return .unconfirmed(reason: reason)
        }
        guard pairedHost != nil else {
            let reason = "no paired host"
            lastError = "Lockdown unconfirmed: \(reason)"
            return .unconfirmed(reason: reason)
        }
        lockdownBusy = true
        defer { lockdownBusy = false }
        do {
            if route == nil {
                await connect()
                guard route != nil else {
                    let reason = lastError ?? "host unreachable"
                    lastError = "Lockdown unconfirmed: \(reason)"
                    return .unconfirmed(reason: reason)
                }
            }
            let reply = try await remote.run { try $0.lockdownSeatJson() }
            let outcome = LockdownOutcome.fromReplyJson(reply)
            lockdownSummary = JSON.pretty(reply)
            switch outcome {
            case .confirmed:
                lastError = nil
                await refresh()
            case .unconfirmed(let reason):
                lastError = "Lockdown unconfirmed: \(reason)"
            }
            return outcome
        } catch {
            let detail = SomewhereRemote.describe(error)
            lastError = "Lockdown failed: \(detail)"
            return .unconfirmed(reason: detail)
        }
    }
}
