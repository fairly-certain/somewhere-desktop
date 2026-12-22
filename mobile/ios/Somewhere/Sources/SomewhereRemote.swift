import Foundation
import SomewhereAppFFI

/// The app's one `RemoteSomewhereController` (from `somewhere-app-ffi`), with every blocking call
/// run in order on a background queue so SwiftUI never waits on the network.
///
/// Multi-host failover order: tries the primary host first, then each remaining saved authorised
/// failover host. For each host:
/// 1. `connectDirectHttps(addr, tls_pin)` for each pairing address (LAN / Tailnet). The TLS leaf is
///    pinned and every request is bound to the controller key over the TLS 1.3 exporter
///    (RFC 9266 Tailnet dual evidence).
/// 2. `connectIroh(daemon_iroh_id, relays)`: the sovereign off-Tailscale WAN path through the
///    host's operator-owned relays.
final class SomewhereRemote: @unchecked Sendable {
    enum Failure: LocalizedError {
        case unreachable([String])
        case lockdownHostChanged(current: String)

        var errorDescription: String? {
            switch self {
            case .unreachable(let attempts):
                return "Host unreachable: " + (attempts.isEmpty ? "no route in saved hosts" : attempts.joined(separator: "; "))
            case .lockdownHostChanged(let current):
                return "Connected host changed to \(current). Confirm Emergency Seat Lockdown again for that host."
            }
        }
    }

    let controller: RemoteSomewhereController
    private let queue = DispatchQueue(label: "dev.fairlycertain.somewhere.remote", qos: .userInitiated)
    private var queueConnectedDaemon: String?

    init(signer: HardwareP256SignerFfi) throws {
        controller = try RemoteSomewhereController.newWithHardwareSigner(signer: signer)
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        let store = support.appendingPathComponent("controller", isDirectory: true)
        try? FileManager.default.createDirectory(at: store, withIntermediateDirectories: true)
        controller.setStoreDir(dir: store.path)
    }

    /// `p256:<sha256(SPKI)>`, as the host enrols it.
    var controllerKeyId: String { controller.controllerKeyId() }

    func run<T>(_ body: @escaping (RemoteSomewhereController) throws -> T) async throws -> T {
        try await withCheckedThrowingContinuation { continuation in
            queue.async { [controller] in
                do {
                    continuation.resume(returning: try body(controller))
                } catch {
                    continuation.resume(throwing: error)
                }
            }
        }
    }

    /// Tries the primary host first, then fails over through remaining saved hosts, proving each
    /// connection with one `GET /v1/devices/seats?refresh=1`.
    func connect(to hosts: [PairedHost], preference: TransportPreference) async throws -> (host: PairedHost, route: ActiveRoute) {
        try await run { c in
            c.disconnect()
            self.queueConnectedDaemon = nil
            var attempts: [String] = []
            for host in hosts {
                if let route = Self.connectHostBlocking(c, host: host, preference: preference, attempts: &attempts) {
                    self.queueConnectedDaemon = host.daemon
                    return (host: host, route: route)
                }
            }
            throw Failure.unreachable(attempts)
        }
    }

    /// Connects ONLY to `host` without failing over to any other saved host.
    /// Used by Emergency Seat Lockdown so lockdown never silently targets a different host.
    func connect(toHost host: PairedHost, preference: TransportPreference) async throws -> (host: PairedHost, route: ActiveRoute) {
        try await run { c in
            c.disconnect()
            self.queueConnectedDaemon = nil
            var attempts: [String] = []
            if let route = Self.connectHostBlocking(c, host: host, preference: preference, attempts: &attempts) {
                self.queueConnectedDaemon = host.daemon
                return (host: host, route: route)
            }
            throw Failure.unreachable(attempts)
        }
    }

    /// Disconnects the controller and clears the serialized queue's active-daemon tracking.
    func disconnect() async {
        _ = try? await run { c in
            c.disconnect()
            self.queueConnectedDaemon = nil
        }
    }

    /// Disconnects any active session and redeems a single-use pairing URI on the serialized queue.
    func redeemPairUri(pairUri: String, label: String) async throws -> String {
        try await run { c in
            c.disconnect()
            self.queueConnectedDaemon = nil
            let reply = try c.redeemPairUri(pairUri: pairUri, label: label)
            self.queueConnectedDaemon = nil
            return reply
        }
    }

    /// Atomically verifies (or strictly connects to) `targetHost` and executes Emergency Seat
    /// Lockdown in a single serialized queue closure so no other connect or failover operation can
    /// intervene between connecting and locking down.
    func lockdown(
        targetHost: PairedHost,
        currentlyConnectedDaemon: String?,
        preference: TransportPreference
    ) async throws -> (route: ActiveRoute?, replyJson: String) {
        try await run { c in
            if let active = self.queueConnectedDaemon, active != targetHost.daemon {
                throw Failure.lockdownHostChanged(current: active)
            }
            if let callerActive = currentlyConnectedDaemon, callerActive != targetHost.daemon {
                throw Failure.lockdownHostChanged(current: callerActive)
            }
            var establishedRoute: ActiveRoute?
            if self.queueConnectedDaemon == nil || !c.isConnected() {
                c.disconnect()
                self.queueConnectedDaemon = nil
                var attempts: [String] = []
                guard let route = Self.connectHostBlocking(
                    c,
                    host: targetHost,
                    preference: preference,
                    attempts: &attempts
                ) else {
                    throw Failure.unreachable(attempts)
                }
                self.queueConnectedDaemon = targetHost.daemon
                establishedRoute = route
            }
            let replyJson = try c.lockdownSeatJson()
            return (route: establishedRoute, replyJson: replyJson)
        }
    }

    private static func connectHostBlocking(
        _ c: RemoteSomewhereController,
        host: PairedHost,
        preference: TransportPreference,
        attempts: inout [String]
    ) -> ActiveRoute? {
        let hostTag = host.label
        if preference == .automatic, let pin = host.tlsPin {
            for addr in host.addrs {
                do {
                    try c.connectDirectHttps(addr: addr, expectedTlsSpkiSha256: pin, sniHost: nil)
                    _ = try c.listSeatsRefreshJson()
                    return .directHttps(addr: addr)
                } catch {
                    c.disconnect()
                    attempts.append("\(hostTag) (\(addr)): \(Self.describe(error))")
                }
            }
        }
        if let iroh = host.iroh {
            do {
                let relay = RelayDescriptorFfi(urls: host.relays, admissionToken: nil, region: nil)
                try c.connectIroh(daemonEndpointId: iroh, relay: relay)
                _ = try c.listSeatsRefreshJson()
                return .iroh(endpointId: iroh)
            } catch {
                c.disconnect()
                attempts.append("\(hostTag) (iroh): \(Self.describe(error))")
            }
        }
        return nil
    }

    /// Lists seats from the connected host (`?refresh=1` forces an immediate peer probe).
    func listSeats(refresh: Bool) async throws -> String {
        try await run { c in
            refresh ? try c.listSeatsRefreshJson() : try c.listSeatsJson()
        }
    }

    /// Sends a peer seat access request through the connected host.
    func requestPeerAccess(peerDaemon: String) async throws -> String {
        try await run { c in
            try c.requestPeerAccessJson(peerDaemon: peerDaemon)
        }
    }

    /// A one-line message for a `RemoteFfiError` or any other error.
    static func describe(_ error: Error) -> String {
        guard let e = error as? RemoteFfiError else { return error.localizedDescription }
        switch e {
        case .Invalid(let detail): return "Invalid: \(detail)"
        case .Signer(let detail): return "Signer: \(detail)"
        case .Connect(let detail): return "Connect: \(detail)"
        case .NotConnected: return "Not connected"
        case .Daemon(let detail): return "Host: \(detail)"
        }
    }
}
