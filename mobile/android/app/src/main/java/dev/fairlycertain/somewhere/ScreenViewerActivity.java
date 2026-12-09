package dev.fairlycertain.somewhere;

import android.app.Activity;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Intent;
import android.graphics.Color;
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
import java.io.FileInputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

import dev.pluggedin.surface.PluggedInSurfaceView;
import dev.pluggedin.surface.PluggedInViewerSession;

/**
 * Live screen session: {@link PluggedInSurfaceView} at the display's highest refresh rate
 * (120 Hz where available), carrier badge, {@code Relayed · Low-Bandwidth} pill, 10 Hz
 * Waterfall & Stress HUD, and Flight-Recorder export through the share sheet.
 */
public final class ScreenViewerActivity extends Activity {
    private static final long HUD_TICK_MS = 100;

    private final ExecutorService io = Executors.newSingleThreadExecutor();
    private final Handler main = new Handler(Looper.getMainLooper());

    private PluggedInSurfaceView surfaceView;
    private PluggedInViewerSession session;
    private WaterfallView waterfall;
    private TextView statusPill;
    private TextView carrierPill;
    private TextView relayedPill;
    private TextView metrics;
    private boolean hudTicking;

    private final Runnable hudTick = new Runnable() {
        @Override
        public void run() {
            sampleStats();
            if (hudTicking) {
                main.postDelayed(this, HUD_TICK_MS);
            }
        }
    };

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        PluggedInSurfaceView.applyPreferredHighRefreshRate(getWindow());

        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);
        surfaceView = new PluggedInSurfaceView(this);
        root.addView(surfaceView, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        LinearLayout hud = new LinearLayout(this);
        hud.setOrientation(LinearLayout.VERTICAL);
        int pad = Math.round(12 * getResources().getDisplayMetrics().density);
        hud.setPadding(pad, pad, pad, pad);

        LinearLayout pills = new LinearLayout(this);
        pills.setOrientation(LinearLayout.HORIZONTAL);
        pills.setGravity(Gravity.CENTER_VERTICAL);
        statusPill = pill("Connecting…", Color.rgb(245, 158, 11));
        carrierPill = pill("Negotiating", Color.GRAY);
        relayedPill = pill(WaterfallView.RELAYED_LOW_BANDWIDTH, Color.rgb(245, 158, 11));
        relayedPill.setVisibility(View.GONE);
        pills.addView(statusPill);
        pills.addView(carrierPill);
        pills.addView(relayedPill);
        pills.addView(smallButton("Waterfall", v -> toggleWaterfall()));
        pills.addView(smallButton("Flight Recorder", v -> exportFlightRecorder()));
        hud.addView(pills);

        metrics = new TextView(this);
        metrics.setTextColor(Color.WHITE);
        hud.addView(metrics);

        waterfall = new WaterfallView(this);
        waterfall.setVisibility(View.GONE);
        hud.addView(waterfall);

        root.addView(hud, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.TOP));
        setContentView(root);

        session = new PluggedInViewerSession(surfaceView);
        startSession();
    }

    @Override
    protected void onResume() {
        super.onResume();
        hudTicking = true;
        main.post(hudTick);
    }

    @Override
    protected void onPause() {
        hudTicking = false;
        main.removeCallbacks(hudTick);
        session.releaseAllInputs();
        super.onPause();
    }

    @Override
    protected void onDestroy() {
        io.shutdownNow();
        session.close();
        surfaceView.release();
        super.onDestroy();
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        return surfaceView.handleKeyEvent(event) || super.dispatchKeyEvent(event);
    }

    private void startSession() {
        Intent in = getIntent();
        String hostId = in.getStringExtra(MainActivity.EXTRA_HOST_ID);
        String workspaceId = in.getStringExtra(MainActivity.EXTRA_WORKSPACE_ID);
        String sourceMode = in.getStringExtra(MainActivity.EXTRA_SOURCE_MODE);
        boolean interactive = in.getBooleanExtra(MainActivity.EXTRA_INTERACTIVE, true);
        String gateway = getSharedPreferences("somewhere", MODE_PRIVATE)
                .getString(MainActivity.PREF_GATEWAY, null);
        SomewhereApi api = new SomewhereApi(gateway);

        PluggedInViewerSession.PreparedPinnedSession prepared = session.preparePinnedViewer();
        if (prepared == null) {
            setStatus("Could not bind viewer endpoints", Color.rgb(239, 68, 68));
            return;
        }
        File flight = new File(getCacheDir(), "somewhere-flight.bin");
        io.execute(() -> {
            try {
                AndroidKeystoreP256Signer signer =
                        AndroidKeystoreP256Signer.loadOrCreate(AndroidKeystoreP256Signer.DEFAULT_ALIAS);
                String request = signer.signedSeatRequest(hostId, workspaceId,
                        sourceMode == null ? "auto" : sourceMode, interactive,
                        AndroidKeystoreP256Signer.randomHex(16), System.currentTimeMillis() / 1000);
                String grant = api.startScreen(request, prepared.getReadyJson());
                boolean ok = session.startPinnedViewer(prepared, grant, null, flight.getAbsolutePath());
                main.post(() -> setStatus(ok ? "Live" : "Start failed",
                        ok ? Color.rgb(34, 197, 94) : Color.rgb(239, 68, 68)));
            } catch (Exception e) {
                prepared.cancel();
                main.post(() -> setStatus(e.getMessage(), Color.rgb(239, 68, 68)));
            }
        });
    }

    private void sampleStats() {
        try {
            JSONObject stats = new JSONObject(session.getStatsJson());
            double fps = stats.optDouble("fps", 0);
            double mbps = stats.optDouble("bitrate_mbps", 0);
            double rtt = stats.optDouble("rtt_ms", 0);
            String transport = stats.optString("transport", "").toLowerCase(Locale.ROOT);
            boolean iroh = transport.contains("iroh");
            boolean relayed = transport.contains("derp") || transport.contains("relay");
            String carrier = iroh ? (relayed ? "Iroh Relay" : "Iroh P2P")
                    : (transport.contains("tailscale") || transport.contains("derp") ? "Tailnet"
                    : (transport.isEmpty() ? "Negotiating" : "Direct LAN"));
            carrierPill.setText(carrier);
            relayedPill.setVisibility(relayed ? View.VISIBLE : View.GONE);
            metrics.setText(String.format(Locale.ROOT, "%.0f fps · %.2f Mbps · %.1f ms RTT", fps, mbps, rtt));
            waterfall.record(fps, mbps, rtt, relayed);
        } catch (Exception ignored) {
            // Stats JSON is best effort; the next 100 ms tick retries.
        }
    }

    private void toggleWaterfall() {
        waterfall.setVisibility(waterfall.getVisibility() == View.VISIBLE ? View.GONE : View.VISIBLE);
    }

    /** Dump the flight recorder, copy it to Downloads, and offer it through the share sheet. */
    private void exportFlightRecorder() {
        File dump = new File(getCacheDir(), "somewhere-flight-" + System.currentTimeMillis() + ".bin");
        session.dumpFlightRecorder(dump.getAbsolutePath(), "android_share_sheet");
        io.execute(() -> {
            try {
                if (!dump.isFile()) {
                    throw new IllegalStateException("flight recorder is empty");
                }
                ContentValues values = new ContentValues();
                values.put(MediaStore.Downloads.DISPLAY_NAME, dump.getName());
                values.put(MediaStore.Downloads.MIME_TYPE, "application/octet-stream");
                ContentResolver resolver = getContentResolver();
                Uri uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
                if (uri == null) {
                    throw new IllegalStateException("could not create download");
                }
                try (InputStream src = new FileInputStream(dump);
                        OutputStream dst = resolver.openOutputStream(uri)) {
                    if (dst == null) {
                        throw new IllegalStateException("could not open download");
                    }
                    byte[] buf = new byte[64 * 1024];
                    int n;
                    while ((n = src.read(buf)) > 0) {
                        dst.write(buf, 0, n);
                    }
                }
                Intent share = new Intent(Intent.ACTION_SEND)
                        .setType("application/octet-stream")
                        .putExtra(Intent.EXTRA_STREAM, uri)
                        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                main.post(() -> startActivity(Intent.createChooser(share, "Share flight recorder")));
            } catch (Exception e) {
                main.post(() -> setStatus("Export failed: " + e.getMessage(), Color.rgb(239, 68, 68)));
            }
        });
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
        b.setOnClickListener(onClick);
        return b;
    }
}
