package dev.fairlycertain.somewhere;

import android.content.Context;
import android.content.SharedPreferences;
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
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicLong;

import uniffi.sw_client_remote.RelayDescriptorFfi;
import uniffi.sw_client_remote.RemoteFfiException;
import uniffi.sw_client_remote.RemoteSomewhereController;

/**
 * The app's one {@link RemoteSomewhereController} (from {@code somewhere-app-ffi}), with every
 * blocking call run in order on one background thread and results posted to the main thread.
 *
 * <p>Persists the primary paired host plus any granted direct-failover peers learned from
 * {@code GET /v1/devices/seats}. On connect, tries the primary host first and automatically fails
 * over to remaining saved hosts if the primary is unreachable. For each host, tries
 * {@code connectDirectHttps(addr, tls_pin)} (LAN / Tailnet, TLS-pinned and RFC 9266
 * exporter-bound), then {@code connectIroh(daemon_iroh_id, relays)} (sovereign off-Tailscale WAN).
 */
final class SomewhereRemote {
    interface Call<T> {
        T run(RemoteSomewhereController controller) throws Exception;
    }

    interface Result<T> {
        void done(T value, Exception error);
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
    private final Handler main = new Handler(Looper.getMainLooper());
    private final SharedPreferences prefs;
    private final Object hostsLock = new Object();
    private final Object accessLock = new Object();
    private final AtomicLong sessionGeneration = new AtomicLong(0);
    private final Set<String> inFlightAccessRequests = new HashSet<>();
    private final Map<String, Long> pendingAccessRequestExpiry = new HashMap<>();
    private final Map<String, String> accessRequestErrors = new HashMap<>();
    final AndroidKeystoreP256Signer signer;
    final RemoteSomewhereController controller;
    private volatile String routeLabel;
    private volatile String connectedDaemon;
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
    }

    static synchronized SomewhereRemote get(Context context) throws Exception {
        if (instance == null) {
            instance = new SomewhereRemote(context.getApplicationContext());
        }
        return instance;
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
        synchronized (hostsLock) {
            return sessionGeneration.incrementAndGet();
        }
    }

    /** Saved hosts ordered with the primary host first, followed by direct-failover hosts. */
    List<PairUri> savedHosts() {
        synchronized (hostsLock) {
            return Collections.unmodifiableList(loadOrderedHostsLocked());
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

    /** Primary paired host (or first saved host), preserving single-host caller compatibility. */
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
        String active = connectedDaemon;
        if (active == null) {
            return null;
        }
        for (PairUri host : savedHosts()) {
            if (active.equals(host.daemon)) {
                return host;
            }
        }
        return null;
    }

    /** True when actively connected to a saved failover host rather than the primary host. */
    boolean isUsingFailover() {
        String active = connectedDaemon;
        PairUri primary = pairedHost();
        return active != null && primary != null && !active.equals(primary.daemon);
    }

    /**
     * Upserts {@code uri} by {@code daemon}, marks it as the primary host, and preserves all
     * other saved authorised failover hosts.
     */
    void savePairedHost(PairUri uri) throws Exception {
        synchronized (hostsLock) {
            savePairedHostLocked(uri);
        }
    }

    /**
     * Atomically checks {@code expectedGen == sessionGeneration} and persists {@code uri} inside
     * {@link #hostsLock}. Returns {@code false} without writing if superseded by a newer session
     * generation (e.g. a concurrent forget or reconnect).
     */
    boolean savePairedHostIfCurrent(PairUri uri, long expectedGen) throws Exception {
        synchronized (hostsLock) {
            if (expectedGen != sessionGeneration.get()) {
                return false;
            }
            savePairedHostLocked(uri);
            return true;
        }
    }

    private void savePairedHostLocked(PairUri uri) throws JSONException {
        LinkedHashMap<String, PairUri> byDaemon = loadHostMapLocked();
        PairUri existing = byDaemon.get(uri.daemon);
        PairUri merged = (existing != null && uri.displayName == null && existing.displayName != null)
                ? uri.withDisplayName(existing.displayName)
                : uri;
        byDaemon.put(merged.daemon, merged);
        persistHostsLocked(byDaemon, merged.daemon);
    }

    /**
     * Merges {@code direct_route} metadata from {@code GET /v1/devices/seats} into saved hosts
     * while holding {@link #hostsLock} and verifying {@code expectedGen == sessionGeneration}:
     * <ul>
     *   <li>Returns {@code false} without mutating or persisting hosts if superseded.</li>
     *   <li>Verifies {@code seat.daemon.equals(route.daemon)} and protects pinned host identities
     *       ({@code tlsPin} and {@code iroh}) from overwrite.</li>
     *   <li>Adds brand-new hosts only when {@code seat.reachable && (seat.isSelf || seat.callerGranted == true)}.</li>
     *   <li>Never evicts the primary host, the currently connected host, or unreachable peers;
     *       evicts a saved failover peer only on a confirmed reachable refusal
     *       ({@code !seat.isSelf && seat.reachable && seat.callerGranted == false}).</li>
     * </ul>
     */
    boolean mergeDiscoveredHosts(SeatsModel.Snapshot snapshot, long expectedGen) {
        synchronized (hostsLock) {
            if (expectedGen != sessionGeneration.get()) {
                return false;
            }
            if (snapshot == null || snapshot.seats.isEmpty()) {
                return true;
            }
            LinkedHashMap<String, PairUri> byDaemon = loadHostMapLocked();
            String primary = prefs.getString(PREF_PRIMARY_HOST, null);
            if ((primary == null || !byDaemon.containsKey(primary)) && !byDaemon.isEmpty()) {
                primary = byDaemon.keySet().iterator().next();
            }
            String active = connectedDaemon;
            boolean changed = false;

            for (SeatsModel.Seat seat : snapshot.seats) {
                if (!seat.reachable) {
                    // Unreachable peer: treat callerGranted as unknown and leave saved routes untouched.
                    continue;
                }
                PairUri route = seat.directRoute;
                if (route != null
                        && seat.daemon.equals(route.daemon)
                        && (seat.isSelf || Boolean.TRUE.equals(seat.callerGranted))) {
                    PairUri existing = byDaemon.get(route.daemon);
                    if (existing != null) {
                        PairUri merged = existing.mergeDiscoveredRoute(route, seat.displayName);
                        if (merged != null && !existing.hasSameRoute(merged)) {
                            byDaemon.put(merged.daemon, merged);
                            changed = true;
                        }
                    } else {
                        PairUri incoming = route;
                        if (incoming.displayName == null
                                && seat.displayName != null
                                && !seat.displayName.trim().isEmpty()) {
                            incoming = incoming.withDisplayName(seat.displayName);
                        }
                        byDaemon.put(incoming.daemon, incoming);
                        changed = true;
                    }
                } else if (!seat.isSelf && Boolean.FALSE.equals(seat.callerGranted)) {
                    if (byDaemon.containsKey(seat.daemon)
                            && !seat.daemon.equals(primary)
                            && !seat.daemon.equals(active)) {
                        byDaemon.remove(seat.daemon);
                        changed = true;
                    }
                }
            }

            if (!changed) {
                return true;
            }
            if (primary == null || !byDaemon.containsKey(primary)) {
                primary = byDaemon.isEmpty() ? null : byDaemon.keySet().iterator().next();
            }
            try {
                persistHostsLocked(byDaemon, primary);
            } catch (JSONException ignored) {
                // Best effort persistence of discovered routes.
            }
            return true;
        }
    }

    /** Removes a single saved host; promotes the next host if primary, or disconnects if active. */
    void forgetHost(String daemon) {
        if (daemon == null) {
            return;
        }
        boolean shouldDisconnect;
        boolean emptyAfter;
        synchronized (hostsLock) {
            sessionGeneration.incrementAndGet();
            LinkedHashMap<String, PairUri> byDaemon = loadHostMapLocked();
            if (byDaemon.remove(daemon) == null) {
                return;
            }
            String primary = prefs.getString(PREF_PRIMARY_HOST, null);
            if (daemon.equals(primary) || primary == null || !byDaemon.containsKey(primary)) {
                primary = byDaemon.isEmpty() ? null : byDaemon.keySet().iterator().next();
            }
            try {
                persistHostsLocked(byDaemon, primary);
            } catch (JSONException ignored) {
                // Best effort.
            }
            emptyAfter = byDaemon.isEmpty();
            shouldDisconnect = emptyAfter || daemon.equals(connectedDaemon);
        }
        if (emptyAfter || shouldDisconnect) {
            clearAllAccessRequestState();
        } else {
            clearAccessRequestState(daemon);
        }
        if (shouldDisconnect) {
            routeLabel = null;
            connectedDaemon = null;
            submit(c -> {
                c.disconnect();
                return null;
            });
        }
    }

    /** Removes all saved hosts (primary and failover) and disconnects. */
    void forgetAllHosts() {
        synchronized (hostsLock) {
            sessionGeneration.incrementAndGet();
            prefs.edit()
                    .remove(PREF_HOSTS)
                    .remove(PREF_PRIMARY_HOST)
                    .remove(PREF_HOST)
                    .apply();
        }
        clearAllAccessRequestState();
        routeLabel = null;
        connectedDaemon = null;
        submit(c -> {
            c.disconnect();
            return null;
        });
    }

    /**
     * Disconnect any active host session and invalidate the cached route before pairing so
     * {@code redeemPairUri} always dials the host inside the new pairing URI. Does not modify
     * saved hosts if pairing fails.
     */
    void disconnectForPairing(RemoteSomewhereController c) {
        routeLabel = null;
        connectedDaemon = null;
        c.disconnect();
    }

    /** True while a single-use pairing redemption is running (survives Activity rotation). */
    boolean isPairingInFlight() {
        return pairingInFlight;
    }

    /**
     * Attach or detach the foreground {@link MainActivity} pairing listener on the main thread.
     * Reattaching after rotation immediately reconciles any in-flight state or delivers an outcome
     * that completed while the activity was recreating.
     */
    void setPairingListener(PairingListener listener) {
        pairingListener = listener;
        if (listener != null) {
            PairOutcome pending = undeliveredPairOutcome;
            undeliveredPairOutcome = null;
            listener.onPairingState(pairingInFlight, pairingDaemon, pending);
        }
    }

    /**
     * Start a single-use pairing redemption guarded by process-scoped {@link #pairingInFlight}.
     * Returns {@code false} if another pairing redemption is already running.
     */
    boolean startPairing(PairUri uri, String label) {
        if (pairingInFlight) {
            return false;
        }
        final long pairGen = bumpSessionGeneration();
        clearAllAccessRequestState();
        routeLabel = null;
        connectedDaemon = null;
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
            if (!savePairedHostIfCurrent(uri, pairGen)) {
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
                // Activity is recreating across rotation; deliver as soon as it reattaches.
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

    /**
     * Blocking (call inside {@link #submit}): tries the primary host first, then automatically
     * fails over through remaining saved hosts, proving the route with
     * {@code listSeatsRefreshJson()}.
     */
    String connectBlocking(RemoteSomewhereController c) throws Exception {
        return connectBlocking(c, bumpSessionGeneration());
    }

    /**
     * Generation-fenced variant of {@link #connectBlocking(RemoteSomewhereController)}.
     * Returns {@code null} (and leaves the controller disconnected) if superseded by a newer
     * {@link #sessionGeneration}.
     */
    String connectBlocking(RemoteSomewhereController c, long expectedGen) throws Exception {
        if (expectedGen != sessionGeneration.get()) {
            return null;
        }
        List<PairUri> hosts = savedHosts();
        if (hosts.isEmpty()) {
            throw new IllegalStateException("Not paired. Run `ssh <host> sw admin seat pair`.");
        }
        PairUri primary = hosts.get(0);
        String previousDaemon = connectedDaemon;
        c.disconnect();
        routeLabel = null;
        connectedDaemon = null;
        List<String> attempts = new ArrayList<>();

        for (PairUri host : hosts) {
            if (expectedGen != sessionGeneration.get()) {
                return null;
            }
            boolean failover = !host.daemon.equals(primary.daemon);
            String hostTag = host.label();

            if (!irohOnly() && host.tlsPin != null) {
                for (String addr : host.addrs) {
                    if (expectedGen != sessionGeneration.get()) {
                        return null;
                    }
                    try {
                        c.connectDirectHttps(addr, host.tlsPin, null);
                        c.listSeatsRefreshJson();
                        if (expectedGen != sessionGeneration.get()) {
                            c.disconnect();
                            return null;
                        }
                        connectedDaemon = host.daemon;
                        if (previousDaemon != null && !previousDaemon.equals(host.daemon)) {
                            clearAllAccessRequestState();
                        }
                        String base = "Direct HTTPS · " + addr;
                        routeLabel = failover ? ("Failover to " + hostTag + " · " + base) : base;
                        return routeLabel;
                    } catch (Exception e) {
                        c.disconnect();
                        attempts.add(hostTag + " (" + addr + "): " + describe(e));
                    }
                }
            }
            if (host.iroh != null) {
                if (expectedGen != sessionGeneration.get()) {
                    return null;
                }
                try {
                    c.connectIroh(host.iroh, new RelayDescriptorFfi(host.relays, null, null));
                    c.listSeatsRefreshJson();
                    if (expectedGen != sessionGeneration.get()) {
                        c.disconnect();
                        return null;
                    }
                    connectedDaemon = host.daemon;
                    if (previousDaemon != null && !previousDaemon.equals(host.daemon)) {
                        clearAllAccessRequestState();
                    }
                    String base = "Iroh WAN · "
                            + host.iroh.substring(0, Math.min(10, host.iroh.length())) + "…";
                    routeLabel = failover ? ("Failover to " + hostTag + " · " + base) : base;
                    return routeLabel;
                } catch (Exception e) {
                    c.disconnect();
                    attempts.add(hostTag + " (iroh): " + describe(e));
                }
            }
        }
        if (expectedGen != sessionGeneration.get()) {
            return null;
        }
        throw new IllegalStateException("Host unreachable: "
                + (attempts.isEmpty() ? "no route in saved hosts" : String.join("; ", attempts)));
    }

    /**
     * Blocking: connects ONLY to {@code expectedDaemon} without failing over to any other saved
     * host. Used by Emergency Seat Lockdown so lockdown never silently targets a different host.
     */
    private String connectToSpecificHostBlocking(RemoteSomewhereController c, String expectedDaemon)
            throws Exception {
        PairUri host = savedHost(expectedDaemon);
        if (host == null) {
            throw new IllegalStateException("Host " + expectedDaemon + " is no longer saved.");
        }
        PairUri primary = pairedHost();
        boolean failover = primary != null && !host.daemon.equals(primary.daemon);
        String hostTag = host.label();
        String previousDaemon = connectedDaemon;
        c.disconnect();
        routeLabel = null;
        connectedDaemon = null;
        List<String> attempts = new ArrayList<>();

        if (!irohOnly() && host.tlsPin != null) {
            for (String addr : host.addrs) {
                try {
                    c.connectDirectHttps(addr, host.tlsPin, null);
                    c.listSeatsRefreshJson();
                    connectedDaemon = host.daemon;
                    if (previousDaemon != null && !previousDaemon.equals(host.daemon)) {
                        clearAllAccessRequestState();
                    }
                    String base = "Direct HTTPS · " + addr;
                    routeLabel = failover ? ("Failover to " + hostTag + " · " + base) : base;
                    return routeLabel;
                } catch (Exception e) {
                    c.disconnect();
                    attempts.add(hostTag + " (" + addr + "): " + describe(e));
                }
            }
        }
        if (host.iroh != null) {
            try {
                c.connectIroh(host.iroh, new RelayDescriptorFfi(host.relays, null, null));
                c.listSeatsRefreshJson();
                connectedDaemon = host.daemon;
                if (previousDaemon != null && !previousDaemon.equals(host.daemon)) {
                    clearAllAccessRequestState();
                }
                String base = "Iroh WAN · "
                        + host.iroh.substring(0, Math.min(10, host.iroh.length())) + "…";
                routeLabel = failover ? ("Failover to " + hostTag + " · " + base) : base;
                return routeLabel;
            } catch (Exception e) {
                c.disconnect();
                attempts.add(hostTag + " (iroh): " + describe(e));
            }
        }
        throw new IllegalStateException("Host " + hostTag + " (" + host.daemon + ") unreachable: "
                + (attempts.isEmpty() ? "no route in saved host" : String.join("; ", attempts)));
    }

    /** True when the controller already holds a live link to a saved host. */
    boolean hasActiveLink(RemoteSomewhereController c) {
        return c.isConnected() && routeLabel != null && connectedDaemon != null;
    }

    /** Connect when not connected yet. */
    void ensureConnected(RemoteSomewhereController c) throws Exception {
        if (!hasActiveLink(c)) {
            connectBlocking(c);
        }
    }

    /** Generation-fenced {@link #ensureConnected(RemoteSomewhereController)}. */
    void ensureConnected(RemoteSomewhereController c, long expectedGen) throws Exception {
        if (expectedGen != sessionGeneration.get()) {
            return;
        }
        if (!hasActiveLink(c)) {
            connectBlocking(c, expectedGen);
        }
    }

    /**
     * Engages Emergency Seat Lockdown on {@code expectedDaemon} ONLY (never failing over to
     * another host). Refuses if the active connection switched to a different daemon.
     */
    void lockdownHost(String expectedDaemon, Result<String> cb) {
        submit(c -> {
            if (expectedDaemon == null || expectedDaemon.trim().isEmpty()) {
                throw new IllegalStateException("No target host confirmed for Emergency Seat Lockdown.");
            }
            String active = connectedDaemon;
            if (c.isConnected() && active != null) {
                if (!expectedDaemon.equals(active)) {
                    throw new IllegalStateException("Connected host changed to " + active
                            + ". Confirm Emergency Seat Lockdown again for that host.");
                }
            } else {
                connectToSpecificHostBlocking(c, expectedDaemon);
            }
            if (!expectedDaemon.equals(connectedDaemon)) {
                throw new IllegalStateException("Connected host changed to " + connectedDaemon
                        + ". Confirm Emergency Seat Lockdown again for that host.");
            }
            return c.lockdownSeatJson();
        }, cb);
    }

    /** True while a peer access request for {@code daemon} is currently running (process-scoped). */
    boolean isAccessRequestInFlight(String daemon) {
        if (daemon == null) {
            return false;
        }
        synchronized (accessLock) {
            return inFlightAccessRequests.contains(daemon);
        }
    }

    /**
     * True while a pending peer access request for {@code daemon} has not expired yet.
     * Automatically prunes expired entries and returns {@code false} once expired.
     */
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

    /** Remaining milliseconds until {@code daemon}'s pending access request expires, or {@code 0}. */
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

    /**
     * Starts a generation-fenced, process-scoped peer access request for {@code peerDaemon}.
     * Returns {@code false} if a request is already in flight or still pending (unexpired).
     */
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
        submit(c -> {
            if (gen != sessionGeneration.get()) {
                return null;
            }
            ensureConnected(c, gen);
            if (gen != sessionGeneration.get()) {
                return null;
            }
            String reply = c.requestPeerAccessJson(peerDaemon);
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

    /** True when an exception indicates a lost/sleeping transport link that warrants failover. */
    static boolean isTransportFailure(Throwable e) {
        return e instanceof RemoteFfiException.NotConnected
                || e instanceof RemoteFfiException.Connect
                || e instanceof RemoteFfiException.Daemon;
    }

    String controllerSummary() {
        String id = controller.controllerKeyId();
        return id.substring(0, Math.min(21, id.length())) + "… · " + signer.custody().wire;
    }

    /** One line for a {@code RemoteFfiException} or any other error. */
    static String describe(Throwable e) {
        if (e instanceof RemoteFfiException.Invalid) {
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

    private LinkedHashMap<String, PairUri> loadHostMapLocked() {
        LinkedHashMap<String, PairUri> byDaemon = new LinkedHashMap<>();
        String rawList = prefs.getString(PREF_HOSTS, null);
        if (rawList != null) {
            try {
                JSONArray arr = new JSONArray(rawList);
                for (int i = 0; i < arr.length(); i++) {
                    JSONObject obj = arr.optJSONObject(i);
                    if (obj == null) {
                        continue;
                    }
                    try {
                        PairUri host = PairUri.fromHostJson(obj);
                        byDaemon.put(host.daemon, host);
                    } catch (Exception ignored) {
                        // Skip malformed host entry rather than losing all hosts.
                    }
                }
            } catch (Exception ignored) {
                // Fall through with empty map.
            }
            return byDaemon;
        }
        // Migrate legacy single-host pairing (`paired_host_v2`) once on first read.
        String legacyRaw = prefs.getString(PREF_HOST, null);
        if (legacyRaw != null) {
            try {
                PairUri legacy = PairUri.fromHostJson(new JSONObject(legacyRaw));
                byDaemon.put(legacy.daemon, legacy);
                persistHostsLocked(byDaemon, legacy.daemon);
            } catch (Exception ignored) {
                // Corrupt legacy entry; leave empty.
            }
        }
        return byDaemon;
    }

    private List<PairUri> loadOrderedHostsLocked() {
        LinkedHashMap<String, PairUri> byDaemon = loadHostMapLocked();
        List<PairUri> ordered = new ArrayList<>(byDaemon.size());
        String primary = prefs.getString(PREF_PRIMARY_HOST, null);
        if (primary != null && byDaemon.containsKey(primary)) {
            ordered.add(byDaemon.get(primary));
        }
        for (Map.Entry<String, PairUri> entry : byDaemon.entrySet()) {
            if (!entry.getKey().equals(primary)) {
                ordered.add(entry.getValue());
            }
        }
        return ordered;
    }

    private void persistHostsLocked(LinkedHashMap<String, PairUri> byDaemon, String primaryDaemon)
            throws JSONException {
        SharedPreferences.Editor editor = prefs.edit().remove(PREF_HOST);
        if (byDaemon.isEmpty()) {
            editor.remove(PREF_HOSTS).remove(PREF_PRIMARY_HOST).apply();
            return;
        }
        JSONArray arr = new JSONArray();
        for (PairUri host : byDaemon.values()) {
            arr.put(host.toHostJson());
        }
        String effectivePrimary = (primaryDaemon != null && byDaemon.containsKey(primaryDaemon))
                ? primaryDaemon
                : byDaemon.keySet().iterator().next();
        editor.putString(PREF_HOSTS, arr.toString())
                .putString(PREF_PRIMARY_HOST, effectivePrimary)
                .apply();
    }
}
