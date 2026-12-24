package dev.fairlycertain.somewhere;

import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.NetworkInterface;
import java.util.ArrayList;
import java.util.Enumeration;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;

/**
 * Discovers an unambiguous local USB/wired Ethernet IPv4 link-local address
 * ({@code 169.254.1.0}–{@code 169.254.254.255}, RFC 3927 §2.1) for Phase 3A Mac {@code swd}
 * USB bridging. Fails closed ({@code null}) when absent, non-USB, or ambiguous.
 */
final class UsbLinkLocalDiscovery {
    static final class Candidate {
        final String iface;
        final String ipv4;

        Candidate(String iface, String ipv4) {
            this.iface = iface;
            this.ipv4 = ipv4;
        }
    }

    private UsbLinkLocalDiscovery() {}

    /**
     * Strict allowlist for Android USB/wired Ethernet interfaces ({@code usb*}, {@code rndis*},
     * {@code ncm*}, {@code eth*}, {@code enx*}). Excludes Wi-Fi, cellular, loopback, and tunnels.
     */
    static boolean isEligibleUsbInterfaceName(String name) {
        if (name == null || name.isEmpty()) {
            return false;
        }
        String lower = name.toLowerCase(Locale.ROOT);
        if (hasNumericSuffix(lower, "usb")
                || hasNumericSuffix(lower, "rndis")
                || hasNumericSuffix(lower, "ncm")
                || hasNumericSuffix(lower, "eth")) {
            return true;
        }
        if (lower.startsWith("enx") && lower.length() > 3) {
            for (int i = 3; i < lower.length(); i++) {
                char c = lower.charAt(i);
                boolean hex = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f');
                if (!hex) {
                    return false;
                }
            }
            return true;
        }
        return false;
    }

    private static boolean hasNumericSuffix(String value, String prefix) {
        if (!value.startsWith(prefix) || value.length() <= prefix.length()) {
            return false;
        }
        for (int i = prefix.length(); i < value.length(); i++) {
            char c = value.charAt(i);
            if (c < '0' || c > '9') {
                return false;
            }
        }
        return true;
    }

    /**
     * Validates a usable RFC 3927 §2.1 IPv4 link-local address ({@code 169.254.1.0}–
     * {@code 169.254.254.255}, excluding {@code .0.*}, {@code .255.*}, and cloud metadata
     * endpoints).
     */
    static boolean isUsableLinkLocalV4(String ipv4) {
        if (ipv4 == null || ipv4.isEmpty()) {
            return false;
        }
        String[] parts = ipv4.split("\\.", -1);
        if (parts.length != 4) {
            return false;
        }
        int[] octets = new int[4];
        for (int i = 0; i < 4; i++) {
            String part = parts[i];
            if (part.isEmpty() || (part.length() > 1 && part.charAt(0) == '0')) {
                return false;
            }
            for (int j = 0; j < part.length(); j++) {
                char c = part.charAt(j);
                if (c < '0' || c > '9') {
                    return false;
                }
            }
            int val;
            try {
                val = Integer.parseInt(part);
            } catch (NumberFormatException e) {
                return false;
            }
            if (val < 0 || val > 255) {
                return false;
            }
            octets[i] = val;
        }
        if (octets[0] != 169 || octets[1] != 254 || octets[2] < 1 || octets[2] > 254) {
            return false;
        }
        if ((octets[2] == 169 && octets[3] == 254) || (octets[2] == 170 && octets[3] == 2)) {
            return false;
        }
        return true;
    }

    /**
     * Returns the single unambiguous eligible link-local IPv4 address, or {@code null} when
     * absent or ambiguous across multiple eligible interfaces.
     */
    static String selectUnambiguousIpv4(List<Candidate> candidates) {
        if (candidates == null) {
            return null;
        }
        Set<String> uniqueIps = new HashSet<>();
        Set<String> uniqueIfaces = new HashSet<>();
        for (Candidate candidate : candidates) {
            if (candidate == null
                    || !isEligibleUsbInterfaceName(candidate.iface)
                    || !isUsableLinkLocalV4(candidate.ipv4)) {
                continue;
            }
            uniqueIps.add(candidate.ipv4);
            uniqueIfaces.add(candidate.iface.toLowerCase(Locale.ROOT));
        }
        if (uniqueIps.size() == 1 && uniqueIfaces.size() == 1) {
            return uniqueIps.iterator().next();
        }
        return null;
    }

    /**
     * Enumerates live UP, non-loopback, non-point-to-point IPv4 interfaces on this device and
     * returns the unambiguous USB link-local IPv4 address, or {@code null} if none.
     */
    static String discoverCurrentIpv4() {
        List<Candidate> candidates = new ArrayList<>();
        try {
            Enumeration<NetworkInterface> ifaces = NetworkInterface.getNetworkInterfaces();
            if (ifaces == null) {
                return null;
            }
            while (ifaces.hasMoreElements()) {
                NetworkInterface nif = ifaces.nextElement();
                if (!nif.isUp() || nif.isLoopback() || nif.isPointToPoint() || nif.isVirtual()) {
                    continue;
                }
                String name = nif.getName();
                Enumeration<InetAddress> addrs = nif.getInetAddresses();
                while (addrs.hasMoreElements()) {
                    InetAddress addr = addrs.nextElement();
                    if (addr instanceof Inet4Address) {
                        candidates.add(new Candidate(name, addr.getHostAddress()));
                    }
                }
            }
        } catch (Exception ignored) {
            return null;
        }
        return selectUnambiguousIpv4(candidates);
    }
}
