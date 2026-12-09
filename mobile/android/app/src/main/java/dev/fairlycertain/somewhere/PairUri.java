package dev.fairlycertain.somewhere;

import java.util.HashMap;
import java.util.Locale;
import java.util.Map;

/** Parsed {@code sw://pair?host=<device_id>&code=<base32>&exp=<unix_s>&fp=<sha256-prefix>}. */
public final class PairUri {
    public static final long MAX_TTL_S = 600;
    private static final String PREFIX = "sw://pair?";

    public final String host;
    public final String code;
    public final long expUnixS;
    public final String fingerprint;

    private PairUri(String host, String code, long expUnixS, String fingerprint) {
        this.host = host;
        this.code = code;
        this.expUnixS = expUnixS;
        this.fingerprint = fingerprint;
    }

    /** Thrown with a user-facing message when a pairing link is invalid. */
    public static final class InvalidPairUri extends Exception {
        private static final long serialVersionUID = 1L;

        InvalidPairUri(String message) {
            super(message);
        }
    }

    public static PairUri parse(String raw, long nowUnixS) throws InvalidPairUri {
        String trimmed = raw == null ? "" : raw.trim();
        if (!trimmed.startsWith(PREFIX)) {
            throw new InvalidPairUri("Pairing link must start with sw://pair?");
        }
        Map<String, String> fields = new HashMap<>();
        for (String pair : trimmed.substring(PREFIX.length()).split("&")) {
            if (pair.isEmpty()) {
                continue;
            }
            int eq = pair.indexOf('=');
            if (eq <= 0) {
                throw new InvalidPairUri("Malformed pairing field " + pair);
            }
            if (fields.put(pair.substring(0, eq), pair.substring(eq + 1)) != null) {
                throw new InvalidPairUri("Duplicate pairing field " + pair.substring(0, eq));
            }
        }
        String host = require(fields, "host");
        if (!host.matches("[A-Za-z0-9_-]+")) {
            throw new InvalidPairUri("Pairing host must be a device id");
        }
        String code = require(fields, "code");
        if (code.length() < 8 || !code.matches("[A-Z2-7]+")) {
            throw new InvalidPairUri("Pairing code must be at least 8 base32 characters");
        }
        long exp;
        try {
            exp = Long.parseLong(require(fields, "exp"));
        } catch (NumberFormatException e) {
            throw new InvalidPairUri("Pairing expiry must be a unix timestamp");
        }
        if (exp <= nowUnixS) {
            throw new InvalidPairUri("Pairing link has expired; ask the host for a new one");
        }
        if (exp > nowUnixS + MAX_TTL_S) {
            throw new InvalidPairUri("Pairing link expiry is too far in the future (max 10 minutes)");
        }
        String fp = require(fields, "fp");
        if (fp.length() < 8 || !fp.matches("[0-9A-Fa-f]+")) {
            throw new InvalidPairUri("Pairing fingerprint must be at least 8 hex characters");
        }
        return new PairUri(host, code, exp, fp.toLowerCase(Locale.ROOT));
    }

    private static String require(Map<String, String> fields, String key) throws InvalidPairUri {
        String v = fields.get(key);
        if (v == null || v.isEmpty()) {
            throw new InvalidPairUri("Pairing link is missing " + key);
        }
        return v;
    }
}
