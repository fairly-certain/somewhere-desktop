package dev.fairlycertain.somewhere;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.graphics.Color;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.view.View;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.ScrollView;
import android.widget.Switch;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

/**
 * Somewhere for Android home screen: {@code sw://pair?...} deep-link / paste pairing redeemed by
 * {@code RemoteSomewhereController.redeemPairUri}, the paired host's route (direct HTTPS or iroh
 * WAN), its seats and federated peers, running {@code machines} workspaces, the Auto / Display /
 * Virtual source selector, and Emergency Seat Lockdown.
 */
public final class MainActivity extends Activity {
    static final String EXTRA_TARGET_DAEMON = "target_daemon";
    static final String EXTRA_TARGET_SEAT = "target_seat";
    static final String EXTRA_TITLE = "title";
    static final String EXTRA_SOURCE_MODE = "source_mode";
    static final String EXTRA_INTERACTIVE = "interactive";

    private static final int GREEN = Color.rgb(34, 197, 94);
    private static final int RED = Color.rgb(239, 68, 68);
    private static final int AMBER = Color.rgb(245, 158, 11);

    private SomewhereRemote remote;
    private String remoteError;

    private LinearLayout hostBox;
    private LinearLayout seatsList;
    private EditText pairInput;
    private TextView pairStatus;
    private TextView routeStatus;
    private TextView statusLine;
    private RadioGroup sourceGroup;
    private Switch interactiveSwitch;
    private PairUri pendingPair;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        try {
            remote = SomewhereRemote.get(this);
        } catch (Throwable e) {
            remoteError = SomewhereRemote.describe(e);
        }
        setContentView(buildLayout());
        handleIntent(getIntent());
    }

    @Override
    protected void onResume() {
        super.onResume();
        renderHost();
        refresh(false);
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        handleIntent(intent);
    }

    private void handleIntent(Intent intent) {
        Uri data = intent == null ? null : intent.getData();
        if (data != null && "sw".equals(data.getScheme())) {
            pairInput.setText(data.toString());
            checkPairLink();
        }
    }

    private View buildLayout() {
        int pad = dp(16);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(pad, pad, pad, pad);

        TextView title = new TextView(this);
        title.setText("Somewhere");
        title.setTextSize(26f);
        root.addView(title);

        TextView build = new TextView(this);
        build.setText("Somewhere " + BuildConfig.VERSION_NAME + " (" + BuildConfig.VERSION_CODE
                + ", " + BuildConfig.SW_BUILD_SHA + ") · "
                + (remote == null ? "no controller (" + remoteError + ")" : remote.controllerSummary()));
        build.setTextSize(12f);
        root.addView(build);

        root.addView(section("Pair this device"));
        TextView hint = new TextView(this);
        hint.setText("On a machine that can reach the host, run:\n  ssh <host> sw admin seat pair\n"
                + "then open, paste or scan the single-use sw://pair link it prints.");
        hint.setTextSize(13f);
        hint.setTypeface(android.graphics.Typeface.MONOSPACE);
        root.addView(hint);
        pairInput = new EditText(this);
        pairInput.setHint("sw://pair?daemon=…&token=…&tls_pin=…&addrs=…");
        pairInput.setSingleLine(false);
        root.addView(pairInput);
        LinearLayout pairRow = row();
        pairRow.addView(button("Paste", v -> pasteLink()));
        pairRow.addView(button("Check", v -> checkPairLink()));
        pairRow.addView(button("Pair", v -> redeemPair()));
        root.addView(pairRow);
        pairStatus = new TextView(this);
        root.addView(pairStatus);

        root.addView(section("Host"));
        hostBox = new LinearLayout(this);
        hostBox.setOrientation(LinearLayout.VERTICAL);
        root.addView(hostBox);
        routeStatus = new TextView(this);
        root.addView(routeStatus);

        root.addView(section("New sessions"));
        sourceGroup = new RadioGroup(this);
        sourceGroup.setOrientation(RadioGroup.HORIZONTAL);
        String[][] modes = {{"auto", "Auto"}, {"display", "Display"}, {"virtual", "Virtual"}};
        for (String[] mode : modes) {
            RadioButton rb = new RadioButton(this);
            rb.setText(mode[1]);
            rb.setTag(mode[0]);
            rb.setId(View.generateViewId());
            sourceGroup.addView(rb);
            if ("auto".equals(mode[0])) {
                rb.setChecked(true);
            }
        }
        root.addView(sourceGroup);
        interactiveSwitch = new Switch(this);
        interactiveSwitch.setText("Interactive control");
        interactiveSwitch.setChecked(true);
        root.addView(interactiveSwitch);

        root.addView(section("Seats & workspaces"));
        seatsList = new LinearLayout(this);
        seatsList.setOrientation(LinearLayout.VERTICAL);
        root.addView(seatsList);
        root.addView(button("Refresh", v -> refresh(false)));

        Button lockdown = button("Emergency Seat Lockdown", v -> confirmLockdown());
        lockdown.setTextColor(RED);
        root.addView(lockdown);

        statusLine = new TextView(this);
        root.addView(statusLine);

        ScrollView scroll = new ScrollView(this);
        scroll.addView(root);
        return scroll;
    }

    private void renderHost() {
        hostBox.removeAllViews();
        PairUri host = remote == null ? null : remote.pairedHost();
        if (host == null) {
            TextView none = new TextView(this);
            none.setText("Not paired yet.");
            hostBox.addView(none);
            return;
        }
        TextView daemon = new TextView(this);
        daemon.setText("Daemon " + host.daemon
                + (host.addrs.isEmpty() ? "" : "\nDirect: " + String.join(", ", host.addrs))
                + (host.iroh == null ? "" : "\nIroh: " + host.iroh.substring(0, Math.min(16, host.iroh.length())) + "…")
                + (host.relays.isEmpty() ? "" : "\nRelays: " + String.join(", ", host.relays)));
        hostBox.addView(daemon);

        RadioGroup route = new RadioGroup(this);
        route.setOrientation(RadioGroup.HORIZONTAL);
        RadioButton auto = new RadioButton(this);
        auto.setText("Direct, then Iroh");
        auto.setId(View.generateViewId());
        RadioButton iroh = new RadioButton(this);
        iroh.setText("Iroh WAN only");
        iroh.setId(View.generateViewId());
        route.addView(auto);
        route.addView(iroh);
        (remote.irohOnly() ? iroh : auto).setChecked(true);
        route.setOnCheckedChangeListener((g, id) -> {
            remote.setIrohOnly(id == iroh.getId());
            refresh(true);
        });
        hostBox.addView(route);

        LinearLayout actions = row();
        actions.addView(button("Reconnect", v -> refresh(true)));
        actions.addView(button("Forget host", v -> {
            remote.forgetHost();
            seatsList.removeAllViews();
            routeStatus.setText("");
            renderHost();
        }));
        hostBox.addView(actions);
    }

    private String selectedSourceMode() {
        View checked = sourceGroup.findViewById(sourceGroup.getCheckedRadioButtonId());
        return checked == null ? "auto" : (String) checked.getTag();
    }

    private void pasteLink() {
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
            pairStatus.setTextColor(GREEN);
            pairStatus.setText("Host " + pendingPair.daemon
                    + (pendingPair.tlsPin == null ? "" : " · TLS pin " + pendingPair.tlsPin.substring(0, 12) + "…")
                    + (pendingPair.addrs.isEmpty() ? "" : " · " + String.join(", ", pendingPair.addrs))
                    + (pendingPair.iroh == null ? "" : " · iroh"));
        } catch (PairUri.InvalidPairUri e) {
            pendingPair = null;
            pairStatus.setTextColor(RED);
            pairStatus.setText(e.getMessage());
        }
    }

    private void redeemPair() {
        checkPairLink();
        final PairUri uri = pendingPair;
        if (uri == null || remote == null) {
            return;
        }
        final String label = "Somewhere on " + Build.MANUFACTURER + " " + Build.MODEL;
        pairStatus.setTextColor(AMBER);
        pairStatus.setText("Pairing with " + uri.daemon + "…");
        remote.submit(c -> {
            String reply = c.redeemPairUri(uri.raw, label);
            remote.savePairedHost(uri);
            return reply;
        }, (reply, error) -> {
            if (error != null) {
                pairStatus.setTextColor(RED);
                pairStatus.setText("Pairing failed: " + SomewhereRemote.describe(error));
                return;
            }
            pairStatus.setTextColor(GREEN);
            pairStatus.setText("Paired with " + uri.daemon);
            pairInput.setText("");
            pendingPair = null;
            renderHost();
            refresh(true);
        });
    }

    /** Connect (when needed or {@code reconnect}), then load seats and machines. */
    private void refresh(boolean reconnect) {
        if (remote == null || remote.pairedHost() == null) {
            return;
        }
        routeStatus.setTextColor(AMBER);
        routeStatus.setText("Connecting…");
        remote.submit(c -> {
            if (reconnect) {
                remote.connectBlocking(c);
            } else {
                remote.ensureConnected(c);
            }
            SeatsModel.Snapshot seats = SeatsModel.parseSeats(c.listSeatsJson());
            List<SeatsModel.Machine> machines;
            try {
                machines = SeatsModel.parseMachines(c.listMachinesJson());
            } catch (Exception e) {
                machines = new ArrayList<>();
            }
            return new Object[] {seats, machines};
        }, (result, error) -> {
            if (error != null) {
                routeStatus.setTextColor(RED);
                routeStatus.setText(SomewhereRemote.describe(error));
                return;
            }
            routeStatus.setTextColor(GREEN);
            routeStatus.setText("Connected · " + remote.routeLabel());
            @SuppressWarnings("unchecked")
            List<SeatsModel.Machine> machines = (List<SeatsModel.Machine>) result[1];
            renderSeats((SeatsModel.Snapshot) result[0], machines);
        });
    }

    private void renderSeats(SeatsModel.Snapshot snapshot, List<SeatsModel.Machine> machines) {
        seatsList.removeAllViews();
        PairUri host = remote.pairedHost();
        Set<String> known = new HashSet<>();
        for (SeatsModel.Seat s : snapshot.seats) {
            known.add(s.daemon);
        }
        for (SeatsModel.Seat seat : snapshot.seats) {
            String daemon = seat.isSelf && host != null ? host.daemon : seat.daemon;
            TextView name = new TextView(this);
            name.setTextSize(18f);
            name.setText(seat.displayName + (seat.isSelf ? " (paired host)" : "") + " · "
                    + (seat.reachable ? (seat.readiness == null ? "unknown" : seat.readiness) : "unreachable"));
            seatsList.addView(name);
            if (!seat.sources.isEmpty()) {
                StringBuilder sb = new StringBuilder();
                for (SeatsModel.Source src : seat.sources) {
                    sb.append(src.mode).append(": ").append(src.readiness)
                            .append(src.tokenPersisted ? " · token kept" : "").append("   ");
                }
                TextView sources = new TextView(this);
                sources.setText(sb.toString().trim());
                seatsList.addView(sources);
            }
            LinearLayout actions = row();
            Button view = button("View screen", v -> openViewer(daemon, "host", seat.displayName));
            view.setEnabled(seat.reachable && !snapshot.lockedDown);
            actions.addView(view);
            seatsList.addView(actions);
            for (SeatsModel.Machine m : machines) {
                boolean mine = m.owner != null && known.contains(m.owner) ? m.owner.equals(seat.daemon) : seat.isSelf;
                if (!mine) {
                    continue;
                }
                String detail = m.name + " · " + m.state
                        + (m.provider == null ? "" : " · " + m.provider)
                        + (m.previewUrl == null ? "" : " · " + m.previewUrl);
                Button ws = button(detail, v -> openViewer(daemon, "machine:" + m.name, m.name));
                ws.setEnabled("running".equals(m.state) && !snapshot.lockedDown);
                seatsList.addView(ws);
            }
        }
        if (snapshot.lockedDown) {
            TextView locked = new TextView(this);
            locked.setTextColor(RED);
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
        if (remote == null || remote.pairedHost() == null) {
            statusLine.setText("Pair with a host first");
            return;
        }
        new AlertDialog.Builder(this)
                .setTitle("Lock down every seat on this host?")
                .setMessage("Ends every screen session and revokes every unattended lease. "
                        + "Only the host's local socket clears it.")
                .setPositiveButton("Lock down", (d, w) -> lockdown())
                .setNegativeButton("Cancel", null)
                .show();
    }

    private void lockdown() {
        if (remote == null) {
            statusLine.setTextColor(RED);
            statusLine.setText("Lockdown unconfirmed: controller unavailable");
            return;
        }
        statusLine.setTextColor(AMBER);
        statusLine.setText("Lockdown pending…");
        remote.submit(c -> {
            remote.ensureConnected(c);
            return c.lockdownSeatJson();
        }, (reply, error) -> {
            if (error != null) {
                statusLine.setTextColor(RED);
                statusLine.setText("Lockdown unconfirmed: " + SomewhereRemote.describe(error));
                return;
            }
            try {
                if (SeatsModel.parseLockdownConfirmed(reply)) {
                    statusLine.setTextColor(GREEN);
                    statusLine.setText("Lockdown confirmed: " + reply);
                    refresh(false);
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

    private TextView section(String text) {
        TextView tv = new TextView(this);
        tv.setText(text);
        tv.setTextSize(16f);
        tv.setPadding(0, dp(16), 0, dp(4));
        return tv;
    }

    private LinearLayout row() {
        LinearLayout r = new LinearLayout(this);
        r.setOrientation(LinearLayout.HORIZONTAL);
        return r;
    }

    private Button button(String text, View.OnClickListener onClick) {
        Button b = new Button(this);
        b.setText(text);
        b.setAllCaps(false);
        int minTouch = dp(48);
        b.setMinHeight(minTouch);
        b.setMinWidth(minTouch);
        b.setOnClickListener(onClick);
        return b;
    }

    private int dp(int v) {
        return Math.round(v * getResources().getDisplayMetrics().density);
    }
}
