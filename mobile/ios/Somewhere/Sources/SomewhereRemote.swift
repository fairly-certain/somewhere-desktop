import Foundation
import SomewhereAppFFI

/// The app's one `RemoteSomewhereController` (from `somewhere-app-ffi`), with every blocking call
/// run in order on a background queue so SwiftUI never waits on the network.
///
/// Routes, in order:
/// 1. `connectDirectHttps(addr, tls_pin)` for each pairing address (LAN / Tailnet). The TLS leaf is
///    pinned and every request is bound to the controller key over the TLS 1.3 exporter
///    (RFC 9266 Tailnet dual evidence).
/// 2. `connectIroh(daemon_iroh_id, relays)`: the sovereign off-Tailscale WAN path through the
///    host's operator-owned relays.
final class SomewhereRemote: @unchecked Sendable {
    enum Failure: LocalizedError {
        case unreachable([String])

        var errorDescription: String? {
            switch self {
            case .unreachable(let attempts):
                return "Host unreachable: " + (attempts.isEmpty ? "no route in the pairing link" : attempts.joined(separator: "; "))
            }
        }
    }

    let controller: RemoteSomewhereController
    private let queue = DispatchQueue(label: "dev.fairlycertain.somewhere.remote", qos: .userInitiated)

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

    /// Connects to `host` and proves the route with one `GET /v1/devices/seats`.
    func connect(to host: PairedHost, preference: TransportPreference) async throws -> ActiveRoute {
        try await run { c in
            c.disconnect()
            var attempts: [String] = []
            if preference == .automatic, let pin = host.tlsPin {
                for addr in host.addrs {
                    do {
                        try c.connectDirectHttps(addr: addr, expectedTlsSpkiSha256: pin, sniHost: nil)
                        _ = try c.listSeatsJson()
                        return .directHttps(addr: addr)
                    } catch {
                        c.disconnect()
                        attempts.append("\(addr): \(Self.describe(error))")
                    }
                }
            }
            if let iroh = host.iroh {
                do {
                    let relay = RelayDescriptorFfi(urls: host.relays, admissionToken: nil, region: nil)
                    try c.connectIroh(daemonEndpointId: iroh, relay: relay)
                    _ = try c.listSeatsJson()
                    return .iroh(endpointId: iroh)
                } catch {
                    c.disconnect()
                    attempts.append("iroh: \(Self.describe(error))")
                }
            }
            throw Failure.unreachable(attempts)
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
