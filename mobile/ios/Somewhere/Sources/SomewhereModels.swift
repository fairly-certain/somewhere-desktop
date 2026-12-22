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

    func label(host: PairedHost?, isFailover: Bool) -> String {
        guard isFailover else { return label }
        let target = host?.label ?? "peer"
        return "Failover to \(target) · \(label)"
    }

    static func fromRustLabel(_ raw: String?) -> ActiveRoute? {
        guard let raw, !raw.isEmpty else { return nil }
        if raw.hasPrefix("direct:") {
            return .directHttps(addr: String(raw.dropFirst("direct:".count)))
        }
        if raw.hasPrefix("iroh:") {
            return .iroh(endpointId: String(raw.dropFirst("iroh:".count)))
        }
        return nil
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
        PairedHost(daemon: daemon, displayName: nil, tlsPin: tlsPin, addrs: addrs, iroh: iroh, relays: relays, pairedAt: Date())
    }
}

/// The routes of a host this controller paired with or learned as an authorised direct-failover
/// peer. The pairing token is single-use and is never stored.
struct PairedHost: Codable, Equatable, Hashable, Identifiable, Sendable {
    var daemon: String
    var displayName: String?
    var tlsPin: String?
    var addrs: [String]
    var iroh: String?
    var relays: [String]
    var pairedAt: Date

    var id: String { daemon }

    var label: String {
        if let name = displayName?.trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty {
            return name
        }
        return daemon
    }

    init(
        daemon: String,
        displayName: String? = nil,
        tlsPin: String?,
        addrs: [String],
        iroh: String?,
        relays: [String],
        pairedAt: Date
    ) {
        self.daemon = daemon
        let trimmedName = displayName?.trimmingCharacters(in: .whitespacesAndNewlines)
        self.displayName = (trimmedName?.isEmpty == false) ? trimmedName : nil
        self.tlsPin = tlsPin
        self.addrs = addrs
        self.iroh = iroh
        self.relays = relays
        self.pairedAt = pairedAt
    }

    /// Encodes this host using `sw-client-remote`'s `SavedHost` snake_case JSON schema.
    var savedHostJSONObject: [String: Any] {
        var obj: [String: Any] = [
            "daemon": daemon,
            "addrs": addrs,
            "relays": relays,
        ]
        if let displayName { obj["display_name"] = displayName }
        if let tlsPin { obj["tls_pin"] = tlsPin }
        if let iroh { obj["iroh"] = iroh }
        return obj
    }

    /// Decodes a `SavedHost` entry returned by Rust's `savedHostsJson()`.
    static func fromSavedHostJSON(_ object: [String: Any]) -> PairedHost? {
        guard let rawDaemon = object["daemon"] as? String else { return nil }
        let daemon = rawDaemon.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !daemon.isEmpty else { return nil }
        let displayName = (object["display_name"] as? String)?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .nilIfEmpty
        let tlsPin = (object["tls_pin"] as? String)?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .nilIfEmpty
        let addrs = (object["addrs"] as? [String]) ?? []
        let iroh = (object["iroh"] as? String)?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .nilIfEmpty
        let relays = (object["relays"] as? [String]) ?? []
        return PairedHost(
            daemon: daemon,
            displayName: displayName,
            tlsPin: tlsPin,
            addrs: addrs,
            iroh: iroh,
            relays: relays,
            pairedAt: Date()
        )
    }

    /// Encodes `hosts` as a JSON array string suitable for Rust's `importLegacyHostsJson`.
    static func encodeSavedHostsJSON(_ hosts: [PairedHost]) throws -> String {
        let data = try JSONSerialization.data(withJSONObject: hosts.map(\.savedHostJSONObject), options: [])
        return String(decoding: data, as: UTF8.self)
    }

    func withDisplayName(_ name: String?) -> PairedHost {
        PairedHost(
            daemon: daemon,
            displayName: name,
            tlsPin: tlsPin,
            addrs: addrs,
            iroh: iroh,
            relays: relays,
            pairedAt: pairedAt
        )
    }

    static let legacyDefaultsKey = "pairedHost.v2"
    static let hostsDefaultsKey = "pairedHosts.v3"

    /// Reads any pre-consolidation `UserDefaults` host entries once for migration into Rust.
    static func readLegacyHostsForMigration() -> [PairedHost] {
        let defaults = UserDefaults.standard
        if let data = defaults.data(forKey: hostsDefaultsKey),
           let decoded = try? JSONDecoder().decode([PairedHost].self, from: data),
           !decoded.isEmpty
        {
            var seen = Set<String>()
            return decoded.filter { seen.insert($0.daemon).inserted }
        }
        if let legacyData = defaults.data(forKey: legacyDefaultsKey),
           let legacy = try? JSONDecoder().decode(PairedHost.self, from: legacyData)
        {
            return [legacy]
        }
        return []
    }

    static func clearLegacyDefaults() {
        let defaults = UserDefaults.standard
        defaults.removeObject(forKey: hostsDefaultsKey)
        defaults.removeObject(forKey: legacyDefaultsKey)
    }
}

/// One capture source on a seat (`sources: [{ mode, readiness, token_persisted }]`).
struct SeatSource: Hashable, Sendable {
    let mode: String
    let readiness: String
    let tokenPersisted: Bool
}

/// A host seat from `GET /v1/devices/seats`: the connected host (`local`) or a federated peer.
struct Seat: Identifiable, Hashable, Sendable {
    let daemon: String
    let displayName: String
    let isSelf: Bool
    let reachable: Bool
    let agentRunning: Bool
    let readiness: String?
    let os: String?
    let callerGranted: Bool?
    let hasDirectRoute: Bool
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
        let displayName = o["display_name"] as? String ?? (isSelf ? "This host" : daemon)
        let callerGranted = o["caller_granted"] as? Bool
        let routeObj = o["direct_route"] as? [String: Any]
        let routeDaemon = (routeObj?["daemon_id"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines)
        let hasDirectRoute = (routeDaemon == daemon)
        let sources = (o["sources"] as? [[String: Any]] ?? []).map {
            SeatSource(
                mode: $0["mode"] as? String ?? "auto",
                readiness: JSON.label($0["readiness"]) ?? "unknown",
                tokenPersisted: $0["token_persisted"] as? Bool ?? false
            )
        }
        return Seat(
            daemon: daemon,
            displayName: displayName,
            isSelf: isSelf || (o["is_self"] as? Bool ?? false),
            reachable: o["reachable"] as? Bool ?? isSelf,
            agentRunning: o["agent_running"] as? Bool ?? false,
            readiness: JSON.label(o["readiness"]),
            os: o["os"] as? String,
            callerGranted: callerGranted,
            hasDirectRoute: hasDirectRoute,
            sources: sources
        )
    }
}

/// `POST /v1/devices/seat/access-request` reply: `{ status: "pending" | "already_granted", expires_at_unix_s? }`.
enum AccessRequestOutcome: Equatable, Sendable {
    case pending(expiresAtUnixS: Int64?)
    case alreadyGranted

    enum DecodeError: LocalizedError, Equatable {
        case unexpectedStatus(String)
        case invalidExpiry

        var errorDescription: String? {
            switch self {
            case .unexpectedStatus(let status):
                return "Unexpected access-request status: \(status)"
            case .invalidExpiry:
                return "The daemon reply has an invalid expires_at_unix_s field"
            }
        }
    }

    static func decode(_ json: String) throws -> AccessRequestOutcome {
        let root = try JSON.object(json)
        guard let rawStatus = root["status"] as? String else {
            throw JSON.Failure.missing("status")
        }
        let status = rawStatus.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !status.isEmpty else { throw JSON.Failure.missing("status") }

        var expiresAtUnixS: Int64?
        if let rawExpiry = root["expires_at_unix_s"], !(rawExpiry is NSNull) {
            if let number = rawExpiry as? NSNumber, CFGetTypeID(number) != CFBooleanGetTypeID() {
                expiresAtUnixS = number.int64Value
            } else {
                throw DecodeError.invalidExpiry
            }
        }

        switch status {
        case "pending":
            return .pending(expiresAtUnixS: expiresAtUnixS)
        case "already_granted":
            return .alreadyGranted
        default:
            throw DecodeError.unexpectedStatus(status)
        }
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
struct SeatTarget: Hashable, Identifiable, Sendable {
    let daemon: String
    let seat: String
    let title: String

    var id: String { "\(daemon)/\(seat)" }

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

private extension String {
    var nilIfEmpty: String? { isEmpty ? nil : self }
}
