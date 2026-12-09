import CryptoKit
import Foundation
import Security

/// Where the controller's `P-256` key lives.
enum KeyCustody: String, Sendable {
    /// Non-exportable key inside the Secure Enclave.
    case secureEnclave = "secure_enclave"
    /// Software key in the Keychain (Simulator, or devices without a Secure Enclave).
    case software
}

/// Hardware-bound `P-256` controller identity (ADR-006 §1).
///
/// - On devices with a Secure Enclave the private key never leaves it. The Keychain stores only
///   the enclave's wrapped `dataRepresentation`, which is useless on any other device.
/// - On the Simulator it falls back to a software key stored with
///   `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`, and reports `custody == .software` so hosts
///   can refuse it for interactive grants.
///
/// Controller id: `p256:<64-hex sha256(SubjectPublicKeyInfo DER)>`.
final class SecureEnclaveP256Signer: @unchecked Sendable {
    enum SignerError: LocalizedError {
        case keychain(OSStatus)
        case accessControl

        var errorDescription: String? {
            switch self {
            case .keychain(let status): return "Keychain error \(status)"
            case .accessControl: return "Could not create Secure Enclave access control"
            }
        }
    }

    private enum Key {
        case enclave(SecureEnclave.P256.Signing.PrivateKey)
        case software(P256.Signing.PrivateKey)
    }

    static let keychainService = "dev.fairlycertain.somewhere.controller"

    let custody: KeyCustody
    private let key: Key

    /// Load the controller key for `account`, creating it on first use.
    init(account: String = "controller-p256-v1") throws {
        if SecureEnclave.isAvailable {
            let stored = try Self.readKeychain(account: account)
            let enclaveKey: SecureEnclave.P256.Signing.PrivateKey
            if let stored, let existing = try? SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: stored) {
                enclaveKey = existing
            } else {
                var error: Unmanaged<CFError>?
                guard let access = SecAccessControlCreateWithFlags(
                    nil,
                    kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
                    [.privateKeyUsage],
                    &error
                ) else {
                    throw SignerError.accessControl
                }
                enclaveKey = try SecureEnclave.P256.Signing.PrivateKey(accessControl: access)
                try Self.writeKeychain(account: account, data: enclaveKey.dataRepresentation)
            }
            key = .enclave(enclaveKey)
            custody = .secureEnclave
        } else {
            let softAccount = account + ".software"
            let softwareKey: P256.Signing.PrivateKey
            if let stored = try Self.readKeychain(account: softAccount),
               let existing = try? P256.Signing.PrivateKey(rawRepresentation: stored) {
                softwareKey = existing
            } else {
                softwareKey = P256.Signing.PrivateKey()
                try Self.writeKeychain(account: softAccount, data: softwareKey.rawRepresentation)
            }
            key = .software(softwareKey)
            custody = .software
        }
    }

    /// DER-encoded `SubjectPublicKeyInfo`.
    var publicKeySPKI: Data {
        switch key {
        case .enclave(let k): return k.publicKey.derRepresentation
        case .software(let k): return k.publicKey.derRepresentation
        }
    }

    /// `p256:<sha256(SPKI)>`.
    var controllerId: String {
        "p256:" + Data(SHA256.hash(data: publicKeySPKI)).hexString
    }

    /// ECDSA-P256-SHA256 signature in DER form.
    func sign(_ payload: Data) throws -> Data {
        switch key {
        case .enclave(let k): return try k.signature(for: payload).derRepresentation
        case .software(let k): return try k.signature(for: payload).derRepresentation
        }
    }

    /// Build and sign a fresh `SeatSessionRequest` valid for 60 s.
    func signedSeatRequest(
        hostDeviceId: String,
        workspaceId: String?,
        sourceMode: SourceMode,
        interactive: Bool,
        sessionBindingToken: String,
        now: Date = Date()
    ) throws -> SeatSessionRequest {
        let issued = Int64(now.timeIntervalSince1970)
        var request = SeatSessionRequest(
            controllerId: controllerId,
            hostDeviceId: hostDeviceId,
            workspaceId: workspaceId,
            sourceMode: sourceMode,
            requestedAccess: interactive ? "interactive" : "view_only",
            sessionBindingToken: sessionBindingToken,
            nonce: Self.randomHex(bytes: 16),
            issuedAtUnixS: issued,
            expiresAtUnixS: issued + Int64(SeatSessionRequest.maxLifetime),
            signature: nil
        )
        request.signature = try sign(request.canonicalPayload()).base64EncodedString()
        return request
    }

    static func randomHex(bytes count: Int) -> String {
        var bytes = [UInt8](repeating: 0, count: count)
        let status = SecRandomCopyBytes(kSecRandomDefault, count, &bytes)
        precondition(status == errSecSuccess, "SecRandomCopyBytes failed: \(status)")
        return Data(bytes).hexString
    }

    // MARK: Keychain

    private static func baseQuery(account: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: account,
        ]
    }

    private static func readKeychain(account: String) throws -> Data? {
        var query = baseQuery(account: account)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var out: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &out)
        switch status {
        case errSecSuccess: return out as? Data
        case errSecItemNotFound: return nil
        default: throw SignerError.keychain(status)
        }
    }

    private static func writeKeychain(account: String, data: Data) throws {
        SecItemDelete(baseQuery(account: account) as CFDictionary)
        var query = baseQuery(account: account)
        query[kSecValueData as String] = data
        query[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        let status = SecItemAdd(query as CFDictionary, nil)
        guard status == errSecSuccess else { throw SignerError.keychain(status) }
    }
}
