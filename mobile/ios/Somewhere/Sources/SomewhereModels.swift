import Foundation

/// Which screen the host captures (`source_mode` in the Wave 6 daemon contract). `auto` keeps
/// unattended sessions working when the physical display sleeps by falling back to a virtual one.
enum SourceMode: String, CaseIterable, Identifiable, Codable, Sendable {
    case auto
    case display
    case virtual

    var id: String { rawValue }

    var label: String {
        switch self {
        case .auto: return "Auto"
        case .display: return "Display"
        case .virtual: return "Virtual"
        }
    }
}

/// How the controller reaches the host's `swd`.
enum TransportPreference: String, CaseIterable, Identifiable, Codable, Sendable {
    /// Pinned direct HTTPS (LAN / Tailnet, RFC 9266 exporter-bound) first, then sovereign iroh.
    case automatic
    /// Sovereign iroh WAN only, through the host's operator-owned relays.
    case iroh

    var id: String { rawValue }

    var label: String {
        switch self {
        case .automatic: return "Direct, then Iroh"
        case .iroh: return "Iroh WAN only"
        }
    }
}

/// The control-plane route the controller is connected over.
enum ActiveRoute: Equatable, Sendable {
    case directHttps(addr: String)
    case iroh(endpointId: String)

    var label: String {
        switch self {
        case .directHttps(let addr): return "Direct HTTPS · \(addr)"
        case .iroh(let id): return "Iroh WAN · \(id.prefix(10))…"
        }
    }
}

/// Parsed `sw://pair?daemon=<id>&token=<tok>&tls_pin=<64-hex>&addrs=<ip:port,...>&iroh=<id>&relays=<csv>`.
/// The Rust side (`RemoteSomewhereController.redeemPairUri`) parses it again; this copy only
/// lets the UI show what the link points at before redeeming it.
struct PairURI: Equatable, Sendable {
    static let prefix = "sw://pair?"

    let raw: String
    let daemon: String
    let token: String
    let tlsPin: String?
    let addrs: [String]
    let iroh: String?
    let relays: [String]

    enum ParseError: LocalizedError, Equatable {
        case scheme, missing(String), tlsPin, noRoute

        var errorDescription: String? {
            switch self {
            case .scheme: return "Pairing link must start with sw://pair?"
            case .missing(let field): return "Pairing link is missing \(field)"
            case .tlsPin: return "tls_pin must be 64 hex digits"
            case .noRoute: return "Pairing link names no route (addrs with tls_pin, or iroh)"
            }
        }
    }

    static func parse(_ input: String) throws -> PairURI {
        let raw = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard raw.hasPrefix(prefix) else { throw ParseError.scheme }
        var fields: [String: String] = [:]
        for pair in raw.dropFirst(prefix.count).split(separator: "&") {
            let parts = pair.split(separator: "=", maxSplits: 1).map(String.init)
            guard parts.count == 2 else { continue }
            fields[parts[0]] = parts[1]
        }
        func one(_ key: String) -> String? {
            fields[key].flatMap { $0.removingPercentEncoding }.flatMap { $0.isEmpty ? nil : $0 }
        }
        func csv(_ key: String) -> [String] {
            (fields[key] ?? "").split(separator: ",").compactMap { String($0).removingPercentEncoding }.filter { !$0.isEmpty }
        }
        guard let daemon = one("daemon") else { throw ParseError.missing("daemon") }
        guard let token = one("token") else { throw ParseError.missing("token") }
        let pin = one("tls_pin")?.lowercased()
        if let pin, pin.count != 64 || !pin.allSatisfy(\.isHexDigit) { throw ParseError.tlsPin }
        let uri = PairURI(raw: raw, daemon: daemon, token: token, tlsPin: pin, addrs: csv("addrs"),
                          iroh: one("iroh"), relays: csv("relays"))
        guard (uri.tlsPin != nil && !uri.addrs.isEmpty) || uri.iroh != nil else { throw ParseError.noRoute }
        return uri
    }

    var pairedHost: PairedHost {
        PairedHost(daemon: daemon, tlsPin: tlsPin, addrs: addrs, iroh: iroh, relays: relays, pairedAt: Date())
    }
}

/// The routes of the host this controller paired with. The pairing token is single-use and is
/// never stored.
struct PairedHost: Codable, Equatable, Sendable {
    var daemon: String
    var tlsPin: String?
    var addrs: [String]
    var iroh: String?
    var relays: [String]
    var pairedAt: Date

    private static let defaultsKey = "pairedHost.v2"

    static func load() -> PairedHost? {
        guard let data = UserDefaults.standard.data(forKey: defaultsKey) else { return nil }
        return try? JSONDecoder().decode(PairedHost.self, from: data)
    }

    func save() {
        if let data = try? JSONEncoder().encode(self) {
            UserDefaults.standard.set(data, forKey: Self.defaultsKey)
        }
    }

    static func forget() {
        UserDefaults.standard.removeObject(forKey: defaultsKey)
    }
}

/// One capture source on a seat (`sources: [{ mode, readiness, token_persisted }]`).
struct SeatSource: Hashable, Sendable {
    let mode: String
    let readiness: String
    let tokenPersisted: Bool
}

/// A host seat from `GET /v1/devices/seats`: the paired host (`local`) or a federated peer.
struct Seat: Identifiable, Hashable, Sendable {
    let daemon: String
    let displayName: String
    let isSelf: Bool
    let reachable: Bool
    let agentRunning: Bool
    let readiness: String?
    let os: String?
    let sources: [SeatSource]

    var id: String { daemon }
}

/// `GET /v1/devices/seats` → `{ local, peers, relay_descriptor, seat_locked_down }`.
struct SeatsSnapshot: Sendable {
    let local: Seat?
    let peers: [Seat]
    let relayURLs: [String]
    let relayRegion: String?
    let lockedDown: Bool

    var all: [Seat] { (local.map { [$0] } ?? []) + peers }

    static func decode(_ json: String) throws -> SeatsSnapshot {
        let root = try JSON.object(json)
        let relay = root["relay_descriptor"] as? [String: Any]
        return SeatsSnapshot(
            local: (root["local"] as? [String: Any]).map { seat($0, isSelf: true) },
            peers: (root["peers"] as? [[String: Any]] ?? []).map { seat($0, isSelf: false) },
            relayURLs: relay?["urls"] as? [String] ?? [],
            relayRegion: relay?["region"] as? String,
            lockedDown: root["seat_locked_down"] as? Bool ?? false
        )
    }

    private static func seat(_ o: [String: Any], isSelf: Bool) -> Seat {
        let daemon = o["daemon"] as? String ?? (isSelf ? "local" : "?")
        let sources = (o["sources"] as? [[String: Any]] ?? []).map {
            SeatSource(
                mode: $0["mode"] as? String ?? "auto",
                readiness: JSON.label($0["readiness"]) ?? "unknown",
                tokenPersisted: $0["token_persisted"] as? Bool ?? false
            )
        }
        return Seat(
            daemon: daemon,
            displayName: o["display_name"] as? String ?? (isSelf ? "This host" : daemon),
            isSelf: isSelf || (o["is_self"] as? Bool ?? false),
            reachable: o["reachable"] as? Bool ?? isSelf,
            agentRunning: o["agent_running"] as? Bool ?? false,
            readiness: JSON.label(o["readiness"]),
            os: o["os"] as? String,
            sources: sources
        )
    }
}

/// A running workspace from the `machines` View (`GET /v1/views/machines`), e.g. `int-9709`.
struct Machine: Identifiable, Hashable, Sendable {
    let id: String
    let name: String
    let state: String
    let provider: String?
    let owner: String?
    let platform: String?
    let previewURL: String?

    static func decodeAll(_ json: String) throws -> [Machine] {
        let root = try JSON.object(json)
        return (root["rows"] as? [[String: Any]] ?? []).compactMap { row in
            guard let current = row["current"] as? [String: Any] else { return nil }
            let fleet = current["fleet"] as? [String: Any]
            let preview = (current["preview"] as? [String: Any]) ?? (fleet?["preview"] as? [String: Any])
            let key = row["key"] as? String ?? UUID().uuidString
            return Machine(
                id: key,
                name: fleet?["name"] as? String ?? current["machine"] as? String ?? key,
                state: current["observed"] as? String ?? fleet?["state"] as? String ?? "unknown",
                provider: fleet?["provider"] as? String,
                owner: row["owner"] as? String ?? row["origin"] as? String,
                platform: current["platform"] as? String,
                previewURL: preview?["url"] as? String ?? current["preview_url"] as? String
            )
        }
    }
}

/// What a screen session opens: the host itself (`target_seat: "host"`) or a workspace on it.
struct SeatTarget: Hashable, Sendable {
    let daemon: String
    let seat: String
    let title: String

    static func host(_ seat: Seat, daemonOverride: String? = nil) -> SeatTarget {
        SeatTarget(daemon: daemonOverride ?? seat.daemon, seat: "host", title: seat.displayName)
    }

    static func workspace(_ machine: Machine, on daemon: String) -> SeatTarget {
        SeatTarget(daemon: daemon, seat: "machine:\(machine.name)", title: machine.name)
    }
}

/// `POST /v1/devices/screen/start` reply: `{ session_id, viewer_grant, message }`.
struct ScreenStart: Sendable {
    let sessionId: String
    /// The `ViewerSessionGrant` JSON for `PluggedInViewerSession.startPinnedViewer`.
    let grantJson: String
    let message: String?

    static func decode(_ json: String) throws -> ScreenStart {
        let root = try JSON.object(json)
        guard let grant = root["viewer_grant"] as? [String: Any] else {
            throw JSON.Failure.missing("viewer_grant")
        }
        let grantData = try JSONSerialization.data(withJSONObject: grant, options: [.sortedKeys])
        return ScreenStart(
            sessionId: root["session_id"] as? String ?? grant["session_id"] as? String ?? "",
            grantJson: String(decoding: grantData, as: UTF8.self),
            message: root["message"] as? String
        )
    }
}

/// `POST /v1/devices/seat/lockdown` reply: `{ locked, ... }`.
struct LockdownReply: Equatable, Sendable {
    let locked: Bool
    let rawJson: String

    static func decode(_ json: String) throws -> LockdownReply {
        let root = try JSON.object(json)
        guard let locked = root["locked"] as? Bool else {
            throw JSON.Failure.missing("locked")
        }
        return LockdownReply(locked: locked, rawJson: json)
    }
}

/// Explicit settlement of an Emergency Seat Lockdown request.
/// Stopping the local viewer never confirms host lockdown until the host replies `locked == true`.
enum LockdownOutcome: Equatable, Sendable {
    case confirmed(summary: String)
    case unconfirmed(reason: String)

    static func fromReplyJson(_ json: String) -> LockdownOutcome {
        do {
            let reply = try LockdownReply.decode(json)
            if reply.locked {
                return .confirmed(summary: JSON.pretty(json))
            }
            return .unconfirmed(reason: "host reported locked=false")
        } catch {
            return .unconfirmed(reason: error.localizedDescription)
        }
    }

    var isConfirmed: Bool {
        if case .confirmed = self { return true }
        return false
    }

    var statusText: String {
        switch self {
        case .confirmed:
            return "Locked down"
        case .unconfirmed(let reason):
            return "Viewer stopped · lockdown unconfirmed (\(reason))"
        }
    }
}

/// Lenient JSON helpers for daemon replies (fields can be added without breaking the app).
enum JSON {
    enum Failure: LocalizedError {
        case notObject, missing(String)

        var errorDescription: String? {
            switch self {
            case .notObject: return "The daemon reply is not a JSON object"
            case .missing(let key): return "The daemon reply has no \(key)"
            }
        }
    }

    static func object(_ json: String) throws -> [String: Any] {
        guard let object = try JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any] else {
            throw Failure.notObject
        }
        return object
    }

    /// A readiness-style value that may be a string or an object with `state` / `status`.
    static func label(_ value: Any?) -> String? {
        if let s = value as? String { return s }
        if let o = value as? [String: Any] { return (o["state"] ?? o["status"] ?? o["label"]) as? String }
        return nil
    }

    static func pretty(_ json: String) -> String {
        guard let object = try? JSONSerialization.jsonObject(with: Data(json.utf8)),
              let data = try? JSONSerialization.data(withJSONObject: object, options: [.prettyPrinted, .sortedKeys])
        else { return json }
        return String(decoding: data, as: UTF8.self)
    }
}

extension Data {
    var hexString: String { map { String(format: "%02x", $0) }.joined() }
}
