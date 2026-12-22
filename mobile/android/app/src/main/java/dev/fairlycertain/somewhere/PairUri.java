package dev.fairlycertain.somewhere;

import android.net.Uri;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.net.URI;
import java.net.URISyntaxException;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Objects;

/**
 * {@code sw://pair?daemon=<id>&token=<tok>&tls_pin=<64-hex>&addrs=<ip:port,...>&iroh=<id>&relays=<csv>}.
 *
 * <p>{@code RemoteSomewhereController.redeemPairUri} parses the link again in Rust; this copy
 * lets the UI show where it points before redeeming it, and stores host routes (never the
 * single-use token) for primary and direct-failover connections.
 */
public final class PairUri {
    private static final String PREFIX = "sw://pair?";
    private static final String[] FORBIDDEN_PUBLIC_N0_SUFFIXES = {
        "iroh.network", "iroh.link", "n0.computer"
    };

    public final String raw;
    public final String daemon;
    public final String displayName;
    public final String token;
    public final String tlsPin;
    public final List<String> addrs;
    public final String iroh;
    public final List<String> relays;

    private PairUri(String raw, String daemon, String displayName, String token, String tlsPin,
            List<String> addrs, String iroh, List<String> relays) {
        this.raw = raw;
        this.daemon = daemon;
        this.displayName = cleanOptional(displayName);
        this.token = token;
        this.tlsPin = tlsPin;
        this.addrs = Collections.unmodifiableList(addrs);
        this.iroh = iroh;
        this.relays = Collections.unmodifiableList(relays);
    }

    /** Thrown with a user-facing message when a pairing link is invalid. */
    public static final class InvalidPairUri extends Exception {
        private static final long serialVersionUID = 1L;

        InvalidPairUri(String message) {
            super(message);
        }
    }

    public static PairUri parse(String input) throws InvalidPairUri {
        String raw = input == null ? "" : input.trim();
        if (!raw.startsWith(PREFIX)) {
            throw new InvalidPairUri("Pairing link must start with sw://pair?");
        }
        Map<String, String> fields = new HashMap<>();
        for (String pair : raw.substring(PREFIX.length()).split("&")) {
            int eq = pair.indexOf('=');
            if (eq > 0) {
                fields.put(pair.substring(0, eq), pair.substring(eq + 1));
            }
        }
        String daemon = one(fields, "daemon");
        String token = one(fields, "token");
        if (daemon == null) {
            throw new InvalidPairUri("Pairing link is missing daemon");
        }
        if (token == null) {
            throw new InvalidPairUri("Pairing link is missing token");
        }
        String pin = one(fields, "tls_pin");
        if (pin != null) {
            pin = pin.toLowerCase(Locale.ROOT);
            if (!pin.matches("[0-9a-f]{64}")) {
                throw new InvalidPairUri("tls_pin must be 64 hex digits");
            }
        }
        PairUri uri = new PairUri(raw, daemon, null, token, pin, csv(fields, "addrs"),
                one(fields, "iroh"), csv(fields, "relays"));
        if ((uri.tlsPin == null || uri.addrs.isEmpty()) && uri.iroh == null) {
            throw new InvalidPairUri("Pairing link names no route (addrs with tls_pin, or iroh)");
        }
        return uri;
    }

    /**
     * Parses a host's optional {@code direct_route} object from {@code GET /v1/devices/seats}:
     * {@code { daemon_id, swd_tls_spki_sha256, tailnet_addrs, iroh_endpoint_id, relay_descriptor: { urls } }}.
     * Returns {@code null} (never throws) if missing, incomplete, or invalid.
     */
    public static PairUri fromDirectRouteJson(JSONObject route, String displayName) {
        if (route == null) {
            return null;
        }
        String daemon = optNonEmpty(route, "daemon_id");
        if (daemon == null) {
            return null;
        }
        String pin = null;
        if (route.has("swd_tls_spki_sha256") && !route.isNull("swd_tls_spki_sha256")) {
            Object rawPin = route.opt("swd_tls_spki_sha256");
            if (!(rawPin instanceof String)) {
                return null;
            }
            String trimmedPin = ((String) rawPin).trim();
            if (!trimmedPin.isEmpty()) {
                if (!trimmedPin.matches("[0-9a-f]{64}")) {
                    return null;
                }
                pin = trimmedPin;
            }
        }
        List<String> addrs = parseValidatedAddrs(route.opt("tailnet_addrs"));
        if (addrs == null) {
            return null;
        }
        String iroh = null;
        if (route.has("iroh_endpoint_id") && !route.isNull("iroh_endpoint_id")) {
            Object rawIroh = route.opt("iroh_endpoint_id");
            if (!(rawIroh instanceof String)) {
                return null;
            }
            iroh = cleanOptional((String) rawIroh);
        }
        List<String> relays = Collections.emptyList();
        if (route.has("relay_descriptor") && !route.isNull("relay_descriptor")) {
            Object rawRelayObj = route.opt("relay_descriptor");
            if (!(rawRelayObj instanceof JSONObject)) {
                return null;
            }
            JSONObject relayObj = (JSONObject) rawRelayObj;
            List<String> parsedRelays = parseValidatedRelayUrls(relayObj.opt("urls"));
            if (parsedRelays == null) {
                return null;
            }
            relays = parsedRelays;
        }
        if ((pin == null || addrs.isEmpty()) && iroh == null) {
            return null;
        }
        return new PairUri("", daemon, displayName, "", pin, addrs, iroh, relays);
    }

    /**
     * Merges dynamic route fields from a validated {@code direct_route} into this already-saved
     * host while protecting pinned cryptographic identities ({@link #tlsPin} and {@link #iroh}).
     * Returns {@code null} when the discovered route conflicts with this host's pinned identity.
     */
    public PairUri mergeDiscoveredRoute(PairUri route, String seatDisplayName) {
        if (route == null || !daemon.equals(route.daemon)) {
            return null;
        }
        boolean pinMatches = tlsPin != null && tlsPin.equals(route.tlsPin);
        boolean irohMatches = iroh != null && iroh.equals(route.iroh);
        if (tlsPin != null && !pinMatches) {
            return null;
        }
        if (iroh != null && route.iroh != null && !irohMatches) {
            return null;
        }
        if (!pinMatches && !irohMatches) {
            return null;
        }
        String mergedPin = tlsPin != null ? tlsPin : route.tlsPin;
        String mergedIroh = iroh != null ? iroh : route.iroh;
        List<String> mergedAddrs = (route.tlsPin != null && !route.addrs.isEmpty()) ? route.addrs : addrs;
        List<String> mergedRelays = (route.iroh != null && !route.relays.isEmpty()) ? route.relays : relays;
        String candidateName = cleanOptional(seatDisplayName);
        if (candidateName == null) {
            candidateName = route.displayName;
        }
        String mergedName = candidateName != null ? candidateName : displayName;
        if ((mergedPin == null || mergedAddrs.isEmpty()) && mergedIroh == null) {
            return null;
        }
        return new PairUri("", daemon, mergedName, "", mergedPin, mergedAddrs, mergedIroh, mergedRelays);
    }

    /** Copy of this route with an updated optional {@link #displayName}. */
    public PairUri withDisplayName(String displayName) {
        return new PairUri(raw, daemon, displayName, token, tlsPin, addrs, iroh, relays);
    }

    /** User-facing host label (falls back to {@link #daemon}). */
    public String label() {
        return displayName != null ? displayName : daemon;
    }

    /** True when two stored host routes carry identical routing and display metadata. */
    public boolean hasSameRoute(PairUri other) {
        if (other == null) {
            return false;
        }
        return Objects.equals(daemon, other.daemon)
                && Objects.equals(displayName, other.displayName)
                && Objects.equals(tlsPin, other.tlsPin)
                && Objects.equals(addrs, other.addrs)
                && Objects.equals(iroh, other.iroh)
                && Objects.equals(relays, other.relays);
    }

    private static String one(Map<String, String> fields, String key) {
        String v = fields.get(key);
        if (v == null) {
            return null;
        }
        String decoded = Uri.decode(v);
        return decoded.isEmpty() ? null : decoded;
    }

    private static List<String> csv(Map<String, String> fields, String key) {
        List<String> out = new ArrayList<>();
        String v = fields.get(key);
        if (v != null) {
            for (String part : v.split(",")) {
                String decoded = Uri.decode(part);
                if (!decoded.isEmpty()) {
                    out.add(decoded);
                }
            }
        }
        return out;
    }

    /** The routes to keep after pairing (no token). */
    public JSONObject toHostJson() throws JSONException {
        JSONObject obj = new JSONObject()
                .put("daemon", daemon)
                .put("tls_pin", tlsPin == null ? JSONObject.NULL : tlsPin)
                .put("addrs", new JSONArray(addrs))
                .put("iroh", iroh == null ? JSONObject.NULL : iroh)
                .put("relays", new JSONArray(relays));
        if (displayName != null) {
            obj.put("display_name", displayName);
        }
        return obj;
    }

    /** A stored host (from {@link #toHostJson()}); {@link #token} and {@link #raw} are empty. */
    public static PairUri fromHostJson(JSONObject o) throws JSONException {
        String daemon = o.getString("daemon").trim();
        if (daemon.isEmpty()) {
            throw new JSONException("stored host is missing daemon");
        }
        return new PairUri("", daemon, optNonEmpty(o, "display_name"), "",
                optNonEmpty(o, "tls_pin"),
                strings(o.optJSONArray("addrs")),
                optNonEmpty(o, "iroh"),
                strings(o.optJSONArray("relays")));
    }

    private static String cleanOptional(String value) {
        if (value == null) {
            return null;
        }
        String trimmed = value.trim();
        return trimmed.isEmpty() ? null : trimmed;
    }

    private static String optNonEmpty(JSONObject o, String key) {
        if (o == null || o.isNull(key)) {
            return null;
        }
        Object raw = o.opt(key);
        if (!(raw instanceof String)) {
            return null;
        }
        return cleanOptional((String) raw);
    }

    private static List<String> strings(JSONArray arr) {
        List<String> out = new ArrayList<>();
        for (int i = 0; arr != null && i < arr.length(); i++) {
            if (arr.isNull(i)) {
                continue;
            }
            Object raw = arr.opt(i);
            if (raw instanceof String) {
                String trimmed = ((String) raw).trim();
                if (!trimmed.isEmpty()) {
                    out.add(trimmed);
                }
            }
        }
        return out;
    }

    private static List<String> parseValidatedAddrs(Object raw) {
        if (raw == null || raw == JSONObject.NULL) {
            return Collections.emptyList();
        }
        if (!(raw instanceof JSONArray)) {
            return null;
        }
        JSONArray arr = (JSONArray) raw;
        List<String> out = new ArrayList<>(arr.length());
        for (int i = 0; i < arr.length(); i++) {
            if (arr.isNull(i)) {
                return null;
            }
            Object item = arr.opt(i);
            if (!(item instanceof String)) {
                return null;
            }
            String trimmed = ((String) item).trim();
            if (!isValidHostPort(trimmed)) {
                return null;
            }
            out.add(trimmed);
        }
        return out;
    }

    private static List<String> parseValidatedRelayUrls(Object raw) {
        if (raw == null || raw == JSONObject.NULL) {
            return Collections.emptyList();
        }
        if (!(raw instanceof JSONArray)) {
            return null;
        }
        JSONArray arr = (JSONArray) raw;
        List<String> out = new ArrayList<>(arr.length());
        for (int i = 0; i < arr.length(); i++) {
            if (arr.isNull(i)) {
                return null;
            }
            Object item = arr.opt(i);
            if (!(item instanceof String)) {
                return null;
            }
            String trimmed = ((String) item).trim();
            if (!isValidRelayUrl(trimmed)) {
                return null;
            }
            out.add(trimmed);
        }
        return out;
    }

    static boolean isValidHostPort(String addr) {
        if (addr == null || addr.isEmpty() || containsWhitespace(addr)) {
            return false;
        }
        for (int i = 0; i < addr.length(); i++) {
            char ch = addr.charAt(i);
            if (ch == '/' || ch == '?' || ch == '#' || ch == '@') {
                return false;
            }
        }
        if (addr.startsWith("[")) {
            int close = addr.indexOf(']');
            if (close <= 1 || close + 2 >= addr.length() || addr.charAt(close + 1) != ':') {
                return false;
            }
            String ipv6 = addr.substring(1, close);
            String portStr = addr.substring(close + 2);
            return isValidIpv6Literal(ipv6) && isValidPort(portStr);
        }
        if (addr.indexOf('[') >= 0 || addr.indexOf(']') >= 0) {
            return false;
        }
        int colon = addr.indexOf(':');
        if (colon <= 0 || colon + 1 >= addr.length() || addr.indexOf(':', colon + 1) >= 0) {
            return false;
        }
        String host = addr.substring(0, colon);
        String portStr = addr.substring(colon + 1);
        return isValidHostnameOrIpv4(host) && isValidPort(portStr);
    }

    private static boolean isValidIpv6Literal(String ipv6) {
        if (ipv6.isEmpty() || ipv6.contains(":::")) {
            return false;
        }
        int doubleColon = ipv6.indexOf("::");
        if (doubleColon >= 0) {
            if (ipv6.indexOf("::", doubleColon + 2) >= 0) {
                return false;
            }
            String left = ipv6.substring(0, doubleColon);
            String right = ipv6.substring(doubleColon + 2);
            int leftCount = countIpv6Groups(left);
            int rightCount = countIpv6Groups(right);
            if (leftCount < 0 || rightCount < 0) {
                return false;
            }
            return leftCount + rightCount < 8;
        }
        return countIpv6Groups(ipv6) == 8;
    }

    /** Returns number of 1..4-hex-digit colon-separated groups, 0 for empty string, or -1 if invalid. */
    private static int countIpv6Groups(String part) {
        if (part.isEmpty()) {
            return 0;
        }
        if (part.startsWith(":") || part.endsWith(":")) {
            return -1;
        }
        String[] groups = part.split(":", -1);
        for (String group : groups) {
            if (group.isEmpty() || group.length() > 4) {
                return -1;
            }
            for (int i = 0; i < group.length(); i++) {
                char ch = group.charAt(i);
                if (!((ch >= '0' && ch <= '9')
                        || (ch >= 'a' && ch <= 'f')
                        || (ch >= 'A' && ch <= 'F'))) {
                    return -1;
                }
            }
        }
        return groups.length;
    }

    private static boolean isValidHostnameOrIpv4(String host) {
        if (host.isEmpty()) {
            return false;
        }
        boolean digitsAndDotsOnly = true;
        for (int i = 0; i < host.length(); i++) {
            char ch = host.charAt(i);
            if (!((ch >= '0' && ch <= '9') || ch == '.')) {
                digitsAndDotsOnly = false;
                break;
            }
        }
        if (digitsAndDotsOnly) {
            return isValidIpv4Literal(host);
        }
        return isValidDnsHostname(host);
    }

    private static boolean isValidIpv4Literal(String host) {
        String[] parts = host.split("\\.", -1);
        if (parts.length != 4) {
            return false;
        }
        for (String part : parts) {
            if (part.isEmpty() || part.length() > 3) {
                return false;
            }
            if (part.length() > 1 && part.charAt(0) == '0') {
                return false;
            }
            int value = 0;
            for (int i = 0; i < part.length(); i++) {
                char ch = part.charAt(i);
                if (ch < '0' || ch > '9') {
                    return false;
                }
                value = (value * 10) + (ch - '0');
            }
            if (value > 255) {
                return false;
            }
        }
        return true;
    }

    private static boolean isValidDnsHostname(String host) {
        String trimmed = host.endsWith(".") ? host.substring(0, host.length() - 1) : host;
        if (trimmed.isEmpty() || trimmed.length() > 253) {
            return false;
        }
        String[] labels = trimmed.split("\\.", -1);
        for (String label : labels) {
            if (label.isEmpty() || label.length() > 63) {
                return false;
            }
            if (!isAsciiAlnum(label.charAt(0)) || !isAsciiAlnum(label.charAt(label.length() - 1))) {
                return false;
            }
            for (int i = 0; i < label.length(); i++) {
                char ch = label.charAt(i);
                if (!isAsciiAlnum(ch) && ch != '-') {
                    return false;
                }
            }
        }
        // Reject all-numeric final label (prevents invalid IPv4 like 999.999.999.999 or 1.2.3).
        String last = labels[labels.length - 1];
        boolean lastAllDigits = true;
        for (int i = 0; i < last.length(); i++) {
            char ch = last.charAt(i);
            if (ch < '0' || ch > '9') {
                lastAllDigits = false;
                break;
            }
        }
        return !lastAllDigits;
    }

    private static boolean isAsciiAlnum(char ch) {
        return (ch >= 'a' && ch <= 'z')
                || (ch >= 'A' && ch <= 'Z')
                || (ch >= '0' && ch <= '9');
    }

    private static boolean isValidPort(String portStr) {
        if (portStr.isEmpty() || portStr.length() > 5) {
            return false;
        }
        if (portStr.length() > 1 && portStr.charAt(0) == '0') {
            return false;
        }
        int port = 0;
        for (int i = 0; i < portStr.length(); i++) {
            char ch = portStr.charAt(i);
            if (ch < '0' || ch > '9') {
                return false;
            }
            port = (port * 10) + (ch - '0');
        }
        return port >= 1 && port <= 65535;
    }

    static boolean isValidRelayUrl(String url) {
        if (url == null || url.isEmpty() || containsWhitespace(url)) {
            return false;
        }
        final URI uri;
        try {
            uri = new URI(url);
        } catch (URISyntaxException e) {
            return false;
        }
        String scheme = uri.getScheme();
        if (scheme == null || !"https".equalsIgnoreCase(scheme)) {
            return false;
        }
        if (uri.getUserInfo() != null) {
            return false;
        }
        String rawAuthority = uri.getRawAuthority();
        if (rawAuthority == null || rawAuthority.isEmpty() || rawAuthority.endsWith(":")) {
            return false;
        }
        String host = uri.getHost();
        if (host == null || host.isEmpty()) {
            return false;
        }
        int port = uri.getPort();
        if (port != -1 && (port < 1 || port > 65535)) {
            return false;
        }
        return !isPublicN0RelayHost(host);
    }

    private static boolean isPublicN0RelayHost(String host) {
        String normalized = host.toLowerCase(Locale.ROOT);
        while (normalized.endsWith(".")) {
            normalized = normalized.substring(0, normalized.length() - 1);
        }
        if (normalized.isEmpty()) {
            return true;
        }
        for (String suffix : FORBIDDEN_PUBLIC_N0_SUFFIXES) {
            if (normalized.equals(suffix) || normalized.endsWith("." + suffix)) {
                return true;
            }
        }
        return false;
    }

    private static boolean containsWhitespace(String s) {
        for (int i = 0; i < s.length(); i++) {
            if (Character.isWhitespace(s.charAt(i))) {
                return true;
            }
        }
        return false;
    }
}
