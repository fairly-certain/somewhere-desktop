package dev.fairlycertain.somewhere;

import android.Manifest;
import android.app.Activity;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.graphics.Insets;
import android.graphics.drawable.GradientDrawable;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.MediaStore;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.TextView;

import org.json.JSONObject;

import java.io.File;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.Locale;

import dev.pluggedin.surface.PluggedInHudOverlayView;
import dev.pluggedin.surface.PluggedInNativeBridge;
import dev.pluggedin.surface.PluggedInSurfaceView;
import dev.pluggedin.surface.PluggedInViewerSession;

/**
 * Live screen session: {@link PluggedInSurfaceView} at the display's highest refresh rate,
 * {@link PluggedInHudOverlayView}, floating Pro Toolbar (Sound, Mic, Camera, Flip, Quality
 * Preset, Code Keys, HUD, Emergency Seat Lockdown), Wi-Fi <-> cellular rebinds via public
 * {@link PluggedInViewerSession#notifyNetworkChange(int, String)}, and Emergency Seat Lockdown.
 */
public final class ScreenViewerActivity extends Activity {
    private static final long STATS_TICK_MS = 500;
    private static final int REQ_RECORD_AUDIO = 4101;
    private static final int REQ_CAMERA = 4102;
    private static final int GREEN = Color.rgb(34, 197, 94);
    private static final int RED = Color.rgb(239, 68, 68);
    private static final int AMBER = Color.rgb(245, 158, 11);
    private static final int BLUE = Color.rgb(96, 165, 250);

    private final Handler main = new Handler(Looper.getMainLooper());

    private SomewhereRemote remote;
    private PluggedInSurfaceView surfaceView;
    private PluggedInViewerSession session;
    private MobileCameraCapturer cameraCapturer;
    private PluggedInHudOverlayView hud;
    private CodeKeysBarView codeKeysBar;
    private TextView statusPill;
    private TextView mediaNoticePill;
    private Button soundButton;
    private Button micButton;
    private Button cameraButton;
    private Button flipButton;
    private Button qualityButton;
    private Button keysButton;
    private TextView metrics;
    private int lastSoundState = Integer.MIN_VALUE;
    private int lastMicState = Integer.MIN_VALUE;
    private int lastCameraState = Integer.MIN_VALUE;
    private int lastCameraFacing = Integer.MIN_VALUE;
    private int displayedCameraFacing = PluggedInNativeBridge.CAMERA_FACING_FRONT;
    private int lastQualityPreset = Integer.MIN_VALUE;
    private int permissionGeneration = 0;
    private int pendingMicPermGen = -1;
    private int pendingCamPermGen = -1;
    private boolean started = false;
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

        LinearLayout topOverlay = new LinearLayout(this);
        topOverlay.setOrientation(LinearLayout.VERTICAL);
        int pad = Math.round(12 * density);
        topOverlay.setPadding(pad, pad, pad, pad);

        LinearLayout pills = new LinearLayout(this);
        pills.setOrientation(LinearLayout.HORIZONTAL);
        pills.setGravity(Gravity.CENTER_VERTICAL);
        statusPill = pill("Connecting…", AMBER);
        pills.addView(statusPill);
        try {
            remote = SomewhereRemote.get(this);
            if (remote.routeLabel() != null) {
                pills.addView(pill(remote.routeLabel(), BLUE));
            }
        } catch (Throwable e) {
            statusPill.setText(SomewhereRemote.describe(e));
        }
        topOverlay.addView(pills);

        mediaNoticePill = pill("", AMBER);
        mediaNoticePill.setVisibility(View.GONE);
        LinearLayout.LayoutParams noticeLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        noticeLp.topMargin = Math.round(4 * density);
        topOverlay.addView(mediaNoticePill, noticeLp);

        metrics = new TextView(this);
        metrics.setTextColor(Color.WHITE);
        topOverlay.addView(metrics);

        hud = new PluggedInHudOverlayView(this);
        topOverlay.addView(hud, new LinearLayout.LayoutParams(
                Math.round(380 * density), Math.round(140 * density)));

        root.addView(topOverlay, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.TOP | Gravity.START));

        // Bottom floating translucent Pro Toolbar + collapsible 5-row Code Keys bar.
        LinearLayout bottomOverlay = new LinearLayout(this);
        bottomOverlay.setOrientation(LinearLayout.VERTICAL);
        bottomOverlay.setGravity(Gravity.CENTER_HORIZONTAL);
        bottomOverlay.setPadding(pad, 0, pad, pad);

        HorizontalScrollView toolbarScroll = new HorizontalScrollView(this);
        toolbarScroll.setHorizontalScrollBarEnabled(false);
        GradientDrawable barBg = new GradientDrawable();
        barBg.setColor(Color.argb(195, 18, 20, 26));
        barBg.setCornerRadius(28 * density);
        barBg.setStroke(Math.max(1, Math.round(density)), Color.argb(55, 255, 255, 255));
        toolbarScroll.setBackground(barBg);

        LinearLayout toolbar = new LinearLayout(this);
        toolbar.setOrientation(LinearLayout.HORIZONTAL);
        toolbar.setGravity(Gravity.CENTER_VERTICAL);
        int barPad = Math.round(4 * density);
        toolbar.setPadding(barPad * 2, barPad, barPad * 2, barPad);

        soundButton = smallButton("Sound off", v -> onSoundButtonClicked());
        toolbar.addView(soundButton);

        micButton = smallButton("Mic off", v -> onMicButtonClicked());
        toolbar.addView(micButton);

        cameraButton = smallButton("Cam off", v -> onCameraButtonClicked());
        toolbar.addView(cameraButton);

        flipButton = smallButton("Flip", v -> onFlipButtonClicked());
        flipButton.setContentDescription("Flip camera between front and back");
        toolbar.addView(flipButton);

        qualityButton = smallButton("Auto", v -> onQualityButtonClicked());
        qualityButton.setContentDescription("Quality preset: Auto. Double-tap to cycle.");
        toolbar.addView(qualityButton);

        keysButton = smallButton("Keys", v -> toggleCodeKeys());
        keysButton.setContentDescription("Show or hide programmer code keys keyboard");
        toolbar.addView(keysButton);

        Button hudButton = smallButton("HUD", v -> hud.setVisibility(
                hud.getVisibility() == View.VISIBLE ? View.GONE : View.VISIBLE));
        hudButton.setContentDescription("Show or hide waterfall HUD");
        toolbar.addView(hudButton);

        Button lockdown = smallButton("Lockdown", v -> lockdown());
        lockdown.setTextColor(RED);
        lockdown.setContentDescription("Emergency Seat Lockdown. Double-tap to stop viewer and lock seat.");
        toolbar.addView(lockdown);

        toolbarScroll.addView(toolbar);
        bottomOverlay.addView(toolbarScroll, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));

        codeKeysBar = new CodeKeysBarView(this, (hid, pressed) -> {
            if (session != null) {
                session.sendKeyHid(hid, pressed);
            }
        });
        codeKeysBar.setVisibility(View.GONE);
        LinearLayout.LayoutParams keysLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        keysLp.topMargin = Math.round(6 * density);
        bottomOverlay.addView(codeKeysBar, keysLp);

        root.addView(bottomOverlay, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL));

        root.setOnApplyWindowInsetsListener((v, insets) -> {
            final int left;
            final int top;
            final int right;
            final int bottom;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                Insets sys = insets.getInsets(
                        WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                left = sys.left;
                top = sys.top;
                right = sys.right;
                bottom = sys.bottom;
            } else {
                left = getLegacyInsetLeft(insets);
                top = getLegacyInsetTop(insets);
                right = getLegacyInsetRight(insets);
                bottom = getLegacyInsetBottom(insets);
            }
            topOverlay.setPadding(pad + left, pad + top, pad + right, pad);
            bottomOverlay.setPadding(pad + left, 0, pad + right, pad + bottom);
            return insets;
        });

        setContentView(root);
        root.requestApplyInsets();

        session = new PluggedInViewerSession(surfaceView);
        cameraCapturer = new MobileCameraCapturer(this);
        updateAllMediaControls();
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
        started = true;
        registerNetworkCallback();
    }

    @Override
    protected void onStop() {
        started = false;
        permissionGeneration++;
        pendingMicPermGen = -1;
        pendingCamPermGen = -1;
        if (session != null) {
            session.setMicEnabled(false);
            session.setCameraEnabled(false);
        }
        if (cameraCapturer != null) {
            cameraCapturer.stop();
        }
        updateAllMediaControls();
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
        // Disable active capture immediately on pause, while keeping `permissionGeneration`
        // intact across a transient runtime permission dialog (actual backgrounding runs `onStop`).
        ticking = false;
        main.removeCallbacks(statsTick);
        if (session != null) {
            session.setMicEnabled(false);
            session.setCameraEnabled(false);
        }
        if (cameraCapturer != null) {
            cameraCapturer.stop();
        }
        if (codeKeysBar != null) {
            codeKeysBar.releaseAllModifiers();
        }
        if (session != null) {
            session.releaseAllInputs();
        }
        updateAllMediaControls();
        super.onPause();
    }

    @Override
    protected void onDestroy() {
        started = false;
        permissionGeneration++;
        pendingMicPermGen = -1;
        pendingCamPermGen = -1;
        if (session != null) {
            session.setMicEnabled(false);
            session.setCameraEnabled(false);
        }
        if (cameraCapturer != null) {
            cameraCapturer.release();
        }
        if (codeKeysBar != null) {
            codeKeysBar.releaseAllModifiers();
        }
        updateAllMediaControls();
        if (session != null) {
            session.close();
        }
        if (surfaceView != null) {
            surfaceView.release();
        }
        stopRemoteSession();
        super.onDestroy();
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        boolean granted = grantResults != null
                && grantResults.length > 0
                && grantResults[0] == PackageManager.PERMISSION_GRANTED;
        if (requestCode == REQ_RECORD_AUDIO) {
            int pendingGen = pendingMicPermGen;
            pendingMicPermGen = -1;
            if (!started || isFinishing() || isDestroyed() || pendingGen != permissionGeneration) {
                return;
            }
            if (granted) {
                enableMicNow();
            } else {
                setMediaNotice("Microphone permission denied.");
            }
        } else if (requestCode == REQ_CAMERA) {
            int pendingGen = pendingCamPermGen;
            pendingCamPermGen = -1;
            if (!started || isFinishing() || isDestroyed() || pendingGen != permissionGeneration) {
                return;
            }
            if (granted) {
                enableCameraNow();
            } else {
                setMediaNotice("Camera permission denied.");
            }
        }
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
                updateAllMediaControls();
            } else {
                setStatus("Viewer failed to start", RED);
                updateAllMediaControls();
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
        permissionGeneration++;
        pendingMicPermGen = -1;
        pendingCamPermGen = -1;
        setMediaNotice(null);
        if (session != null) {
            session.setMicEnabled(false);
            session.setCameraEnabled(false);
        }
        if (cameraCapturer != null) {
            cameraCapturer.stop();
        }
        if (codeKeysBar != null) {
            codeKeysBar.releaseAllModifiers();
        }
        session.stop();
        sessionId = null;
        updateAllMediaControls();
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
        updateAllMediaControls();
        try {
            JSONObject stats = new JSONObject(session.getStatsJson());
            metrics.setText(String.format(Locale.ROOT, "%.0f fps · %.2f Mbps · %.1f ms RTT",
                    stats.optDouble("fps", 0), stats.optDouble("bitrate_mbps", 0), stats.optDouble("rtt_ms", 0)));
        } catch (Exception ignored) {
            // Stats JSON is best effort; the next tick retries.
        }
    }

    private void updateAllMediaControls() {
        updateSoundControl();
        updateMicControl();
        updateCameraControl();
        updateFlipControl();
        updateQualityControl();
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

    private void onMicButtonClicked() {
        if (session == null) {
            return;
        }
        // Cached-state dispatch so stale UI labels never perform the opposite action.
        switch (lastMicState) {
            case PluggedInNativeBridge.MIC_STATE_AWAITING_HOST:
            case PluggedInNativeBridge.MIC_STATE_LIVE:
                session.setMicEnabled(false);
                setMediaNotice(null);
                updateMicControl();
                break;
            case PluggedInNativeBridge.MIC_STATE_OFF:
            case PluggedInNativeBridge.MIC_STATE_MUTED:
                if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
                    enableMicNow();
                } else {
                    pendingMicPermGen = permissionGeneration;
                    requestPermissions(new String[]{Manifest.permission.RECORD_AUDIO}, REQ_RECORD_AUDIO);
                }
                break;
            case PluggedInNativeBridge.MIC_STATE_CAPTURE_FAILED:
            default:
                break;
        }
    }

    private void enableMicNow() {
        if (session == null || !session.isRunning()) {
            return;
        }
        boolean ok = session.setMicEnabled(true);
        setMediaNotice(ok ? null : "Could not enable microphone.");
        updateMicControl();
    }

    private void onCameraButtonClicked() {
        if (session == null) {
            return;
        }
        // Cached-state dispatch so stale UI labels never perform the opposite action.
        switch (lastCameraState) {
            case PluggedInNativeBridge.CAMERA_STATE_AWAITING_HOST:
            case PluggedInNativeBridge.CAMERA_STATE_LIVE:
                stopCameraAndDisableSession();
                setMediaNotice(null);
                break;
            case PluggedInNativeBridge.CAMERA_STATE_OFF:
            case PluggedInNativeBridge.CAMERA_STATE_MUTED:
                if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
                    enableCameraNow();
                } else {
                    pendingCamPermGen = permissionGeneration;
                    requestPermissions(new String[]{Manifest.permission.CAMERA}, REQ_CAMERA);
                }
                break;
            case PluggedInNativeBridge.CAMERA_STATE_CAPTURE_FAILED:
            default:
                break;
        }
    }

    private void enableCameraNow() {
        if (session == null || !session.isRunning()) {
            return;
        }
        boolean ok = session.setCameraEnabled(true);
        if (!ok) {
            cameraCapturer.stop();
            setMediaNotice("Could not enable camera.");
            updateCameraControl();
            return;
        }
        setMediaNotice(null);
        int facing = session.getCameraFacing();
        displayedCameraFacing = facing;
        cameraCapturer.start(facing, session, message ->
                main.post(() -> {
                    if (isFinishing() || isDestroyed()) {
                        return;
                    }
                    setMediaNotice(message);
                    stopCameraAndDisableSession();
                }));
        updateCameraControl();
        updateFlipControl();
    }

    private void stopCameraAndDisableSession() {
        if (cameraCapturer != null) {
            cameraCapturer.stop();
        }
        if (session != null) {
            session.setCameraEnabled(false);
        }
        updateCameraControl();
        updateFlipControl();
    }

    private void onFlipButtonClicked() {
        if (session == null || !session.isRunning()) {
            return;
        }
        int nativeFacing = session.getCameraFacing();
        if (nativeFacing != displayedCameraFacing) {
            displayedCameraFacing = nativeFacing;
            if (cameraCapturer != null && cameraCapturer.isActive()) {
                cameraCapturer.switchFacing(nativeFacing);
            }
            updateFlipControl();
            return;
        }
        if (session.flipCamera()) {
            int nextFacing = session.getCameraFacing();
            displayedCameraFacing = nextFacing;
            if (cameraCapturer != null && cameraCapturer.isActive()) {
                cameraCapturer.switchFacing(nextFacing);
            }
            updateFlipControl();
        }
    }

    private void onQualityButtonClicked() {
        if (session == null || !session.isRunning()) {
            return;
        }
        int next;
        switch (lastQualityPreset) {
            case PluggedInNativeBridge.QUALITY_PRESET_AUTO:
                next = PluggedInNativeBridge.QUALITY_PRESET_CRISP_TEXT;
                break;
            case PluggedInNativeBridge.QUALITY_PRESET_CRISP_TEXT:
                next = PluggedInNativeBridge.QUALITY_PRESET_LOW_LATENCY_MOTION;
                break;
            case PluggedInNativeBridge.QUALITY_PRESET_LOW_LATENCY_MOTION:
            default:
                next = PluggedInNativeBridge.QUALITY_PRESET_AUTO;
                break;
        }
        session.setQualityPreset(next);
        updateQualityControl();
    }

    private void toggleCodeKeys() {
        boolean show = codeKeysBar.getVisibility() != View.VISIBLE;
        if (!show) {
            codeKeysBar.releaseAllModifiers();
        }
        codeKeysBar.setVisibility(show ? View.VISIBLE : View.GONE);
        keysButton.setTextColor(show ? BLUE : Color.WHITE);
        keysButton.setContentDescription(show
                ? "Programmer code keys keyboard shown. Double-tap to hide."
                : "Programmer code keys keyboard hidden. Double-tap to show.");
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
                label = "Sound · Cancel";
                description = "Waiting for host audio. Double-tap to cancel sound request.";
                color = AMBER;
                enabled = true;
                break;
            case PluggedInNativeBridge.SOUND_STATE_WAITING:
                label = "Sound · Cancel";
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
                label = "Audio failed";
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
                label = "Sound N/A";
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

    private void updateMicControl() {
        if (micButton == null || session == null) {
            return;
        }
        int state = session.getMicState();
        if (state == lastMicState) {
            return;
        }
        lastMicState = state;
        final String label;
        final String desc;
        final int color;
        final boolean enabled;
        switch (state) {
            case PluggedInNativeBridge.MIC_STATE_OFF:
                label = "Mic off";
                desc = "Microphone off. Double-tap to enable.";
                color = Color.LTGRAY;
                enabled = true;
                break;
            case PluggedInNativeBridge.MIC_STATE_MUTED:
                label = "Mic muted";
                desc = "Microphone muted. Double-tap to unmute.";
                color = Color.LTGRAY;
                enabled = true;
                break;
            case PluggedInNativeBridge.MIC_STATE_AWAITING_HOST:
                label = "Mic · Wait";
                desc = "Microphone waiting for host. Double-tap to turn off.";
                color = AMBER;
                enabled = true;
                break;
            case PluggedInNativeBridge.MIC_STATE_LIVE:
                label = "Mic live";
                desc = "Microphone live. Double-tap to turn off.";
                color = GREEN;
                enabled = true;
                break;
            case PluggedInNativeBridge.MIC_STATE_CAPTURE_FAILED:
                label = "Mic failed";
                desc = "Microphone capture failed. Reconnect the session to retry.";
                color = RED;
                enabled = false;
                break;
            case PluggedInNativeBridge.MIC_STATE_UNAVAILABLE:
            default:
                label = "Mic N/A";
                desc = "Microphone unavailable.";
                color = Color.GRAY;
                enabled = false;
                break;
        }
        micButton.setText(label);
        micButton.setTextColor(color);
        micButton.setContentDescription(desc);
        micButton.setEnabled(enabled);
        micButton.setAlpha(enabled ? 1.0f : 0.6f);
    }

    private void updateCameraControl() {
        if (cameraButton == null || session == null) {
            return;
        }
        int state = session.getCameraState();
        if (state == lastCameraState) {
            return;
        }
        lastCameraState = state;
        if (state != PluggedInNativeBridge.CAMERA_STATE_AWAITING_HOST
                && state != PluggedInNativeBridge.CAMERA_STATE_LIVE
                && cameraCapturer != null) {
            cameraCapturer.stop();
        }
        final String label;
        final String desc;
        final int color;
        final boolean enabled;
        switch (state) {
            case PluggedInNativeBridge.CAMERA_STATE_OFF:
                label = "Cam off";
                desc = "Camera off. Double-tap to enable.";
                color = Color.LTGRAY;
                enabled = true;
                break;
            case PluggedInNativeBridge.CAMERA_STATE_MUTED:
                label = "Cam muted";
                desc = "Camera muted. Double-tap to enable.";
                color = Color.LTGRAY;
                enabled = true;
                break;
            case PluggedInNativeBridge.CAMERA_STATE_AWAITING_HOST:
                label = "Cam · Wait";
                desc = "Camera waiting for host. Double-tap to turn off.";
                color = AMBER;
                enabled = true;
                break;
            case PluggedInNativeBridge.CAMERA_STATE_LIVE:
                label = "Cam live";
                desc = "Camera live. Double-tap to turn off.";
                color = GREEN;
                enabled = true;
                break;
            case PluggedInNativeBridge.CAMERA_STATE_CAPTURE_FAILED:
                label = "Cam failed";
                desc = "Camera capture failed. Reconnect the session to retry.";
                color = RED;
                enabled = false;
                break;
            case PluggedInNativeBridge.CAMERA_STATE_UNAVAILABLE:
            default:
                label = "Cam N/A";
                desc = "Camera unavailable.";
                color = Color.GRAY;
                enabled = false;
                break;
        }
        cameraButton.setText(label);
        cameraButton.setTextColor(color);
        cameraButton.setContentDescription(desc);
        cameraButton.setEnabled(enabled);
        cameraButton.setAlpha(enabled ? 1.0f : 0.6f);
    }

    private void updateFlipControl() {
        if (flipButton == null || session == null) {
            return;
        }
        boolean running = session.isRunning();
        boolean failed = session.getCameraState() == PluggedInNativeBridge.CAMERA_STATE_CAPTURE_FAILED;
        boolean enabled = running && !failed;
        int nativeFacing = session.getCameraFacing();
        if (cameraCapturer != null
                && cameraCapturer.isActive()
                && cameraCapturer.targetFacing() != nativeFacing) {
            cameraCapturer.switchFacing(nativeFacing);
        }
        displayedCameraFacing = nativeFacing;
        flipButton.setEnabled(enabled);
        flipButton.setAlpha(enabled ? 1.0f : 0.6f);
        if (nativeFacing != lastCameraFacing) {
            lastCameraFacing = nativeFacing;
            String name = nativeFacing == PluggedInNativeBridge.CAMERA_FACING_BACK ? "Back" : "Front";
            flipButton.setText("Flip (" + name + ")");
            flipButton.setContentDescription("Flip camera. Currently " + name + ". Double-tap to switch.");
        }
    }

    @SuppressWarnings("deprecation")
    private static int getLegacyInsetLeft(WindowInsets insets) {
        return insets.getSystemWindowInsetLeft();
    }

    @SuppressWarnings("deprecation")
    private static int getLegacyInsetTop(WindowInsets insets) {
        return insets.getSystemWindowInsetTop();
    }

    @SuppressWarnings("deprecation")
    private static int getLegacyInsetRight(WindowInsets insets) {
        return insets.getSystemWindowInsetRight();
    }

    @SuppressWarnings("deprecation")
    private static int getLegacyInsetBottom(WindowInsets insets) {
        return insets.getSystemWindowInsetBottom();
    }

    private void updateQualityControl() {
        if (qualityButton == null || session == null) {
            return;
        }
        boolean running = session.isRunning();
        int preset = session.getQualityPreset();
        qualityButton.setEnabled(running);
        qualityButton.setAlpha(running ? 1.0f : 0.6f);
        if (preset == lastQualityPreset) {
            return;
        }
        lastQualityPreset = preset;
        final String label;
        switch (preset) {
            case PluggedInNativeBridge.QUALITY_PRESET_CRISP_TEXT:
                label = "Crisp";
                break;
            case PluggedInNativeBridge.QUALITY_PRESET_LOW_LATENCY_MOTION:
                label = "Motion";
                break;
            case PluggedInNativeBridge.QUALITY_PRESET_AUTO:
            default:
                label = "Auto";
                break;
        }
        qualityButton.setText(label);
        qualityButton.setContentDescription("Quality preset: " + label + ". Double-tap to cycle.");
    }

    // ConnectivityManager.NetworkCallback -> PluggedInViewerSession.notifyNetworkChange, so a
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
        if (first || !changed || session == null) {
            return;
        }
        session.notifyNetworkChange(kind, id);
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

    private void setMediaNotice(String text) {
        if (mediaNoticePill == null) {
            return;
        }
        if (text == null || text.isEmpty()) {
            mediaNoticePill.setText("");
            mediaNoticePill.setVisibility(View.GONE);
        } else {
            mediaNoticePill.setText(text);
            mediaNoticePill.setContentDescription("Media notice: " + text);
            mediaNoticePill.setVisibility(View.VISIBLE);
        }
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
        b.setBackgroundColor(Color.TRANSPARENT);
        b.setTextColor(Color.WHITE);
        int minTouch = Math.round(48 * getResources().getDisplayMetrics().density);
        int padH = Math.round(8 * getResources().getDisplayMetrics().density);
        b.setMinHeight(minTouch);
        b.setMinimumHeight(minTouch);
        b.setMinWidth(minTouch);
        b.setMinimumWidth(minTouch);
        b.setPadding(padH, 0, padH, 0);
        b.setOnClickListener(onClick);
        return b;
    }
}
