package dev.fairlycertain.somewhere;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.content.res.ColorStateList;
import android.graphics.Color;
import android.graphics.Insets;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.widget.Button;
import android.widget.EditText;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.ScrollView;
import android.widget.Switch;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

import uniffi.sw_client_remote.RemoteSomewhereController;

/**
 * Somewhere for Android home screen: {@code sw://pair?...} QR scan / deep-link / paste pairing
 * redeemed by {@code RemoteSomewhereController.redeemPairUri}, multi-host direct failover
 * (direct HTTPS or iroh WAN), seats and federated peers with request-access flow, running
 * {@code machines} workspaces, the Auto / Display / Virtual source selector, and Emergency Seat
 * Lockdown.
 */
public final class MainActivity extends Activity {
    static final String EXTRA_TARGET_DAEMON = "target_daemon";
    static final String EXTRA_TARGET_SEAT = "target_seat";
    static final String EXTRA_TITLE = "title";
    static final String EXTRA_SOURCE_MODE = "source_mode";
    static final String EXTRA_INTERACTIVE = "interactive";

    private static final int REQ_SCAN_QR = 4301;

    private static final int BG_ROOT = Color.rgb(10, 14, 21);        // #0A0E15
    private static final int BG_CARD = Color.rgb(20, 27, 38);        // #141B26
    private static final int BG_INPUT = Color.rgb(15, 23, 42);       // #0F172A
    private static final int BG_SECONDARY = Color.rgb(30, 41, 59);   // #1E293B
    private static final int BG_LOCKDOWN = Color.rgb(127, 29, 29);   // #7F1D1D
    private static final int BORDER_CARD = Color.rgb(38, 50, 68);    // #263244
    private static final int BORDER_BTN = Color.rgb(51, 65, 85);     // #334155
    private static final int TEXT_PRIMARY = Color.rgb(244, 247, 251);// #F4F7FB
    private static final int TEXT_SECONDARY = Color.rgb(148, 163, 184); // #94A3B8
    private static final int TEXT_HINT = Color.rgb(100, 116, 139);   // #64748B
    private static final int ACCENT = Color.rgb(255, 90, 54);        // #FF5A36
    private static final int GREEN = Color.rgb(34, 197, 94);
    private static final int RED = Color.rgb(239, 68, 68);
    private static final int RED_LIGHT = Color.rgb(254, 226, 226);
    private static final int AMBER = Color.rgb(245, 158, 11);

    private SomewhereRemote remote;
    private String remoteError;

    private LinearLayout hostBox;
    private LinearLayout seatsList;
    private EditText pairInput;
    private Button scanBtn;
    private Button pasteBtn;
    private Button pairBtn;
    private TextView pairStatus;
    private TextView routeStatus;
    private TextView statusLine;
    private RadioGroup sourceGroup;
    private Switch interactiveSwitch;
    private PairUri pendingPair;
    private final SomewhereRemote.PairingListener pairingListener =
            (inFlight, daemon, completedOutcome) -> onPairingStateChanged(inFlight, daemon, completedOutcome);

    private boolean isPairingInFlight() {
        return remote != null && remote.isPairingInFlight();
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        getWindow().setStatusBarColor(BG_ROOT);
        getWindow().setNavigationBarColor(BG_ROOT);
        try {
            remote = SomewhereRemote.get(this);
        } catch (Throwable e) {
            remoteError = SomewhereRemote.describe(e);
        }
        setContentView(buildLayout());
        handleIntent(getIntent());
    }

    @Override
    protected void onStart() {
        super.onStart();
        if (remote != null) {
            remote.setPairingListener(pairingListener);
        }
    }

    @Override
    protected void onStop() {
        if (remote != null) {
            remote.setPairingListener(null);
        }
        super.onStop();
    }

    @Override
    protected void onResume() {
        super.onResume();
        renderHost();
        if (!isPairingInFlight()) {
            refresh(false);
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        handleIntent(intent);
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (isPairingInFlight()) {
            return;
        }
        if (requestCode == REQ_SCAN_QR && resultCode == RESULT_OK && data != null) {
            String scanned = data.getStringExtra(QrScannerActivity.EXTRA_SCANNED_URI);
            if (scanned != null && !scanned.isEmpty()) {
                pairInput.setText(scanned);
                checkPairLink();
                if (pendingPair != null) {
                    redeemPair();
                }
            }
        }
    }

    private void handleIntent(Intent intent) {
        if (isPairingInFlight() || intent == null) {
            return;
        }
        Uri data = intent.getData();
        if (data != null && "sw".equals(data.getScheme())
                && (data.getHost() == null || "pair".equals(data.getHost()))) {
            pairInput.setText(data.toString());
            checkPairLink();
        }
    }

    private View buildLayout() {
        final int pad = dp(16);
        final int cardGap = dp(14);

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(BG_ROOT);
        root.setPadding(pad, pad, pad, pad);

        // Header with official brand mark + title.
        LinearLayout header = row();
        header.setGravity(Gravity.CENTER_VERTICAL);
        ImageView logo = new ImageView(this);
        logo.setImageResource(R.drawable.ic_somewhere_mark);
        logo.setContentDescription("Somewhere logo");
        LinearLayout.LayoutParams logoLp = new LinearLayout.LayoutParams(dp(28), dp(28));
        logoLp.setMarginEnd(dp(10));
        header.addView(logo, logoLp);

        TextView title = new TextView(this);
        title.setText("Somewhere");
        title.setTextColor(TEXT_PRIMARY);
        title.setTextSize(26f);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        header.addView(title);
        root.addView(header);

        TextView build = new TextView(this);
        build.setText("v" + BuildConfig.VERSION_NAME + " (" + BuildConfig.VERSION_CODE
                + ", " + BuildConfig.SW_BUILD_SHA + ") · "
                + (remote == null ? "no controller (" + remoteError + ")" : remote.controllerSummary()));
        build.setTextColor(TEXT_SECONDARY);
        build.setTextSize(12f);
        LinearLayout.LayoutParams buildLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        buildLp.topMargin = dp(4);
        buildLp.bottomMargin = dp(16);
        root.addView(build, buildLp);

        // Card 1: Pair this device.
        LinearLayout pairCard = card();
        pairCard.addView(cardTitle("Pair this device"));
        TextView hint = new TextView(this);
        hint.setText("Open Somewhere Desktop → Devices → Pair a device, then tap Scan QR or paste the link.");
        hint.setTextColor(TEXT_SECONDARY);
        hint.setTextSize(13f);
        hint.setLineSpacing(dp(2), 1.0f);
        LinearLayout.LayoutParams hintLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        hintLp.topMargin = dp(6);
        hintLp.bottomMargin = dp(10);
        pairCard.addView(hint, hintLp);

        pairInput = new EditText(this);
        pairInput.setHint("sw://pair?daemon=…&token=…");
        pairInput.setTextColor(TEXT_PRIMARY);
        pairInput.setHintTextColor(TEXT_HINT);
        pairInput.setTextSize(13f);
        pairInput.setTypeface(Typeface.MONOSPACE);
        pairInput.setSingleLine(false);
        pairInput.setMaxLines(3);
        pairInput.setMinHeight(dp(48));
        pairInput.setPadding(dp(12), dp(10), dp(12), dp(10));
        GradientDrawable inputBg = roundedRect(BG_INPUT, BORDER_BTN, 12);
        pairInput.setBackground(inputBg);
        LinearLayout.LayoutParams inputLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        inputLp.bottomMargin = dp(10);
        pairCard.addView(pairInput, inputLp);

        LinearLayout pairRow = row();
        scanBtn = accentButton("Scan QR", v -> openQrScanner());
        LinearLayout.LayoutParams scanLp = new LinearLayout.LayoutParams(
                0, ViewGroup.LayoutParams.WRAP_CONTENT, 1.35f);
        scanLp.setMarginEnd(dp(8));
        pairRow.addView(scanBtn, scanLp);

        pasteBtn = secondaryButton("Paste", v -> pasteLink());
        LinearLayout.LayoutParams pasteLp = new LinearLayout.LayoutParams(
                0, ViewGroup.LayoutParams.WRAP_CONTENT, 0.9f);
        pasteLp.setMarginEnd(dp(8));
        pairRow.addView(pasteBtn, pasteLp);

        pairBtn = secondaryButton("Pair", v -> redeemPair());
        LinearLayout.LayoutParams pairLp = new LinearLayout.LayoutParams(
                0, ViewGroup.LayoutParams.WRAP_CONTENT, 0.85f);
        pairRow.addView(pairBtn, pairLp);
        pairCard.addView(pairRow);

        pairStatus = new TextView(this);
        pairStatus.setTextSize(13f);
        pairStatus.setVisibility(View.GONE);
        LinearLayout.LayoutParams psLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        psLp.topMargin = dp(8);
        pairCard.addView(pairStatus, psLp);
        addCard(root, pairCard, cardGap);

        // Card 2: Host.
        LinearLayout hostCard = card();
        hostCard.addView(cardTitle("Host"));
        hostBox = new LinearLayout(this);
        hostBox.setOrientation(LinearLayout.VERTICAL);
        LinearLayout.LayoutParams hbLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        hbLp.topMargin = dp(8);
        hostCard.addView(hostBox, hbLp);
        routeStatus = new TextView(this);
        routeStatus.setTextSize(13f);
        LinearLayout.LayoutParams rsLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        rsLp.topMargin = dp(6);
        hostCard.addView(routeStatus, rsLp);
        addCard(root, hostCard, cardGap);

        // Card 3: New sessions.
        LinearLayout sessionCard = card();
        sessionCard.addView(cardTitle("New sessions"));
        sourceGroup = new RadioGroup(this);
        sourceGroup.setOrientation(RadioGroup.HORIZONTAL);
        String[][] modes = {{"auto", "Auto"}, {"display", "Display"}, {"virtual", "Virtual"}};
        ColorStateList radioTint = radioColors();
        for (String[] mode : modes) {
            RadioButton rb = new RadioButton(this);
            rb.setText(mode[1]);
            rb.setTextColor(TEXT_PRIMARY);
            rb.setButtonTintList(radioTint);
            rb.setTag(mode[0]);
            rb.setId(View.generateViewId());
            rb.setMinHeight(dp(48));
            rb.setPadding(dp(4), 0, dp(12), 0);
            sourceGroup.addView(rb);
            if ("auto".equals(mode[0])) {
                rb.setChecked(true);
            }
        }
        LinearLayout.LayoutParams sgLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        sgLp.topMargin = dp(6);
        sessionCard.addView(sourceGroup, sgLp);

        interactiveSwitch = new Switch(this);
        interactiveSwitch.setText("Interactive control");
        interactiveSwitch.setTextColor(TEXT_PRIMARY);
        interactiveSwitch.setMinHeight(dp(48));
        interactiveSwitch.setChecked(true);
        interactiveSwitch.setThumbTintList(new ColorStateList(
                new int[][]{new int[]{android.R.attr.state_checked}, new int[]{}},
                new int[]{ACCENT, TEXT_SECONDARY}));
        interactiveSwitch.setTrackTintList(new ColorStateList(
                new int[][]{new int[]{android.R.attr.state_checked}, new int[]{}},
                new int[]{Color.argb(140, 255, 90, 54), BORDER_BTN}));
        sessionCard.addView(interactiveSwitch);
        addCard(root, sessionCard, cardGap);

        // Card 4: Seats & workspaces.
        LinearLayout seatsCard = card();
        seatsCard.addView(cardTitle("Seats & workspaces"));
        seatsList = new LinearLayout(this);
        seatsList.setOrientation(LinearLayout.VERTICAL);
        LinearLayout.LayoutParams slLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        slLp.topMargin = dp(8);
        slLp.bottomMargin = dp(8);
        seatsCard.addView(seatsList, slLp);
        seatsCard.addView(secondaryButton("Refresh", v -> refresh(false, true)));
        addCard(root, seatsCard, cardGap);

        // Emergency Seat Lockdown.
        Button lockdown = dangerButton("Emergency Seat Lockdown", v -> confirmLockdown());
        LinearLayout.LayoutParams lockLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        lockLp.bottomMargin = dp(8);
        root.addView(lockdown, lockLp);

        statusLine = new TextView(this);
        statusLine.setTextColor(TEXT_SECONDARY);
        statusLine.setTextSize(13f);
        root.addView(statusLine);

        ScrollView scroll = new ScrollView(this);
        scroll.setBackgroundColor(BG_ROOT);
        scroll.setFillViewport(true);
        scroll.addView(root);

        scroll.setOnApplyWindowInsetsListener((v, insets) -> {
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
            root.setPadding(pad + left, pad + top, pad + right, pad + bottom);
            return insets;
        });
        scroll.requestApplyInsets();
        return scroll;
    }

    private void openQrScanner() {
        if (isPairingInFlight()) {
            return;
        }
        startActivityForResult(new Intent(this, QrScannerActivity.class), REQ_SCAN_QR);
    }

    private void renderHost() {
        hostBox.removeAllViews();
        List<PairUri> hosts = remote == null ? Collections.emptyList() : remote.savedHosts();
        if (hosts.isEmpty()) {
            TextView none = new TextView(this);
            none.setText("Not paired yet.");
            none.setTextColor(TEXT_SECONDARY);
            none.setTextSize(14f);
            hostBox.addView(none);
            return;
        }

        PairUri primary = hosts.get(0);
        PairUri active = remote.connectedHost();
        if (active == null) {
            active = primary;
        }

        if (remote.isUsingFailover()) {
            TextView failoverBadge = new TextView(this);
            failoverBadge.setText("Failover active · connected to " + active.label()
                    + " (primary " + primary.label() + " unavailable)");
            failoverBadge.setTextColor(AMBER);
            failoverBadge.setTextSize(13f);
            failoverBadge.setTypeface(Typeface.DEFAULT_BOLD);
            LinearLayout.LayoutParams fbLp = new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            fbLp.bottomMargin = dp(4);
            hostBox.addView(failoverBadge, fbLp);
        }

        TextView daemon = new TextView(this);
        daemon.setTextColor(TEXT_PRIMARY);
        daemon.setTextSize(14f);
        daemon.setLineSpacing(dp(2), 1.0f);
        String headerLine = active.displayName != null
                ? active.displayName + " (" + active.daemon + ")"
                : "Daemon " + active.daemon;
        daemon.setText(headerLine
                + (active.addrs.isEmpty() ? "" : "\nDirect: " + String.join(", ", active.addrs))
                + (active.iroh == null ? "" : "\nIroh: "
                        + active.iroh.substring(0, Math.min(16, active.iroh.length())) + "…")
                + (active.relays.isEmpty() ? "" : "\nRelays: " + String.join(", ", active.relays)));
        hostBox.addView(daemon);

        if (hosts.size() > 1) {
            List<String> labels = new ArrayList<>(hosts.size());
            for (PairUri h : hosts) {
                labels.add(h.label());
            }
            TextView failoverLine = new TextView(this);
            failoverLine.setText("Direct failover hosts: " + String.join(", ", labels)
                    + " (auto-connects if primary sleeps)");
            failoverLine.setTextColor(TEXT_SECONDARY);
            failoverLine.setTextSize(12f);
            LinearLayout.LayoutParams flLp = new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            flLp.topMargin = dp(6);
            hostBox.addView(failoverLine, flLp);
        }

        RadioGroup route = new RadioGroup(this);
        route.setOrientation(RadioGroup.HORIZONTAL);
        ColorStateList radioTint = radioColors();
        RadioButton auto = new RadioButton(this);
        auto.setText("Direct, then Iroh");
        auto.setTextColor(TEXT_PRIMARY);
        auto.setButtonTintList(radioTint);
        auto.setMinHeight(dp(48));
        auto.setPadding(dp(4), 0, dp(12), 0);
        auto.setId(View.generateViewId());
        RadioButton iroh = new RadioButton(this);
        iroh.setText("Iroh WAN only");
        iroh.setTextColor(TEXT_PRIMARY);
        iroh.setButtonTintList(radioTint);
        iroh.setMinHeight(dp(48));
        iroh.setPadding(dp(4), 0, dp(8), 0);
        iroh.setId(View.generateViewId());
        route.addView(auto);
        route.addView(iroh);
        (remote.irohOnly() ? iroh : auto).setChecked(true);
        route.setOnCheckedChangeListener((g, id) -> {
            remote.setIrohOnly(id == iroh.getId());
            refresh(true);
        });
        LinearLayout.LayoutParams routeLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        routeLp.topMargin = dp(6);
        routeLp.bottomMargin = dp(6);
        hostBox.addView(route, routeLp);

        LinearLayout actions = row();
        Button reconnectBtn = secondaryButton("Reconnect", v -> refresh(true));
        LinearLayout.LayoutParams recLp = new LinearLayout.LayoutParams(
                0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
        recLp.setMarginEnd(dp(8));
        actions.addView(reconnectBtn, recLp);

        Button forgetBtn = secondaryButton(hosts.size() > 1 ? "Forget host…" : "Forget host",
                v -> confirmForgetHosts(hosts));
        LinearLayout.LayoutParams forgetLp = new LinearLayout.LayoutParams(
                0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
        actions.addView(forgetBtn, forgetLp);
        hostBox.addView(actions);
    }

    private void confirmForgetHosts(List<PairUri> hosts) {
        if (remote == null || hosts.isEmpty()) {
            return;
        }
        if (hosts.size() == 1) {
            remote.forgetAllHosts();
            clearSessionUi();
            renderHost();
            return;
        }
        String[] choices = new String[hosts.size() + 1];
        for (int i = 0; i < hosts.size(); i++) {
            PairUri h = hosts.get(i);
            choices[i] = "Forget " + h.label() + (i == 0 ? " (primary)" : "");
        }
        choices[hosts.size()] = "Forget all hosts";
        new AlertDialog.Builder(this)
                .setTitle("Forget saved host")
                .setItems(choices, (dialog, which) -> {
                    if (which == hosts.size()) {
                        remote.forgetAllHosts();
                        clearSessionUi();
                        renderHost();
                    } else if (which >= 0 && which < hosts.size()) {
                        String target = hosts.get(which).daemon;
                        remote.forgetHost(target);
                        clearSessionUi();
                        renderHost();
                        if (remote.pairedHost() != null) {
                            refresh(true);
                        }
                    }
                })
                .setNegativeButton("Cancel", null)
                .show();
    }

    private void clearSessionUi() {
        if (seatsList != null) {
            seatsList.removeAllViews();
        }
        if (routeStatus != null) {
            routeStatus.setText("");
        }
    }

    private String selectedSourceMode() {
        View checked = sourceGroup.findViewById(sourceGroup.getCheckedRadioButtonId());
        return checked == null ? "auto" : (String) checked.getTag();
    }

    private void pasteLink() {
        if (isPairingInFlight()) {
            return;
        }
        ClipboardManager cm = getSystemService(ClipboardManager.class);
        ClipData clip = cm == null ? null : cm.getPrimaryClip();
        if (clip != null && clip.getItemCount() > 0) {
            pairInput.setText(clip.getItemAt(0).coerceToText(this));
            checkPairLink();
        }
    }

    private void checkPairLink() {
        try {
            pendingPair = PairUri.parse(pairInput.getText().toString());
            setPairStatus("Host " + pendingPair.daemon
                    + (pendingPair.tlsPin == null ? "" : " · TLS pin " + pendingPair.tlsPin.substring(0, 12) + "…")
                    + (pendingPair.addrs.isEmpty() ? "" : " · " + String.join(", ", pendingPair.addrs))
                    + (pendingPair.iroh == null ? "" : " · iroh"), GREEN);
        } catch (PairUri.InvalidPairUri e) {
            pendingPair = null;
            setPairStatus(e.getMessage(), RED);
        }
    }

    private void setPairStatus(String text, int color) {
        pairStatus.setText(text);
        pairStatus.setTextColor(color);
        pairStatus.setVisibility(text == null || text.isEmpty() ? View.GONE : View.VISIBLE);
    }

    private void applyPairingUiEnabled(boolean inFlight) {
        boolean enabled = !inFlight;
        if (pairInput != null) {
            pairInput.setEnabled(enabled);
        }
        if (scanBtn != null) {
            scanBtn.setEnabled(enabled);
            scanBtn.setAlpha(enabled ? 1.0f : 0.45f);
        }
        if (pasteBtn != null) {
            pasteBtn.setEnabled(enabled);
            pasteBtn.setAlpha(enabled ? 1.0f : 0.45f);
        }
        if (pairBtn != null) {
            pairBtn.setEnabled(enabled);
            pairBtn.setAlpha(enabled ? 1.0f : 0.45f);
        }
    }

    private void onPairingStateChanged(
            boolean inFlight,
            String daemon,
            SomewhereRemote.PairOutcome outcome) {
        if (isFinishing() || isDestroyed()) {
            return;
        }
        applyPairingUiEnabled(inFlight);
        if (inFlight) {
            clearSessionUi();
            String target = daemon == null ? "host" : daemon;
            setPairStatus("Pairing with " + target + "…", AMBER);
            return;
        }
        if (outcome == null) {
            return;
        }
        if (outcome.error != null) {
            setPairStatus("Pairing failed: " + SomewhereRemote.describe(outcome.error), RED);
            if (remote != null && remote.pairedHost() != null) {
                routeStatus.setTextColor(AMBER);
                routeStatus.setText("Disconnected · tap Refresh to reconnect");
            }
            return;
        }
        setPairStatus("Paired with " + outcome.daemon, GREEN);
        pairInput.setText("");
        pendingPair = null;
        renderHost();
        refresh(true);
    }

    private void redeemPair() {
        if (isPairingInFlight()) {
            return;
        }
        checkPairLink();
        final PairUri uri = pendingPair;
        if (uri == null || remote == null) {
            return;
        }
        clearSessionUi();
        final String label = "Somewhere on " + Build.MANUFACTURER + " " + Build.MODEL;
        remote.startPairing(uri, label);
    }

    /** Connect (when needed or {@code reconnect}), then load seats and machines. */
    private void refresh(boolean reconnect) {
        refresh(reconnect, reconnect);
    }

    private static Object[] fetchSeatsAndMachines(
            RemoteSomewhereController c,
            boolean forceSeatsRefresh) throws Exception {
        String seatsJson = forceSeatsRefresh ? c.listSeatsRefreshJson() : c.listSeatsJson();
        SeatsModel.Snapshot seats = SeatsModel.parseSeats(seatsJson);
        List<SeatsModel.Machine> machines;
        try {
            machines = SeatsModel.parseMachines(c.listMachinesJson());
        } catch (Exception e) {
            if (SomewhereRemote.isTransportFailure(e)) {
                throw e;
            }
            machines = new ArrayList<>();
        }
        return new Object[] {seats, machines};
    }

    private void refresh(boolean reconnect, boolean forceSeatsRefresh) {
        if (remote == null || remote.pairedHost() == null) {
            return;
        }
        final long gen = reconnect ? remote.bumpSessionGeneration() : remote.sessionGeneration();
        routeStatus.setTextColor(AMBER);
        routeStatus.setText("Connecting…");
        remote.submit(c -> {
            if (gen != remote.sessionGeneration()) {
                return null;
            }
            boolean hadActiveLink = false;
            if (reconnect) {
                if (remote.connectBlocking(c, gen) == null) {
                    return null;
                }
            } else {
                hadActiveLink = remote.hasActiveLink(c);
                remote.ensureConnected(c, gen);
                if (gen != remote.sessionGeneration()) {
                    return null;
                }
            }
            Object[] fetched;
            try {
                fetched = fetchSeatsAndMachines(c, forceSeatsRefresh);
            } catch (Exception firstErr) {
                if (!reconnect && hadActiveLink && SomewhereRemote.isTransportFailure(firstErr)) {
                    if (gen != remote.sessionGeneration()) {
                        return null;
                    }
                    if (remote.connectBlocking(c, gen) == null) {
                        return null;
                    }
                    fetched = fetchSeatsAndMachines(c, true);
                } else {
                    throw firstErr;
                }
            }
            if (gen != remote.sessionGeneration()) {
                return null;
            }
            SeatsModel.Snapshot seats = (SeatsModel.Snapshot) fetched[0];
            if (!remote.mergeDiscoveredHosts(seats, gen)) {
                return null;
            }
            return fetched;
        }, (result, error) -> {
            if (isFinishing() || isDestroyed() || gen != remote.sessionGeneration()) {
                return;
            }
            if (error != null) {
                routeStatus.setTextColor(RED);
                routeStatus.setText(SomewhereRemote.describe(error));
                return;
            }
            if (result == null) {
                return;
            }
            SeatsModel.Snapshot snapshot = (SeatsModel.Snapshot) result[0];
            @SuppressWarnings("unchecked")
            List<SeatsModel.Machine> machines = (List<SeatsModel.Machine>) result[1];
            for (SeatsModel.Seat seat : snapshot.seats) {
                if (Boolean.TRUE.equals(seat.callerGranted)) {
                    remote.clearAccessRequestState(seat.daemon);
                }
            }
            renderHost();
            routeStatus.setTextColor(remote.isUsingFailover() ? AMBER : GREEN);
            routeStatus.setText("Connected · " + remote.routeLabel());
            renderSeats(snapshot, machines);
        });
    }

    private void renderSeats(SeatsModel.Snapshot snapshot, List<SeatsModel.Machine> machines) {
        seatsList.removeAllViews();
        PairUri host = remote.pairedHost();
        Set<String> known = new HashSet<>();
        for (SeatsModel.Seat s : snapshot.seats) {
            known.add(s.daemon);
        }
        if (snapshot.seats.isEmpty()) {
            TextView empty = new TextView(this);
            empty.setText("No seats reported yet.");
            empty.setTextColor(TEXT_SECONDARY);
            empty.setTextSize(14f);
            seatsList.addView(empty);
        }
        for (SeatsModel.Seat seat : snapshot.seats) {
            String daemon = seat.isSelf && remote.connectedDaemon() != null
                    ? remote.connectedDaemon()
                    : (seat.isSelf && host != null ? host.daemon : seat.daemon);
            boolean ungrantedPeer = !seat.isSelf && seat.reachable && Boolean.FALSE.equals(seat.callerGranted);
            String selfLabel = remote.isUsingFailover() ? " (failover host)" : " (connected host)";

            TextView name = new TextView(this);
            name.setTextColor(TEXT_PRIMARY);
            name.setTextSize(16f);
            name.setTypeface(Typeface.DEFAULT_BOLD);
            name.setText(seat.displayName + (seat.isSelf ? selfLabel : "") + " · "
                    + (seat.reachable ? (seat.readiness == null ? "unknown" : seat.readiness) : "unreachable"));
            LinearLayout.LayoutParams nameLp = new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            nameLp.topMargin = dp(4);
            seatsList.addView(name, nameLp);

            if (ungrantedPeer) {
                boolean inFlight = remote.isAccessRequestInFlight(seat.daemon);
                boolean alreadyRequested = remote.isAccessRequestPending(seat.daemon);
                String lastRequestError = remote.accessRequestError(seat.daemon);

                TextView approvalStatus = new TextView(this);
                approvalStatus.setTextSize(12f);
                if (inFlight) {
                    approvalStatus.setTextColor(AMBER);
                    approvalStatus.setText("Requesting access on " + seat.displayName + "…");
                } else if (alreadyRequested) {
                    approvalStatus.setTextColor(AMBER);
                    approvalStatus.setText("Access requested · tap Allow on " + seat.displayName);
                } else if (lastRequestError != null) {
                    approvalStatus.setTextColor(RED);
                    approvalStatus.setText("Access request failed: " + lastRequestError);
                } else {
                    approvalStatus.setTextColor(AMBER);
                    approvalStatus.setText("Needs approval on " + seat.displayName);
                }
                LinearLayout.LayoutParams asLp = new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
                asLp.topMargin = dp(2);
                asLp.bottomMargin = dp(6);
                seatsList.addView(approvalStatus, asLp);

                boolean reqEnabled = !snapshot.lockedDown && !inFlight && !alreadyRequested;
                String btnLabel = inFlight
                        ? "Requesting…"
                        : (alreadyRequested ? "Access requested" : "Request access");
                Button reqBtn = reqEnabled
                        ? accentButton(btnLabel, null)
                        : secondaryButton(btnLabel, null);
                reqBtn.setEnabled(reqEnabled);
                reqBtn.setAlpha(reqEnabled ? 1.0f : 0.45f);
                if (alreadyRequested) {
                    long remainingMs = remote.accessRequestRemainingMs(seat.daemon);
                    if (remainingMs > 0L) {
                        reqBtn.postDelayed(() -> {
                            if (isFinishing() || isDestroyed() || remote == null) {
                                return;
                            }
                            if (!remote.isAccessRequestInFlight(seat.daemon)
                                    && !remote.isAccessRequestPending(seat.daemon)) {
                                boolean canRetry = !snapshot.lockedDown;
                                reqBtn.setEnabled(canRetry);
                                reqBtn.setAlpha(canRetry ? 1.0f : 0.45f);
                                reqBtn.setText("Request access");
                                approvalStatus.setTextColor(AMBER);
                                approvalStatus.setText("Needs approval on " + seat.displayName);
                            }
                        }, remainingMs);
                    }
                }
                reqBtn.setOnClickListener(v -> {
                    boolean started = remote.startPeerAccessRequest(seat.daemon, (outcome, error) -> {
                        if (isFinishing() || isDestroyed()) {
                            return;
                        }
                        if (error != null) {
                            boolean canRetry = !snapshot.lockedDown;
                            reqBtn.setEnabled(canRetry);
                            reqBtn.setAlpha(canRetry ? 1.0f : 0.45f);
                            reqBtn.setText("Request access");
                            approvalStatus.setTextColor(RED);
                            approvalStatus.setText("Access request failed: " + SomewhereRemote.describe(error));
                            return;
                        }
                        if (outcome == null) {
                            return;
                        }
                        if (outcome.isAlreadyGranted()) {
                            approvalStatus.setTextColor(GREEN);
                            approvalStatus.setText("Access granted · refreshing…");
                            refresh(true, true);
                        } else if (outcome.isPending() && remote.isAccessRequestPending(seat.daemon)) {
                            reqBtn.setEnabled(false);
                            reqBtn.setAlpha(0.45f);
                            reqBtn.setText("Access requested");
                            approvalStatus.setTextColor(AMBER);
                            approvalStatus.setText("Access requested · tap Allow on " + seat.displayName);
                            long remainingMs = remote.accessRequestRemainingMs(seat.daemon);
                            if (remainingMs > 0L) {
                                reqBtn.postDelayed(() -> {
                                    if (isFinishing() || isDestroyed() || remote == null) {
                                        return;
                                    }
                                    if (!remote.isAccessRequestInFlight(seat.daemon)
                                            && !remote.isAccessRequestPending(seat.daemon)) {
                                        boolean canRetry = !snapshot.lockedDown;
                                        reqBtn.setEnabled(canRetry);
                                        reqBtn.setAlpha(canRetry ? 1.0f : 0.45f);
                                        reqBtn.setText("Request access");
                                        approvalStatus.setTextColor(AMBER);
                                        approvalStatus.setText("Needs approval on " + seat.displayName);
                                    }
                                }, remainingMs);
                            }
                        } else {
                            boolean canRetry = !snapshot.lockedDown;
                            reqBtn.setEnabled(canRetry);
                            reqBtn.setAlpha(canRetry ? 1.0f : 0.45f);
                            reqBtn.setText("Request access");
                            approvalStatus.setTextColor(AMBER);
                            approvalStatus.setText("Needs approval on " + seat.displayName);
                        }
                    });
                    if (!started) {
                        return;
                    }
                    reqBtn.setEnabled(false);
                    reqBtn.setAlpha(0.6f);
                    reqBtn.setText("Requesting…");
                    approvalStatus.setTextColor(AMBER);
                    approvalStatus.setText("Requesting access on " + seat.displayName + "…");
                });
                LinearLayout.LayoutParams reqLp = new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
                reqLp.bottomMargin = dp(8);
                seatsList.addView(reqBtn, reqLp);
            } else {
                StringBuilder sb = new StringBuilder();
                if (seat.reachable) {
                    for (SeatsModel.Source src : seat.sources) {
                        sb.append(src.mode).append(": ").append(src.readiness)
                                .append(src.tokenPersisted ? " · token kept" : "").append("   ");
                    }
                }
                String subtitle = sb.toString().trim();
                if (!seat.reachable) {
                    subtitle = "Offline / unreachable";
                } else if (seat.directRoute != null
                        && (seat.isSelf || Boolean.TRUE.equals(seat.callerGranted))) {
                    subtitle = subtitle.isEmpty()
                            ? "Direct failover ready"
                            : subtitle + " · direct failover ready";
                }
                if (!subtitle.isEmpty()) {
                    TextView sources = new TextView(this);
                    sources.setTextColor(TEXT_SECONDARY);
                    sources.setTextSize(12f);
                    sources.setText(subtitle);
                    LinearLayout.LayoutParams srcLp = new LinearLayout.LayoutParams(
                            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
                    srcLp.topMargin = dp(2);
                    srcLp.bottomMargin = dp(6);
                    seatsList.addView(sources, srcLp);
                }
                Button view = seat.reachable && !snapshot.lockedDown
                        ? accentButton("View screen", v -> openViewer(daemon, "host", seat.displayName))
                        : secondaryButton("View screen", v -> openViewer(daemon, "host", seat.displayName));
                view.setEnabled(seat.reachable && !snapshot.lockedDown);
                view.setAlpha(view.isEnabled() ? 1.0f : 0.45f);
                LinearLayout.LayoutParams viewLp = new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
                viewLp.bottomMargin = dp(8);
                seatsList.addView(view, viewLp);
            }

            for (SeatsModel.Machine m : machines) {
                boolean mine = m.owner != null && known.contains(m.owner) ? m.owner.equals(seat.daemon) : seat.isSelf;
                if (!mine) {
                    continue;
                }
                String detail = m.name + " · " + m.state
                        + (m.provider == null ? "" : " · " + m.provider)
                        + (m.previewUrl == null ? "" : " · " + m.previewUrl);
                Button ws = secondaryButton(detail, v -> openViewer(daemon, "machine:" + m.name, m.name));
                ws.setEnabled(seat.reachable && "running".equals(m.state) && !snapshot.lockedDown && !ungrantedPeer);
                ws.setAlpha(ws.isEnabled() ? 1.0f : 0.45f);
                LinearLayout.LayoutParams wsLp = new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
                wsLp.bottomMargin = dp(6);
                seatsList.addView(ws, wsLp);
            }
        }
        if (snapshot.lockedDown) {
            TextView locked = new TextView(this);
            locked.setTextColor(RED);
            locked.setTextSize(13f);
            locked.setText("Seats are locked down. Clear it on the host's local socket.");
            seatsList.addView(locked);
        }
    }

    private void openViewer(String daemon, String seat, String title) {
        startActivity(new Intent(this, ScreenViewerActivity.class)
                .putExtra(EXTRA_TARGET_DAEMON, daemon)
                .putExtra(EXTRA_TARGET_SEAT, seat)
                .putExtra(EXTRA_TITLE, title)
                .putExtra(EXTRA_SOURCE_MODE, selectedSourceMode())
                .putExtra(EXTRA_INTERACTIVE, interactiveSwitch.isChecked()));
    }

    private void confirmLockdown() {
        if (remote == null) {
            statusLine.setTextColor(AMBER);
            statusLine.setText("Pair with a host first");
            return;
        }
        PairUri target = remote.connectedHost() != null ? remote.connectedHost() : remote.pairedHost();
        if (target == null) {
            statusLine.setTextColor(AMBER);
            statusLine.setText("Pair with a host first");
            return;
        }
        new AlertDialog.Builder(this)
                .setTitle("Lock down " + target.label() + " (" + target.daemon + ")?")
                .setMessage("This ends every screen session and revokes all unattended access on "
                        + target.daemon + ". Only the host's local socket clears it.")
                .setPositiveButton("Lock down", (d, w) -> lockdown(target.daemon))
                .setNegativeButton("Cancel", null)
                .show();
    }

    private void lockdown(String expectedDaemon) {
        if (remote == null) {
            statusLine.setTextColor(RED);
            statusLine.setText("Lockdown unconfirmed: controller unavailable");
            return;
        }
        statusLine.setTextColor(AMBER);
        statusLine.setText("Lockdown pending on " + expectedDaemon + "…");
        remote.lockdownHost(expectedDaemon, (reply, error) -> {
            if (isFinishing() || isDestroyed()) {
                return;
            }
            if (error != null) {
                statusLine.setTextColor(RED);
                statusLine.setText("Lockdown unconfirmed: " + SomewhereRemote.describe(error));
                return;
            }
            try {
                if (SeatsModel.parseLockdownConfirmed(reply)) {
                    statusLine.setTextColor(GREEN);
                    statusLine.setText("Lockdown confirmed on " + expectedDaemon + ": " + reply);
                    refresh(false, true);
                } else {
                    statusLine.setTextColor(RED);
                    statusLine.setText("Lockdown unconfirmed: host reported locked=false");
                }
            } catch (Exception e) {
                statusLine.setTextColor(RED);
                statusLine.setText("Lockdown unconfirmed: " + e.getMessage());
            }
        });
    }

    private LinearLayout card() {
        LinearLayout c = new LinearLayout(this);
        c.setOrientation(LinearLayout.VERTICAL);
        int p = dp(16);
        c.setPadding(p, p, p, p);
        c.setBackground(roundedRect(BG_CARD, BORDER_CARD, 16));
        return c;
    }

    private void addCard(LinearLayout root, View card, int bottomMargin) {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        lp.bottomMargin = bottomMargin;
        root.addView(card, lp);
    }

    private TextView cardTitle(String text) {
        TextView tv = new TextView(this);
        tv.setText(text);
        tv.setTextColor(TEXT_PRIMARY);
        tv.setTextSize(16f);
        tv.setTypeface(Typeface.DEFAULT_BOLD);
        return tv;
    }

    private LinearLayout row() {
        LinearLayout r = new LinearLayout(this);
        r.setOrientation(LinearLayout.HORIZONTAL);
        return r;
    }

    private Button accentButton(String text, View.OnClickListener onClick) {
        Button b = baseButton(text, onClick);
        b.setTextColor(Color.WHITE);
        b.setTypeface(Typeface.DEFAULT_BOLD);
        b.setBackground(roundedRect(ACCENT, ACCENT, 12));
        return b;
    }

    private Button secondaryButton(String text, View.OnClickListener onClick) {
        Button b = baseButton(text, onClick);
        b.setTextColor(TEXT_PRIMARY);
        b.setBackground(roundedRect(BG_SECONDARY, BORDER_BTN, 12));
        return b;
    }

    private Button dangerButton(String text, View.OnClickListener onClick) {
        Button b = baseButton(text, onClick);
        b.setTextColor(RED_LIGHT);
        b.setTypeface(Typeface.DEFAULT_BOLD);
        b.setBackground(roundedRect(BG_LOCKDOWN, RED, 12));
        return b;
    }

    private Button baseButton(String text, View.OnClickListener onClick) {
        Button b = new Button(this);
        b.setText(text);
        b.setAllCaps(false);
        b.setTextSize(14f);
        int minTouch = dp(48);
        b.setMinHeight(minTouch);
        b.setMinimumHeight(minTouch);
        b.setMinWidth(minTouch);
        b.setMinimumWidth(minTouch);
        b.setPadding(dp(14), dp(8), dp(14), dp(8));
        b.setOnClickListener(onClick);
        return b;
    }

    private GradientDrawable roundedRect(int fill, int stroke, int radiusDp) {
        GradientDrawable d = new GradientDrawable();
        d.setColor(fill);
        d.setCornerRadius(dp(radiusDp));
        d.setStroke(Math.max(1, dp(1)), stroke);
        return d;
    }

    private ColorStateList radioColors() {
        return new ColorStateList(
                new int[][]{new int[]{android.R.attr.state_checked}, new int[]{}},
                new int[]{ACCENT, TEXT_SECONDARY});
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

    private int dp(int v) {
        return Math.round(v * getResources().getDisplayMetrics().density);
    }
}
