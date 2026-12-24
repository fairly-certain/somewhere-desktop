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

/// App-wide state backed by `sw-client-remote` (`SomewhereRemote`). Host persistence, route
/// validation, discovery merges, failover, signed peer access requests, and strict out-of-band
/// lockdown live in Rust.
@MainActor
final class AppModel: ObservableObject {
    @Published private(set) var savedHosts: [PairedHost] = []
    @Published private(set) var connectedHost: PairedHost?
    @Published private(set) var route: ActiveRoute?
    @Published private(set) var isUsingFailover = false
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
    @Published private(set) var inFlightAccessRequests: Set<String> = []
    @Published private(set) var pendingAccessRequestExpiry: [String: Int64] = [:]
    @Published private(set) var requestAccessErrors: [String: String] = [:]
    @Published private(set) var lockdownSummary: String?
    @Published var lastError: String?
    @Published private(set) var lockdownBusy = false

    private var sessionGeneration: UInt64 = 0
    private var accessRequestExpiryTasks: [String: Task<Void, Never>] = [:]

    let signer: SecureEnclaveP256Signer?
    let remote: SomewhereRemote?

    /// Primary paired host (or first saved host).
    var pairedHost: PairedHost? { savedHosts.first }

    /// Deterministic 12-character Crockford Base32 verification code (`XXXX-XXXX-XXXX`, 60 bits).
    var controllerShortCode: String { remote?.controllerShortCode ?? "—" }

    var routeDisplayLabel: String? {
        guard let route else { return nil }
        return route.label(host: connectedHost, isFailover: isUsingFailover)
    }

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
        if let remote {
            syncHostsState(from: remote)
        }
    }

    var controllerSummary: String {
        guard let signer, let remote else { return "No controller key" }
        let custody = signer.custody == .secureEnclave ? "Secure Enclave" : "Software (Simulator)"
        return "\(remote.controllerKeyId.prefix(21))… · \(custody)"
    }

    /// The daemon id a host-seat session targets: the currently connected host's daemon id for
    /// `local` (critical when connected via a failover host), or the peer's own daemon id.
    func targetDaemon(for seat: Seat) -> String {
        seat.isSelf ? (connectedHost?.daemon ?? pairedHost?.daemon ?? seat.daemon) : seat.daemon
    }

    /// Running workspaces owned by `seat`'s daemon (unowned rows go to the connected host).
    func workspaces(on seat: Seat) -> [Machine] {
        let known = Set(seats?.all.map(\.daemon) ?? [])
        return machines.filter { m in
            if let owner = m.owner, known.contains(owner) { return owner == seat.daemon }
            return seat.isSelf
        }
    }

    private func syncHostsState(from remote: SomewhereRemote) {
        let state = remote.savedHostsState()
        savedHosts = state.hosts
        connectedHost = state.connectedDaemon.flatMap { id in state.hosts.first { $0.daemon == id } }
        isUsingFailover = state.isFailover
        route = ActiveRoute.fromRustLabel(state.routeLabel)
    }

    private func applyFailoverOutcome(
        _ outcome: SomewhereRemote.FailoverState,
        previousDaemon: String?,
        remote: SomewhereRemote
    ) throws {
        syncHostsState(from: remote)
        if let daemon = outcome.connectedDaemon {
            connectedHost = savedHosts.first { $0.daemon == daemon }
            if let prev = previousDaemon, prev != daemon {
                clearAccessRequestState()
            }
        } else {
            connectedHost = nil
        }
        isUsingFailover = outcome.isFailover
        route = ActiveRoute.fromRustLabel(outcome.routeLabel)
        let snapshot = try SeatsSnapshot.decode(outcome.seatsJson)
        let decodedMachines = outcome.machinesJson.isEmpty
            ? []
            : ((try? Machine.decodeAll(outcome.machinesJson)) ?? [])
        seats = snapshot
        machines = decodedMachines
        pruneExpiredAccessRequests()
        for seat in snapshot.all where seat.callerGranted == true {
            clearPendingAccessRequest(for: seat.daemon)
            requestAccessErrors.removeValue(forKey: seat.daemon)
        }
    }

    // MARK: Connection & failover

    func isAccessRequestPending(for daemon: String) -> Bool {
        guard let expiry = pendingAccessRequestExpiry[daemon] else { return false }
        return expiry > Int64(Date().timeIntervalSince1970)
    }

    private func setPendingAccessRequestExpiry(_ expiresAt: Int64, for daemon: String) {
        accessRequestExpiryTasks[daemon]?.cancel()
        let now = Int64(Date().timeIntervalSince1970)
        guard expiresAt > now else {
            accessRequestExpiryTasks.removeValue(forKey: daemon)
            pendingAccessRequestExpiry.removeValue(forKey: daemon)
            return
        }
        pendingAccessRequestExpiry[daemon] = expiresAt
        let waitSeconds = UInt64(max(Int64(1), expiresAt - now))
        let (sleepNs, overflow) = waitSeconds.multipliedReportingOverflow(by: 1_000_000_000)
        let delayNanoseconds = overflow ? UInt64.max : sleepNs
        accessRequestExpiryTasks[daemon] = Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: delayNanoseconds)
            guard !Task.isCancelled, let self else { return }
            if self.pendingAccessRequestExpiry[daemon] == expiresAt {
                self.pendingAccessRequestExpiry.removeValue(forKey: daemon)
            }
            self.accessRequestExpiryTasks.removeValue(forKey: daemon)
        }
    }

    private func clearPendingAccessRequest(for daemon: String) {
        accessRequestExpiryTasks[daemon]?.cancel()
        accessRequestExpiryTasks.removeValue(forKey: daemon)
        pendingAccessRequestExpiry.removeValue(forKey: daemon)
    }

    private func pruneExpiredAccessRequests() {
        let now = Int64(Date().timeIntervalSince1970)
        for (daemon, expiry) in pendingAccessRequestExpiry where expiry <= now {
            clearPendingAccessRequest(for: daemon)
        }
    }

    private func clearAccessRequestState() {
        for task in accessRequestExpiryTasks.values {
            task.cancel()
        }
        accessRequestExpiryTasks.removeAll()
        inFlightAccessRequests.removeAll()
        pendingAccessRequestExpiry.removeAll()
        requestAccessErrors.removeAll()
    }

    private static func isTransportFailure(_ error: Error) -> Bool {
        guard let ffiError = error as? RemoteFfiError else { return false }
        switch ffiError {
        case .NotConnected, .Connect, .Transport, .Daemon:
            return true
        case .AuthRefused, .Invalid, .Signer:
            return false
        }
    }

    func connect() async {
        guard let remote, !savedHosts.isEmpty else { return }
        sessionGeneration &+= 1
        let gen = sessionGeneration
        let previousDaemon = connectedHost?.daemon
        route = nil
        connectedHost = nil
        isUsingFailover = false
        seats = nil
        machines = []
        requestAccessErrors.removeAll()
        busy = true
        defer {
            if gen == sessionGeneration {
                busy = false
            }
        }
        do {
            let outcome = try await remote.connectWithFailover(preference: transport)
            guard gen == sessionGeneration else { return }
            try applyFailoverOutcome(outcome, previousDaemon: previousDaemon, remote: remote)
            lastError = nil
        } catch {
            guard gen == sessionGeneration else { return }
            connectedHost = nil
            route = nil
            isUsingFailover = false
            lastError = SomewhereRemote.describe(error)
        }
    }

    func refresh(forceRefresh: Bool = false) async {
        guard let remote, !savedHosts.isEmpty else { return }
        let gen = sessionGeneration
        let previousDaemon = connectedHost?.daemon
        let needsConnect = (route == nil || connectedHost == nil)
        if needsConnect {
            busy = true
        }
        defer {
            if needsConnect && gen == sessionGeneration {
                busy = false
            }
        }
        do {
            let outcome = try await remote.refreshWithFailover(
                forceRefresh: forceRefresh,
                preference: transport
            )
            guard gen == sessionGeneration else { return }
            try applyFailoverOutcome(outcome, previousDaemon: previousDaemon, remote: remote)
            lastError = nil
        } catch {
            guard gen == sessionGeneration else { return }
            lastError = SomewhereRemote.describe(error)
            if Self.isTransportFailure(error) {
                route = nil
                connectedHost = nil
                isUsingFailover = false
            }
        }
    }

    func forgetHost(_ daemon: String) async {
        guard let remote else { return }
        sessionGeneration &+= 1
        let gen = sessionGeneration
        let wasConnected = connectedHost?.daemon == daemon
        try? await remote.forgetHost(daemon)
        guard gen == sessionGeneration else { return }
        syncHostsState(from: remote)
        seats = nil
        machines = []
        requestAccessErrors.removeAll()
        clearPendingAccessRequest(for: daemon)
        inFlightAccessRequests.remove(daemon)
        if savedHosts.isEmpty || wasConnected {
            connectedHost = nil
            route = nil
            isUsingFailover = false
            clearAccessRequestState()
            if !savedHosts.isEmpty {
                await connect()
            }
        } else {
            await refresh(forceRefresh: true)
        }
    }

    func forgetAllHosts() async {
        guard let remote else { return }
        sessionGeneration &+= 1
        try? await remote.forgetAllHosts()
        savedHosts = []
        connectedHost = nil
        route = nil
        isUsingFailover = false
        seats = nil
        machines = []
        clearAccessRequestState()
        lastError = nil
    }

    func forgetHost() async {
        await forgetAllHosts()
    }

    // MARK: Peer access requests

    func requestPeerAccess(for seat: Seat) async {
        guard let remote else { return }
        pruneExpiredAccessRequests()
        guard !inFlightAccessRequests.contains(seat.daemon),
              !isAccessRequestPending(for: seat.daemon)
        else { return }
        inFlightAccessRequests.insert(seat.daemon)
        requestAccessErrors.removeValue(forKey: seat.daemon)
        defer { inFlightAccessRequests.remove(seat.daemon) }

        if route == nil || connectedHost == nil {
            await connect()
            guard !savedHosts.isEmpty else { return }
            guard route != nil, connectedHost != nil else {
                requestAccessErrors[seat.daemon] = lastError ?? "Host unreachable"
                return
            }
        }

        let requestGen = sessionGeneration
        let label = "Somewhere on \(UIDevice.current.name)"
        do {
            let reply = try await remote.requestPeerAccessSigned(peerDaemon: seat.daemon, label: label)
            guard requestGen == sessionGeneration else { return }
            let outcome = try AccessRequestOutcome.decode(reply)
            switch outcome {
            case .alreadyGranted:
                clearPendingAccessRequest(for: seat.daemon)
                await refresh(forceRefresh: true)
            case .pending(let expiresAtUnixS):
                let now = Int64(Date().timeIntervalSince1970)
                let expiry = expiresAtUnixS ?? (now + 60)
                setPendingAccessRequestExpiry(expiry, for: seat.daemon)
            }
        } catch {
            guard requestGen == sessionGeneration else { return }
            requestAccessErrors[seat.daemon] = SomewhereRemote.describe(error)
        }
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

    /// Redeem the pending link with a signed body (`RemoteSomewhereController.redeemPairUri`),
    /// promoting the newly paired host to primary in Rust's `HostStore`.
    func redeemPendingPair() async {
        guard let uri = pendingPair, let remote else { return }
        sessionGeneration &+= 1
        let gen = sessionGeneration
        connectedHost = nil
        route = nil
        isUsingFailover = false
        seats = nil
        machines = []
        clearAccessRequestState()
        busy = true
        defer {
            if gen == sessionGeneration {
                busy = false
            }
        }
        let label = "Somewhere on \(UIDevice.current.name)"
        do {
            _ = try await remote.redeemPairUri(pairUri: uri.raw, label: label)
            guard gen == sessionGeneration else { return }
            syncHostsState(from: remote)
            pendingPair = nil
            pairingError = nil
            await refresh(forceRefresh: true)
        } catch {
            guard gen == sessionGeneration else { return }
            pairingError = SomewhereRemote.describe(error)
        }
    }

    // MARK: Screen sessions

    /// Signs a 60 s seat request over the viewer's `VO` / `VI` pins and starts the session.
    func startScreen(_ target: SeatTarget, viewerVoPin: String, viewerViPin: String) async throws -> ScreenStart {
        guard let remote else {
            throw RemoteFfiError.NotConnected
        }
        if route == nil { await connect() }
        let mode = sourceMode.rawValue
        let interactive = interactive
        let usbLinkLocalIpv4 = UsbLinkLocalDiscovery.discoverCurrentIpv4()
        let reply = try await remote.run {
            try $0.startScreenSignedWithLinkLocalJson(
                targetDaemon: target.daemon,
                targetSeat: target.seat,
                sourceMode: mode,
                interactive: interactive,
                viewerVoPin: viewerVoPin,
                viewerViPin: viewerViPin,
                viewerIrohJson: nil,
                viewerLinkLocalIpv4: usbLinkLocalIpv4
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

    /// Priority queue-jumping Emergency Seat Lockdown targeting strictly `targetDaemon` (never
    /// failing over to another host).
    @discardableResult
    func lockdown(targetDaemon: String) async -> LockdownOutcome {
        guard let remote else {
            let reason = "controller unavailable"
            lastError = "Lockdown unconfirmed: \(reason)"
            return .unconfirmed(reason: reason)
        }
        guard !targetDaemon.isEmpty else {
            let reason = "no target host confirmed"
            lastError = "Lockdown unconfirmed: \(reason)"
            return .unconfirmed(reason: reason)
        }
        lockdownBusy = true
        defer { lockdownBusy = false }
        do {
            let replyJson = try await remote.lockdown(targetDaemon: targetDaemon, preference: transport)
            let outcome = LockdownOutcome.fromReplyJson(replyJson)
            lockdownSummary = JSON.pretty(replyJson)
            switch outcome {
            case .confirmed:
                lastError = nil
                await refresh(forceRefresh: true)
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
