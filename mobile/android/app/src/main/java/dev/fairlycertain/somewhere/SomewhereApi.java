package dev.fairlycertain.somewhere;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Base64;
import java.util.List;

/**
 * Blocking control-plane client for a host's {@code swd} (ADR-006). Call from a background
 * executor, never the main thread. With no gateway configured it serves fixture data.
 */
public final class SomewhereApi {
    /** A running workspace on a host (for example the Firecracker machine {@code int-9709}). */
    public static final class Workspace {
        public final String id;
        public final String state;

        Workspace(String id, String state) {
            this.id = id;
            this.state = state;
        }
    }

    /** An enrolled host this controller can open a seat on. */
    public static final class Host {
        public final String id;
        public final String name;
        public final String readiness;
        public final String grant;
        public final String networkPath;
        public final List<Workspace> workspaces;

        Host(String id, String name, String readiness, String grant, String networkPath,
                List<Workspace> workspaces) {
            this.id = id;
            this.name = name;
            this.readiness = readiness;
            this.grant = grant;
            this.networkPath = networkPath;
            this.workspaces = workspaces;
        }

        public boolean locked() {
            return "locked".equals(readiness);
        }

        public boolean relayed() {
            return "tailscale_derp".equals(networkPath) || "tailscale_peer_relay".equals(networkPath);
        }

        public String readinessLabel() {
            switch (readiness) {
                case "ready":
                    return "Ready";
                case "display_asleep_auto_virtual":
                    return "Display Asleep → Auto Virtual";
                case "needs_consent":
                    return "Needs Consent";
                case "locked":
                    return "Locked";
                default:
                    return readiness;
            }
        }

        public String grantLabel() {
            switch (grant) {
                case "unattended_personal":
                    return "Unattended 90d sliding";
                case "unattended_org":
                    return "Unattended 30d sliding";
                case "interactive":
                    return "Interactive";
                case "view_only":
                    return "View Only";
                case "revoked":
                    return "Revoked";
                default:
                    return "No Grant";
            }
        }
    }

    private final String gateway;

    /** {@code gateway} is the host's {@code swd} HTTPS base URL, or {@code null} for fixtures. */
    public SomewhereApi(String gateway) {
        this.gateway = (gateway == null || gateway.isEmpty()) ? null : gateway.replaceAll("/+$", "");
    }

    public boolean isFixture() {
        return gateway == null;
    }

    public List<Host> hosts() throws IOException, JSONException {
        JSONObject body = isFixture() ? fixtureHosts() : new JSONObject(call("GET", "/v1/devices/seats", null));
        JSONArray arr = body.getJSONArray("hosts");
        List<Host> out = new ArrayList<>();
        for (int i = 0; i < arr.length(); i++) {
            JSONObject h = arr.getJSONObject(i);
            JSONArray ws = h.optJSONArray("workspaces");
            List<Workspace> workspaces = new ArrayList<>();
            for (int j = 0; ws != null && j < ws.length(); j++) {
                JSONObject w = ws.getJSONObject(j);
                workspaces.add(new Workspace(w.getString("id"), w.optString("state", "running")));
            }
            out.add(new Host(h.getString("id"), h.getString("name"), h.optString("readiness", "ready"),
                    h.optString("grant", "none"), h.optString("network_path", "unavailable"), workspaces));
        }
        return out;
    }

    public void redeemPairing(PairUri uri, String controllerId, byte[] spki)
            throws IOException, JSONException {
        if (isFixture()) {
            return;
        }
        JSONObject body = new JSONObject()
                .put("host", uri.host)
                .put("code", uri.code)
                .put("fp", uri.fingerprint)
                .put("controller_id", controllerId)
                .put("spki_der_b64", Base64.getEncoder().encodeToString(spki));
        call("POST", "/v1/devices/pair", body.toString());
    }

    /** Returns the {@code ViewerSessionGrant} JSON for {@code startPinnedViewer}. */
    public String startScreen(String signedRequestJson, String viewerReadyJson)
            throws IOException, JSONException {
        if (isFixture()) {
            throw new IOException("Fixture gateway cannot start live sessions. Set a gateway URL.");
        }
        JSONObject body = new JSONObject()
                .put("seat_session_request", new JSONObject(signedRequestJson))
                .put("viewer_ready", viewerReadyJson);
        return call("POST", "/v1/devices/screen/start", body.toString());
    }

    /** {@code POST /v1/devices/seat/lockdown}: close every session, revoke unattended leases. */
    public String lockdown(String hostDeviceId, String signedRequestJson)
            throws IOException, JSONException {
        if (isFixture()) {
            return "{\"locked\":true,\"sessions_closed\":0,\"leases_revoked\":1,\"elapsed_ms\":12}";
        }
        JSONObject body = new JSONObject()
                .put("host_device_id", hostDeviceId)
                .put("seat_session_request", new JSONObject(signedRequestJson));
        return call("POST", "/v1/devices/seat/lockdown", body.toString());
    }

    private String call(String method, String path, String jsonBody) throws IOException {
        HttpURLConnection conn = (HttpURLConnection) new URL(gateway + path).openConnection();
        try {
            conn.setRequestMethod(method);
            conn.setConnectTimeout(5_000);
            conn.setReadTimeout(10_000);
            conn.setRequestProperty("Accept", "application/json");
            if (jsonBody != null) {
                conn.setDoOutput(true);
                conn.setRequestProperty("Content-Type", "application/json");
                try (OutputStream os = conn.getOutputStream()) {
                    os.write(jsonBody.getBytes(StandardCharsets.UTF_8));
                }
            }
            int code = conn.getResponseCode();
            InputStream in = code >= 400 ? conn.getErrorStream() : conn.getInputStream();
            String text = in == null ? "" : readAll(in);
            if (code < 200 || code >= 300) {
                throw new IOException("swd returned HTTP " + code + ": "
                        + text.substring(0, Math.min(text.length(), 512)));
            }
            return text;
        } finally {
            conn.disconnect();
        }
    }

    private static String readAll(InputStream in) throws IOException {
        try (InputStream src = in; ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            byte[] buf = new byte[8192];
            int n;
            while ((n = src.read(buf)) > 0) {
                out.write(buf, 0, n);
            }
            return out.toString(StandardCharsets.UTF_8.name());
        }
    }

    private static JSONObject fixtureHosts() throws JSONException {
        return new JSONObject("{\"hosts\":["
                + "{\"id\":\"01MAYBEPEER0000000000000000\",\"name\":\"maybe\",\"readiness\":\"ready\","
                + "\"grant\":\"unattended_personal\",\"network_path\":\"direct_lan\","
                + "\"workspaces\":[{\"id\":\"int-9709\",\"state\":\"running\"},"
                + "{\"id\":\"int-9712\",\"state\":\"running\"}]},"
                + "{\"id\":\"01STUDIOMAC0000000000000000\",\"name\":\"studio-mac\","
                + "\"readiness\":\"display_asleep_auto_virtual\",\"grant\":\"unattended_org\","
                + "\"network_path\":\"tailscale_derp\",\"workspaces\":[]}]}");
    }
}
