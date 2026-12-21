package dev.fairlycertain.somewhere;

import android.content.Context;
import android.content.SharedPreferences;
import android.os.Handler;
import android.os.Looper;

import org.json.JSONObject;

import java.io.File;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

import uniffi.sw_client_remote.RelayDescriptorFfi;
import uniffi.sw_client_remote.RemoteFfiException;
import uniffi.sw_client_remote.RemoteSomewhereController;

/**
 * The app's one {@link RemoteSomewhereController} (from {@code somewhere-app-ffi}), with every
 * blocking call run in order on one background thread and results posted to the main thread.
 *
 * <p>Routes, in order: {@code connectDirectHttps(addr, tls_pin)} for each pairing address (LAN /
 * Tailnet, TLS-pinned and RFC 9266 exporter-bound to the controller key), then
 * {@code connectIroh(daemon_iroh_id, relays)}, the sovereign off-Tailscale WAN path.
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
    private static final String PREF_IROH_ONLY = "iroh_only";
    private static SomewhereRemote instance;

    private final ExecutorService io = Executors.newSingleThreadExecutor(r -> {
        Thread t = new Thread(r, "somewhere-remote");
        t.setDaemon(true);
        return t;
    });
    private final Handler main = new Handler(Looper.getMainLooper());
    private final SharedPreferences prefs;
    final AndroidKeystoreP256Signer signer;
    final RemoteSomewhereController controller;
    private volatile String routeLabel;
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

    PairUri pairedHost() {
        String raw = prefs.getString(PREF_HOST, null);
        if (raw == null) {
            return null;
        }
        try {
            return PairUri.fromHostJson(new JSONObject(raw));
        } catch (Exception e) {
            return null;
        }
    }

    void savePairedHost(PairUri uri) throws Exception {
        prefs.edit().putString(PREF_HOST, uri.toHostJson().toString()).apply();
    }

    void forgetHost() {
        prefs.edit().remove(PREF_HOST).apply();
        routeLabel = null;
        submit(c -> {
            c.disconnect();
            return null;
        });
    }

    /**
     * Disconnect any active host session and invalidate the cached route before pairing so
     * {@code redeemPairUri} always dials the host inside the new pairing URI. Does not modify
     * the saved host if pairing fails.
     */
    void disconnectForPairing(RemoteSomewhereController c) {
        routeLabel = null;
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
        pairingInFlight = true;
        pairingDaemon = uri.daemon;
        undeliveredPairOutcome = null;
        if (pairingListener != null) {
            pairingListener.onPairingState(true, pairingDaemon, null);
        }
        submit(c -> {
            disconnectForPairing(c);
            String reply = c.redeemPairUri(uri.raw, label);
            savePairedHost(uri);
            return reply;
        }, (reply, error) -> {
            pairingInFlight = false;
            String finishedDaemon = pairingDaemon;
            pairingDaemon = null;
            PairOutcome outcome = new PairOutcome(finishedDaemon, error);
            if (pairingListener != null) {
                pairingListener.onPairingState(false, null, outcome);
            } else {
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

    /** Blocking (call inside {@link #submit}): connect to the paired host, prove it with seats. */
    String connectBlocking(RemoteSomewhereController c) throws Exception {
        PairUri host = pairedHost();
        if (host == null) {
            throw new IllegalStateException("Not paired. Run `ssh <host> sw admin seat pair`.");
        }
        c.disconnect();
        routeLabel = null;
        List<String> attempts = new ArrayList<>();
        if (!irohOnly() && host.tlsPin != null) {
            for (String addr : host.addrs) {
                try {
                    c.connectDirectHttps(addr, host.tlsPin, null);
                    c.listSeatsJson();
                    routeLabel = "Direct HTTPS · " + addr;
                    return routeLabel;
                } catch (Exception e) {
                    c.disconnect();
                    attempts.add(addr + ": " + describe(e));
                }
            }
        }
        if (host.iroh != null) {
            try {
                c.connectIroh(host.iroh, new RelayDescriptorFfi(host.relays, null, null));
                c.listSeatsJson();
                routeLabel = "Iroh WAN · " + host.iroh.substring(0, Math.min(10, host.iroh.length())) + "…";
                return routeLabel;
            } catch (Exception e) {
                c.disconnect();
                attempts.add("iroh: " + describe(e));
            }
        }
        throw new IllegalStateException("Host unreachable: "
                + (attempts.isEmpty() ? "no route in the pairing link" : String.join("; ", attempts)));
    }

    /** Connect when not connected yet. */
    void ensureConnected(RemoteSomewhereController c) throws Exception {
        if (!c.isConnected() || routeLabel == null) {
            connectBlocking(c);
        }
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
}
