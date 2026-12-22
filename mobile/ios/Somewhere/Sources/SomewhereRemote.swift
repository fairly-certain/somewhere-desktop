import Foundation
import SomewhereAppFFI

/// Thin Swift wrapper around `RemoteSomewhereController` (from `somewhere-app-ffi`).
///
/// Host persistence, route validation, pin-preserving discovery merges, parallel-raced failover,
/// signed peer access requests, and strict out-of-band lockdown all live in Rust
/// (`sw-client-remote`). Normal blocking calls run on `queue`; Emergency Seat Lockdown runs on a
/// dedicated `.userInteractive` queue (`lockdownQueue`) so it never waits behind a stuck connect.
final class SomewhereRemote: @unchecked Sendable {
    struct FailoverState: Sendable {
        let connectedDaemon: String?
        let isFailover: Bool
        let routeLabel: String?
        let seatsJson: String
        let machinesJson: String
    }

    struct HostsState: Sendable {
        let primaryDaemon: String?
        let connectedDaemon: String?
        let isFailover: Bool
        let routeLabel: String?
        let hosts: [PairedHost]
    }

    let controller: RemoteSomewhereController
    private let queue = DispatchQueue(label: "dev.fairlycertain.somewhere.remote", qos: .userInitiated)
    private let lockdownQueue = DispatchQueue(label: "dev.fairlycertain.somewhere.lockdown", qos: .userInteractive)

    init(signer: HardwareP256SignerFfi) throws {
        controller = try RemoteSomewhereController.newWithHardwareSigner(signer: signer)
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        let store = support.appendingPathComponent("controller", isDirectory: true)
        try? FileManager.default.createDirectory(at: store, withIntermediateDirectories: true)
        controller.setStoreDir(dir: store.path)
        migrateLegacyDefaultsOnce()
    }

    /// One-shot migration from legacy `UserDefaults` (`pairedHosts.v3` / `pairedHost.v2`) into
    /// Rust's atomic `hosts.json` store.
    private func migrateLegacyDefaultsOnce() {
        let legacy = PairedHost.readLegacyHostsForMigration()
        guard !legacy.isEmpty else { return }
        do {
            let json = try PairedHost.encodeSavedHostsJSON(legacy)
            _ = try controller.importLegacyHostsJson(
                hostsJson: json,
                primaryDaemon: legacy.first?.daemon
            )
            PairedHost.clearLegacyDefaults()
        } catch {
            // Leave defaults untouched if encoding or import fails unexpectedly.
        }
    }

    /// `p256:<sha256(SPKI)>`, as the host enrols it.
    var controllerKeyId: String { controller.controllerKeyId() }

    /// Deterministic 8-character Crockford Base32 verification code (`XXXX-XXXX`).
    var controllerShortCode: String { controller.controllerShortCode() }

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

    /// Reads the current host store and active link metadata directly from Rust.
    func savedHostsState() -> HostsState {
        let raw = controller.savedHostsJson()
        guard let root = try? JSON.object(raw) else {
            return HostsState(primaryDaemon: nil, connectedDaemon: nil, isFailover: false, routeLabel: nil, hosts: [])
        }
        let primary = root["primary_daemon"] as? String
        let connected = root["connected_daemon"] as? String
        let isFailover = root["is_failover"] as? Bool ?? false
        let routeLabel = root["route_label"] as? String
        let rawHosts = root["hosts"] as? [[String: Any]] ?? []
        var ordered: [PairedHost] = []
        var primaryHost: PairedHost?
        for obj in rawHosts {
            guard let host = PairedHost.fromSavedHostJSON(obj) else { continue }
            if let primary, host.daemon == primary, primaryHost == nil {
                primaryHost = host
            } else {
                ordered.append(host)
            }
        }
        if let primaryHost {
            ordered.insert(primaryHost, at: 0)
        }
        return HostsState(
            primaryDaemon: primary,
            connectedDaemon: connected,
            isFailover: isFailover,
            routeLabel: routeLabel,
            hosts: ordered
        )
    }

    private static func decodeFailoverState(_ raw: String) throws -> FailoverState {
        let root = try JSON.object(raw)
        return FailoverState(
            connectedDaemon: root["connected_daemon"] as? String,
            isFailover: root["is_failover"] as? Bool ?? false,
            routeLabel: root["route_label"] as? String,
            seatsJson: root["seats_json"] as? String ?? "{}",
            machinesJson: root["machines_json"] as? String ?? ""
        )
    }

    /// Connects primary-first using Rust's parallel-raced direct HTTPS + sovereign iroh failover.
    /// Never fails over on `AuthRefused`.
    func connectWithFailover(preference: TransportPreference) async throws -> FailoverState {
        let irohOnly = (preference == .iroh)
        let raw = try await run { c in
            try c.connectWithFailover(irohOnly: irohOnly)
        }
        return try Self.decodeFailoverState(raw)
    }

    /// Refreshes seats and machines on the current link; fails over once on transport errors only.
    func refreshWithFailover(forceRefresh: Bool, preference: TransportPreference) async throws -> FailoverState {
        let irohOnly = (preference == .iroh)
        let raw = try await run { c in
            try c.refreshWithFailover(forceRefresh: forceRefresh, irohOnly: irohOnly)
        }
        return try Self.decodeFailoverState(raw)
    }

    func forgetHost(_ daemon: String) async throws {
        _ = try await run { c in
            try c.forgetHost(daemon: daemon)
        }
    }

    func forgetAllHosts() async throws {
        try await run { c in
            try c.forgetAllHosts()
        }
    }

    func disconnect() async {
        _ = try? await run { c in
            c.disconnect()
        }
    }

    /// Disconnects any active session, redeems a single-use pairing URI, and persists the host in Rust.
    func redeemPairUri(pairUri: String, host: PairedHost, label: String) async throws -> String {
        let hostsJson = try PairedHost.encodeSavedHostsJSON([host])
        return try await run { c in
            c.disconnect()
            let reply = try c.redeemPairUri(pairUri: pairUri, label: label)
            _ = try c.importLegacyHostsJson(hostsJson: hostsJson, primaryDaemon: host.daemon)
            return reply
        }
    }

    /// Sends a signed `sw-seat-access-request-v1` peer seat access request through the connected host.
    func requestPeerAccessSigned(peerDaemon: String, label: String) async throws -> String {
        try await run { c in
            try c.requestPeerAccessSignedJson(peerDaemon: peerDaemon, label: label)
        }
    }

    /// Priority queue-jumping Emergency Seat Lockdown on `targetDaemon` ONLY. Runs on
    /// `lockdownQueue` so it never waits behind a stuck connect or refresh.
    func lockdown(targetDaemon: String, preference: TransportPreference) async throws -> String {
        let irohOnly = (preference == .iroh)
        return try await withCheckedThrowingContinuation { continuation in
            lockdownQueue.async { [controller] in
                do {
                    let reply = try controller.engageLockdownForHostJson(
                        targetDaemon: targetDaemon,
                        irohOnly: irohOnly
                    )
                    continuation.resume(returning: reply)
                } catch {
                    continuation.resume(throwing: error)
                }
            }
        }
    }

    /// A one-line message for a `RemoteFfiError` or any other error.
    static func describe(_ error: Error) -> String {
        guard let e = error as? RemoteFfiError else { return error.localizedDescription }
        switch e {
        case .AuthRefused(let reason, let detail): return "Authorisation refused (\(reason)): \(detail)"
        case .Transport(let detail): return "Transport: \(detail)"
        case .Invalid(let detail): return "Invalid: \(detail)"
        case .Signer(let detail): return "Signer: \(detail)"
        case .Connect(let detail): return "Connect: \(detail)"
        case .NotConnected: return "Not connected"
        case .Daemon(let detail): return "Host: \(detail)"
        }
    }
}
