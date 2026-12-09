import Foundation

/// Control-plane calls the controller makes against a host's `swd` (ADR-006).
protocol SomewhereAPI: Sendable {
    /// Enrolled hosts with readiness, grant status and running workspaces.
    func hosts() async throws -> [EnrolledHost]
    /// Redeem a one-time pairing link, binding this controller's `p256:` id to the host.
    func redeemPairing(_ uri: PairURI, controllerId: String, spki: Data) async throws -> GrantStatus
    /// Start a screen session with a signed request and the viewer's `PINNED_READY` advert.
    /// Returns the `ViewerSessionGrant` JSON for `PluggedInViewerSession.startPinnedViewer`.
    func startScreen(request: SeatSessionRequest, viewerReadyJson: String) async throws -> String
    /// `POST /v1/devices/seat/lockdown`: close every session, revoke every unattended lease.
    func lockdown(hostDeviceId: String, request: SeatSessionRequest) async throws -> String
}

enum SomewhereAPIError: LocalizedError {
    case http(Int, String)
    case decode(String)

    var errorDescription: String? {
        switch self {
        case .http(let code, let body): return "swd returned HTTP \(code): \(body)"
        case .decode(let detail): return "Unexpected swd response: \(detail)"
        }
    }
}

/// JSON-over-HTTPS client for a host's `swd`, reached over the tailnet.
struct HTTPSomewhereAPI: SomewhereAPI {
    let gateway: URL
    var session: URLSession = .shared

    private func call(_ method: String, _ path: String, body: [String: Any]? = nil) async throws -> Data {
        var req = URLRequest(url: gateway.appendingPathComponent(path))
        req.httpMethod = method
        req.timeoutInterval = 10
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        if let body {
            req.setValue("application/json", forHTTPHeaderField: "Content-Type")
            req.httpBody = try JSONSerialization.data(withJSONObject: body, options: [.sortedKeys])
        }
        let (data, response) = try await session.data(for: req)
        let code = (response as? HTTPURLResponse)?.statusCode ?? 0
        guard (200..<300).contains(code) else {
            throw SomewhereAPIError.http(code, String(decoding: data.prefix(512), as: UTF8.self))
        }
        return data
    }

    private func requestObject(_ request: SeatSessionRequest) throws -> Any {
        try JSONSerialization.jsonObject(with: JSONEncoder().encode(request))
    }

    func hosts() async throws -> [EnrolledHost] {
        let data = try await call("GET", "/v1/devices/seats")
        struct Envelope: Decodable { let hosts: [EnrolledHost] }
        do {
            return try JSONDecoder().decode(Envelope.self, from: data).hosts
        } catch {
            throw SomewhereAPIError.decode(error.localizedDescription)
        }
    }

    func redeemPairing(_ uri: PairURI, controllerId: String, spki: Data) async throws -> GrantStatus {
        let data = try await call("POST", "/v1/devices/pair", body: [
            "host": uri.host,
            "code": uri.code,
            "fp": uri.fingerprint,
            "controller_id": controllerId,
            "spki_der_b64": spki.base64EncodedString(),
        ])
        struct Reply: Decodable { let grant: GrantStatus }
        return (try? JSONDecoder().decode(Reply.self, from: data).grant) ?? .interactive
    }

    func startScreen(request: SeatSessionRequest, viewerReadyJson: String) async throws -> String {
        let data = try await call("POST", "/v1/devices/screen/start", body: [
            "seat_session_request": try requestObject(request),
            "viewer_ready": viewerReadyJson,
        ])
        return String(decoding: data, as: UTF8.self)
    }

    func lockdown(hostDeviceId: String, request: SeatSessionRequest) async throws -> String {
        let data = try await call("POST", "/v1/devices/seat/lockdown", body: [
            "host_device_id": hostDeviceId,
            "seat_session_request": try requestObject(request),
        ])
        return String(decoding: data, as: UTF8.self)
    }
}

/// Deterministic data for SwiftUI previews and first launch without a gateway.
struct FixtureSomewhereAPI: SomewhereAPI {
    func hosts() async throws -> [EnrolledHost] {
        [
            EnrolledHost(
                id: "01MAYBEPEER0000000000000000",
                name: "maybe",
                os: "linux",
                readiness: .ready,
                grant: .unattendedPersonal,
                networkPath: "direct_lan",
                workspaces: [
                    Workspace(id: "int-9709", state: "running"),
                    Workspace(id: "int-9712", state: "running"),
                ]
            ),
            EnrolledHost(
                id: "01STUDIOMAC0000000000000000",
                name: "studio-mac",
                os: "macos",
                readiness: .displayAsleepAutoVirtual,
                grant: .unattendedOrg,
                networkPath: "tailscale_derp",
                workspaces: []
            ),
        ]
    }

    func redeemPairing(_ uri: PairURI, controllerId: String, spki: Data) async throws -> GrantStatus {
        .interactive
    }

    func startScreen(request: SeatSessionRequest, viewerReadyJson: String) async throws -> String {
        throw SomewhereAPIError.http(503, "fixture gateway cannot start live sessions")
    }

    func lockdown(hostDeviceId: String, request: SeatSessionRequest) async throws -> String {
        #"{"locked":true,"sessions_closed":0,"leases_revoked":1,"elapsed_ms":12}"#
    }
}
