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

/// App-wide state: the Secure Enclave controller key, saved primary + failover hosts and active
/// route, seats, running workspaces, peer access requests, pairing, and Emergency Seat Lockdown.
@MainActor
final class AppModel: ObservableObject {
    @Published private(set) var savedHosts: [PairedHost] = PairedHost.loadAll()
    @Published private(set) var connectedHost: PairedHost?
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

    /// True when actively connected to a failover host instead of the primary host.
    var isUsingFailover: Bool {
        guard let connectedHost, let primary = pairedHost else { return false }
        return connectedHost.daemon != primary.daemon
    }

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
        case .NotConnected, .Connect, .Daemon:
            return true
        case .Invalid, .Signer:
            return false
        }
    }

    func connect() async {
        guard !savedHosts.isEmpty else { return }
        sessionGeneration &+= 1
        let gen = sessionGeneration
        let previousDaemon = connectedHost?.daemon
        route = nil
        connectedHost = nil
        seats = nil
        machines = []
        requestAccessErrors.removeAll()
        await connectInternal(expectedGeneration: gen, previousDaemon: previousDaemon)
    }

    private func connectInternal(expectedGeneration gen: UInt64, previousDaemon: String? = nil) async {
        guard let remote, !savedHosts.isEmpty else { return }
        busy = true
        defer {
            if gen == sessionGeneration {
                busy = false
            }
        }
        let hostsSnapshot = savedHosts
        let pref = transport
        do {
            let result = try await remote.connect(to: hostsSnapshot, preference: pref)
            guard gen == sessionGeneration else { return }
            if let prev = previousDaemon, prev != result.host.daemon {
                clearAccessRequestState()
            }
            connectedHost = result.host
            route = result.route
            lastError = nil
        } catch {
            guard gen == sessionGeneration else { return }
            connectedHost = nil
            route = nil
            lastError = SomewhereRemote.describe(error)
        }
    }

    private func fetchSeatsAndMachines(
        remote: SomewhereRemote,
        refreshSeats: Bool,
        expectedGeneration gen: UInt64
    ) async throws -> (SeatsSnapshot, [Machine])? {
        let seatsJson = try await remote.listSeats(refresh: refreshSeats)
        guard gen == sessionGeneration else { return nil }
        let snapshot = try SeatsSnapshot.decode(seatsJson)
        let decodedMachines: [Machine]
        do {
            let machinesJson = try await remote.run { try $0.listMachinesJson() }
            guard gen == sessionGeneration else { return nil }
            decodedMachines = (try? Machine.decodeAll(machinesJson)) ?? []
        } catch {
            if Self.isTransportFailure(error) {
                throw error
            }
            decodedMachines = []
        }
        return (snapshot, decodedMachines)
    }

    func refresh(forceRefresh: Bool = false) async {
        guard let remote, !savedHosts.isEmpty else { return }
        let gen = sessionGeneration
        let hadExistingConnection = (route != nil && connectedHost != nil)
        let previousDaemon = connectedHost?.daemon
        if !hadExistingConnection {
            await connectInternal(expectedGeneration: gen, previousDaemon: previousDaemon)
            guard gen == sessionGeneration, route != nil else { return }
        }
        do {
            let fetched: (SeatsSnapshot, [Machine])
            do {
                guard let first = try await fetchSeatsAndMachines(
                    remote: remote,
                    refreshSeats: forceRefresh,
                    expectedGeneration: gen
                ) else { return }
                fetched = first
            } catch {
                guard gen == sessionGeneration else { return }
                guard hadExistingConnection, Self.isTransportFailure(error) else {
                    throw error
                }
                route = nil
                connectedHost = nil
                let hostsSnapshot = savedHosts
                let pref = transport
                let failover = try await remote.connect(to: hostsSnapshot, preference: pref)
                guard gen == sessionGeneration else { return }
                if let prev = previousDaemon, prev != failover.host.daemon {
                    clearAccessRequestState()
                }
                connectedHost = failover.host
                route = failover.route
                guard let retried = try await fetchSeatsAndMachines(
                    remote: remote,
                    refreshSeats: true,
                    expectedGeneration: gen
                ) else { return }
                fetched = retried
            }
            guard gen == sessionGeneration else { return }
            let (snapshot, decodedMachines) = fetched
            mergeDiscoveredHosts(from: snapshot)
            seats = snapshot
            pruneExpiredAccessRequests()
            for seat in snapshot.all where seat.callerGranted == true {
                clearPendingAccessRequest(for: seat.daemon)
                requestAccessErrors.removeValue(forKey: seat.daemon)
            }
            machines = decodedMachines
            lastError = nil
        } catch {
            guard gen == sessionGeneration else { return }
            lastError = SomewhereRemote.describe(error)
            if Self.isTransportFailure(error) {
                route = nil
                connectedHost = nil
                await remote.disconnect()
            }
        }
    }

    /// Merges `direct_route` metadata from `GET /v1/devices/seats` into `savedHosts`:
    /// - Verifies `seat.daemon == route.daemon` and protects pinned host identities (`tlsPin` / `iroh`).
    /// - Adds brand-new hosts only when `seat.reachable && (seat.isSelf || seat.callerGranted == true)`.
    /// - Never evicts the primary host, the active host, or unreachable peers; evicts a saved
    ///   failover peer only on confirmed reachable refusal (`!seat.isSelf && seat.reachable && seat.callerGranted == false`).
    private func mergeDiscoveredHosts(from snapshot: SeatsSnapshot) {
        var hosts = savedHosts
        let primaryDaemon = hosts.first?.daemon
        let activeDaemon = connectedHost?.daemon
        var changed = false

        for seat in snapshot.all {
            guard seat.reachable else {
                // Unreachable peer: treat callerGranted as unknown and leave saved routes untouched.
                continue
            }
            if let rawRoute = seat.directRoute,
               seat.daemon == rawRoute.daemon,
               seat.isSelf || seat.callerGranted == true
            {
                if let idx = hosts.firstIndex(where: { $0.daemon == rawRoute.daemon }) {
                    if let merged = hosts[idx].merged(withDiscovered: rawRoute, seatDisplayName: seat.displayName),
                       !hosts[idx].hasSameRoute(as: merged)
                    {
                        hosts[idx] = merged
                        changed = true
                    }
                } else {
                    var incoming = rawRoute
                    if incoming.displayName == nil && !seat.displayName.isEmpty {
                        incoming = incoming.withDisplayName(seat.displayName)
                    }
                    hosts.append(incoming)
                    changed = true
                }
            } else if !seat.isSelf && seat.callerGranted == false {
                if let idx = hosts.firstIndex(where: { $0.daemon == seat.daemon }),
                   seat.daemon != primaryDaemon,
                   seat.daemon != activeDaemon
                {
                    hosts.remove(at: idx)
                    changed = true
                }
            }
        }

        guard changed else { return }
        savedHosts = hosts
        PairedHost.saveAll(hosts)
        if let activeDaemon, let updated = hosts.first(where: { $0.daemon == activeDaemon }) {
            connectedHost = updated
        }
    }

    func forgetHost(_ daemon: String) async {
        sessionGeneration &+= 1
        let gen = sessionGeneration
        let wasConnected = connectedHost?.daemon == daemon
        var remaining = savedHosts
        remaining.removeAll { $0.daemon == daemon }
        savedHosts = remaining
        PairedHost.saveAll(remaining)
        seats = nil
        machines = []
        requestAccessErrors.removeAll()
        clearPendingAccessRequest(for: daemon)
        inFlightAccessRequests.remove(daemon)

        if remaining.isEmpty || wasConnected {
            connectedHost = nil
            route = nil
            clearAccessRequestState()
            await remote?.disconnect()
            guard gen == sessionGeneration else { return }
            if !remaining.isEmpty {
                await connectInternal(expectedGeneration: gen)
                guard gen == sessionGeneration else { return }
                await refresh(forceRefresh: true)
            }
        } else {
            await refresh(forceRefresh: true)
        }
    }

    func forgetAllHosts() async {
        sessionGeneration &+= 1
        PairedHost.forgetAll()
        savedHosts = []
        connectedHost = nil
        route = nil
        seats = nil
        machines = []
        clearAccessRequestState()
        lastError = nil
        await remote?.disconnect()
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
        let gen = sessionGeneration
        inFlightAccessRequests.insert(seat.daemon)
        requestAccessErrors.removeValue(forKey: seat.daemon)
        defer { inFlightAccessRequests.remove(seat.daemon) }

        if route == nil || connectedHost == nil {
            await connectInternal(expectedGeneration: gen)
            guard gen == sessionGeneration else { return }
            guard route != nil else {
                requestAccessErrors[seat.daemon] = lastError ?? "Host unreachable"
                return
            }
        }

        do {
            let reply = try await remote.requestPeerAccess(peerDaemon: seat.daemon)
            guard gen == sessionGeneration else { return }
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
            guard gen == sessionGeneration else { return }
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
    /// promoting the newly paired host to primary while preserving other saved failover hosts.
    func redeemPendingPair() async {
        guard let uri = pendingPair, let remote else { return }
        sessionGeneration &+= 1
        let gen = sessionGeneration
        connectedHost = nil
        route = nil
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
            let existing = savedHosts.first { $0.daemon == uri.daemon }
            let host = (existing?.displayName != nil && uri.pairedHost.displayName == nil)
                ? uri.pairedHost.withDisplayName(existing?.displayName)
                : uri.pairedHost
            var updated = savedHosts.filter { $0.daemon != host.daemon }
            updated.insert(host, at: 0)
            savedHosts = updated
            PairedHost.saveAll(updated)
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
    /// and revokes every unattended lease on the confirmed `targetDaemon` ONLY (never silently
    /// failing over to another host). Only the host's local socket clears it.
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
        if let active = connectedHost?.daemon, active != targetDaemon {
            let reason = "Connected host changed to \(active). Confirm Emergency Seat Lockdown again for that host."
            lastError = "Lockdown unconfirmed: \(reason)"
            return .unconfirmed(reason: reason)
        }
        guard let target = (connectedHost?.daemon == targetDaemon ? connectedHost : nil)
            ?? savedHosts.first(where: { $0.daemon == targetDaemon })
        else {
            let reason = "host \(targetDaemon) is no longer saved"
            lastError = "Lockdown unconfirmed: \(reason)"
            return .unconfirmed(reason: reason)
        }
        lockdownBusy = true
        defer { lockdownBusy = false }
        let currentlyConnected = connectedHost?.daemon
        let pref = transport
        do {
            let result = try await remote.lockdown(
                targetHost: target,
                currentlyConnectedDaemon: currentlyConnected,
                preference: pref
            )
            if let establishedRoute = result.route,
               savedHosts.contains(where: { $0.daemon == target.daemon })
            {
                connectedHost = target
                route = establishedRoute
            }
            let outcome = LockdownOutcome.fromReplyJson(result.replyJson)
            lockdownSummary = JSON.pretty(result.replyJson)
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
