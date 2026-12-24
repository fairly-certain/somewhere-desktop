package dev.fairlycertain.somewhere;

import android.Manifest;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.graphics.Color;
import android.graphics.Insets;
import android.graphics.Typeface;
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
import android.os.SystemClock;
import android.provider.MediaStore;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.accessibility.AccessibilityNodeInfo;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;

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
 * collapsible {@link PluggedInHudOverlayView} + metrics (hidden by default), sleek collapsible
 * bottom Pro Toolbar (Audio, Mic, Cam, Flip, Quality, Keys, Stats, Lockdown, Hide), Wi-Fi <->
 * cellular rebinds via public {@link PluggedInViewerSession#notifyNetworkChange(int, String)}, and
 * Emergency Seat Lockdown.
 */
public final class ScreenViewerActivity extends Activity {
    private static final long STATS_TICK_MS = 500;
    private static final long INFO_TOAST_MS = 2500;
    private static final long TEXT_COMMIT_REJECTED_THROTTLE_MS = 1500;
    private static final long ZOOM_BADGE_MS = 1200;
    private static final int REQ_RECORD_AUDIO = 4101;
    private static final int REQ_CAMERA = 4102;
    private static final String PREFS_NAME = "somewhere_viewer_prefs";
    private static final String PREF_TOUCH_MODE = "touch_mode";
    private static final int A11Y_ACTION_ZOOM_IN = 0x7F0A0001;
    private static final int A11Y_ACTION_ZOOM_OUT = 0x7F0A0002;
    private static final int A11Y_ACTION_ZOOM_RESET = 0x7F0A0003;
    private static final int A11Y_ACTION_PAN_LEFT = 0x7F0A0004;
    private static final int A11Y_ACTION_PAN_RIGHT = 0x7F0A0005;
    private static final int A11Y_ACTION_PAN_UP = 0x7F0A0006;
    private static final int A11Y_ACTION_PAN_DOWN = 0x7F0A0007;

    private static final int GREEN_TEXT = Color.rgb(34, 197, 94);
    private static final int GREEN_FILL = Color.rgb(21, 128, 61);     // #15803D
    private static final int AMBER_TEXT = Color.rgb(245, 158, 11);
    private static final int AMBER_FILL = Color.rgb(180, 83, 9);      // #B45309
    private static final int RED_TEXT = Color.rgb(239, 68, 68);
    private static final int RED_FILL = Color.rgb(127, 29, 29);       // #7F1D1D
    private static final int RED_LIGHT = Color.rgb(254, 226, 226);    // #FEE2E2
    private static final int SLATE_FILL = Color.rgb(31, 41, 55);      // #1F2937
    private static final int SLATE_BORDER = Color.argb(65, 255, 255, 255);
    private static final int CORAL = Color.rgb(255, 90, 54);          // #FF5A36
    private static final int BLUE_FILL = Color.rgb(37, 99, 235);      // #2563EB
    private static final int TEXT_LIGHT = Color.rgb(229, 231, 235);   // #E5E7EB
    private static final int PILL_BG = Color.argb(185, 15, 23, 42);   // #B90F172A
    private static final int BAR_BG = Color.argb(230, 17, 24, 39);    // #E6111827

    private final Handler main = new Handler(Looper.getMainLooper());

    private SomewhereRemote remote;
    private PluggedInSurfaceView surfaceView;
    private PluggedInViewerSession session;
    private MobileCameraCapturer cameraCapturer;
    private FrameLayout hudContainer;
    private PluggedInHudOverlayView hud;
    private CodeKeysBarView codeKeysBar;
    private RemoteKeyboardInputView keyboardInputView;
    private boolean userOpenedCodeKeys = false;
    private boolean imeVisible = false;
    private boolean toolbarCollapsed = false;
    private boolean shownAsciiOnlyNotice = false;
    private long lastTextCommitRejectedToastMs = 0L;
    private int routedAccessoryTextCommitHid = 0;
    private TextView statusPill;
    private TextView relayWarningPill;
    private TextView mediaNoticePill;
    private TextView infoToastPill;
    private TextView zoomBadgePill;
    private TextView metrics;
    private LinearLayout topOverlay;
    private LinearLayout bottomOverlay;
    private LinearLayout toolbarContainer;
    private Button expandControlsPill;
    private Button touchModeButton;
    private Button zoomButton;
    private Button typeButton;
    private String lastZoomButtonLabel = "";
    private String lastZoomBadgeLabel = "";
    private boolean lastZoomButtonZoomed = false;
    private Button soundButton;
    private Button micButton;
    private Button cameraButton;
    private Button flipButton;
    private Button qualityButton;
    private Button keysButton;
    private Button statsButton;
    private Button lockdownButton;
    private Button hideButton;
    private float density;
    private int sysInsetLeft = 0;
    private int sysInsetTop = 0;
    private int sysInsetRight = 0;
    private int sysInsetBottom = 0;
    private int imeInsetBottom = 0;
    private boolean backExitConfirmed = false;
    private OnBackInvokedCallback backInvokedCallback;

    private int lastSoundState = Integer.MIN_VALUE;
    private int lastMicState = Integer.MIN_VALUE;
    private int lastCameraState = Integer.MIN_VALUE;
    private int lastCameraFacing = Integer.MIN_VALUE;
    private int displayedCameraFacing = PluggedInNativeBridge.CAMERA_FACING_FRONT;
    private int lastQualityPreset = Integer.MIN_VALUE;
    private boolean statsVisible = false;
    private final LinkState linkState = new LinkState();
    private boolean sessionEnded = false;
    private int permissionGeneration = 0;
    private long startGeneration = 0L;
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

    private final Runnable dismissInfoToast = () -> {
        if (infoToastPill != null) {
            infoToastPill.setVisibility(View.GONE);
        }
    };

    private final Runnable dismissZoomBadge = () -> {
        if (zoomBadgePill != null) {
            zoomBadgePill.setVisibility(View.GONE);
        }
    };

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        PluggedInSurfaceView.applyPreferredHighRefreshRate(getWindow());
        density = getResources().getDisplayMetrics().density;

        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);
        surfaceView = new PluggedInSurfaceView(this);
        surfaceView.setAccessibilityDelegate(new View.AccessibilityDelegate() {
            @Override
            public void onInitializeAccessibilityNodeInfo(View host, AccessibilityNodeInfo info) {
                super.onInitializeAccessibilityNodeInfo(host, info);
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    info.setStateDescription(surfaceView.isZoomed()
                            ? String.format(Locale.ROOT, "Zoom %.1fx", surfaceView.getZoomScale())
                            : "Fit to screen");
                }
                info.addAction(new AccessibilityNodeInfo.AccessibilityAction(A11Y_ACTION_ZOOM_IN, "Zoom in"));
                info.addAction(new AccessibilityNodeInfo.AccessibilityAction(A11Y_ACTION_ZOOM_OUT, "Zoom out"));
                info.addAction(new AccessibilityNodeInfo.AccessibilityAction(A11Y_ACTION_ZOOM_RESET, "Reset zoom"));
                info.addAction(new AccessibilityNodeInfo.AccessibilityAction(A11Y_ACTION_PAN_LEFT, "Pan left"));
                info.addAction(new AccessibilityNodeInfo.AccessibilityAction(A11Y_ACTION_PAN_RIGHT, "Pan right"));
                info.addAction(new AccessibilityNodeInfo.AccessibilityAction(A11Y_ACTION_PAN_UP, "Pan up"));
                info.addAction(new AccessibilityNodeInfo.AccessibilityAction(A11Y_ACTION_PAN_DOWN, "Pan down"));
            }

            @Override
            public boolean performAccessibilityAction(View host, int action, Bundle args) {
                if (action == A11Y_ACTION_ZOOM_IN) {
                    surfaceView.zoomBy(1.5f);
                    return true;
                }
                if (action == A11Y_ACTION_ZOOM_OUT) {
                    surfaceView.zoomBy(1.0f / 1.5f);
                    return true;
                }
                if (action == A11Y_ACTION_ZOOM_RESET) {
                    surfaceView.resetZoom();
                    return true;
                }
                int panStep = Math.round(120 * density);
                if (action == A11Y_ACTION_PAN_LEFT) {
                    surfaceView.panByPx(panStep, 0);
                    return true;
                }
                if (action == A11Y_ACTION_PAN_RIGHT) {
                    surfaceView.panByPx(-panStep, 0);
                    return true;
                }
                if (action == A11Y_ACTION_PAN_UP) {
                    surfaceView.panByPx(0, panStep);
                    return true;
                }
                if (action == A11Y_ACTION_PAN_DOWN) {
                    surfaceView.panByPx(0, -panStep);
                    return true;
                }
                return super.performAccessibilityAction(host, action, args);
            }
        });
        root.addView(surfaceView, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        // Hidden 1x1 IME anchor view bridging Android's native software keyboard to USB HID.
        keyboardInputView = new RemoteKeyboardInputView(this, new RemoteKeyboardInputView.Bridge() {
            @Override
            public void emitHid(int hidUsage, boolean pressed) {
                if (session != null) {
                    session.sendKeyHid(hidUsage, pressed);
                }
            }

            @Override
            public boolean isShiftLatched() {
                return codeKeysBar != null && codeKeysBar.isShiftLatched();
            }

            @Override
            public boolean hasNonShiftModifierLatched() {
                return codeKeysBar != null && codeKeysBar.hasNonShiftModifierLatched();
            }

            @Override
            public void releaseNonShiftModifiers() {
                if (codeKeysBar != null) {
                    codeKeysBar.releaseNonShiftModifiers();
                }
            }

            @Override
            public void consumeLatchedModifiers() {
                if (codeKeysBar != null) {
                    codeKeysBar.releaseAllModifiers();
                }
            }

            @Override
            public boolean fallbackKeyEvent(KeyEvent event) {
                return surfaceView != null && surfaceView.handleKeyEvent(event);
            }

            @Override
            public boolean supportsTextCommit() {
                return session != null && session.supportsTextCommit();
            }

            @Override
            public boolean sendTextCommit(String utf8Text) {
                return session != null && session.sendTextCommit(utf8Text);
            }

            @Override
            public void cancelTextCommits() {
                if (session != null) {
                    session.cancelPendingTextCommits();
                }
            }

            @Override
            public void onAsciiOnlySkipped() {
                if (shownAsciiOnlyNotice) {
                    return;
                }
                shownAsciiOnlyNotice = true;
                showInfoToast("This host supports ASCII typing only");
            }

            @Override
            public void onTextCommitRejected() {
                notifyTextCommitRejected();
            }
        });
        root.addView(keyboardInputView, new FrameLayout.LayoutParams(1, 1));

        // Non-interactive transient zoom badge (top-centre, fades after 1.2 s).
        zoomBadgePill = overlayPill("Fit", Color.WHITE);
        zoomBadgePill.setTextSize(14f);
        zoomBadgePill.setTypeface(Typeface.MONOSPACE, Typeface.BOLD);
        zoomBadgePill.setClickable(false);
        zoomBadgePill.setFocusable(false);
        zoomBadgePill.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        zoomBadgePill.setVisibility(View.GONE);
        FrameLayout.LayoutParams badgeLp = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.TOP | Gravity.CENTER_HORIZONTAL);
        badgeLp.topMargin = Math.round(52 * density);
        root.addView(zoomBadgePill, badgeLp);

        // Top-left compact status pill + transient notice/info pills + hidden-by-default stats/HUD.
        topOverlay = new LinearLayout(this);
        topOverlay.setOrientation(LinearLayout.VERTICAL);
        int pad = Math.round(12 * density);
        topOverlay.setPadding(pad, pad, pad, pad);

        statusPill = overlayPill("● Connecting…", AMBER_TEXT);
        // Consume taps on status pill so touching it never clicks the remote desktop.
        statusPill.setClickable(true);
        statusPill.setOnClickListener(v -> {
            if (sessionEnded) {
                reconnect();
            }
        });
        topOverlay.addView(statusPill);

        // ADR-006 §5 (S4): always-visible warning pill outside the collapsible HUD container.
        relayWarningPill = overlayPill("Relayed · Low-Bandwidth", Color.rgb(254, 243, 199));
        relayWarningPill.setBackground(roundedDrawable(Color.argb(215, 120, 53, 15), AMBER_TEXT, 16));
        relayWarningPill.setTypeface(Typeface.DEFAULT_BOLD);
        relayWarningPill.setClickable(true);
        relayWarningPill.setContentDescription("Warning: Relayed low-bandwidth connection");
        relayWarningPill.setVisibility(View.GONE);
        LinearLayout.LayoutParams relayLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        relayLp.topMargin = Math.round(4 * density);
        topOverlay.addView(relayWarningPill, relayLp);
        try {
            remote = SomewhereRemote.get(this);
        } catch (Throwable e) {
            statusPill.setText("● " + SomewhereRemote.describe(e));
            statusPill.setTextColor(RED_TEXT);
        }

        mediaNoticePill = overlayPill("", AMBER_TEXT);
        mediaNoticePill.setVisibility(View.GONE);
        LinearLayout.LayoutParams noticeLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        noticeLp.topMargin = Math.round(4 * density);
        topOverlay.addView(mediaNoticePill, noticeLp);

        infoToastPill = overlayPill("", Color.WHITE);
        infoToastPill.setVisibility(View.GONE);
        LinearLayout.LayoutParams toastLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        toastLp.topMargin = Math.round(4 * density);
        topOverlay.addView(infoToastPill, toastLp);

        metrics = new TextView(this);
        metrics.setTextColor(TEXT_LIGHT);
        metrics.setTextSize(12f);
        metrics.setTypeface(Typeface.MONOSPACE);
        metrics.setBackground(roundedDrawable(PILL_BG, SLATE_BORDER, 10));
        metrics.setPadding(Math.round(10 * density), Math.round(4 * density),
                Math.round(10 * density), Math.round(4 * density));
        metrics.setVisibility(View.GONE);
        LinearLayout.LayoutParams metricsLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        metricsLp.topMargin = Math.round(6 * density);
        topOverlay.addView(metrics, metricsLp);

        hudContainer = new FrameLayout(this);
        hudContainer.setVisibility(View.GONE);
        LinearLayout.LayoutParams hudLp = new LinearLayout.LayoutParams(
                Math.round(380 * density), Math.round(140 * density));
        hudLp.topMargin = Math.round(6 * density);
        topOverlay.addView(hudContainer, hudLp);

        hud = new PluggedInHudOverlayView(this);

        root.addView(topOverlay, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.TOP | Gravity.START));

        // Bottom floating translucent Pro Toolbar + collapsible Code Keys bar.
        bottomOverlay = new LinearLayout(this);
        bottomOverlay.setOrientation(LinearLayout.VERTICAL);
        bottomOverlay.setGravity(Gravity.CENTER_HORIZONTAL);
        // Consume touches in the gap between toolbar and Code Keys so taps never leak through.
        bottomOverlay.setClickable(true);
        bottomOverlay.setPadding(pad, 0, pad, pad);

        toolbarContainer = new LinearLayout(this);
        toolbarContainer.setOrientation(LinearLayout.HORIZONTAL);
        toolbarContainer.setGravity(Gravity.CENTER_VERTICAL);
        // Consume touches in gaps between toolbar pills so taps never leak to the remote desktop.
        toolbarContainer.setClickable(true);
        toolbarContainer.setBackground(roundedDrawable(BAR_BG, Color.argb(51, 255, 255, 255), 24));
        int barPad = Math.round(4 * density);
        toolbarContainer.setPadding(barPad * 2, barPad, barPad * 2, barPad);

        HorizontalScrollView toolbarScroll = new HorizontalScrollView(this);
        toolbarScroll.setHorizontalScrollBarEnabled(false);

        LinearLayout toolbar = new LinearLayout(this);
        toolbar.setOrientation(LinearLayout.HORIZONTAL);
        toolbar.setGravity(Gravity.CENTER_VERTICAL);

        touchModeButton = pillButton("Trackpad", v -> toggleTouchMode(),
                "Pointer mode: Trackpad moves cursor relatively; Touch taps directly");
        toolbar.addView(touchModeButton);

        zoomButton = pillButton("Fit", v -> onZoomButtonClicked(),
                "Zoom: switches between Fit and your last zoom level");
        zoomButton.setContentDescription("Viewport zoom: Fit to screen. Double-tap to zoom in.");
        toolbar.addView(zoomButton);

        typeButton = pillButton("Type", v -> toggleSoftKeyboard(),
                "Type: opens the phone keyboard for text and terminal commands");
        typeButton.setContentDescription("Show or hide software keyboard");
        stylePillButton(typeButton, SLATE_FILL, SLATE_BORDER, TEXT_LIGHT);
        toolbar.addView(typeButton);

        soundButton = pillButton("Audio Off", v -> onSoundButtonClicked(),
                "Audio: plays remote computer sound on your phone");
        toolbar.addView(soundButton);

        micButton = pillButton("Mic Off", v -> onMicButtonClicked(),
                "Mic: streams your phone microphone to the remote computer");
        toolbar.addView(micButton);

        cameraButton = pillButton("Cam Off", v -> onCameraButtonClicked(),
                "Cam: streams your phone camera to the remote computer");
        toolbar.addView(cameraButton);

        flipButton = pillButton("Flip · Front", v -> onFlipButtonClicked(),
                "Flip: switches between front and back camera");
        flipButton.setContentDescription("Flip camera between front and back");
        flipButton.setVisibility(View.GONE);
        toolbar.addView(flipButton);

        qualityButton = pillButton("Auto", v -> onQualityButtonClicked(),
                "Video quality preset: Auto, Crisp text, or Fast low-latency");
        qualityButton.setContentDescription("Quality preset: Auto. Double-tap to cycle.");
        toolbar.addView(qualityButton);

        keysButton = pillButton("Keys", v -> toggleCodeKeys(),
                "Keys: opens the programmer keys bar (Esc, Ctrl, Cmd, arrows, symbols)");
        keysButton.setContentDescription("Show or hide programmer code keys keyboard");
        stylePillButton(keysButton, SLATE_FILL, SLATE_BORDER, TEXT_LIGHT);
        toolbar.addView(keysButton);

        statsButton = pillButton("Stats", v -> toggleStats(),
                "Stats: shows live FPS, bitrate, RTT, and WAN waterfall HUD");
        statsButton.setContentDescription("Show or hide stats and waterfall HUD");
        stylePillButton(statsButton, SLATE_FILL, SLATE_BORDER, TEXT_LIGHT);
        toolbar.addView(statsButton);

        lockdownButton = pillButton("Lockdown", v -> confirmLockdown(),
                "Lockdown: stops viewer and locks every seat on the host");
        lockdownButton.setContentDescription("Emergency Seat Lockdown. Double-tap to stop viewer and lock seat.");
        stylePillButton(lockdownButton, RED_FILL, RED_TEXT, RED_LIGHT);
        toolbar.addView(lockdownButton);

        hideButton = pillButton("▾", v -> setToolbarCollapsed(true),
                "Hide: collapses the toolbar into a compact Controls pill");
        hideButton.setContentDescription("Collapse toolbar controls");
        stylePillButton(hideButton, SLATE_FILL, SLATE_BORDER, TEXT_LIGHT);
        toolbar.addView(hideButton);

        toolbarScroll.addView(toolbar);
        toolbarContainer.addView(toolbarScroll, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        bottomOverlay.addView(toolbarContainer, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));

        codeKeysBar = new CodeKeysBarView(this, (hid, pressed) -> {
            if (session == null) {
                return false;
            }
            if (hid == SoftKeyboardMapper.HID_TAB
                    || hid == SoftKeyboardMapper.HID_ENTER
                    || hid == SoftKeyboardMapper.HID_BACKSPACE
                    || hid == SoftKeyboardMapper.HID_DELETE) {
                if (!pressed && routedAccessoryTextCommitHid == hid) {
                    routedAccessoryTextCommitHid = 0;
                    return true;
                }
                boolean anyModLatched =
                        codeKeysBar != null && codeKeysBar.hasAnyModifierLatched();
                if (pressed && !anyModLatched && session.supportsTextCommit()) {
                    final String payload;
                    if (hid == SoftKeyboardMapper.HID_TAB) {
                        payload = "\t";
                    } else if (hid == SoftKeyboardMapper.HID_ENTER) {
                        payload = "\n";
                    } else if (hid == SoftKeyboardMapper.HID_BACKSPACE) {
                        payload = "\b";
                    } else {
                        payload = "\u007f";
                    }
                    if (!session.sendTextCommit(payload)) {
                        notifyTextCommitRejected();
                        return false;
                    }
                    routedAccessoryTextCommitHid = hid;
                    return true;
                }
            }
            session.sendKeyHid(hid, pressed);
            return true;
        });
        codeKeysBar.setOnAccessoryDoneListener(() -> {
            if (keyboardInputView != null) {
                keyboardInputView.hideKeyboard();
            }
        });
        codeKeysBar.setOnAnyKeyTappedListener((hid, isModifier, needsShift) -> {
            if (keyboardInputView == null) {
                return;
            }
            boolean orderedTextKey = !isModifier
                    && !needsShift
                    && (hid == SoftKeyboardMapper.HID_TAB
                            || hid == SoftKeyboardMapper.HID_ENTER
                            || hid == SoftKeyboardMapper.HID_BACKSPACE
                            || hid == SoftKeyboardMapper.HID_DELETE)
                    && codeKeysBar != null
                    && !codeKeysBar.hasAnyModifierLatched()
                    && session != null
                    && session.supportsTextCommit();
            if (orderedTextKey) {
                keyboardInputView.cancelLegacyStrokeQueueForUnicode();
            } else {
                keyboardInputView.cancelPendingQueueWithoutReleasingModifiers();
            }
        });
        codeKeysBar.setOnNonModifierKeySentListener(() -> {
            if (keyboardInputView != null) {
                keyboardInputView.resetComposingAndRestartInput();
            }
        });
        codeKeysBar.setCompact(isCompactLandscapePhone());
        codeKeysBar.setVisibility(View.GONE);
        LinearLayout.LayoutParams keysLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        keysLp.topMargin = Math.round(6 * density);
        bottomOverlay.addView(codeKeysBar, keysLp);

        root.addView(bottomOverlay, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL));

        // Compact collapsed Controls pill (bottom-right), shown when toolbar is collapsed.
        FrameLayout collapsedHost = new FrameLayout(this);
        collapsedHost.setPadding(pad, 0, pad, pad);
        expandControlsPill = pillButton("Controls", v -> setToolbarCollapsed(false),
                "Controls: expands the viewer toolbar");
        expandControlsPill.setContentDescription("Expand toolbar controls");
        stylePillButton(expandControlsPill, BAR_BG, Color.argb(70, 255, 255, 255), Color.WHITE);
        expandControlsPill.setVisibility(View.GONE);
        collapsedHost.addView(expandControlsPill, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.BOTTOM | Gravity.END));
        root.addView(collapsedHost, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.BOTTOM));

        root.setOnApplyWindowInsetsListener((v, insets) -> {
            final int left;
            final int top;
            final int right;
            final int bottom;
            final int imeBottom;
            final boolean nextImeVisible;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                Insets sys = insets.getInsets(
                        WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                Insets ime = insets.getInsets(WindowInsets.Type.ime());
                left = sys.left;
                top = sys.top;
                right = sys.right;
                bottom = sys.bottom;
                imeBottom = ime.bottom;
                nextImeVisible = insets.isVisible(WindowInsets.Type.ime());
            } else {
                left = getLegacyInsetLeft(insets);
                top = getLegacyInsetTop(insets);
                right = getLegacyInsetRight(insets);
                bottom = getLegacyInsetBottom(insets);
                imeBottom = 0;
                nextImeVisible = false;
            }
            sysInsetLeft = left;
            sysInsetTop = top;
            sysInsetRight = right;
            sysInsetBottom = bottom;
            imeInsetBottom = imeBottom;
            if (nextImeVisible != imeVisible) {
                imeVisible = nextImeVisible;
                onImeVisibilityChanged(nextImeVisible);
            }
            topOverlay.setPadding(pad + left, pad + top, pad + right, pad);
            bottomOverlay.setPadding(pad + left, 0, pad + right, pad + Math.max(bottom, imeBottom));
            collapsedHost.setPadding(pad + left, 0, pad + right, pad + Math.max(bottom, imeBottom));
            updateViewportInsets();
            return insets;
        });

        statusPill.addOnLayoutChangeListener((v, l, t, r, b, ol, ot, or_, ob) -> updateViewportInsets());
        relayWarningPill.addOnLayoutChangeListener((v, l, t, r, b, ol, ot, or_, ob) -> updateViewportInsets());
        bottomOverlay.addOnLayoutChangeListener((v, l, t, r, b, ol, ot, or_, ob) -> updateViewportInsets());
        expandControlsPill.addOnLayoutChangeListener((v, l, t, r, b, ol, ot, or_, ob) -> updateViewportInsets());

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            getWindow().setDecorFitsSystemWindows(false);
        }
        setContentView(root);
        applyImmersiveSystemBars();
        root.requestApplyInsets();

        session = new PluggedInViewerSession(surfaceView);
        int initialMode = loadSavedTouchMode();
        session.setTouchMode(initialMode);
        updateTouchModeButton(initialMode);
        surfaceView.setOnViewportChangeListener(this::onViewportChanged);
        surfaceView.setOnRemotePointerActionListener(() -> {
            if (keyboardInputView != null) {
                keyboardInputView.cancelPendingQueue();
                keyboardInputView.resetComposingAndRestartInput();
            }
        });
        registerBackHandler();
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
        clearInfoToast();
        main.removeCallbacks(dismissZoomBadge);
        if (surfaceView != null) {
            surfaceView.cancelViewportGesture();
        }
        if (keyboardInputView != null) {
            keyboardInputView.hideKeyboard();
        }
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
        clearInfoToast();
        main.removeCallbacks(dismissZoomBadge);
        if (session != null) {
            session.setMicEnabled(false);
            session.setCameraEnabled(false);
        }
        if (cameraCapturer != null) {
            cameraCapturer.stop();
        }
        if (keyboardInputView != null) {
            keyboardInputView.cancelPendingQueue();
        }
        if (codeKeysBar != null) {
            codeKeysBar.releaseAllModifiers();
        }
        if (surfaceView != null) {
            surfaceView.cancelViewportGesture();
        }
        if (keyboardInputView != null) {
            keyboardInputView.hideKeyboard();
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
        startGeneration++;
        permissionGeneration++;
        pendingMicPermGen = -1;
        pendingCamPermGen = -1;
        clearInfoToast();
        main.removeCallbacks(dismissZoomBadge);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && backInvokedCallback != null) {
            getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(backInvokedCallback);
            backInvokedCallback = null;
        }
        if (session != null) {
            session.setMicEnabled(false);
            session.setCameraEnabled(false);
        }
        if (cameraCapturer != null) {
            cameraCapturer.release();
        }
        if (keyboardInputView != null) {
            keyboardInputView.cancelPendingQueue();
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

    private static boolean isLocalSystemKey(int keyCode) {
        switch (keyCode) {
            case KeyEvent.KEYCODE_BACK:
            case KeyEvent.KEYCODE_HOME:
            case KeyEvent.KEYCODE_APP_SWITCH:
            case KeyEvent.KEYCODE_POWER:
            case KeyEvent.KEYCODE_VOLUME_UP:
            case KeyEvent.KEYCODE_VOLUME_DOWN:
            case KeyEvent.KEYCODE_VOLUME_MUTE:
                return true;
            default:
                return false;
        }
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        // Virtual IME key events are intercepted directly inside RemoteKeyboardInputView's
        // InputConnection before reaching Activity.dispatchKeyEvent, so physical keyboards and
        // injected key events (e.g. adb shell input) both flow cleanly to surfaceView.
        if (event != null
                && event.getAction() == KeyEvent.ACTION_DOWN
                && !isLocalSystemKey(event.getKeyCode())
                && keyboardInputView != null) {
            if (keyboardInputView.hasPendingQueue()) {
                keyboardInputView.cancelPendingQueue();
            } else {
                keyboardInputView.cancelPendingTextCommits();
            }
        }
        if (event != null && surfaceView.handleKeyEvent(event)) {
            if (!KeyEvent.isModifierKey(event.getKeyCode())) {
                if (event.getAction() == KeyEvent.ACTION_DOWN && keyboardInputView != null) {
                    keyboardInputView.resetComposing();
                } else if (event.getAction() == KeyEvent.ACTION_UP && codeKeysBar != null) {
                    codeKeysBar.releaseAllModifiers();
                }
            }
            return true;
        }
        return super.dispatchKeyEvent(event);
    }

    private void startSession() {
        final long expectedStartGen = ++startGeneration;
        linkState.reset();
        sessionEnded = false;
        setStatus("● Connecting…", AMBER_TEXT);
        Intent in = getIntent();
        String daemon = in.getStringExtra(MainActivity.EXTRA_TARGET_DAEMON);
        String seat = in.getStringExtra(MainActivity.EXTRA_TARGET_SEAT);
        String mode = in.getStringExtra(MainActivity.EXTRA_SOURCE_MODE);
        boolean interactive = in.getBooleanExtra(MainActivity.EXTRA_INTERACTIVE, true);

        PluggedInViewerSession.PreparedPinnedSession prepared = session.preparePinnedViewer();
        if (prepared == null) {
            setStatus("● Could not bind viewer endpoints ("
                    + (PluggedInNativeBridge.isLoaded() ? "prepare failed" : "native library not loaded") + ")",
                    RED_TEXT);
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
            setStatus("● Bad PINNED_READY: " + e.getMessage(), RED_TEXT);
            return;
        }
        File flight = new File(getCacheDir(), "somewhere-flight.bin");
        String usbLinkLocalIpv4 = UsbLinkLocalDiscovery.discoverCurrentIpv4();
        remote.submit(c -> {
            remote.ensureConnected(c);
            return SeatsModel.parseScreenStart(c.startScreenSignedWithLinkLocalJson(daemon, seat,
                    mode == null ? "auto" : mode, interactive, voPin, viPin, null, usbLinkLocalIpv4));
        }, (startedSession, error) -> {
            if (error != null) {
                prepared.cancel();
                if (expectedStartGen == startGeneration && !isFinishing() && !isDestroyed()) {
                    setStatus("● " + SomewhereRemote.describe(error), RED_TEXT);
                }
                return;
            }
            if (expectedStartGen != startGeneration || isFinishing() || isDestroyed()) {
                prepared.cancel();
                stopRemote(startedSession.sessionId);
                return;
            }
            sessionId = startedSession.sessionId;
            boolean ok = session.startPinnedViewer(prepared, startedSession.grantJson, null, flight.getAbsolutePath());
            if (ok) {
                setStatus("● Waiting for picture…", AMBER_TEXT);
                updateAllMediaControls();
            } else {
                setStatus("● Viewer failed to start", RED_TEXT);
                updateAllMediaControls();
                stopRemoteSession();
            }
        });
    }

    /** Replace a session that ended with a new one to the same computer. */
    private void reconnect() {
        if (session != null) {
            session.stop();
        }
        stopRemoteSession();
        startSession();
    }

    private void updateLinkStatus(JSONObject stats) {
        if (sessionId == null || sessionEnded || !session.isRunning()) {
            return;
        }
        String peer = stats.isNull("peer_addr") ? null : stats.optString("peer_addr");
        switch (linkState.update(stats.optString("status"), peer)) {
            case LIVE:
                if (stats.optBoolean("control_elsewhere")) {
                    setStatus("● Another device is in control", AMBER_TEXT);
                } else {
                    setStatus(liveStatusLabel(), GREEN_TEXT);
                }
                break;
            case RECONNECTING:
                setStatus("● Reconnecting…", AMBER_TEXT);
                break;
            case ENDED:
                sessionEnded = true;
                setStatus("● Sharing stopped · Tap to reconnect", RED_TEXT);
                break;
            default:
                setStatus("● Waiting for picture…", AMBER_TEXT);
        }
    }

    private String liveStatusLabel() {
        String label = remote == null ? null : remote.routeLabel();
        if (label == null || label.isEmpty()) {
            return "● Live";
        }
        if (label.startsWith("Direct")) {
            return "● Live · Direct";
        }
        if (label.startsWith("Iroh")) {
            return "● Live · Iroh";
        }
        return "● Live · " + label;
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

    private void confirmLockdown() {
        if (remote == null) {
            lockdown(null);
            return;
        }
        PairUri target = remote.connectedHost() != null ? remote.connectedHost() : remote.pairedHost();
        if (target == null) {
            lockdown(null);
            return;
        }
        new AlertDialog.Builder(this)
                .setTitle("Lock down " + target.label() + " (" + target.daemon + ")?")
                .setMessage("This stops the viewer, ends every screen session, and revokes all unattended access on "
                        + target.daemon + ". Only the host's local socket clears it.")
                .setPositiveButton("Lock down", (d, w) -> lockdown(target.daemon))
                .setNegativeButton("Cancel", null)
                .show();
    }

    private void lockdown(String expectedDaemon) {
        startGeneration++;
        permissionGeneration++;
        pendingMicPermGen = -1;
        pendingCamPermGen = -1;
        clearInfoToast();
        setMediaNotice(null);
        if (session != null) {
            session.setMicEnabled(false);
            session.setCameraEnabled(false);
        }
        if (cameraCapturer != null) {
            cameraCapturer.stop();
        }
        if (keyboardInputView != null) {
            keyboardInputView.cancelPendingQueue();
        }
        if (codeKeysBar != null) {
            codeKeysBar.releaseAllModifiers();
        }
        if (keyboardInputView != null) {
            keyboardInputView.hideKeyboard();
        }
        session.stop();
        sessionId = null;
        updateAllMediaControls();
        if (remote == null || expectedDaemon == null || expectedDaemon.trim().isEmpty()) {
            setStatus("Viewer stopped · lockdown unconfirmed (no host)", RED_TEXT);
            return;
        }
        setStatus("Viewer stopped · lockdown pending", AMBER_TEXT);
        remote.lockdownHost(expectedDaemon, (reply, error) -> {
            if (isFinishing() || isDestroyed()) {
                return;
            }
            if (error != null) {
                setStatus("Viewer stopped · lockdown unconfirmed (" + SomewhereRemote.describe(error) + ")", RED_TEXT);
                return;
            }
            try {
                if (SeatsModel.parseLockdownConfirmed(reply)) {
                    setStatus("● Locked down", GREEN_TEXT);
                } else {
                    setStatus("Viewer stopped · lockdown unconfirmed (host reported locked=false)", RED_TEXT);
                }
            } catch (Exception e) {
                setStatus("Viewer stopped · lockdown unconfirmed (" + e.getMessage() + ")", RED_TEXT);
            }
        });
    }

    private void sampleStats() {
        updateAllMediaControls();
        if (session == null) {
            return;
        }
        try {
            JSONObject stats = new JSONObject(session.getStatsJson());
            updateLinkStatus(stats);
            if (!statsVisible) {
                return;
            }
            metrics.setText(String.format(Locale.ROOT, "%.0f fps · %.2f Mbps · %.1f ms RTT",
                    stats.optDouble("fps", 0), stats.optDouble("bitrate_mbps", 0), stats.optDouble("rtt_ms", 0)));
        } catch (Exception ignored) {
            // Stats JSON is best effort; the next tick retries.
        }
    }

    private void updateAllMediaControls() {
        updateRelayWarningPill();
        updateSoundControl();
        updateMicControl();
        updateCameraControl();
        updateFlipControl();
        updateQualityControl();
    }

    private void updateRelayWarningPill() {
        if (relayWarningPill == null) {
            return;
        }
        boolean relayed = session != null && session.isRunning() && session.isRelayedLowBandwidth();
        int nextVis = relayed ? View.VISIBLE : View.GONE;
        if (relayWarningPill.getVisibility() != nextVis) {
            relayWarningPill.setVisibility(nextVis);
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
                showInfoToast("Mic off");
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
        if (ok) {
            showInfoToast("Mic enabled: streaming phone audio to host");
        }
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
                showInfoToast("Cam off");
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
            updateFlipControl();
            return;
        }
        setMediaNotice(null);
        // P4: only start hardware capture when native reports the host has granted LIVE capture.
        reconcileCameraCapture();
        int camState = session.getCameraState();
        if (session.isCameraCaptureWanted() && camState == PluggedInNativeBridge.CAMERA_STATE_LIVE) {
            showInfoToast("Phone camera live");
        } else if (camState == PluggedInNativeBridge.CAMERA_STATE_AWAITING_HOST) {
            showInfoToast("Waiting for host to accept camera…");
        }
        updateCameraControl();
        updateFlipControl();
    }

    private void reconcileCameraCapture() {
        if (session == null || !session.isRunning()) {
            if (cameraCapturer != null && cameraCapturer.isActive()) {
                cameraCapturer.stop();
            }
            return;
        }
        if (session.isCameraCaptureWanted()) {
            int facing = session.getCameraFacing();
            displayedCameraFacing = facing;
            if (cameraCapturer != null && !cameraCapturer.isActive()) {
                if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
                    cameraCapturer.start(facing, session, message ->
                            main.post(() -> {
                                if (isFinishing() || isDestroyed()) {
                                    return;
                                }
                                clearInfoToast();
                                setMediaNotice(message);
                                stopCameraAndDisableSession();
                            }));
                } else {
                    setMediaNotice("Camera permission required.");
                    stopCameraAndDisableSession();
                }
            } else if (cameraCapturer != null && cameraCapturer.targetFacing() != facing) {
                cameraCapturer.switchFacing(facing);
            }
        } else if (cameraCapturer != null && cameraCapturer.isActive()) {
            cameraCapturer.stop();
        }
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
            String name = nextFacing == PluggedInNativeBridge.CAMERA_FACING_BACK ? "back" : "front";
            showInfoToast("Camera switched to " + name);
        }
    }

    private void onQualityButtonClicked() {
        if (session == null || !session.isRunning()) {
            return;
        }
        int next;
        String toast;
        switch (lastQualityPreset) {
            case PluggedInNativeBridge.QUALITY_PRESET_AUTO:
                next = PluggedInNativeBridge.QUALITY_PRESET_CRISP_TEXT;
                toast = "Quality: Crisp text";
                break;
            case PluggedInNativeBridge.QUALITY_PRESET_CRISP_TEXT:
                next = PluggedInNativeBridge.QUALITY_PRESET_LOW_LATENCY_MOTION;
                toast = "Quality: Fast low-latency";
                break;
            case PluggedInNativeBridge.QUALITY_PRESET_LOW_LATENCY_MOTION:
            default:
                next = PluggedInNativeBridge.QUALITY_PRESET_AUTO;
                toast = "Quality: Auto";
                break;
        }
        session.setQualityPreset(next);
        showInfoToast(toast);
        updateQualityControl();
    }

    private void toggleSoftKeyboard() {
        if (keyboardInputView == null) {
            return;
        }
        if (imeVisible) {
            keyboardInputView.hideKeyboard();
        } else {
            if (userOpenedCodeKeys) {
                userOpenedCodeKeys = false;
                if (codeKeysBar != null) {
                    codeKeysBar.releaseAllModifiers();
                    codeKeysBar.setVisibility(View.GONE);
                }
                if (keysButton != null) {
                    stylePillButton(keysButton, SLATE_FILL, SLATE_BORDER, TEXT_LIGHT);
                    keysButton.setContentDescription("Programmer code keys keyboard hidden. Double-tap to show.");
                }
                if (bottomOverlay != null) {
                    bottomOverlay.post(this::updateViewportInsets);
                }
            }
            keyboardInputView.showKeyboard();
        }
    }

    private void onImeVisibilityChanged(boolean visible) {
        if (!visible && keyboardInputView != null) {
            keyboardInputView.cancelPendingQueue();
            keyboardInputView.resetComposing();
        }
        if (typeButton != null) {
            stylePillButton(typeButton,
                    visible ? BLUE_FILL : SLATE_FILL,
                    visible ? BLUE_FILL : SLATE_BORDER,
                    visible ? Color.WHITE : TEXT_LIGHT);
            typeButton.setContentDescription(visible
                    ? "Software keyboard shown. Double-tap to hide."
                    : "Software keyboard hidden. Double-tap to show.");
        }
        if (toolbarContainer != null && expandControlsPill != null) {
            if (visible) {
                // Hide the main toolbar while typing so portrait and landscape keep maximum
                // visible desktop above the IME; the accessory bar's Done pill closes it.
                toolbarContainer.setVisibility(View.GONE);
                expandControlsPill.setVisibility(View.GONE);
            } else {
                toolbarContainer.setVisibility(toolbarCollapsed ? View.GONE : View.VISIBLE);
                expandControlsPill.setVisibility(toolbarCollapsed ? View.VISIBLE : View.GONE);
            }
        }
        if (codeKeysBar != null) {
            if (visible) {
                codeKeysBar.setAccessoryMode(true);
                codeKeysBar.setVisibility(View.VISIBLE);
            } else {
                codeKeysBar.releaseAllModifiers();
                codeKeysBar.setAccessoryMode(false);
                if (userOpenedCodeKeys && !toolbarCollapsed) {
                    codeKeysBar.setCompact(isCompactLandscapePhone());
                    codeKeysBar.setVisibility(View.VISIBLE);
                } else {
                    codeKeysBar.setVisibility(View.GONE);
                }
            }
        }
        if (bottomOverlay != null) {
            bottomOverlay.post(this::updateViewportInsets);
        }
    }

    private void toggleCodeKeys() {
        boolean show = !userOpenedCodeKeys;
        userOpenedCodeKeys = show;
        if (show) {
            codeKeysBar.setAccessoryMode(false);
            codeKeysBar.setCompact(isCompactLandscapePhone());
            codeKeysBar.setVisibility(View.VISIBLE);
        } else {
            codeKeysBar.releaseAllModifiers();
            if (imeVisible) {
                codeKeysBar.setAccessoryMode(true);
                codeKeysBar.setVisibility(View.VISIBLE);
            } else {
                codeKeysBar.setAccessoryMode(false);
                codeKeysBar.setVisibility(View.GONE);
            }
        }
        stylePillButton(keysButton,
                show ? CORAL : SLATE_FILL,
                show ? CORAL : SLATE_BORDER,
                show ? Color.WHITE : TEXT_LIGHT);
        keysButton.setContentDescription(show
                ? "Programmer code keys keyboard shown. Double-tap to hide."
                : "Programmer code keys keyboard hidden. Double-tap to show.");
        bottomOverlay.post(this::updateViewportInsets);
    }

    private boolean isCompactLandscapePhone() {
        Configuration cfg = getResources().getConfiguration();
        return cfg.orientation == Configuration.ORIENTATION_LANDSCAPE
                && cfg.smallestScreenWidthDp < 600;
    }

    private int loadSavedTouchMode() {
        SharedPreferences prefs = getSharedPreferences(PREFS_NAME, MODE_PRIVATE);
        int defaultMode = getResources().getConfiguration().smallestScreenWidthDp < 600
                ? PluggedInNativeBridge.TOUCH_MODE_TRACKPAD
                : PluggedInNativeBridge.TOUCH_MODE_DIRECT;
        int raw = prefs.getInt(PREF_TOUCH_MODE, defaultMode);
        return raw == PluggedInNativeBridge.TOUCH_MODE_TRACKPAD
                ? PluggedInNativeBridge.TOUCH_MODE_TRACKPAD
                : PluggedInNativeBridge.TOUCH_MODE_DIRECT;
    }

    private void saveTouchMode(int mode) {
        getSharedPreferences(PREFS_NAME, MODE_PRIVATE)
                .edit()
                .putInt(PREF_TOUCH_MODE, mode)
                .apply();
    }

    private void toggleTouchMode() {
        if (session == null) {
            return;
        }
        int next = session.isTrackpadMode()
                ? PluggedInNativeBridge.TOUCH_MODE_DIRECT
                : PluggedInNativeBridge.TOUCH_MODE_TRACKPAD;
        session.setTouchMode(next);
        saveTouchMode(next);
        updateTouchModeButton(next);
        showInfoToast(next == PluggedInNativeBridge.TOUCH_MODE_TRACKPAD
                ? "Trackpad mode: drag to move cursor, tap to click"
                : "Touch mode: tap directly, drag to pan when zoomed");
    }

    private void updateTouchModeButton(int mode) {
        if (touchModeButton == null) {
            return;
        }
        boolean trackpad = mode == PluggedInNativeBridge.TOUCH_MODE_TRACKPAD;
        touchModeButton.setText(trackpad ? "Trackpad" : "Touch");
        stylePillButton(touchModeButton,
                trackpad ? BLUE_FILL : SLATE_FILL,
                trackpad ? BLUE_FILL : SLATE_BORDER,
                trackpad ? Color.WHITE : TEXT_LIGHT);
        touchModeButton.setContentDescription(trackpad
                ? "Pointer mode: Trackpad. Double-tap to switch to direct touch."
                : "Pointer mode: Direct touch. Double-tap to switch to trackpad.");
    }

    private void onZoomButtonClicked() {
        if (surfaceView == null) {
            return;
        }
        surfaceView.toggleZoom();
        showZoomBadge(surfaceView.getZoomScale(), surfaceView.isZoomed(), false);
    }

    private void onViewportChanged(float zoom, boolean zoomed, boolean pinching) {
        if (zoomButton != null) {
            String label = zoomed ? String.format(Locale.ROOT, "%.1f×", zoom) : "Fit";
            if (!label.equals(lastZoomButtonLabel)) {
                lastZoomButtonLabel = label;
                zoomButton.setText(label);
                zoomButton.setContentDescription(zoomed
                        ? String.format(Locale.ROOT, "Viewport zoom: %.1f times. Double-tap to reset to fit.", zoom)
                        : "Viewport zoom: Fit to screen. Double-tap to zoom in.");
            }
            if (zoomed != lastZoomButtonZoomed) {
                lastZoomButtonZoomed = zoomed;
                stylePillButton(zoomButton,
                        zoomed ? BLUE_FILL : SLATE_FILL,
                        zoomed ? BLUE_FILL : SLATE_BORDER,
                        zoomed ? Color.WHITE : TEXT_LIGHT);
            }
        }
        if (pinching || (zoomBadgePill != null && zoomBadgePill.getVisibility() == View.VISIBLE)) {
            showZoomBadge(zoom, zoomed, pinching);
        }
    }

    private void showZoomBadge(float zoom, boolean zoomed, boolean keepOpen) {
        if (zoomBadgePill == null) {
            return;
        }
        main.removeCallbacks(dismissZoomBadge);
        String label = zoomed ? String.format(Locale.ROOT, "%.1f×", zoom) : "Fit";
        if (!label.equals(lastZoomBadgeLabel)) {
            lastZoomBadgeLabel = label;
            zoomBadgePill.setText(label);
        }
        zoomBadgePill.setVisibility(View.VISIBLE);
        if (!keepOpen) {
            main.postDelayed(dismissZoomBadge, ZOOM_BADGE_MS);
        }
    }

    private void updateViewportInsets() {
        if (surfaceView == null) {
            return;
        }
        // Measure only persistent status + relay warning pills (not transient toasts or stats
        // HUD) so info toasts never shift the desktop viewport.
        int padPx = Math.round(12 * density);
        int persistentTop = 0;
        if (statusPill != null && statusPill.getVisibility() == View.VISIBLE) {
            persistentTop = statusPill.getHeight();
        }
        if (relayWarningPill != null && relayWarningPill.getVisibility() == View.VISIBLE) {
            int gap = persistentTop > 0 ? Math.round(4 * density) : 0;
            persistentTop += gap + relayWarningPill.getHeight();
        }
        int statusBottom = persistentTop > 0
                ? sysInsetTop + padPx + persistentTop + padPx
                : sysInsetTop;
        int topInset = Math.max(sysInsetTop, statusBottom);
        int bottomChrome = 0;
        boolean bottomOverlayActive =
                (toolbarContainer != null && toolbarContainer.getVisibility() == View.VISIBLE)
                || (codeKeysBar != null && codeKeysBar.getVisibility() == View.VISIBLE);
        if (bottomOverlayActive) {
            bottomChrome = bottomOverlay != null ? bottomOverlay.getHeight() : 0;
        } else if (expandControlsPill != null && expandControlsPill.getVisibility() == View.VISIBLE) {
            bottomChrome = expandControlsPill.getHeight() + padPx + Math.max(sysInsetBottom, imeInsetBottom);
        }
        int bottomInset = Math.max(Math.max(sysInsetBottom, imeInsetBottom), bottomChrome);
        surfaceView.setViewportInsetsPx(topInset, bottomInset, sysInsetLeft, sysInsetRight);
    }

    private void applyImmersiveSystemBars() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            WindowInsetsController controller = getWindow().getInsetsController();
            if (controller != null) {
                controller.hide(WindowInsets.Type.systemBars());
                controller.setSystemBarsBehavior(
                        WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            }
        }
    }

    private void registerBackHandler() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            backInvokedCallback = this::handleBackNavigation;
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT, backInvokedCallback);
        }
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        handleBackNavigation();
    }

    private void handleBackNavigation() {
        if (imeVisible && keyboardInputView != null) {
            keyboardInputView.hideKeyboard();
            return;
        }
        if (userOpenedCodeKeys) {
            toggleCodeKeys();
            return;
        }
        if (backExitConfirmed || session == null || !session.isRunning()) {
            finish();
            return;
        }
        new AlertDialog.Builder(this)
                .setTitle("Leave screen session?")
                .setMessage("Close the live screen viewer and return to the host list.")
                .setPositiveButton("Leave", (d, w) -> {
                    backExitConfirmed = true;
                    finish();
                })
                .setNegativeButton("Stay", null)
                .show();
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        if (codeKeysBar != null) {
            codeKeysBar.setCompact(isCompactLandscapePhone());
        }
        applyImmersiveSystemBars();
        if (bottomOverlay != null) {
            bottomOverlay.post(this::updateViewportInsets);
        }
    }

    private void toggleStats() {
        statsVisible = !statsVisible;
        if (statsVisible) {
            metrics.setVisibility(View.VISIBLE);
            hud.setVisibility(View.VISIBLE);
            if (hud.getParent() == null) {
                hudContainer.addView(hud, new FrameLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
            }
            hudContainer.setVisibility(View.VISIBLE);
        } else {
            hudContainer.removeView(hud);
            hudContainer.setVisibility(View.GONE);
            hud.setVisibility(View.GONE);
            metrics.setVisibility(View.GONE);
        }
        stylePillButton(statsButton,
                statsVisible ? BLUE_FILL : SLATE_FILL,
                statsVisible ? BLUE_FILL : SLATE_BORDER,
                statsVisible ? Color.WHITE : TEXT_LIGHT);
        statsButton.setContentDescription(statsVisible
                ? "Stats and waterfall HUD shown. Double-tap to hide."
                : "Stats and waterfall HUD hidden. Double-tap to show.");
    }

    private void setToolbarCollapsed(boolean collapsed) {
        toolbarCollapsed = collapsed;
        if (collapsed) {
            userOpenedCodeKeys = false;
            if (keyboardInputView != null) {
                keyboardInputView.hideKeyboard();
            }
            codeKeysBar.releaseAllModifiers();
            codeKeysBar.setAccessoryMode(false);
            codeKeysBar.setVisibility(View.GONE);
            stylePillButton(keysButton, SLATE_FILL, SLATE_BORDER, TEXT_LIGHT);
            keysButton.setContentDescription("Programmer code keys keyboard hidden. Double-tap to show.");
            toolbarContainer.setVisibility(View.GONE);
            expandControlsPill.setVisibility(View.VISIBLE);
        } else {
            expandControlsPill.setVisibility(View.GONE);
            toolbarContainer.setVisibility(View.VISIBLE);
        }
        if (bottomOverlay != null) {
            bottomOverlay.post(this::updateViewportInsets);
        }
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
        final int fill;
        final int border;
        final int textColor;
        final boolean enabled;
        switch (state) {
            case PluggedInNativeBridge.SOUND_STATE_OFF:
                label = "Audio Off";
                description = "Sound off. Double-tap to turn sound on.";
                fill = SLATE_FILL;
                border = SLATE_BORDER;
                textColor = TEXT_LIGHT;
                enabled = true;
                break;
            case PluggedInNativeBridge.SOUND_STATE_MUTED:
                label = "Muted";
                description = "Sound muted. Double-tap to turn sound on.";
                fill = SLATE_FILL;
                border = SLATE_BORDER;
                textColor = TEXT_LIGHT;
                enabled = true;
                break;
            case PluggedInNativeBridge.SOUND_STATE_TIMED_OUT:
                label = "Audio Off";
                description = "Sound request timed out. Double-tap to retry sound.";
                fill = AMBER_FILL;
                border = AMBER_FILL;
                textColor = Color.WHITE;
                enabled = true;
                break;
            case PluggedInNativeBridge.SOUND_STATE_AWAITING_HOST:
            case PluggedInNativeBridge.SOUND_STATE_WAITING:
                label = "Audio Wait";
                description = "Waiting for host audio. Double-tap to cancel sound request.";
                fill = AMBER_FILL;
                border = AMBER_FILL;
                textColor = Color.WHITE;
                enabled = true;
                break;
            case PluggedInNativeBridge.SOUND_STATE_RECEIVING:
                label = "Audio On";
                description = "Sound live. Double-tap to mute sound.";
                fill = GREEN_FILL;
                border = GREEN_FILL;
                textColor = Color.WHITE;
                enabled = true;
                break;
            case PluggedInNativeBridge.SOUND_STATE_OUTPUT_FAILED:
                label = "Audio Failed";
                description = "Sound unavailable: audio output failed.";
                fill = RED_FILL;
                border = RED_TEXT;
                textColor = RED_LIGHT;
                enabled = false;
                break;
            case PluggedInNativeBridge.SOUND_STATE_CAPTURE_FAILED:
                label = "Audio Failed";
                description = "Sound unavailable: host audio capture failed.";
                fill = RED_FILL;
                border = RED_TEXT;
                textColor = RED_LIGHT;
                enabled = false;
                break;
            case PluggedInNativeBridge.SOUND_STATE_INTERRUPTED:
                label = "Audio Wait";
                description = "Sound interrupted.";
                fill = AMBER_FILL;
                border = AMBER_FILL;
                textColor = Color.WHITE;
                enabled = false;
                break;
            case PluggedInNativeBridge.SOUND_STATE_STOPPED:
                label = "Audio Off";
                description = "Sound stopped.";
                fill = SLATE_FILL;
                border = SLATE_BORDER;
                textColor = Color.GRAY;
                enabled = false;
                break;
            case PluggedInNativeBridge.SOUND_STATE_UNAVAILABLE:
            default:
                label = "Audio N/A";
                description = "Sound unavailable.";
                fill = SLATE_FILL;
                border = SLATE_BORDER;
                textColor = Color.GRAY;
                enabled = false;
                break;
        }
        soundButton.setText(label);
        stylePillButton(soundButton, fill, border, textColor);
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
        final int fill;
        final int border;
        final int textColor;
        final boolean enabled;
        switch (state) {
            case PluggedInNativeBridge.MIC_STATE_OFF:
                label = "Mic Off";
                desc = "Microphone off. Double-tap to enable.";
                fill = SLATE_FILL;
                border = SLATE_BORDER;
                textColor = TEXT_LIGHT;
                enabled = true;
                break;
            case PluggedInNativeBridge.MIC_STATE_MUTED:
                label = "Mic Off";
                desc = "Microphone muted. Double-tap to unmute.";
                fill = SLATE_FILL;
                border = SLATE_BORDER;
                textColor = TEXT_LIGHT;
                enabled = true;
                break;
            case PluggedInNativeBridge.MIC_STATE_AWAITING_HOST:
                label = "Mic Wait";
                desc = "Microphone waiting for host. Double-tap to turn off.";
                fill = AMBER_FILL;
                border = AMBER_FILL;
                textColor = Color.WHITE;
                enabled = true;
                break;
            case PluggedInNativeBridge.MIC_STATE_LIVE:
                label = "Mic Live";
                desc = "Microphone live. Double-tap to turn off.";
                fill = GREEN_FILL;
                border = GREEN_FILL;
                textColor = Color.WHITE;
                enabled = true;
                break;
            case PluggedInNativeBridge.MIC_STATE_CAPTURE_FAILED:
                label = "Mic Failed";
                desc = "Microphone capture failed. Reconnect the session to retry.";
                fill = RED_FILL;
                border = RED_TEXT;
                textColor = RED_LIGHT;
                enabled = false;
                clearInfoToast();
                setMediaNotice("Microphone capture failed. Reconnect the session to retry.");
                break;
            case PluggedInNativeBridge.MIC_STATE_UNAVAILABLE:
            default:
                label = "Mic N/A";
                desc = "Microphone unavailable.";
                fill = SLATE_FILL;
                border = SLATE_BORDER;
                textColor = Color.GRAY;
                enabled = false;
                break;
        }
        micButton.setText(label);
        stylePillButton(micButton, fill, border, textColor);
        micButton.setContentDescription(desc);
        micButton.setEnabled(enabled);
        micButton.setAlpha(enabled ? 1.0f : 0.6f);
    }

    private void updateCameraControl() {
        if (cameraButton == null || session == null) {
            return;
        }
        // Reconcile hardware capture on every poll even when the state enum has not changed.
        reconcileCameraCapture();
        int state = session.getCameraState();
        if (state == lastCameraState) {
            return;
        }
        int prevState = lastCameraState;
        lastCameraState = state;
        if (state == PluggedInNativeBridge.CAMERA_STATE_LIVE
                && prevState == PluggedInNativeBridge.CAMERA_STATE_AWAITING_HOST) {
            showInfoToast("Phone camera live");
        }
        final String label;
        final String desc;
        final int fill;
        final int border;
        final int textColor;
        final boolean enabled;
        switch (state) {
            case PluggedInNativeBridge.CAMERA_STATE_OFF:
                label = "Cam Off";
                desc = "Camera off. Double-tap to enable.";
                fill = SLATE_FILL;
                border = SLATE_BORDER;
                textColor = TEXT_LIGHT;
                enabled = true;
                break;
            case PluggedInNativeBridge.CAMERA_STATE_MUTED:
                label = "Cam Off";
                desc = "Camera muted. Double-tap to enable.";
                fill = SLATE_FILL;
                border = SLATE_BORDER;
                textColor = TEXT_LIGHT;
                enabled = true;
                break;
            case PluggedInNativeBridge.CAMERA_STATE_AWAITING_HOST:
                label = "Cam Wait";
                desc = "Camera waiting for host. Double-tap to turn off.";
                fill = AMBER_FILL;
                border = AMBER_FILL;
                textColor = Color.WHITE;
                enabled = true;
                break;
            case PluggedInNativeBridge.CAMERA_STATE_LIVE:
                label = "Cam Live";
                desc = "Camera live. Double-tap to turn off.";
                fill = GREEN_FILL;
                border = GREEN_FILL;
                textColor = Color.WHITE;
                enabled = true;
                break;
            case PluggedInNativeBridge.CAMERA_STATE_CAPTURE_FAILED:
                label = "Cam Failed";
                desc = "Camera capture failed. Reconnect the session to retry.";
                fill = RED_FILL;
                border = RED_TEXT;
                textColor = RED_LIGHT;
                enabled = false;
                clearInfoToast();
                setMediaNotice("Camera capture failed. Reconnect the session to retry.");
                break;
            case PluggedInNativeBridge.CAMERA_STATE_UNAVAILABLE:
            default:
                label = "Cam N/A";
                desc = "Camera unavailable.";
                fill = SLATE_FILL;
                border = SLATE_BORDER;
                textColor = Color.GRAY;
                enabled = false;
                break;
        }
        cameraButton.setText(label);
        stylePillButton(cameraButton, fill, border, textColor);
        cameraButton.setContentDescription(desc);
        cameraButton.setEnabled(enabled);
        cameraButton.setAlpha(enabled ? 1.0f : 0.6f);
    }

    private void updateFlipControl() {
        if (flipButton == null || session == null) {
            return;
        }
        int camState = session.getCameraState();
        boolean showFlip = camState == PluggedInNativeBridge.CAMERA_STATE_LIVE
                || camState == PluggedInNativeBridge.CAMERA_STATE_AWAITING_HOST;
        flipButton.setVisibility(showFlip ? View.VISIBLE : View.GONE);

        boolean running = session.isRunning();
        boolean enabled = running && showFlip;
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
            flipButton.setText("Flip · " + name);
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
                label = "Fast";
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
            setStatus("● Export failed: " + e.getMessage(), RED_TEXT);
        }
    }

    private void setStatus(String text, int color) {
        if (text.contentEquals(statusPill.getText())) {
            return;
        }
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

    private void clearInfoToast() {
        main.removeCallbacks(dismissInfoToast);
        if (infoToastPill != null) {
            infoToastPill.setText("");
            infoToastPill.setVisibility(View.GONE);
        }
    }

    private void notifyTextCommitRejected() {
        long now = SystemClock.uptimeMillis();
        if (lastTextCommitRejectedToastMs != 0L
                && now - lastTextCommitRejectedToastMs < TEXT_COMMIT_REJECTED_THROTTLE_MS) {
            return;
        }
        lastTextCommitRejectedToastMs = now;
        showInfoToast("Couldn't send text (queue full or paste too large)");
    }

    private void showInfoToast(String text) {
        if (infoToastPill == null || text == null || text.isEmpty()) {
            return;
        }
        main.removeCallbacks(dismissInfoToast);
        infoToastPill.setText(text);
        infoToastPill.setVisibility(View.VISIBLE);
        main.postDelayed(dismissInfoToast, INFO_TOAST_MS);
    }

    private TextView overlayPill(String text, int color) {
        TextView tv = new TextView(this);
        tv.setText(text);
        tv.setTextColor(color);
        tv.setTextSize(12f);
        tv.setBackground(roundedDrawable(PILL_BG, SLATE_BORDER, 16));
        int h = Math.round(10 * density);
        int v = Math.round(5 * density);
        tv.setPadding(h, v, h, v);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        tv.setLayoutParams(lp);
        return tv;
    }

    private Button pillButton(String text, View.OnClickListener onClick, String helpText) {
        Button b = new Button(this);
        b.setText(text);
        b.setAllCaps(false);
        b.setTextSize(13f);
        b.setTextColor(TEXT_LIGHT);
        int minTouch = Math.round(48 * density);
        int padH = Math.round(12 * density);
        int marginH = Math.round(3 * density);
        b.setMinHeight(minTouch);
        b.setMinimumHeight(minTouch);
        b.setMinWidth(minTouch);
        b.setMinimumWidth(minTouch);
        b.setPadding(padH, 0, padH, 0);
        stylePillButton(b, SLATE_FILL, SLATE_BORDER, TEXT_LIGHT);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, minTouch);
        lp.setMarginStart(marginH);
        lp.setMarginEnd(marginH);
        b.setLayoutParams(lp);
        b.setOnClickListener(onClick);
        if (helpText != null) {
            b.setOnLongClickListener(v -> {
                showInfoToast(helpText);
                return true;
            });
        }
        return b;
    }

    private void stylePillButton(Button b, int fill, int stroke, int textColor) {
        b.setBackground(roundedDrawable(fill, stroke, 18));
        b.setTextColor(textColor);
    }

    private GradientDrawable roundedDrawable(int fill, int stroke, int radiusDp) {
        GradientDrawable d = new GradientDrawable();
        d.setColor(fill);
        d.setCornerRadius(radiusDp * density);
        d.setStroke(Math.max(1, Math.round(density)), stroke);
        return d;
    }
}
