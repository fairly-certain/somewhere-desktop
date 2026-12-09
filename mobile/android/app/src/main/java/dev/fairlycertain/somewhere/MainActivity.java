package dev.fairlycertain.somewhere;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.content.SharedPreferences;
import android.graphics.Color;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.view.View;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.ScrollView;
import android.widget.Switch;
import android.widget.TextView;

import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Somewhere for Android home screen: {@code sw://pair?...} deep-link and paste pairing, enrolled
 * host seats and running {@code machines} workspaces, Auto / Display / Virtual source selector,
 * and Emergency Lockdown.
 */
public final class MainActivity extends Activity {
    static final String EXTRA_HOST_ID = "host_id";
    static final String EXTRA_HOST_NAME = "host_name";
    static final String EXTRA_WORKSPACE_ID = "workspace_id";
    static final String EXTRA_SOURCE_MODE = "source_mode";
    static final String EXTRA_INTERACTIVE = "interactive";
    static final String PREF_GATEWAY = "gateway_url";

    private final ExecutorService io = Executors.newSingleThreadExecutor();
    private final Handler main = new Handler(Looper.getMainLooper());

    private SomewhereApi api;
    private AndroidKeystoreP256Signer signer;
    private String signerError;

    private LinearLayout hostsList;
    private EditText pairInput;
    private TextView pairStatus;
    private TextView statusLine;
    private RadioGroup sourceGroup;
    private Switch interactiveSwitch;
    private PairUri pendingPair;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        SharedPreferences prefs = getSharedPreferences("somewhere", MODE_PRIVATE);
        api = new SomewhereApi(prefs.getString(PREF_GATEWAY, null));
        try {
            signer = AndroidKeystoreP256Signer.loadOrCreate(AndroidKeystoreP256Signer.DEFAULT_ALIAS);
        } catch (Exception e) {
            signerError = e.getMessage();
        }
        setContentView(buildLayout());
        handleIntent(getIntent());
        refresh();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        handleIntent(intent);
    }

    @Override
    protected void onDestroy() {
        io.shutdownNow();
        super.onDestroy();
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
                + ", " + BuildConfig.SW_BUILD_SHA + ") · " + controllerSummary()
                + (api.isFixture() ? " · fixture gateway" : ""));
        build.setTextSize(12f);
        root.addView(build);

        root.addView(section("Pair this device"));
        pairInput = new EditText(this);
        pairInput.setHint("sw://pair?host=…&code=…&exp=…&fp=…");
        pairInput.setSingleLine(false);
        root.addView(pairInput);
        LinearLayout pairRow = row();
        pairRow.addView(button("Paste", v -> pasteLink()));
        pairRow.addView(button("Check", v -> checkPairLink()));
        pairRow.addView(button("Pair", v -> redeemPair()));
        root.addView(pairRow);
        pairStatus = new TextView(this);
        root.addView(pairStatus);

        root.addView(section("New sessions"));
        sourceGroup = new RadioGroup(this);
        sourceGroup.setOrientation(RadioGroup.HORIZONTAL);
        String[][] modes = {{"auto", "Auto"}, {"physical_display", "Display"}, {"virtual_display", "Virtual"}};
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

        root.addView(section("Hosts & workspaces"));
        hostsList = new LinearLayout(this);
        hostsList.setOrientation(LinearLayout.VERTICAL);
        root.addView(hostsList);
        root.addView(button("Refresh", v -> refresh()));

        statusLine = new TextView(this);
        root.addView(statusLine);

        ScrollView scroll = new ScrollView(this);
        scroll.addView(root);
        return scroll;
    }

    private String controllerSummary() {
        if (signer == null) {
            return "no controller key (" + signerError + ")";
        }
        String id = signer.controllerId();
        return id.substring(0, Math.min(21, id.length())) + "… · " + signer.custody().wire;
    }

    private String selectedSourceMode() {
        View checked = sourceGroup.findViewById(sourceGroup.getCheckedRadioButtonId());
        return checked == null ? "auto" : (String) checked.getTag();
    }

    private void pasteLink() {
        ClipboardManager cm = getSystemService(ClipboardManager.class);
        ClipData clip = cm == null ? null : cm.getPrimaryClip();
        if (clip != null && clip.getItemCount() > 0) {
            CharSequence text = clip.getItemAt(0).coerceToText(this);
            pairInput.setText(text);
            checkPairLink();
        }
    }

    private void checkPairLink() {
        try {
            pendingPair = PairUri.parse(pairInput.getText().toString(), System.currentTimeMillis() / 1000);
            pairStatus.setTextColor(Color.rgb(34, 197, 94));
            pairStatus.setText("Verified host " + pendingPair.host + " (fp "
                    + pendingPair.fingerprint.substring(0, 8) + "…)");
        } catch (PairUri.InvalidPairUri e) {
            pendingPair = null;
            pairStatus.setTextColor(Color.rgb(239, 68, 68));
            pairStatus.setText(e.getMessage());
        }
    }

    private void redeemPair() {
        checkPairLink();
        final PairUri uri = pendingPair;
        if (uri == null || signer == null) {
            return;
        }
        io.execute(() -> {
            try {
                api.redeemPairing(uri, signer.controllerId(), signer.publicKeySpki());
                main.post(() -> {
                    pairStatus.setText("Paired with " + uri.host);
                    refresh();
                });
            } catch (Exception e) {
                main.post(() -> pairStatus.setText("Pairing failed: " + e.getMessage()));
            }
        });
    }

    private void refresh() {
        io.execute(() -> {
            try {
                List<SomewhereApi.Host> hosts = api.hosts();
                main.post(() -> renderHosts(hosts));
            } catch (Exception e) {
                main.post(() -> statusLine.setText("Could not load hosts: " + e.getMessage()));
            }
        });
    }

    private void renderHosts(List<SomewhereApi.Host> hosts) {
        hostsList.removeAllViews();
        for (SomewhereApi.Host host : hosts) {
            TextView name = new TextView(this);
            name.setTextSize(18f);
            name.setText(host.name + " · " + host.readinessLabel());
            hostsList.addView(name);

            TextView detail = new TextView(this);
            detail.setText(host.grantLabel()
                    + (host.relayed() ? " · " + WaterfallView.RELAYED_LOW_BANDWIDTH : ""));
            hostsList.addView(detail);

            LinearLayout actions = row();
            Button view = button("View Screen", v -> openViewer(host, null));
            view.setEnabled(!host.locked());
            actions.addView(view);
            for (SomewhereApi.Workspace ws : host.workspaces) {
                Button wsButton = button(ws.id, v -> openViewer(host, ws.id));
                wsButton.setEnabled(!host.locked());
                actions.addView(wsButton);
            }
            Button lockdown = button("Emergency Lockdown", v -> lockdown(host));
            lockdown.setTextColor(Color.rgb(239, 68, 68));
            actions.addView(lockdown);
            hostsList.addView(actions);
        }
    }

    private void openViewer(SomewhereApi.Host host, String workspaceId) {
        Intent intent = new Intent(this, ScreenViewerActivity.class)
                .putExtra(EXTRA_HOST_ID, host.id)
                .putExtra(EXTRA_HOST_NAME, host.name)
                .putExtra(EXTRA_WORKSPACE_ID, workspaceId)
                .putExtra(EXTRA_SOURCE_MODE, selectedSourceMode())
                .putExtra(EXTRA_INTERACTIVE, interactiveSwitch.isChecked());
        startActivity(intent);
    }

    private void lockdown(SomewhereApi.Host host) {
        if (signer == null) {
            statusLine.setText("Lockdown needs a controller key");
            return;
        }
        final String mode = selectedSourceMode();
        statusLine.setText("Locking down " + host.name + "…");
        io.execute(() -> {
            try {
                String request = signer.signedSeatRequest(host.id, null, mode, true,
                        AndroidKeystoreP256Signer.randomHex(16), System.currentTimeMillis() / 1000);
                String reply = api.lockdown(host.id, request);
                main.post(() -> {
                    statusLine.setText("Lockdown: " + reply);
                    refresh();
                });
            } catch (Exception e) {
                main.post(() -> statusLine.setText("Lockdown failed: " + e.getMessage()));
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
        b.setOnClickListener(onClick);
        return b;
    }

    private int dp(int v) {
        return Math.round(v * getResources().getDisplayMetrics().density);
    }
}
