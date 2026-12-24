import Darwin
import Foundation

/// Discovers an unambiguous local USB-C / wired Ethernet IPv4 link-local address
/// (`169.254.1.0`–`169.254.254.255`, RFC 3927 §2.1) for Phase 3A zero-root Mac `swd` USB bridging.
///
/// Fails closed (`nil`) when zero or multiple eligible interfaces carry link-local IPv4 addresses,
/// or when only Wi-Fi (`en0`) / virtual / tunnel interfaces exist.
enum UsbLinkLocalDiscovery {
    struct Candidate: Equatable {
        let iface: String
        let ipv4: String
    }

    /// Strict allowlist for iOS / iPadOS wired / USB-C NCM Ethernet interfaces (`en1+`).
    /// `en0` is always the built-in Wi-Fi interface on iOS/iPadOS and is excluded even if
    /// Wi-Fi falls back to a self-assigned link-local address.
    static func isEligibleUsbInterfaceName(_ name: String) -> Bool {
        guard name.hasPrefix("en"), name.count >= 3 else { return false }
        let suffix = name.dropFirst(2)
        guard suffix.allSatisfy({ $0.isASCII && $0.isNumber }),
              let index = Int(suffix),
              index >= 1
        else {
            return false
        }
        return true
    }

    /// Validates a usable RFC 3927 §2.1 IPv4 link-local address (`169.254.1.0`–`169.254.254.255`,
    /// excluding `.0.*`, `.255.*`, and cloud metadata endpoints `169.254.169.254` / `169.254.170.2`).
    static func isUsableLinkLocalV4(_ ipv4: String) -> Bool {
        let parts = ipv4.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count == 4 else { return false }
        var octets: [UInt8] = []
        octets.reserveCapacity(4)
        for part in parts {
            guard !part.isEmpty, part.allSatisfy({ $0.isASCII && $0.isNumber }) else {
                return false
            }
            if part.count > 1 && part.first == "0" {
                return false
            }
            guard let value = UInt8(part) else { return false }
            octets.append(value)
        }
        guard octets[0] == 169, octets[1] == 254, (1...254).contains(octets[2]) else {
            return false
        }
        if (octets[2] == 169 && octets[3] == 254) || (octets[2] == 170 && octets[3] == 2) {
            return false
        }
        return true
    }

    /// Returns the single unambiguous eligible link-local IPv4 address, or `nil` when absent
    /// or ambiguous across multiple eligible interfaces.
    static func selectUnambiguousIpv4(from candidates: [Candidate]) -> String? {
        var uniqueIps: Set<String> = []
        var uniqueIfaces: Set<String> = []
        for candidate in candidates {
            guard isEligibleUsbInterfaceName(candidate.iface),
                  isUsableLinkLocalV4(candidate.ipv4)
            else {
                continue
            }
            uniqueIps.insert(candidate.ipv4)
            uniqueIfaces.insert(candidate.iface)
        }
        guard uniqueIps.count == 1, uniqueIfaces.count == 1 else {
            return nil
        }
        return uniqueIps.first
    }

    /// Enumerates live UP, RUNNING, non-loopback, non-point-to-point IPv4 interfaces on this
    /// device and returns the unambiguous USB link-local IPv4 address, if present.
    static func discoverCurrentIpv4() -> String? {
        var head: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&head) == 0, let first = head else {
            return nil
        }
        defer { freeifaddrs(first) }

        var candidates: [Candidate] = []
        var cursor: UnsafeMutablePointer<ifaddrs>? = first
        let requiredFlags = UInt32(IFF_UP | IFF_RUNNING)
        let forbiddenFlags = UInt32(IFF_LOOPBACK | IFF_POINTOPOINT)

        while let entry = cursor {
            defer { cursor = entry.pointee.ifa_next }
            let flags = entry.pointee.ifa_flags
            guard (flags & requiredFlags) == requiredFlags,
                  (flags & forbiddenFlags) == 0,
                  let addrPtr = entry.pointee.ifa_addr,
                  addrPtr.pointee.sa_family == sa_family_t(AF_INET),
                  let namePtr = entry.pointee.ifa_name
            else {
                continue
            }
            let iface = String(cString: namePtr)
            var sin = sockaddr_in()
            memcpy(&sin, addrPtr, MemoryLayout<sockaddr_in>.size)
            var addrCopy = sin.sin_addr
            var buf = [CChar](repeating: 0, count: Int(INET_ADDRSTRLEN))
            guard inet_ntop(AF_INET, &addrCopy, &buf, socklen_t(buf.count)) != nil else {
                continue
            }
            let ipv4 = String(cString: buf)
            candidates.append(Candidate(iface: iface, ipv4: ipv4))
        }
        return selectUnambiguousIpv4(from: candidates)
    }
}
