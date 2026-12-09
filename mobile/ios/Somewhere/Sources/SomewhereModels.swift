import Foundation

/// Which screen the host captures (ADR-006). `auto` keeps unattended sessions working when the
/// physical display sleeps by falling back to a virtual display with no host clicks.
enum SourceMode: String, CaseIterable, Identifiable, Codable, Sendable {
    case auto
    case physicalDisplay = "physical_display"
    case virtualDisplay = "virtual_display"

    var id: String { rawValue }

    var label: String {
        switch self {
        case .auto: return "Auto"
        case .physicalDisplay: return "Display"
        case .virtualDisplay: return "Virtual"
        }
    }
}

/// Per-host readiness for the selected source mode.
enum SourceReadiness: String, Codable, Sendable {
    case ready
    case displayAsleepAutoVirtual = "display_asleep_auto_virtual"
    case needsConsent = "needs_consent"
    case locked

    var label: String {
        switch self {
        case .ready: return "Ready"
        case .displayAsleepAutoVirtual: return "Display Asleep → Auto Virtual"
        case .needsConsent: return "Needs Consent"
        case .locked: return "Locked"
        }
    }
}

/// Grant this controller holds on a host.
enum GrantStatus: String, Codable, Sendable {
    case unattendedPersonal = "unattended_personal"
    case unattendedOrg = "unattended_org"
    case interactive
    case viewOnly = "view_only"
    case revoked
    case none

    var label: String {
        switch self {
        case .unattendedPersonal: return "Unattended 90d sliding"
        case .unattendedOrg: return "Unattended 30d sliding"
        case .interactive: return "Interactive"
        case .viewOnly: return "View Only"
        case .revoked: return "Revoked"
        case .none: return "No Grant"
        }
    }
}

/// A running workspace on a host (for example a Firecracker machine such as `int-9709`).
struct Workspace: Identifiable, Hashable, Codable, Sendable {
    let id: String
    let state: String
}

/// An enrolled `somewhere` host this controller can open a seat on.
struct EnrolledHost: Identifiable, Hashable, Codable, Sendable {
    let id: String
    let name: String
    let os: String
    let readiness: SourceReadiness
    let grant: GrantStatus
    let networkPath: String
    let workspaces: [Workspace]
}

/// Parsed `sw://pair?host=<device_id>&code=<base32>&exp=<unix_s>&fp=<sha256-prefix>`.
struct PairURI: Equatable, Sendable {
    static let maxTTL: TimeInterval = 600

    let host: String
    let code: String
    let expiresAt: Date
    let fingerprint: String

    enum ParseError: LocalizedError, Equatable {
        case scheme, malformed(String), missing(String), host, code, expired, tooFarAhead, fingerprint

        var errorDescription: String? {
            switch self {
            case .scheme: return "Pairing link must start with sw://pair?"
            case .malformed(let field): return "Malformed pairing field \(field)"
            case .missing(let field): return "Pairing link is missing \(field)"
            case .host: return "Pairing host must be a device id"
            case .code: return "Pairing code must be at least 8 base32 characters"
            case .expired: return "Pairing link has expired; ask the host for a new one"
            case .tooFarAhead: return "Pairing link expiry is too far in the future (max 10 minutes)"
            case .fingerprint: return "Pairing fingerprint must be at least 8 hex characters"
            }
        }
    }

    static func parse(_ raw: String, now: Date = Date()) throws -> PairURI {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.hasPrefix("sw://pair?") else { throw ParseError.scheme }
        var fields: [String: String] = [:]
        for pair in trimmed.dropFirst("sw://pair?".count).split(separator: "&") {
            let parts = pair.split(separator: "=", maxSplits: 1).map(String.init)
            guard parts.count == 2, fields[parts[0]] == nil else {
                throw ParseError.malformed(String(pair))
            }
            fields[parts[0]] = parts[1]
        }
        func field(_ key: String) throws -> String {
            guard let value = fields[key], !value.isEmpty else { throw ParseError.missing(key) }
            return value
        }
        let host = try field("host")
        guard host.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-" || $0 == "_") }) else {
            throw ParseError.host
        }
        let code = try field("code")
        let base32 = Set("ABCDEFGHIJKLMNOPQRSTUVWXYZ234567")
        guard code.count >= 8, code.allSatisfy({ base32.contains($0) }) else { throw ParseError.code }
        guard let exp = TimeInterval(try field("exp")) else { throw ParseError.missing("exp") }
        let expiresAt = Date(timeIntervalSince1970: exp)
        guard expiresAt > now else { throw ParseError.expired }
        guard expiresAt <= now.addingTimeInterval(maxTTL) else { throw ParseError.tooFarAhead }
        let fp = try field("fp")
        guard fp.count >= 8, fp.allSatisfy({ $0.isHexDigit }) else { throw ParseError.fingerprint }
        return PairURI(host: host, code: code, expiresAt: expiresAt, fingerprint: fp.lowercased())
    }
}

/// Signed `SeatSessionRequest` (ADR-006 §2). Valid for at most 60 s.
struct SeatSessionRequest: Codable, Equatable, Sendable {
    static let maxLifetime: TimeInterval = 60

    var schemaVersion = 1
    var controllerId: String
    var hostDeviceId: String
    var workspaceId: String?
    var sourceMode: SourceMode
    var requestedAccess: String
    var sessionBindingToken: String
    var nonce: String
    var issuedAtUnixS: Int64
    var expiresAtUnixS: Int64
    var signature: String?

    enum CodingKeys: String, CodingKey {
        case schemaVersion = "schema_version"
        case controllerId = "controller_id"
        case hostDeviceId = "host_device_id"
        case workspaceId = "workspace_id"
        case sourceMode = "source_mode"
        case requestedAccess = "requested_access"
        case sessionBindingToken = "session_binding_token"
        case nonce
        case issuedAtUnixS = "issued_at_unix_s"
        case expiresAtUnixS = "expires_at_unix_s"
        case signature
    }

    /// Canonical bytes the controller signs: sorted-key JSON without `signature`.
    func canonicalPayload() throws -> Data {
        var unsigned = self
        unsigned.signature = nil
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return try encoder.encode(unsigned)
    }
}

/// Media carrier tier (ADR-006 §4).
enum CarrierTier: String, Sendable {
    case directLan, tailnet, irohDirect, irohRelay

    var label: String {
        switch self {
        case .directLan: return "Direct LAN"
        case .tailnet: return "Tailnet"
        case .irohDirect: return "Iroh P2P"
        case .irohRelay: return "Iroh Relay"
        }
    }
}

/// Carrier plus relay flag; relayed media runs in default-on `CappedRecovery`.
struct LinkRoute: Equatable, Sendable {
    static let relayedLowBandwidthLabel = "Relayed · Low-Bandwidth"
    static let cappedMaxMbps = 1.5
    static let cappedMaxFps = 30.0

    let tier: CarrierTier
    let relayed: Bool

    init(tier: CarrierTier, relayed: Bool) {
        self.tier = tier
        self.relayed = relayed || tier == .irohRelay
    }

    /// Map the `transport` string the native viewer reports in its stats.
    init(transport: String?) {
        let lower = (transport ?? "").lowercased()
        if lower.contains("iroh") {
            self.init(tier: lower.contains("relay") ? .irohRelay : .irohDirect, relayed: false)
        } else if lower.contains("tailscale") || lower.contains("tailnet") || lower.contains("derp") {
            self.init(tier: .tailnet, relayed: lower.contains("derp") || lower.contains("relay"))
        } else {
            self.init(tier: .directLan, relayed: false)
        }
    }

    var cappedRecovery: Bool { relayed }
    var recoveryPill: String? { relayed ? Self.relayedLowBandwidthLabel : nil }
}

/// One 100 ms waterfall bin.
struct WaterfallSample: Identifiable, Equatable, Sendable {
    let id: UInt64
    let fps: Double
    let bitrateMbps: Double
    let rttMs: Double
    let capped: Bool

    var breachesCap: Bool {
        capped && (bitrateMbps > LinkRoute.cappedMaxMbps + 0.05 || fps > LinkRoute.cappedMaxFps + 0.05)
    }
}

/// 10 Hz ring buffer (5 s of history) for the Waterfall & Stress HUD.
struct WaterfallBuffer: Sendable {
    static let capacity = 50
    private(set) var samples: [WaterfallSample] = []
    private var nextId: UInt64 = 0

    mutating func record(fps: Double, bitrateMbps: Double, rttMs: Double, capped: Bool) {
        if samples.count == Self.capacity { samples.removeFirst() }
        samples.append(WaterfallSample(id: nextId, fps: fps, bitrateMbps: bitrateMbps, rttMs: rttMs, capped: capped))
        nextId &+= 1
    }

    var capBreaches: Int { samples.filter(\.breachesCap).count }
    var idleBins: Int { samples.filter { $0.bitrateMbps <= .ulpOfOne }.count }
    var peakMbps: Double { samples.map(\.bitrateMbps).max() ?? 0 }

    func rttPercentile(_ q: Double) -> Double {
        let sorted = samples.map(\.rttMs).sorted()
        guard !sorted.isEmpty else { return 0 }
        let idx = Int((Double(sorted.count - 1) * q).rounded())
        return sorted[min(idx, sorted.count - 1)]
    }
}

extension Data {
    var hexString: String { map { String(format: "%02x", $0) }.joined() }
}
