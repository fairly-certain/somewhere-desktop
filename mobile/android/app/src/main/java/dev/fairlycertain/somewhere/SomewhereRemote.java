package dev.fairlycertain.somewhere;

import android.content.Context;
import android.content.SharedPreferences;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicLong;

import uniffi.sw_client_remote.RemoteFfiException;
import uniffi.sw_client_remote.RemoteSomewhereController;

/**
 * Thin wrapper around the app's one {@link RemoteSomewhereController} (from
 * {@code somewhere-app-ffi}).
 *
 * <p>All host persistence, route validation, pin-preserving discovery merges, parallel-raced
 * failover, signed peer access requests, and strict out-of-band lockdown live in Rust
 * ({@code sw-client-remote}). Normal blocking calls run on {@link #io}; Emergency Seat Lockdown
 * runs on a separate priority executor ({@link #lockdownExecutor}) so it never waits behind a
 * slow reconnect or refresh.
 */
final class SomewhereRemote {
    interface Call<T> {
        T run(RemoteSomewhereController controller) throws Exception;
    }

    interface Result<T> {
        void done(T value, Exception error);
    }

    /** Parsed reply from Rust's {@code connectWithFailover} / {@code refreshWithFailover}. */
    static final class ConnectResult {
        final String connectedDaemon;
        final boolean isFailover;
        final String routeLabel;
        final SeatsModel.Snapshot seats;
        final List<SeatsModel.Machine> machines;

        ConnectResult(String connectedDaemon, boolean isFailover, String routeLabel,
                SeatsModel.Snapshot seats, List<SeatsModel.Machine> machines) {
            this.connectedDaemon = connectedDaemon;
            this.isFailover = isFailover;
            this.routeLabel = routeLabel;
            this.seats = seats;
            this.machines = machines;
        }
    }

    /** Lifecycle-independent pairing outcome delivered to the currently attached UI activity. */
    static final class PairOutcome {
        final String daemon;
        final Exception error;

        PairOutcome(String daemon, Exception error) {
            this.daemon = daemon;
            this.error = error;
        }
    }

    interface PairingListener {
        void onPairingState(boolean inFlight, String daemon, PairOutcome completedOutcome);
    }

    static final String PREFS = "somewhere";
    private static final String PREF_HOST = "paired_host_v2";
    private static final String PREF_HOSTS = "paired_hosts_v3";
    private static final String PREF_PRIMARY_HOST = "primary_host_daemon_v3";
    private static final String PREF_IROH_ONLY = "iroh_only";
    private static SomewhereRemote instance;

    private final ExecutorService io = Executors.newSingleThreadExecutor(r -> {
        Thread t = new Thread(r, "somewhere-remote");
        t.setDaemon(true);
        return t;
    });
    private final ExecutorService lockdownExecutor = Executors.newSingleThreadExecutor(r -> {
        Thread t = new Thread(r, "somewhere-lockdown");
        t.setDaemon(true);
        t.setPriority(Thread.MAX_PRIORITY);
        return t;
    });
    private final Handler main = new Handler(Looper.getMainLooper());
    private final SharedPreferences prefs;
    private final Object accessLock = new Object();
    private final AtomicLong sessionGeneration = new AtomicLong(0);
    private final Set<String> inFlightAccessRequests = new HashSet<>();
    private final Map<String, Long> pendingAccessRequestExpiry = new HashMap<>();
    private final Map<String, String> accessRequestErrors = new HashMap<>();
    final AndroidKeystoreP256Signer signer;
    final RemoteSomewhereController controller;
    private volatile String routeLabel;
    private volatile String connectedDaemon;
    private volatile boolean failoverActive;
    private boolean pairingInFlight;
    private String pairingDaemon;
    private PairOutcome undeliveredPairOutcome;
    private PairingListener pairingListener;

    private SomewhereRemote(Context context) throws Exception {
        prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        signer = AndroidKeystoreP256Signer.loadOrCreate(AndroidKeystoreP256Signer.DEFAULT_ALIAS);
        controller = RemoteSomewhereController.Companion.newWithHardwareSigner(signer);
        File store = new File(context.getFilesDir(), "controller");
        //noinspection ResultOfMethodCallIgnored
        store.mkdirs();
        controller.setStoreDir(store.getAbsolutePath());
        migrateLegacyPrefsOnce();
    }

    static synchronized SomewhereRemote get(Context context) throws Exception {
        if (instance == null) {
            instance = new SomewhereRemote(context.getApplicationContext());
        }
        return instance;
    }

    /**
     * One-shot migration of legacy SharedPreferences host lists ({@code paired_hosts_v3} or
     * {@code paired_host_v2}) into Rust's atomic {@code hosts.json} store.
     */
    private void migrateLegacyPrefsOnce() {
        String rawList = prefs.getString(PREF_HOSTS, null);
        String legacySingle = prefs.getString(PREF_HOST, null);
        if (rawList == null && legacySingle == null) {
            return;
        }
        try {
            if (rawList != null) {
                String primary = prefs.getString(PREF_PRIMARY_HOST, null);
                controller.importLegacyHostsJson(rawList, primary);
            } else {
                JSONObject legacyObj = new JSONObject(legacySingle);
                String primary = legacyObj.optString("daemon", null);
                JSONArray arr = new JSONArray().put(legacyObj);
                controller.importLegacyHostsJson(arr.toString(), primary);
            }
            prefs.edit()
                    .remove(PREF_HOSTS)
                    .remove(PREF_PRIMARY_HOST)
                    .remove(PREF_HOST)
                    .apply();
        } catch (Exception ignored) {
            // Leave store untouched if legacy JSON is corrupt; user can re-pair cleanly.
        }
    }

    <T> void submit(Call<T> call, Result<T> result) {
        io.execute(() -> {
            T value = null;
            Exception error = null;
            try {
                value = call.run(controller);
            } catch (Exception e) {
                error = e;
            }
            final T v = value;
            final Exception err = error;
            main.post(() -> result.done(v, err));
        });
    }

    /** Fire-and-forget (screen stop on teardown). */
    void submit(Call<?> call) {
        io.execute(() -> {
            try {
                call.run(controller);
            } catch (Exception ignored) {
                // Best effort: the host also ends sessions whose viewer goes away.
            }
        });
    }

    long sessionGeneration() {
        return sessionGeneration.get();
    }

    long bumpSessionGeneration() {
        return sessionGeneration.incrementAndGet();
    }

    /** Saved hosts from Rust's store, ordered primary-first. */
    List<PairUri> savedHosts() {
        try {
            JSONObject root = new JSONObject(controller.savedHostsJson());
            String primary = root.isNull("primary_daemon") ? null : root.optString("primary_daemon", null);
            JSONArray arr = root.optJSONArray("hosts");
            if (arr == null || arr.length() == 0) {
                return Collections.emptyList();
            }
            List<PairUri> all = new ArrayList<>(arr.length());
            PairUri primaryHost = null;
            for (int i = 0; i < arr.length(); i++) {
                JSONObject obj = arr.optJSONObject(i);
                if (obj == null) {
                    continue;
                }
                try {
                    PairUri host = PairUri.fromHostJson(obj);
                    if (primary != null && primary.equals(host.daemon) && primaryHost == null) {
                        primaryHost = host;
                    } else {
                        all.add(host);
                    }
                } catch (Exception ignored) {
                    // Skip malformed entry.
                }
            }
            if (primaryHost != null) {
                all.add(0, primaryHost);
            }
            return Collections.unmodifiableList(all);
        } catch (Exception ignored) {
            return Collections.emptyList();
        }
    }

    /** Look up a specific saved host by daemon id, or {@code null}. */
    PairUri savedHost(String daemon) {
        if (daemon == null) {
            return null;
        }
        for (PairUri host : savedHosts()) {
            if (daemon.equals(host.daemon)) {
                return host;
            }
        }
        return null;
    }

    /** Primary paired host (or first saved host). */
    PairUri pairedHost() {
        List<PairUri> hosts = savedHosts();
        return hosts.isEmpty() ? null : hosts.get(0);
    }

    /** Daemon id of the host the controller is currently connected to, or {@code null}. */
    String connectedDaemon() {
        return connectedDaemon;
    }

    /** Saved host record matching {@link #connectedDaemon()}, if available. */
    PairUri connectedHost() {
        return savedHost(connectedDaemon);
    }

    /** True when actively connected to a saved failover host rather than the primary host. */
    boolean isUsingFailover() {
        return failoverActive && connectedDaemon != null;
    }

    /**
     * Removes a single saved host in Rust off the UI thread; promotes next host if primary,
     * disconnects if active, then invokes {@code onDone} on the main thread.
     */
    void forgetHost(String daemon, Runnable onDone) {
        if (daemon == null) {
            if (onDone != null) {
                main.post(onDone);
            }
            return;
        }
        final long gen = sessionGeneration.incrementAndGet();
        final boolean wasActive = daemon.equals(connectedDaemon);
        clearAccessRequestState(daemon);
        if (wasActive) {
            clearAllAccessRequestState();
            routeLabel = null;
            connectedDaemon = null;
            failoverActive = false;
        }
        io.execute(() -> {
            try {
                controller.forgetHost(daemon);
            } catch (Exception ignored) {
                // Best effort.
            }
            final boolean empty = savedHosts().isEmpty();
            main.post(() -> {
                if (gen == sessionGeneration.get() && (wasActive || empty)) {
                    clearAllAccessRequestState();
                    routeLabel = null;
                    connectedDaemon = null;
                    failoverActive = false;
                }
                if (onDone != null) {
                    onDone.run();
                }
            });
        });
    }

    /**
     * Removes all saved hosts (primary and failover) and disconnects off the UI thread, then
     * invokes {@code onDone} on the main thread.
     */
    void forgetAllHosts(Runnable onDone) {
        final long gen = sessionGeneration.incrementAndGet();
        clearAllAccessRequestState();
        routeLabel = null;
        connectedDaemon = null;
        failoverActive = false;
        io.execute(() -> {
            try {
                controller.forgetAllHosts();
            } catch (Exception ignored) {
                // Best effort.
            }
            main.post(() -> {
                if (gen == sessionGeneration.get()) {
                    clearAllAccessRequestState();
                    routeLabel = null;
                    connectedDaemon = null;
                    failoverActive = false;
                }
                if (onDone != null) {
                    onDone.run();
                }
            });
        });
    }

    /** Disconnect active session before pairing so {@code redeemPairUri} dials the new host. */
    void disconnectForPairing(RemoteSomewhereController c) {
        routeLabel = null;
        connectedDaemon = null;
        failoverActive = false;
        c.disconnect();
    }

    /** True while a single-use pairing redemption is running (survives Activity rotation). */
    boolean isPairingInFlight() {
        return pairingInFlight;
    }

    void setPairingListener(PairingListener listener) {
        pairingListener = listener;
        if (listener != null) {
            PairOutcome pending = undeliveredPairOutcome;
            undeliveredPairOutcome = null;
            listener.onPairingState(pairingInFlight, pairingDaemon, pending);
        }
    }

    boolean startPairing(PairUri uri, String label) {
        if (pairingInFlight) {
            return false;
        }
        final long pairGen = bumpSessionGeneration();
        clearAllAccessRequestState();
        routeLabel = null;
        connectedDaemon = null;
        failoverActive = false;
        pairingInFlight = true;
        pairingDaemon = uri.daemon;
        undeliveredPairOutcome = null;
        if (pairingListener != null) {
            pairingListener.onPairingState(true, pairingDaemon, null);
        }
        submit(c -> {
            if (pairGen != sessionGeneration.get()) {
                return null;
            }
            disconnectForPairing(c);
            String reply = c.redeemPairUri(uri.raw, label);
            if (pairGen != sessionGeneration.get()) {
                c.disconnect();
                return null;
            }
            return reply;
        }, (reply, error) -> {
            pairingInFlight = false;
            String finishedDaemon = pairingDaemon;
            pairingDaemon = null;
            PairOutcome outcome = (pairGen == sessionGeneration.get())
                    ? new PairOutcome(finishedDaemon, error)
                    : null;
            if (pairingListener != null) {
                pairingListener.onPairingState(false, null, outcome);
            } else if (outcome != null) {
                undeliveredPairOutcome = outcome;
            }
        });
        return true;
    }

    boolean irohOnly() {
        return prefs.getBoolean(PREF_IROH_ONLY, false);
    }

    void setIrohOnly(boolean irohOnly) {
        prefs.edit().putBoolean(PREF_IROH_ONLY, irohOnly).apply();
    }

    String routeLabel() {
        return routeLabel;
    }

    /** Blocking: delegates parallel-raced primary-first failover to Rust. */
    ConnectResult connectWithFailoverBlocking(RemoteSomewhereController c, long expectedGen)
            throws Exception {
        if (expectedGen != sessionGeneration.get()) {
            return null;
        }
        String previousDaemon = connectedDaemon;
        String raw = c.connectWithFailover(irohOnly());
        return parseAndApplyConnectResult(raw, expectedGen, previousDaemon);
    }

    /** Blocking: refreshes seats/machines in Rust, failing over on transport errors only. */
    ConnectResult refreshWithFailoverBlocking(
            RemoteSomewhereController c,
            boolean forceRefresh,
            long expectedGen) throws Exception {
        if (expectedGen != sessionGeneration.get()) {
            return null;
        }
        String previousDaemon = connectedDaemon;
        String raw = c.refreshWithFailover(forceRefresh, irohOnly());
        return parseAndApplyConnectResult(raw, expectedGen, previousDaemon);
    }

    private ConnectResult parseAndApplyConnectResult(String raw, long expectedGen, String previousDaemon)
            throws JSONException {
        JSONObject root = new JSONObject(raw);
        String daemon = root.isNull("connected_daemon") ? null : root.optString("connected_daemon", null);
        boolean failover = root.optBoolean("is_failover", false);
        String rawRoute = root.isNull("route_label") ? null : root.optString("route_label", null);
        String seatsJson = root.optString("seats_json", "{}");
        String machinesJson = root.optString("machines_json", "");

        if (expectedGen != sessionGeneration.get()) {
            return null;
        }
        PairUri host = savedHost(daemon);
        String hostTag = host != null ? host.label() : (daemon != null ? daemon : "peer");
        String formatted = formatRouteLabel(rawRoute, hostTag, failover);
        connectedDaemon = daemon;
        failoverActive = failover;
        routeLabel = formatted;
        if (previousDaemon != null && daemon != null && !previousDaemon.equals(daemon)) {
            clearAllAccessRequestState();
        }
        SeatsModel.Snapshot seats = SeatsModel.parseSeats(seatsJson);
        List<SeatsModel.Machine> machines;
        if (machinesJson == null || machinesJson.isEmpty()) {
            machines = Collections.emptyList();
        } else {
            try {
                machines = SeatsModel.parseMachines(machinesJson);
            } catch (Exception ignored) {
                machines = Collections.emptyList();
            }
        }
        return new ConnectResult(daemon, failover, formatted, seats, machines);
    }

    static String formatRouteLabel(String rawRoute, String hostTag, boolean failover) {
        if (rawRoute == null || rawRoute.isEmpty()) {
            return failover ? ("Failover to " + hostTag) : "Connected";
        }
        String base;
        if (rawRoute.startsWith("direct:")) {
            base = "Direct HTTPS · " + rawRoute.substring("direct:".length());
        } else if (rawRoute.startsWith("iroh:")) {
            String id = rawRoute.substring("iroh:".length());
            base = "Iroh WAN · " + id.substring(0, Math.min(10, id.length())) + "…";
        } else {
            base = rawRoute;
        }
        return failover ? ("Failover to " + hostTag + " · " + base) : base;
    }

    boolean hasActiveLink(RemoteSomewhereController c) {
        return c.isConnected() && routeLabel != null && connectedDaemon != null;
    }

    void ensureConnected(RemoteSomewhereController c) throws Exception {
        ensureConnected(c, sessionGeneration.get());
    }

    void ensureConnected(RemoteSomewhereController c, long expectedGen) throws Exception {
        if (expectedGen != sessionGeneration.get()) {
            return;
        }
        if (!hasActiveLink(c)) {
            connectWithFailoverBlocking(c, expectedGen);
        }
    }

    /**
     * Priority queue-jumping Emergency Seat Lockdown: runs strictly on {@link #lockdownExecutor}
     * (never waits behind {@link #io}) and delegates to Rust's
     * {@code engageLockdownForHostJson(expectedDaemon, irohOnly)} which targets ONLY
     * {@code expectedDaemon} and never fails over to another host.
     */
    void lockdownHost(String expectedDaemon, Result<String> cb) {
        final boolean onlyIroh = irohOnly();
        lockdownExecutor.execute(() -> {
            String value = null;
            Exception error = null;
            try {
                if (expectedDaemon == null || expectedDaemon.trim().isEmpty()) {
                    throw new IllegalStateException("No target host confirmed for Emergency Seat Lockdown.");
                }
                value = controller.engageLockdownForHostJson(expectedDaemon, onlyIroh);
            } catch (Exception e) {
                error = e;
            }
            final String v = value;
            final Exception err = error;
            main.post(() -> cb.done(v, err));
        });
    }

    boolean isAccessRequestInFlight(String daemon) {
        if (daemon == null) {
            return false;
        }
        synchronized (accessLock) {
            return inFlightAccessRequests.contains(daemon);
        }
    }

    boolean isAccessRequestPending(String daemon) {
        if (daemon == null) {
            return false;
        }
        long nowUnixS = System.currentTimeMillis() / 1000L;
        synchronized (accessLock) {
            Long expiry = pendingAccessRequestExpiry.get(daemon);
            if (expiry == null) {
                return false;
            }
            if (nowUnixS >= expiry) {
                pendingAccessRequestExpiry.remove(daemon);
                return false;
            }
            return true;
        }
    }

    long accessRequestRemainingMs(String daemon) {
        if (daemon == null) {
            return 0L;
        }
        long nowMs = System.currentTimeMillis();
        long nowUnixS = nowMs / 1000L;
        synchronized (accessLock) {
            Long expiry = pendingAccessRequestExpiry.get(daemon);
            if (expiry == null || nowUnixS >= expiry) {
                pendingAccessRequestExpiry.remove(daemon);
                return 0L;
            }
            return Math.max(1000L, (expiry * 1000L) - nowMs);
        }
    }

    String accessRequestError(String daemon) {
        if (daemon == null) {
            return null;
        }
        synchronized (accessLock) {
            return accessRequestErrors.get(daemon);
        }
    }

    void clearAccessRequestState(String daemon) {
        if (daemon == null) {
            return;
        }
        synchronized (accessLock) {
            pendingAccessRequestExpiry.remove(daemon);
            accessRequestErrors.remove(daemon);
        }
    }

    void clearAllAccessRequestState() {
        synchronized (accessLock) {
            inFlightAccessRequests.clear();
            pendingAccessRequestExpiry.clear();
            accessRequestErrors.clear();
        }
    }

    static String deviceLabel() {
        return "Somewhere on " + Build.MANUFACTURER + " " + Build.MODEL;
    }

    boolean startPeerAccessRequest(
            String peerDaemon,
            Result<SeatsModel.AccessRequestOutcome> cb) {
        if (peerDaemon == null || peerDaemon.trim().isEmpty()) {
            return false;
        }
        synchronized (accessLock) {
            if (inFlightAccessRequests.contains(peerDaemon)) {
                return false;
            }
            Long existingExpiry = pendingAccessRequestExpiry.get(peerDaemon);
            long nowUnixS = System.currentTimeMillis() / 1000L;
            if (existingExpiry != null) {
                if (nowUnixS < existingExpiry) {
                    return false;
                }
                pendingAccessRequestExpiry.remove(peerDaemon);
            }
            inFlightAccessRequests.add(peerDaemon);
            accessRequestErrors.remove(peerDaemon);
        }
        final long gen = sessionGeneration.get();
        final String label = deviceLabel();
        submit(c -> {
            if (gen != sessionGeneration.get()) {
                return null;
            }
            ensureConnected(c, gen);
            if (gen != sessionGeneration.get()) {
                return null;
            }
            String reply = c.requestPeerAccessSignedJson(peerDaemon, label);
            return SeatsModel.parseAccessRequestOutcome(reply);
        }, (outcome, error) -> {
            boolean stale = gen != sessionGeneration.get();
            synchronized (accessLock) {
                inFlightAccessRequests.remove(peerDaemon);
                if (!stale) {
                    if (error != null) {
                        accessRequestErrors.put(peerDaemon, describe(error));
                    } else if (outcome != null) {
                        accessRequestErrors.remove(peerDaemon);
                        if (outcome.isAlreadyGranted()) {
                            pendingAccessRequestExpiry.remove(peerDaemon);
                        } else if (outcome.isPending()) {
                            long nowUnixS = System.currentTimeMillis() / 1000L;
                            long expiry = outcome.expiresAtUnixS != null
                                    ? outcome.expiresAtUnixS
                                    : (nowUnixS + 60L);
                            if (expiry > nowUnixS) {
                                pendingAccessRequestExpiry.put(peerDaemon, expiry);
                            } else {
                                pendingAccessRequestExpiry.remove(peerDaemon);
                            }
                        }
                    }
                }
            }
            if (!stale && cb != null) {
                cb.done(outcome, error);
            }
        });
        return true;
    }

    /** Deterministic 12-character Crockford Base32 verification code ({@code XXXX-XXXX-XXXX}, 60 bits). */
    String controllerShortCode() {
        return controller.controllerShortCode();
    }

    String controllerSummary() {
        String id = controller.controllerKeyId();
        return id.substring(0, Math.min(21, id.length())) + "… · " + signer.custody().wire;
    }

    /** One line for a {@code RemoteFfiException} or any other error. */
    static String describe(Throwable e) {
        if (e instanceof RemoteFfiException.AuthRefused) {
            RemoteFfiException.AuthRefused ar = (RemoteFfiException.AuthRefused) e;
            return "Authorisation refused (" + ar.getReason() + "): " + ar.getDetail();
        } else if (e instanceof RemoteFfiException.Transport) {
            return "Transport: " + ((RemoteFfiException.Transport) e).getDetail();
        } else if (e instanceof RemoteFfiException.Invalid) {
            return "Invalid: " + ((RemoteFfiException.Invalid) e).getDetail();
        } else if (e instanceof RemoteFfiException.Signer) {
            return "Signer: " + ((RemoteFfiException.Signer) e).getDetail();
        } else if (e instanceof RemoteFfiException.Connect) {
            return "Connect: " + ((RemoteFfiException.Connect) e).getDetail();
        } else if (e instanceof RemoteFfiException.NotConnected) {
            return "Not connected";
        } else if (e instanceof RemoteFfiException.Daemon) {
            return "Host: " + ((RemoteFfiException.Daemon) e).getDetail();
        }
        return e.getMessage() == null ? e.toString() : e.getMessage();
    }
}
