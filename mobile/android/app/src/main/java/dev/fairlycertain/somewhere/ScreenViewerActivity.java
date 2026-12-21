package dev.fairlycertain.somewhere;

import android.app.Activity;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Intent;
import android.graphics.Color;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.MediaStore;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;

import org.json.JSONObject;

import java.io.File;
import java.io.OutputStream;
import java.lang.reflect.Field;
import java.nio.charset.StandardCharsets;
import java.util.Locale;

import dev.pluggedin.surface.PluggedInHudOverlayView;
import dev.pluggedin.surface.PluggedInNativeBridge;
import dev.pluggedin.surface.PluggedInSurfaceView;
import dev.pluggedin.surface.PluggedInViewerSession;

/**
 * Live screen session: {@link PluggedInSurfaceView} at the display's highest refresh rate,
 * {@link PluggedInHudOverlayView} (carrier tier, {@code Relayed · Low-Bandwidth} pill, 10 Hz
 * wire / decode / present waterfall, stress presets, Flight-Recorder bundle export), signed
 * screen start / stop through {@code RemoteSomewhereController}, Wi-Fi <-> cellular rebinds,
 * and Emergency Seat Lockdown.
 */
public final class ScreenViewerActivity extends Activity {
    private static final long STATS_TICK_MS = 500;
    private static final int GREEN = Color.rgb(34, 197, 94);
    private static final int RED = Color.rgb(239, 68, 68);
    private static final int AMBER = Color.rgb(245, 158, 11);

    private final Handler main = new Handler(Looper.getMainLooper());

    private SomewhereRemote remote;
    private PluggedInSurfaceView surfaceView;
    private PluggedInViewerSession session;
    private PluggedInHudOverlayView hud;
    private TextView statusPill;
    private Button soundButton;
    private TextView metrics;
    private int lastSoundState = Integer.MIN_VALUE;
    private volatile String sessionId;
    private boolean ticking;
    private ConnectivityManager connectivity;
    private ConnectivityManager.NetworkCallback networkCallback;
    private int lastNetworkKind = -1;
    private String lastNetworkId;

    private final Runnable statsTick = new Runnable() {
        @Override
        public void run() {
            sampleStats();
            if (ticking) {
                main.postDelayed(this, STATS_TICK_MS);
            }
        }
    };

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        PluggedInSurfaceView.applyPreferredHighRefreshRate(getWindow());
        float density = getResources().getDisplayMetrics().density;

        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);
        surfaceView = new PluggedInSurfaceView(this);
        root.addView(surfaceView, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        LinearLayout overlay = new LinearLayout(this);
        overlay.setOrientation(LinearLayout.VERTICAL);
        int pad = Math.round(12 * density);
        overlay.setPadding(pad, pad, pad, pad);

        LinearLayout pills = new LinearLayout(this);
        pills.setOrientation(LinearLayout.HORIZONTAL);
        pills.setGravity(Gravity.CENTER_VERTICAL);
        statusPill = pill("Connecting…", AMBER);
        pills.addView(statusPill);
        try {
            remote = SomewhereRemote.get(this);
            if (remote.routeLabel() != null) {
                pills.addView(pill(remote.routeLabel(), Color.rgb(96, 165, 250)));
            }
        } catch (Throwable e) {
            statusPill.setText(SomewhereRemote.describe(e));
        }
        LinearLayout controls = new LinearLayout(this);
        controls.setOrientation(LinearLayout.HORIZONTAL);
        controls.setGravity(Gravity.CENTER_VERTICAL);
        soundButton = smallButton("Sound unavailable", v -> onSoundButtonClicked());
        soundButton.setEnabled(false);
        soundButton.setAlpha(0.6f);
        controls.addView(soundButton);
        controls.addView(smallButton("HUD", v -> hud.setVisibility(
                hud.getVisibility() == View.VISIBLE ? View.GONE : View.VISIBLE)));
        Button lockdown = smallButton("Lockdown", v -> lockdown());
        lockdown.setTextColor(RED);
        controls.addView(lockdown);
        overlay.addView(pills);
        overlay.addView(controls);

        metrics = new TextView(this);
        metrics.setTextColor(Color.WHITE);
        overlay.addView(metrics);

        hud = new PluggedInHudOverlayView(this);
        overlay.addView(hud, new LinearLayout.LayoutParams(Math.round(380 * density), Math.round(140 * density)));

        root.addView(overlay, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.TOP | Gravity.START));
        setContentView(root);

        session = new PluggedInViewerSession(surfaceView);
        updateSoundControl();
        hud.setSession(session);
        hud.setExportListener(this::exportBundle);
        String title = getIntent().getStringExtra(MainActivity.EXTRA_TITLE);
        setTitle(title == null ? "Somewhere" : title);
        if (remote != null) {
            startSession();
        }
    }

    @Override
    protected void onStart() {
        super.onStart();
        registerNetworkCallback();
    }

    @Override
    protected void onStop() {
        unregisterNetworkCallback();
        super.onStop();
    }

    @Override
    protected void onResume() {
        super.onResume();
        ticking = true;
        main.post(statsTick);
    }

    @Override
    protected void onPause() {
        ticking = false;
        main.removeCallbacks(statsTick);
        session.releaseAllInputs();
        super.onPause();
    }

    @Override
    protected void onDestroy() {
        session.close();
        surfaceView.release();
        stopRemoteSession();
        super.onDestroy();
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        return surfaceView.handleKeyEvent(event) || super.dispatchKeyEvent(event);
    }

    private void startSession() {
        Intent in = getIntent();
        String daemon = in.getStringExtra(MainActivity.EXTRA_TARGET_DAEMON);
        String seat = in.getStringExtra(MainActivity.EXTRA_TARGET_SEAT);
        String mode = in.getStringExtra(MainActivity.EXTRA_SOURCE_MODE);
        boolean interactive = in.getBooleanExtra(MainActivity.EXTRA_INTERACTIVE, true);

        // Bind the viewer's VO (control) + VI (media) endpoints; their node ids are the pins the
        // signed 60 s seat request carries.
        PluggedInViewerSession.PreparedPinnedSession prepared = session.preparePinnedViewer();
        if (prepared == null) {
            setStatus("Could not bind viewer endpoints ("
                    + (PluggedInNativeBridge.isLoaded() ? "prepare failed" : "native library not loaded") + ")", RED);
            return;
        }
        String voPin;
        String viPin;
        try {
            JSONObject ready = new JSONObject(prepared.getReadyJson());
            voPin = ready.getString("control_node_id");
            viPin = ready.getString("media_node_id");
        } catch (Exception e) {
            prepared.cancel();
            setStatus("Bad PINNED_READY: " + e.getMessage(), RED);
            return;
        }
        File flight = new File(getCacheDir(), "somewhere-flight.bin");
        remote.submit(c -> {
            remote.ensureConnected(c);
            return SeatsModel.parseScreenStart(c.startScreenSignedJson(daemon, seat,
                    mode == null ? "auto" : mode, interactive, voPin, viPin, null));
        }, (started, error) -> {
            if (error != null) {
                prepared.cancel();
                setStatus(SomewhereRemote.describe(error), RED);
                return;
            }
            if (isFinishing() || isDestroyed()) {
                prepared.cancel();
                stopRemote(started.sessionId);
                return;
            }
            sessionId = started.sessionId;
            boolean ok = session.startPinnedViewer(prepared, started.grantJson, null, flight.getAbsolutePath());
            if (ok) {
                setStatus("Live", GREEN);
                updateSoundControl();
            } else {
                setStatus("Viewer failed to start", RED);
                updateSoundControl();
                stopRemoteSession();
            }
        });
    }

    private void stopRemoteSession() {
        String id = sessionId;
        sessionId = null;
        if (id != null && !id.isEmpty()) {
            stopRemote(id);
        }
    }

    private void stopRemote(String id) {
        if (remote != null) {
            remote.submit(c -> c.stopScreenJson(id));
        }
    }

    private void lockdown() {
        session.stop();
        sessionId = null;
        updateSoundControl();
        if (remote == null) {
            setStatus("Viewer stopped · lockdown unconfirmed (no host)", RED);
            return;
        }
        setStatus("Viewer stopped · lockdown pending", AMBER);
        remote.submit(c -> {
            remote.ensureConnected(c);
            return c.lockdownSeatJson();
        }, (reply, error) -> {
            if (error != null) {
                setStatus("Viewer stopped · lockdown unconfirmed (" + SomewhereRemote.describe(error) + ")", RED);
                return;
            }
            try {
                if (SeatsModel.parseLockdownConfirmed(reply)) {
                    setStatus("Locked down", GREEN);
                } else {
                    setStatus("Viewer stopped · lockdown unconfirmed (host reported locked=false)", RED);
                }
            } catch (Exception e) {
                setStatus("Viewer stopped · lockdown unconfirmed (" + e.getMessage() + ")", RED);
            }
        });
    }

    private void sampleStats() {
        updateSoundControl();
        try {
            JSONObject stats = new JSONObject(session.getStatsJson());
            metrics.setText(String.format(Locale.ROOT, "%.0f fps · %.2f Mbps · %.1f ms RTT",
                    stats.optDouble("fps", 0), stats.optDouble("bitrate_mbps", 0), stats.optDouble("rtt_ms", 0)));
        } catch (Exception ignored) {
            // Stats JSON is best effort; the next tick retries.
        }
    }

    static final class SoundControl {
        static final int ACTION_NONE = 0;
        static final int ACTION_UNMUTE = 1;
        static final int ACTION_CANCEL = 2;
        static final int ACTION_MUTE = 3;

        interface Target {
            void setAudioMuted(boolean muted);
            void cancelSoundRequest();
        }

        static int actionForDisplayedState(int displayedState) {
            switch (displayedState) {
                case PluggedInNativeBridge.SOUND_STATE_OFF:
                case PluggedInNativeBridge.SOUND_STATE_MUTED:
                case PluggedInNativeBridge.SOUND_STATE_TIMED_OUT:
                    return ACTION_UNMUTE;
                case PluggedInNativeBridge.SOUND_STATE_AWAITING_HOST:
                case PluggedInNativeBridge.SOUND_STATE_WAITING:
                    return ACTION_CANCEL;
                case PluggedInNativeBridge.SOUND_STATE_RECEIVING:
                    return ACTION_MUTE;
                default:
                    return ACTION_NONE;
            }
        }

        static int dispatch(int displayedState, Target target) {
            int action = actionForDisplayedState(displayedState);
            switch (action) {
                case ACTION_UNMUTE:
                    target.setAudioMuted(false);
                    break;
                case ACTION_CANCEL:
                    target.cancelSoundRequest();
                    break;
                case ACTION_MUTE:
                    target.setAudioMuted(true);
                    break;
                default:
                    break;
            }
            return action;
        }
    }

    private void onSoundButtonClicked() {
        if (session == null) {
            return;
        }
        // Dispatch based on the displayed cached state rather than re-reading fresh native state
        // so tapping Cancel while approval or timeout just landed never mutates into Mute or Retry.
        final PluggedInViewerSession active = session;
        SoundControl.dispatch(lastSoundState, new SoundControl.Target() {
            @Override
            public void setAudioMuted(boolean muted) {
                active.setAudioMuted(muted);
            }

            @Override
            public void cancelSoundRequest() {
                active.cancelSoundRequest();
            }
        });
        updateSoundControl();
    }

    private void updateSoundControl() {
        if (soundButton == null || session == null) {
            return;
        }
        int state = session.getSoundState();
        if (state == lastSoundState) {
            return;
        }
        lastSoundState = state;
        final String label;
        final String description;
        final int color;
        final boolean enabled;
        switch (state) {
            case PluggedInNativeBridge.SOUND_STATE_OFF:
                label = "Sound off";
                description = "Sound off. Double-tap to turn sound on.";
                color = Color.LTGRAY;
                enabled = true;
                break;
            case PluggedInNativeBridge.SOUND_STATE_MUTED:
                label = "Sound muted";
                description = "Sound muted. Double-tap to turn sound on.";
                color = Color.LTGRAY;
                enabled = true;
                break;
            case PluggedInNativeBridge.SOUND_STATE_TIMED_OUT:
                label = "Sound timed out";
                description = "Sound request timed out. Double-tap to retry sound.";
                color = AMBER;
                enabled = true;
                break;
            case PluggedInNativeBridge.SOUND_STATE_AWAITING_HOST:
                label = "Waiting for host · Cancel";
                description = "Waiting for host audio. Double-tap to cancel sound request.";
                color = AMBER;
                enabled = true;
                break;
            case PluggedInNativeBridge.SOUND_STATE_WAITING:
                label = "Connecting sound · Cancel";
                description = "Connecting sound. Double-tap to cancel sound request.";
                color = AMBER;
                enabled = true;
                break;
            case PluggedInNativeBridge.SOUND_STATE_RECEIVING:
                label = "Sound live";
                description = "Sound live. Double-tap to mute sound.";
                color = GREEN;
                enabled = true;
                break;
            case PluggedInNativeBridge.SOUND_STATE_OUTPUT_FAILED:
                label = "Audio output failed";
                description = "Sound unavailable: audio output failed.";
                color = RED;
                enabled = false;
                break;
            case PluggedInNativeBridge.SOUND_STATE_CAPTURE_FAILED:
                label = "Host audio failed";
                description = "Sound unavailable: host audio capture failed.";
                color = RED;
                enabled = false;
                break;
            case PluggedInNativeBridge.SOUND_STATE_INTERRUPTED:
                label = "Sound interrupted";
                description = "Sound interrupted.";
                color = AMBER;
                enabled = false;
                break;
            case PluggedInNativeBridge.SOUND_STATE_STOPPED:
                label = "Sound stopped";
                description = "Sound stopped.";
                color = Color.GRAY;
                enabled = false;
                break;
            case PluggedInNativeBridge.SOUND_STATE_UNAVAILABLE:
            default:
                label = "Sound unavailable";
                description = "Sound unavailable.";
                color = Color.GRAY;
                enabled = false;
                break;
        }
        soundButton.setText(label);
        soundButton.setTextColor(color);
        soundButton.setContentDescription(description);
        soundButton.setEnabled(enabled);
        soundButton.setAlpha(enabled ? 1.0f : 0.6f);
    }

    // ConnectivityManager.NetworkCallback -> PluggedInNativeBridge.notifyNetworkChange, so a
    // Wi-Fi <-> cellular move rebinds both the Quinn and iroh media legs at once.

    private void registerNetworkCallback() {
        connectivity = getSystemService(ConnectivityManager.class);
        if (connectivity == null) {
            return;
        }
        networkCallback = new ConnectivityManager.NetworkCallback() {
            @Override
            public void onCapabilitiesChanged(Network network, NetworkCapabilities caps) {
                int kind = caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ? PluggedInNativeBridge.NETWORK_WIFI
                        : caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) ? PluggedInNativeBridge.NETWORK_CELLULAR
                        : caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) ? PluggedInNativeBridge.NETWORK_ETHERNET
                        : PluggedInNativeBridge.NETWORK_WIFI;
                LinkProperties link = connectivity.getLinkProperties(network);
                String id = link != null && link.getInterfaceName() != null ? link.getInterfaceName() : network.toString();
                main.post(() -> onNetwork(kind, id));
            }

            @Override
            public void onLost(Network network) {
                main.post(() -> onNetwork(PluggedInNativeBridge.NETWORK_OFFLINE, null));
            }
        };
        connectivity.registerDefaultNetworkCallback(networkCallback);
    }

    private void unregisterNetworkCallback() {
        if (connectivity != null && networkCallback != null) {
            try {
                connectivity.unregisterNetworkCallback(networkCallback);
            } catch (IllegalArgumentException ignored) {
                // Already unregistered.
            }
        }
        networkCallback = null;
        lastNetworkKind = -1;
        lastNetworkId = null;
    }

    private void onNetwork(int kind, String id) {
        boolean first = lastNetworkKind == -1;
        boolean changed = kind != lastNetworkKind || (id != null && !id.equals(lastNetworkId));
        lastNetworkKind = kind;
        lastNetworkId = id;
        // The first callback is the current network, not a change.
        if (first || !changed) {
            return;
        }
        long handle = nativeHandle(session);
        if (handle != 0L) {
            PluggedInNativeBridge.notifyNetworkChange(handle, kind, id);
        }
    }

    /**
     * {@code PluggedInViewerSession} (plugged-in 3fb86fd) has no public network-change hook on
     * Android, so read its live native handle for {@link PluggedInNativeBridge#notifyNetworkChange}.
     */
    private static long nativeHandle(PluggedInViewerSession session) {
        try {
            Field f = PluggedInViewerSession.class.getDeclaredField("nativeHandle");
            f.setAccessible(true);
            return f.getLong(session);
        } catch (ReflectiveOperationException e) {
            return 0L;
        }
    }

    /** Save the SCHEMA.md flight-recorder bundle to Downloads and offer it to the share sheet. */
    private void exportBundle(String json) {
        String name = "somewhere-flight-" + System.currentTimeMillis() + ".json";
        try {
            ContentValues values = new ContentValues();
            values.put(MediaStore.Downloads.DISPLAY_NAME, name);
            values.put(MediaStore.Downloads.MIME_TYPE, "application/json");
            ContentResolver resolver = getContentResolver();
            Uri uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
            if (uri == null) {
                throw new IllegalStateException("could not create download");
            }
            try (OutputStream out = resolver.openOutputStream(uri)) {
                if (out == null) {
                    throw new IllegalStateException("could not open download");
                }
                out.write(json.getBytes(StandardCharsets.UTF_8));
            }
            Intent share = new Intent(Intent.ACTION_SEND)
                    .setType("application/json")
                    .putExtra(Intent.EXTRA_STREAM, uri)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            startActivity(Intent.createChooser(share, "Share flight recorder bundle"));
        } catch (Exception e) {
            setStatus("Export failed: " + e.getMessage(), RED);
        }
    }

    private void setStatus(String text, int color) {
        statusPill.setText(text);
        statusPill.setTextColor(color);
    }

    private TextView pill(String text, int color) {
        TextView tv = new TextView(this);
        tv.setText(text);
        tv.setTextColor(color);
        tv.setBackgroundColor(Color.argb(170, 0, 0, 0));
        int p = Math.round(6 * getResources().getDisplayMetrics().density);
        tv.setPadding(p * 2, p, p * 2, p);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        lp.setMarginEnd(p);
        tv.setLayoutParams(lp);
        return tv;
    }

    private Button smallButton(String text, View.OnClickListener onClick) {
        Button b = new Button(this);
        b.setText(text);
        b.setAllCaps(false);
        int minTouch = Math.round(48 * getResources().getDisplayMetrics().density);
        b.setMinHeight(minTouch);
        b.setMinWidth(minTouch);
        b.setOnClickListener(onClick);
        return b;
    }
}
