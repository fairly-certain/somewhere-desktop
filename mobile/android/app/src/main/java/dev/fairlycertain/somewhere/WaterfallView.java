package dev.fairlycertain.somewhere;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.view.View;

import java.util.ArrayDeque;
import java.util.Locale;

/**
 * 10 Hz Waterfall & Stress HUD (ADR-006): bitrate, frame-rate and RTT lanes over the last 5 s,
 * with bars that breach the {@code CappedRecovery} caps drawn in red.
 */
public final class WaterfallView extends View {
    public static final String RELAYED_LOW_BANDWIDTH = "Relayed · Low-Bandwidth";
    public static final double CAPPED_MAX_MBPS = 1.5;
    public static final double CAPPED_MAX_FPS = 30.0;
    public static final int CAPACITY = 50;

    /** One 100 ms bin. */
    public static final class Sample {
        final double fps;
        final double mbps;
        final double rttMs;
        final boolean capped;

        Sample(double fps, double mbps, double rttMs, boolean capped) {
            this.fps = fps;
            this.mbps = mbps;
            this.rttMs = rttMs;
            this.capped = capped;
        }

        boolean breachesCap() {
            return capped && (mbps > CAPPED_MAX_MBPS + 0.05 || fps > CAPPED_MAX_FPS + 0.05);
        }
    }

    private final ArrayDeque<Sample> samples = new ArrayDeque<>(CAPACITY);
    private final Paint bar = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint label = new Paint(Paint.ANTI_ALIAS_FLAG);

    public WaterfallView(Context context) {
        super(context);
        label.setColor(Color.WHITE);
        label.setTextSize(28f);
        setBackgroundColor(Color.argb(170, 0, 0, 0));
    }

    public void record(double fps, double mbps, double rttMs, boolean capped) {
        if (samples.size() == CAPACITY) {
            samples.removeFirst();
        }
        samples.addLast(new Sample(fps, mbps, rttMs, capped));
        invalidate();
    }

    public int capBreaches() {
        int n = 0;
        for (Sample s : samples) {
            if (s.breachesCap()) {
                n++;
            }
        }
        return n;
    }

    public String summary() {
        double peak = 0;
        int idle = 0;
        for (Sample s : samples) {
            peak = Math.max(peak, s.mbps);
            if (s.mbps <= 0.0) {
                idle++;
            }
        }
        return String.format(Locale.ROOT, "%d bins @ 10 Hz · peak %.2f Mbps · idle %d · breaches %d",
                samples.size(), peak, idle, capBreaches());
    }

    @Override
    protected void onMeasure(int widthSpec, int heightSpec) {
        int h = (int) (getResources().getDisplayMetrics().density * 150);
        setMeasuredDimension(MeasureSpec.getSize(widthSpec), h);
    }

    @Override
    protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        float laneH = (getHeight() - 40f) / 3f;
        boolean capped = !samples.isEmpty() && samples.peekLast().capped;
        drawLane(canvas, 0, laneH, "Mbps", capped ? 2.25 : 25.0, 0);
        drawLane(canvas, 1, laneH, "fps", capped ? 45.0 : 120.0, 1);
        drawLane(canvas, 2, laneH, "RTT", 200.0, 2);
        canvas.drawText(summary(), 12f, getHeight() - 10f, label);
    }

    private void drawLane(Canvas canvas, int index, float laneH, String title, double scale, int metric) {
        float top = index * laneH + 4f;
        float bottom = top + laneH - 6f;
        canvas.drawText(title, 12f, bottom, label);
        float x = 120f;
        float w = Math.max(2f, (getWidth() - x - 12f) / CAPACITY - 1f);
        for (Sample s : samples) {
            double v = metric == 0 ? s.mbps : (metric == 1 ? s.fps : s.rttMs);
            float h = (float) Math.max(1.0, Math.min(v / scale, 1.0) * (laneH - 8f));
            bar.setColor(s.breachesCap() ? Color.rgb(239, 68, 68) : Color.rgb(96, 165, 250));
            canvas.drawRect(x, bottom - h, x + w, bottom, bar);
            x += w + 1f;
        }
    }
}
