package dev.fairlycertain.somewhere;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;

/** Lenient decoders for the daemon replies the controller shows (fields may be added). */
final class SeatsModel {
    private SeatsModel() {}

    /** One capture source on a seat ({@code sources: [{ mode, readiness, token_persisted }]}). */
    static final class Source {
        final String mode;
        final String readiness;
        final boolean tokenPersisted;

        Source(String mode, String readiness, boolean tokenPersisted) {
            this.mode = mode;
            this.readiness = readiness;
            this.tokenPersisted = tokenPersisted;
        }
    }

    /** A host seat from {@code GET /v1/devices/seats}: the connected host or a federated peer. */
    static final class Seat {
        final String daemon;
        final String displayName;
        final boolean isSelf;
        final boolean reachable;
        final String readiness;
        final String os;
        final Boolean callerGranted;
        final PairUri directRoute;
        final List<Source> sources;

        Seat(String daemon, String displayName, boolean isSelf, boolean reachable, String readiness,
                String os, Boolean callerGranted, PairUri directRoute, List<Source> sources) {
            this.daemon = daemon;
            this.displayName = displayName;
            this.isSelf = isSelf;
            this.reachable = reachable;
            this.readiness = readiness;
            this.os = os;
            this.callerGranted = callerGranted;
            this.directRoute = directRoute;
            this.sources = sources;
        }
    }

    /** {@code { local, peers, relay_descriptor, seat_locked_down }}. */
    static final class Snapshot {
        final List<Seat> seats;
        final boolean lockedDown;
        final List<String> relayUrls;

        Snapshot(List<Seat> seats, boolean lockedDown, List<String> relayUrls) {
            this.seats = seats;
            this.lockedDown = lockedDown;
            this.relayUrls = relayUrls;
        }
    }

    /** A running workspace from the {@code machines} View, for example {@code int-9709}. */
    static final class Machine {
        final String key;
        final String name;
        final String state;
        final String provider;
        final String owner;
        final String platform;
        final String previewUrl;

        Machine(String key, String name, String state, String provider, String owner,
                String platform, String previewUrl) {
            this.key = key;
            this.name = name;
            this.state = state;
            this.provider = provider;
            this.owner = owner;
            this.platform = platform;
            this.previewUrl = previewUrl;
        }
    }

    /** {@code POST /v1/devices/screen/start}: {@code { session_id, viewer_grant, message }}. */
    static final class ScreenStart {
        final String sessionId;
        final String grantJson;
        final String message;

        ScreenStart(String sessionId, String grantJson, String message) {
            this.sessionId = sessionId;
            this.grantJson = grantJson;
            this.message = message;
        }
    }

    /** {@code POST /v1/devices/seat/access-request} reply: {@code { status, expires_at_unix_s? }}. */
    static final class AccessRequestOutcome {
        static final String STATUS_PENDING = "pending";
        static final String STATUS_ALREADY_GRANTED = "already_granted";

        final String status;
        final Long expiresAtUnixS;

        AccessRequestOutcome(String status, Long expiresAtUnixS) {
            this.status = status;
            this.expiresAtUnixS = expiresAtUnixS;
        }

        boolean isPending() {
            return STATUS_PENDING.equals(status);
        }

        boolean isAlreadyGranted() {
            return STATUS_ALREADY_GRANTED.equals(status);
        }
    }

    static Snapshot parseSeats(String json) throws JSONException {
        JSONObject root = new JSONObject(json);
        List<Seat> seats = new ArrayList<>();
        JSONObject local = root.optJSONObject("local");
        if (local != null) {
            seats.add(seat(local, true));
        }
        JSONArray peers = root.optJSONArray("peers");
        for (int i = 0; peers != null && i < peers.length(); i++) {
            JSONObject p = peers.optJSONObject(i);
            if (p != null) {
                seats.add(seat(p, false));
            }
        }
        List<String> relays = new ArrayList<>();
        JSONObject relay = root.optJSONObject("relay_descriptor");
        JSONArray urls = relay == null ? null : relay.optJSONArray("urls");
        for (int i = 0; urls != null && i < urls.length(); i++) {
            relays.add(urls.optString(i));
        }
        return new Snapshot(seats, root.optBoolean("seat_locked_down", false), relays);
    }

    private static Seat seat(JSONObject o, boolean isSelf) {
        String daemon = o.optString("daemon", isSelf ? "local" : "?");
        String displayName = o.optString("display_name", isSelf ? "This host" : daemon);
        Boolean callerGranted = null;
        if (o.has("caller_granted") && o.opt("caller_granted") instanceof Boolean) {
            callerGranted = (Boolean) o.opt("caller_granted");
        }
        PairUri directRoute = PairUri.fromDirectRouteJson(o.optJSONObject("direct_route"), displayName);
        if (directRoute != null && !daemon.equals(directRoute.daemon)) {
            directRoute = null;
        }
        List<Source> sources = new ArrayList<>();
        JSONArray arr = o.optJSONArray("sources");
        for (int i = 0; arr != null && i < arr.length(); i++) {
            JSONObject s = arr.optJSONObject(i);
            if (s != null) {
                sources.add(new Source(s.optString("mode", "auto"), label(s.opt("readiness")),
                        s.optBoolean("token_persisted", false)));
            }
        }
        return new Seat(daemon, displayName,
                isSelf || o.optBoolean("is_self", false), o.optBoolean("reachable", isSelf),
                label(o.opt("readiness")), o.optString("os", null), callerGranted, directRoute,
                Collections.unmodifiableList(sources));
    }

    static List<Machine> parseMachines(String json) throws JSONException {
        JSONObject root = new JSONObject(json);
        List<Machine> out = new ArrayList<>();
        JSONArray rows = root.optJSONArray("rows");
        for (int i = 0; rows != null && i < rows.length(); i++) {
            JSONObject row = rows.optJSONObject(i);
            JSONObject current = row == null ? null : row.optJSONObject("current");
            if (current == null) {
                continue;
            }
            JSONObject fleet = current.optJSONObject("fleet");
            JSONObject preview = current.optJSONObject("preview");
            if (preview == null && fleet != null) {
                preview = fleet.optJSONObject("preview");
            }
            String key = row.optString("key", "row-" + i);
            String name = fleet != null && fleet.has("name") ? fleet.optString("name")
                    : current.optString("machine", key);
            String state = current.has("observed") ? current.optString("observed")
                    : (fleet == null ? "unknown" : fleet.optString("state", "unknown"));
            out.add(new Machine(key, name, state,
                    fleet == null ? null : fleet.optString("provider", null),
                    row.has("owner") ? row.optString("owner") : row.optString("origin", null),
                    current.optString("platform", null),
                    preview != null ? preview.optString("url", null) : current.optString("preview_url", null)));
        }
        return out;
    }

    static ScreenStart parseScreenStart(String json) throws JSONException {
        JSONObject root = new JSONObject(json);
        JSONObject grant = root.optJSONObject("viewer_grant");
        if (grant == null) {
            throw new JSONException("the daemon reply has no viewer_grant");
        }
        String sessionId = root.optString("session_id", grant.optString("session_id", ""));
        return new ScreenStart(sessionId, grant.toString(), root.optString("message", null));
    }

    /**
     * {@code POST /v1/devices/seat/lockdown} reply: requires an explicit boolean
     * {@code locked: true} before the UI may claim the host is locked down.
     */
    static boolean parseLockdownConfirmed(String json) throws JSONException {
        JSONObject root = new JSONObject(json);
        if (!root.has("locked") || !(root.get("locked") instanceof Boolean)) {
            throw new JSONException("the daemon reply has no boolean locked field");
        }
        return root.getBoolean("locked");
    }

    /**
     * {@code POST /v1/devices/seat/access-request} reply: accepts only {@code "pending"} (with
     * optional {@code expires_at_unix_s}) or {@code "already_granted"}; throws on any other status.
     */
    static AccessRequestOutcome parseAccessRequestOutcome(String json) throws JSONException {
        JSONObject root = new JSONObject(json);
        String status = root.optString("status", "").trim();
        if (!AccessRequestOutcome.STATUS_PENDING.equals(status)
                && !AccessRequestOutcome.STATUS_ALREADY_GRANTED.equals(status)) {
            throw new JSONException(status.isEmpty()
                    ? "the daemon reply has no status field"
                    : "unexpected access-request status: " + status);
        }
        Long expiresAtUnixS = null;
        if (root.has("expires_at_unix_s") && !root.isNull("expires_at_unix_s")) {
            Object rawExp = root.opt("expires_at_unix_s");
            if (rawExp instanceof Number) {
                expiresAtUnixS = ((Number) rawExp).longValue();
            } else {
                throw new JSONException("the daemon reply has an invalid expires_at_unix_s field");
            }
        }
        return new AccessRequestOutcome(status, expiresAtUnixS);
    }

    /** A readiness-style value that may be a string or an object with {@code state}. */
    private static String label(Object value) {
        if (value instanceof String) {
            return (String) value;
        }
        if (value instanceof JSONObject) {
            JSONObject o = (JSONObject) value;
            return o.optString("state", o.optString("status", null));
        }
        return null;
    }
}
