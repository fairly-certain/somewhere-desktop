package dev.fairlycertain.somewhere;

import android.net.Uri;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * {@code sw://pair?daemon=<id>&token=<tok>&tls_pin=<64-hex>&addrs=<ip:port,...>&iroh=<id>&relays=<csv>}.
 *
 * <p>{@code RemoteSomewhereController.redeemPairUri} parses and validates the link in Rust, and
 * {@code sw-client-remote} owns route validation, persistence, and discovery merges. This thin
 * model lets the UI preview a pairing link before redeeming it and decode Rust's
 * {@code savedHostsJson()} output.
 */
public final class PairUri {
    private static final String PREFIX = "sw://pair?";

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

    /** Copy of this route with an updated optional {@link #displayName}. */
    public PairUri withDisplayName(String displayName) {
        return new PairUri(raw, daemon, displayName, token, tlsPin, addrs, iroh, relays);
    }

    /** User-facing host label (falls back to {@link #daemon}). */
    public String label() {
        return displayName != null ? displayName : daemon;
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

    /** SavedHost JSON for Rust's {@code importLegacyHostsJson} (never includes the token). */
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

    /** Decodes a {@code SavedHost} object from Rust's {@code savedHostsJson()}. */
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
}
