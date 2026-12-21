package dev.fairlycertain.somewhere;

import android.Manifest;
import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.ImageFormat;
import android.graphics.Insets;
import android.graphics.Matrix;
import android.graphics.Paint;
import android.graphics.PorterDuff;
import android.graphics.PorterDuffXfermode;
import android.graphics.RectF;
import android.graphics.SurfaceTexture;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.hardware.camera2.CameraAccessException;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.Image;
import android.media.ImageReader;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Size;
import android.view.Gravity;
import android.view.Surface;
import android.view.TextureView;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;

import com.google.zxing.BarcodeFormat;
import com.google.zxing.BinaryBitmap;
import com.google.zxing.DecodeHintType;
import com.google.zxing.NotFoundException;
import com.google.zxing.PlanarYUVLuminanceSource;
import com.google.zxing.ReaderException;
import com.google.zxing.Result;
import com.google.zxing.common.HybridBinarizer;
import com.google.zxing.qrcode.QRCodeReader;

import java.nio.ByteBuffer;
import java.util.Arrays;
import java.util.Collections;
import java.util.EnumMap;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicLong;

/**
 * In-app Camera2 + ZXing QR scanner for {@code sw://pair?...} links.
 *
 * <p>Uses the back camera strictly (falling back to any available camera only when a device has no
 * back camera). All {@link CameraCaptureSession}, {@link CameraDevice}, and {@link ImageReader}
 * closes are strictly serialized onto a dedicated {@code HandlerThread("somewhere-qr")} with a
 * generation guard on {@code onOpened}/{@code onConfigured}/{@code onImageAvailable}.
 */
public final class QrScannerActivity extends Activity {
    static final String EXTRA_SCANNED_URI = "scanned_uri";

    private static final int REQ_CAMERA = 4201;
    private static final String STATE_PERMISSION_REQUESTED = "permission_requested";
    private static final String STATE_PERMISSION_DENIED = "permission_denied";
    private static final long DECODE_INTERVAL_MS = 100L;
    private static final long INVALID_HINT_RESET_MS = 2000L;
    private static final long RELEASE_JOIN_MS = 250L;
    private static final int TARGET_WIDTH = 1280;
    private static final int TARGET_HEIGHT = 720;

    private static final ExecutorService CAMERA_CALLBACK_EXECUTOR =
            Executors.newSingleThreadExecutor(r -> {
                Thread t = new Thread(r, "somewhere-qr-cam-cb");
                t.setDaemon(true);
                return t;
            });

    private static final String DEFAULT_HINT = "Point at the Somewhere pairing QR code";
    private static final String INVALID_HINT = "Not a Somewhere pairing QR code";
    private static final String PERMISSION_DENIED_HINT =
            "Camera permission denied. Tap Retry or enable Camera in Settings.";
    private static final int CORAL = Color.rgb(255, 90, 54);
    private static final int TEXT_PRIMARY = Color.rgb(244, 247, 251);
    private static final int TEXT_SECONDARY = Color.rgb(203, 213, 225);
    private static final int AMBER = Color.rgb(245, 158, 11);
    private static final int RED = Color.rgb(239, 68, 68);

    private final Handler main = new Handler(Looper.getMainLooper());
    private final AtomicLong captureGeneration = new AtomicLong(0L);
    private final AtomicInteger pendingOpens = new AtomicInteger(0);
    private final AtomicBoolean destroyed = new AtomicBoolean(false);
    private final AtomicBoolean resultDelivered = new AtomicBoolean(false);
    private final Object lock = new Object();

    private final QRCodeReader qrReader = new QRCodeReader();
    private final Map<DecodeHintType, Object> decodeHints;

    private CameraManager cameraManager;
    private TextureView textureView;
    private TextView statusHint;
    private Button retryButton;
    private HandlerThread qrThread;
    private Handler qrHandler;
    private CameraDevice cameraDevice;
    private CameraCaptureSession captureSession;
    private ImageReader imageReader;
    private Surface previewSurface;
    private SurfaceTexture pendingReleaseTexture;
    private Size previewSize;
    private byte[] yBuffer;
    private byte[] rotatedYBuffer;
    private long lastDecodeMs = 0L;
    private boolean resumed = false;
    private boolean permissionRequested = false;
    private boolean permissionDenied = false;

    private final Runnable resetHint = () -> {
        if (!isFinishing() && !isDestroyed() && statusHint != null && !resultDelivered.get()) {
            statusHint.setText(DEFAULT_HINT);
            statusHint.setTextColor(TEXT_SECONDARY);
        }
    };

    public QrScannerActivity() {
        decodeHints = new EnumMap<>(DecodeHintType.class);
        decodeHints.put(DecodeHintType.TRY_HARDER, Boolean.TRUE);
        decodeHints.put(DecodeHintType.POSSIBLE_FORMATS, Collections.singletonList(BarcodeFormat.QR_CODE));
        decodeHints.put(DecodeHintType.CHARACTER_SET, "UTF-8");
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        if (savedInstanceState != null) {
            permissionRequested = savedInstanceState.getBoolean(STATE_PERMISSION_REQUESTED, false);
            permissionDenied = savedInstanceState.getBoolean(STATE_PERMISSION_DENIED, false);
        }
        cameraManager = (CameraManager) getSystemService(Context.CAMERA_SERVICE);
        float density = getResources().getDisplayMetrics().density;

        getWindow().setStatusBarColor(Color.BLACK);
        getWindow().setNavigationBarColor(Color.BLACK);

        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);

        textureView = new TextureView(this);
        textureView.setSurfaceTextureListener(new TextureView.SurfaceTextureListener() {
            @Override
            public void onSurfaceTextureAvailable(SurfaceTexture surface, int width, int height) {
                configureTransform(width, height);
                maybeStartCamera();
            }

            @Override
            public void onSurfaceTextureSizeChanged(SurfaceTexture surface, int width, int height) {
                configureTransform(width, height);
            }

            @Override
            public boolean onSurfaceTextureDestroyed(SurfaceTexture surface) {
                captureGeneration.incrementAndGet();
                final Handler h;
                final boolean workerActive;
                synchronized (lock) {
                    pendingReleaseTexture = surface;
                    h = qrHandler;
                    workerActive = qrThread != null;
                }
                if (h != null) {
                    if (!h.post(() -> closeSessionResourcesAndReleaseTexture(surface))) {
                        // Looper already quit after final cleanup; release only the unclaimed texture.
                        releaseUnclaimedTexture(surface);
                    }
                } else if (!workerActive) {
                    closeSessionResourcesAndReleaseTexture(surface);
                }
                return false;
            }

            @Override
            public void onSurfaceTextureUpdated(SurfaceTexture surface) {
            }
        });
        root.addView(textureView, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        ScannerOverlayView overlay = new ScannerOverlayView(this);
        root.addView(overlay, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        int pad = Math.round(20 * density);

        LinearLayout topOverlay = new LinearLayout(this);
        topOverlay.setOrientation(LinearLayout.VERTICAL);
        topOverlay.setGravity(Gravity.CENTER_HORIZONTAL);
        topOverlay.setPadding(pad, pad, pad, pad);

        TextView title = new TextView(this);
        title.setText("Scan pairing QR");
        title.setTextColor(TEXT_PRIMARY);
        title.setTextSize(22f);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        title.setGravity(Gravity.CENTER);
        topOverlay.addView(title);

        statusHint = new TextView(this);
        statusHint.setText(DEFAULT_HINT);
        statusHint.setTextColor(TEXT_SECONDARY);
        statusHint.setTextSize(14f);
        statusHint.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams hintLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        hintLp.topMargin = Math.round(8 * density);
        statusHint.setPadding(Math.round(14 * density), Math.round(6 * density),
                Math.round(14 * density), Math.round(6 * density));
        GradientDrawable hintBg = new GradientDrawable();
        hintBg.setColor(Color.argb(180, 10, 14, 21));
        hintBg.setCornerRadius(16 * density);
        statusHint.setBackground(hintBg);
        topOverlay.addView(statusHint, hintLp);

        root.addView(topOverlay, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.TOP | Gravity.CENTER_HORIZONTAL));

        LinearLayout bottomOverlay = new LinearLayout(this);
        bottomOverlay.setOrientation(LinearLayout.HORIZONTAL);
        bottomOverlay.setGravity(Gravity.CENTER);
        bottomOverlay.setPadding(pad, pad, pad, pad);

        int minTouch = Math.round(48 * density);

        retryButton = new Button(this);
        retryButton.setText("Retry");
        retryButton.setAllCaps(false);
        retryButton.setTextColor(Color.WHITE);
        retryButton.setTextSize(16f);
        retryButton.setTypeface(Typeface.DEFAULT_BOLD);
        retryButton.setMinHeight(minTouch);
        retryButton.setMinimumHeight(minTouch);
        retryButton.setMinWidth(Math.round(120 * density));
        retryButton.setMinimumWidth(Math.round(120 * density));
        retryButton.setPadding(Math.round(24 * density), 0, Math.round(24 * density), 0);
        GradientDrawable retryBg = new GradientDrawable();
        retryBg.setColor(CORAL);
        retryBg.setCornerRadius(24 * density);
        retryButton.setBackground(retryBg);
        retryButton.setVisibility(permissionDenied ? View.VISIBLE : View.GONE);
        retryButton.setOnClickListener(v -> {
            permissionDenied = false;
            permissionRequested = true;
            retryButton.setVisibility(View.GONE);
            if (statusHint != null && !resultDelivered.get()) {
                statusHint.setText(DEFAULT_HINT);
                statusHint.setTextColor(TEXT_SECONDARY);
            }
            requestPermissions(new String[]{Manifest.permission.CAMERA}, REQ_CAMERA);
        });
        LinearLayout.LayoutParams retryLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        retryLp.setMarginEnd(Math.round(12 * density));
        bottomOverlay.addView(retryButton, retryLp);

        Button cancel = new Button(this);
        cancel.setText("Cancel");
        cancel.setAllCaps(false);
        cancel.setTextColor(TEXT_PRIMARY);
        cancel.setTextSize(16f);
        cancel.setMinHeight(minTouch);
        cancel.setMinimumHeight(minTouch);
        cancel.setMinWidth(Math.round(140 * density));
        cancel.setMinimumWidth(Math.round(140 * density));
        cancel.setPadding(Math.round(28 * density), 0, Math.round(28 * density), 0);
        GradientDrawable cancelBg = new GradientDrawable();
        cancelBg.setColor(Color.argb(230, 30, 41, 59));
        cancelBg.setCornerRadius(24 * density);
        cancelBg.setStroke(Math.max(1, Math.round(density)), Color.argb(90, 255, 255, 255));
        cancel.setBackground(cancelBg);
        cancel.setOnClickListener(v -> {
            setResult(RESULT_CANCELED);
            finish();
        });
        bottomOverlay.addView(cancel);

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
            bottomOverlay.setPadding(pad + left, pad, pad + right, pad + bottom);
            return insets;
        });

        setContentView(root);
        root.requestApplyInsets();
    }

    @Override
    protected void onSaveInstanceState(Bundle outState) {
        super.onSaveInstanceState(outState);
        outState.putBoolean(STATE_PERMISSION_REQUESTED, permissionRequested);
        outState.putBoolean(STATE_PERMISSION_DENIED, permissionDenied);
    }

    @Override
    protected void onResume() {
        super.onResume();
        resumed = true;
        if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            permissionDenied = false;
            permissionRequested = false;
            if (retryButton != null) {
                retryButton.setVisibility(View.GONE);
            }
            if (statusHint != null && !resultDelivered.get()) {
                statusHint.setText(DEFAULT_HINT);
                statusHint.setTextColor(TEXT_SECONDARY);
            }
            maybeStartCamera();
        } else if (!permissionRequested && !permissionDenied) {
            permissionRequested = true;
            requestPermissions(new String[]{Manifest.permission.CAMERA}, REQ_CAMERA);
        } else if (permissionDenied) {
            showPermissionDeniedState();
        }
    }

    @Override
    protected void onPause() {
        resumed = false;
        main.removeCallbacks(resetHint);
        stopCamera();
        super.onPause();
    }

    @Override
    protected void onDestroy() {
        resumed = false;
        main.removeCallbacks(resetHint);
        releaseCameraThread();
        super.onDestroy();
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode != REQ_CAMERA) {
            return;
        }
        boolean granted = grantResults != null
                && grantResults.length > 0
                && grantResults[0] == PackageManager.PERMISSION_GRANTED;
        if (granted) {
            permissionDenied = false;
            permissionRequested = false;
            if (retryButton != null) {
                retryButton.setVisibility(View.GONE);
            }
            if (statusHint != null && !resultDelivered.get()) {
                statusHint.setText(DEFAULT_HINT);
                statusHint.setTextColor(TEXT_SECONDARY);
            }
            maybeStartCamera();
        } else {
            permissionDenied = true;
            showPermissionDeniedState();
        }
    }

    private void showPermissionDeniedState() {
        main.post(() -> {
            if (!isFinishing() && !isDestroyed()) {
                main.removeCallbacks(resetHint);
                if (statusHint != null) {
                    statusHint.setText(PERMISSION_DENIED_HINT);
                    statusHint.setTextColor(RED);
                }
                if (retryButton != null) {
                    retryButton.setVisibility(View.VISIBLE);
                }
            }
        });
    }

    private void maybeStartCamera() {
        if (!resumed || destroyed.get() || resultDelivered.get()
                || cameraManager == null || textureView == null || !textureView.isAvailable()) {
            return;
        }
        if (checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            return;
        }
        final SurfaceTexture st = textureView.getSurfaceTexture();
        if (st == null) {
            return;
        }
        final long openGen;
        final Handler h;
        synchronized (lock) {
            if (destroyed.get()) {
                return;
            }
            openGen = captureGeneration.incrementAndGet();
            ensureThreadLocked();
            h = qrHandler;
        }
        final int viewW = textureView.getWidth();
        final int viewH = textureView.getHeight();
        h.post(() -> {
            closeSessionResourcesOnQrThread();
            openCameraOnQrThread(openGen, st, viewW, viewH);
        });
    }

    private void stopCamera() {
        captureGeneration.incrementAndGet();
        final Handler h;
        synchronized (lock) {
            h = qrHandler;
        }
        if (h != null) {
            h.post(this::closeSessionResourcesOnQrThread);
        }
    }

    private void releaseCameraThread() {
        destroyed.set(true);
        captureGeneration.incrementAndGet();
        final HandlerThread oldThread;
        final Handler oldHandler;
        synchronized (lock) {
            oldThread = qrThread;
            oldHandler = qrHandler;
        }
        if (oldHandler != null && oldThread != null) {
            boolean posted = oldHandler.post(() -> {
                final SurfaceTexture initialTex;
                synchronized (lock) {
                    initialTex = pendingReleaseTexture;
                }
                closeSessionResourcesAndReleaseTexture(initialTex);
                final SurfaceTexture lateTex;
                synchronized (lock) {
                    lateTex = pendingReleaseTexture;
                    pendingReleaseTexture = null;
                    if (qrThread == oldThread) {
                        qrHandler = null;
                        qrThread = null;
                    }
                }
                if (lateTex != null) {
                    try {
                        lateTex.release();
                    } catch (Exception ignored) {
                        // Already released.
                    }
                }
                oldThread.quitSafely();
            });
            if (posted) {
                try {
                    oldThread.join(RELEASE_JOIN_MS);
                } catch (InterruptedException e) {
                    Thread.currentThread().interrupt();
                }
            } else {
                // Looper already quit after completing its own cleanup.
                final SurfaceTexture unclaimed;
                synchronized (lock) {
                    unclaimed = pendingReleaseTexture;
                    if (qrThread == oldThread) {
                        qrHandler = null;
                        qrThread = null;
                    }
                }
                releaseUnclaimedTexture(unclaimed);
            }
        } else {
            final SurfaceTexture pendingTex;
            synchronized (lock) {
                pendingTex = pendingReleaseTexture;
                qrHandler = null;
                qrThread = null;
            }
            closeSessionResourcesAndReleaseTexture(pendingTex);
            if (oldThread != null) {
                oldThread.quitSafely();
            }
        }
    }

    private void releaseUnclaimedTexture(SurfaceTexture textureToRelease) {
        if (textureToRelease == null) {
            return;
        }
        final SurfaceTexture stToRelease;
        synchronized (lock) {
            if (pendingReleaseTexture == textureToRelease) {
                stToRelease = textureToRelease;
                pendingReleaseTexture = null;
            } else {
                stToRelease = null;
            }
        }
        if (stToRelease != null) {
            try {
                stToRelease.release();
            } catch (Exception ignored) {
                // Already released.
            }
        }
    }

    private void ensureThreadLocked() {
        if (qrThread == null) {
            qrThread = new HandlerThread("somewhere-qr");
            qrThread.start();
            qrHandler = new Handler(qrThread.getLooper());
        }
    }

    @SuppressLint("MissingPermission")
    private void openCameraOnQrThread(long openGen, SurfaceTexture st, int viewW, int viewH) {
        if (destroyed.get() || openGen != captureGeneration.get() || resultDelivered.get()) {
            return;
        }
        try {
            String cameraId = findScannerCameraId();
            if (cameraId == null) {
                showHint("No camera available on this device.", RED);
                return;
            }
            CameraCharacteristics chars = cameraManager.getCameraCharacteristics(cameraId);
            StreamConfigurationMap map = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
            Size chosen = chooseSize(map);
            if (chosen == null) {
                showHint("Camera has no supported preview size.", RED);
                return;
            }
            int w = chosen.getWidth();
            int h = chosen.getHeight();
            long pixelCount = (long) w * (long) h;
            if (w <= 0 || h <= 0 || pixelCount > Integer.MAX_VALUE) {
                showHint("Camera preview size is invalid.", RED);
                return;
            }
            previewSize = chosen;
            yBuffer = new byte[(int) pixelCount];
            rotatedYBuffer = new byte[(int) pixelCount];
            st.setDefaultBufferSize(w, h);
            final Surface pSurface = new Surface(st);

            main.post(() -> {
                if (openGen == captureGeneration.get() && !destroyed.get() && textureView != null) {
                    configureTransform(viewW, viewH);
                }
            });

            final Handler callbackHandler;
            synchronized (lock) {
                if (destroyed.get() || openGen != captureGeneration.get() || qrHandler == null) {
                    pSurface.release();
                    return;
                }
                callbackHandler = qrHandler;
                previewSurface = pSurface;
            }

            final ImageReader reader = ImageReader.newInstance(w, h, ImageFormat.YUV_420_888, 2);
            reader.setOnImageAvailableListener(r -> onImageAvailable(r, openGen), callbackHandler);
            synchronized (lock) {
                if (destroyed.get() || openGen != captureGeneration.get()) {
                    reader.close();
                    return;
                }
                imageReader = reader;
            }

            pendingOpens.incrementAndGet();
            boolean openDispatched = false;
            try {
                cameraManager.openCamera(cameraId, CAMERA_CALLBACK_EXECUTOR, new CameraDevice.StateCallback() {
                    private final AtomicBoolean openSettled = new AtomicBoolean(false);

                    private void settleOpen() {
                        if (openSettled.compareAndSet(false, true)) {
                            pendingOpens.decrementAndGet();
                        }
                    }

                    @Override
                    public void onOpened(CameraDevice camera) {
                        settleOpen();
                        if (destroyed.get() || openGen != captureGeneration.get() || resultDelivered.get()) {
                            safeClose(camera);
                            return;
                        }
                        final Handler activeQrHandler;
                        synchronized (lock) {
                            if (destroyed.get()
                                    || openGen != captureGeneration.get()
                                    || resultDelivered.get()
                                    || imageReader != reader
                                    || previewSurface != pSurface
                                    || qrHandler == null) {
                                safeClose(camera);
                                return;
                            }
                            cameraDevice = camera;
                            activeQrHandler = qrHandler;
                        }
                        activeQrHandler.post(() ->
                                createCaptureSession(openGen, camera, pSurface, reader, chars));
                    }

                    @Override
                    public void onDisconnected(CameraDevice camera) {
                        settleOpen();
                        safeClose(camera);
                        synchronized (lock) {
                            if (cameraDevice == camera) {
                                cameraDevice = null;
                            }
                        }
                    }

                    @Override
                    public void onError(CameraDevice camera, int error) {
                        settleOpen();
                        safeClose(camera);
                        synchronized (lock) {
                            if (cameraDevice == camera) {
                                cameraDevice = null;
                            }
                        }
                        if (openGen == captureGeneration.get() && !destroyed.get()) {
                            showHint("Camera error (" + error + ").", RED);
                        }
                    }
                });
                openDispatched = true;
            } finally {
                if (!openDispatched) {
                    pendingOpens.decrementAndGet();
                }
            }
        } catch (CameraAccessException | SecurityException | IllegalArgumentException | IllegalStateException e) {
            closeSessionResourcesOnQrThread();
            if (openGen == captureGeneration.get() && !destroyed.get()) {
                showHint("Camera unavailable: " + e.getMessage(), RED);
            }
        }
    }

    @SuppressWarnings("deprecation")
    private void createCaptureSession(
            long openGen,
            CameraDevice camera,
            Surface pSurface,
            ImageReader reader,
            CameraCharacteristics chars) {
        if (destroyed.get() || openGen != captureGeneration.get() || resultDelivered.get()) {
            return;
        }
        try {
            final Handler callbackHandler;
            synchronized (lock) {
                if (destroyed.get()
                        || openGen != captureGeneration.get()
                        || cameraDevice != camera
                        || imageReader != reader
                        || previewSurface != pSurface
                        || qrHandler == null) {
                    return;
                }
                callbackHandler = qrHandler;
            }
            Surface readerSurface = reader.getSurface();
            CaptureRequest.Builder req = camera.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
            req.addTarget(pSurface);
            req.addTarget(readerSurface);
            int[] afModes = chars.get(CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES);
            if (afModes != null) {
                for (int mode : afModes) {
                    if (mode == CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE) {
                        req.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE);
                        break;
                    }
                }
            }
            camera.createCaptureSession(
                    Arrays.asList(pSurface, readerSurface),
                    new CameraCaptureSession.StateCallback() {
                        @Override
                        public void onConfigured(CameraCaptureSession session) {
                            synchronized (lock) {
                                if (destroyed.get()
                                        || openGen != captureGeneration.get()
                                        || cameraDevice != camera
                                        || resultDelivered.get()) {
                                    session.close();
                                    return;
                                }
                                captureSession = session;
                            }
                            try {
                                session.setRepeatingRequest(req.build(), null, callbackHandler);
                            } catch (CameraAccessException | IllegalStateException | IllegalArgumentException e) {
                                closeSessionResourcesOnQrThread();
                                if (openGen == captureGeneration.get() && !destroyed.get()) {
                                    showHint("Camera preview failed.", RED);
                                }
                            }
                        }

                        @Override
                        public void onConfigureFailed(CameraCaptureSession session) {
                            session.close();
                            if (openGen == captureGeneration.get() && !destroyed.get()) {
                                showHint("Camera configuration failed.", RED);
                            }
                        }
                    },
                    callbackHandler);
        } catch (CameraAccessException | IllegalStateException | IllegalArgumentException e) {
            closeSessionResourcesOnQrThread();
            if (openGen == captureGeneration.get() && !destroyed.get()) {
                showHint("Camera session failed.", RED);
            }
        }
    }

    private void onImageAvailable(ImageReader reader, long openGen) {
        final long frameGen = openGen;
        final Image image;
        try {
            image = reader.acquireLatestImage();
        } catch (IllegalStateException e) {
            return;
        }
        if (image == null) {
            return;
        }
        try {
            if (destroyed.get() || frameGen != captureGeneration.get() || resultDelivered.get()) {
                return;
            }
            long now = SystemClock.elapsedRealtime();
            if (now - lastDecodeMs < DECODE_INTERVAL_MS) {
                return;
            }
            lastDecodeMs = now;

            int width = image.getWidth();
            int height = image.getHeight();
            Image.Plane[] planes = image.getPlanes();
            if (planes == null || planes.length == 0 || width <= 0 || height <= 0) {
                return;
            }
            long totalPixels = (long) width * (long) height;
            if (totalPixels > Integer.MAX_VALUE) {
                return;
            }
            int size = (int) totalPixels;
            if (yBuffer == null || yBuffer.length < size) {
                yBuffer = new byte[size];
            }
            if (!copyYPlane(planes[0], width, height, yBuffer)) {
                return;
            }

            String text = decodeQr(yBuffer, width, height);
            if (text == null) {
                if (rotatedYBuffer == null || rotatedYBuffer.length < size) {
                    rotatedYBuffer = new byte[size];
                }
                rotate90Cw(yBuffer, rotatedYBuffer, width, height);
                text = decodeQr(rotatedYBuffer, height, width);
            }
            if (frameGen != captureGeneration.get() || destroyed.get() || resultDelivered.get()) {
                return;
            }
            if (text == null) {
                return;
            }

            try {
                PairUri.parse(text);
                final String validUri = text.trim();
                runOnUiThread(() -> {
                    if (resumed
                            && !destroyed.get()
                            && !isFinishing()
                            && !isDestroyed()
                            && frameGen == captureGeneration.get()
                            && resultDelivered.compareAndSet(false, true)) {
                        stopCamera();
                        Intent out = new Intent().putExtra(EXTRA_SCANNED_URI, validUri);
                        setResult(RESULT_OK, out);
                        finish();
                    }
                });
            } catch (PairUri.InvalidPairUri e) {
                if (!destroyed.get() && frameGen == captureGeneration.get()) {
                    showInvalidQrHint();
                }
            }
        } finally {
            image.close();
        }
    }

    private String decodeQr(byte[] luminance, int width, int height) {
        try {
            PlanarYUVLuminanceSource source = new PlanarYUVLuminanceSource(
                    luminance, width, height, 0, 0, width, height, false);
            BinaryBitmap bitmap = new BinaryBitmap(new HybridBinarizer(source));
            Result result = qrReader.decode(bitmap, decodeHints);
            return result == null ? null : result.getText();
        } catch (NotFoundException e) {
            return null;
        } catch (ReaderException e) {
            return null;
        } finally {
            qrReader.reset();
        }
    }

    private static boolean copyYPlane(Image.Plane yPlane, int width, int height, byte[] out) {
        if (yPlane == null || width <= 0 || height <= 0 || out == null) {
            return false;
        }
        long totalPixels = (long) width * (long) height;
        if (out.length < totalPixels) {
            return false;
        }
        ByteBuffer rawBuf = yPlane.getBuffer();
        if (rawBuf == null) {
            return false;
        }
        ByteBuffer buf = rawBuf.duplicate();
        int rowStride = yPlane.getRowStride();
        int pixelStride = yPlane.getPixelStride();
        if (pixelStride < 1 || (long) rowStride < (long) width) {
            return false;
        }
        long rowSpan = (long) (width - 1) * (long) pixelStride + 1L;
        if ((long) rowStride < rowSpan) {
            return false;
        }
        long base = buf.position();
        long remaining = buf.remaining();
        long required = (long) (height - 1) * (long) rowStride + rowSpan;
        if (remaining < required) {
            return false;
        }
        for (int row = 0; row < height; row++) {
            long srcRow = base + (long) row * (long) rowStride;
            int dstRow = (int) ((long) row * (long) width);
            if (pixelStride == 1) {
                buf.position((int) srcRow);
                buf.get(out, dstRow, width);
            } else {
                for (int col = 0; col < width; col++) {
                    int idx = (int) (srcRow + (long) col * (long) pixelStride);
                    out[dstRow + col] = buf.get(idx);
                }
            }
        }
        return true;
    }

    private static void rotate90Cw(byte[] src, byte[] dst, int width, int height) {
        int i = 0;
        for (int x = 0; x < width; x++) {
            for (int y = height - 1; y >= 0; y--) {
                dst[i++] = src[y * width + x];
            }
        }
    }

    /** Strictly prefer the back camera; fall back to any available camera only if none exists. */
    private String findScannerCameraId() throws CameraAccessException {
        String fallback = null;
        for (String id : cameraManager.getCameraIdList()) {
            CameraCharacteristics chars = cameraManager.getCameraCharacteristics(id);
            Integer lens = chars.get(CameraCharacteristics.LENS_FACING);
            if (lens != null && lens == CameraCharacteristics.LENS_FACING_BACK) {
                return id;
            }
            if (fallback == null) {
                fallback = id;
            }
        }
        return fallback;
    }

    private static Size chooseSize(StreamConfigurationMap map) {
        if (map == null) {
            return null;
        }
        Size[] yuv = map.getOutputSizes(ImageFormat.YUV_420_888);
        if (yuv == null || yuv.length == 0) {
            return null;
        }
        Size best = null;
        int bestDiff = Integer.MAX_VALUE;
        int targetArea = TARGET_WIDTH * TARGET_HEIGHT;
        for (Size s : yuv) {
            int w = s.getWidth();
            int h = s.getHeight();
            if (w < 480 || h < 360) {
                continue;
            }
            if (w == TARGET_WIDTH && h == TARGET_HEIGHT) {
                return s;
            }
            if (w <= TARGET_WIDTH && h <= TARGET_HEIGHT) {
                int diff = Math.abs(targetArea - w * h);
                if (diff < bestDiff) {
                    bestDiff = diff;
                    best = s;
                }
            }
        }
        return best != null ? best : yuv[0];
    }

    @SuppressWarnings("deprecation")
    private void configureTransform(int viewWidth, int viewHeight) {
        Size size = previewSize;
        if (textureView == null || size == null || viewWidth <= 0 || viewHeight <= 0) {
            return;
        }
        int rotation = getWindowManager().getDefaultDisplay().getRotation();
        Matrix matrix = new Matrix();
        RectF viewRect = new RectF(0, 0, viewWidth, viewHeight);
        RectF bufferRect = new RectF(0, 0, size.getHeight(), size.getWidth());
        float centerX = viewRect.centerX();
        float centerY = viewRect.centerY();
        if (rotation == Surface.ROTATION_90 || rotation == Surface.ROTATION_270) {
            bufferRect.offset(centerX - bufferRect.centerX(), centerY - bufferRect.centerY());
            matrix.setRectToRect(viewRect, bufferRect, Matrix.ScaleToFit.FILL);
            float scale = Math.max(
                    (float) viewHeight / size.getHeight(),
                    (float) viewWidth / size.getWidth());
            matrix.postScale(scale, scale, centerX, centerY);
            matrix.postRotate(90 * (rotation - 2), centerX, centerY);
        } else {
            // Center-crop portrait/180 preview so it fills without stretching.
            float bufferAspect = (float) size.getHeight() / size.getWidth();
            float viewAspect = (float) viewWidth / viewHeight;
            float scaleX = 1f;
            float scaleY = 1f;
            if (bufferAspect > viewAspect) {
                scaleX = bufferAspect / viewAspect;
            } else {
                scaleY = viewAspect / bufferAspect;
            }
            matrix.setScale(scaleX, scaleY, centerX, centerY);
            if (rotation == Surface.ROTATION_180) {
                matrix.postRotate(180, centerX, centerY);
            }
        }
        textureView.setTransform(matrix);
    }

    private static void safeClose(CameraDevice camera) {
        if (camera == null) {
            return;
        }
        try {
            camera.close();
        } catch (Exception ignored) {
            // Already closed.
        }
    }

    private void closeSessionResourcesOnQrThread() {
        closeSessionResourcesAndReleaseTexture(null);
    }

    private void closeSessionResourcesAndReleaseTexture(SurfaceTexture textureToRelease) {
        final CameraCaptureSession cs;
        final CameraDevice cd;
        final ImageReader ir;
        final Surface ps;
        final SurfaceTexture stToRelease;
        synchronized (lock) {
            cs = captureSession;
            cd = cameraDevice;
            ir = imageReader;
            ps = previewSurface;
            captureSession = null;
            cameraDevice = null;
            imageReader = null;
            previewSurface = null;
            if (textureToRelease != null && pendingReleaseTexture == textureToRelease) {
                stToRelease = textureToRelease;
                pendingReleaseTexture = null;
            } else {
                stToRelease = null;
            }
        }
        if (cs != null) {
            try {
                cs.close();
            } catch (Exception ignored) {
                // Already closed.
            }
        }
        if (cd != null) {
            safeClose(cd);
        }
        if (ir != null) {
            try {
                ir.close();
            } catch (Exception ignored) {
                // Already closed.
            }
        }
        if (ps != null) {
            try {
                ps.release();
            } catch (Exception ignored) {
                // Already released.
            }
        }
        if (stToRelease != null) {
            try {
                stToRelease.release();
            } catch (Exception ignored) {
                // Already released.
            }
        }
    }

    private void showHint(String message, int color) {
        main.post(() -> {
            if (!isFinishing() && !isDestroyed() && statusHint != null) {
                main.removeCallbacks(resetHint);
                statusHint.setText(message);
                statusHint.setTextColor(color);
            }
        });
    }

    private void showInvalidQrHint() {
        main.post(() -> {
            if (!isFinishing() && !isDestroyed() && statusHint != null && !resultDelivered.get()) {
                main.removeCallbacks(resetHint);
                statusHint.setText(INVALID_HINT);
                statusHint.setTextColor(AMBER);
                main.postDelayed(resetHint, INVALID_HINT_RESET_MS);
            }
        });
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

    /** Dark translucent scrim with a centered rounded cutout and coral corner reticle brackets. */
    private static final class ScannerOverlayView extends View {
        private final Paint scrimPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint clearPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint framePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint cornerPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final RectF box = new RectF();
        private final float density;

        ScannerOverlayView(Context context) {
            super(context);
            density = context.getResources().getDisplayMetrics().density;
            setLayerType(LAYER_TYPE_SOFTWARE, null);
            scrimPaint.setColor(Color.argb(150, 10, 14, 21));
            clearPaint.setXfermode(new PorterDuffXfermode(PorterDuff.Mode.CLEAR));
            framePaint.setStyle(Paint.Style.STROKE);
            framePaint.setStrokeWidth(Math.max(1f, density));
            framePaint.setColor(Color.argb(80, 244, 247, 251));
            cornerPaint.setStyle(Paint.Style.STROKE);
            cornerPaint.setStrokeWidth(4f * density);
            cornerPaint.setStrokeCap(Paint.Cap.ROUND);
            cornerPaint.setColor(CORAL);
        }

        @Override
        protected void onDraw(Canvas canvas) {
            int w = getWidth();
            int h = getHeight();
            canvas.drawRect(0, 0, w, h, scrimPaint);

            float side = Math.min(w, h) * 0.66f;
            float left = (w - side) / 2f;
            float top = (h - side) / 2f;
            float radius = 20f * density;
            box.set(left, top, left + side, top + side);
            canvas.drawRoundRect(box, radius, radius, clearPaint);
            canvas.drawRoundRect(box, radius, radius, framePaint);

            float arm = 28f * density;
            // Top-left
            canvas.drawLine(left, top + radius, left, top + radius + arm, cornerPaint);
            canvas.drawLine(left + radius, top, left + radius + arm, top, cornerPaint);
            // Top-right
            canvas.drawLine(box.right, top + radius, box.right, top + radius + arm, cornerPaint);
            canvas.drawLine(box.right - radius, top, box.right - radius - arm, top, cornerPaint);
            // Bottom-left
            canvas.drawLine(left, box.bottom - radius, left, box.bottom - radius - arm, cornerPaint);
            canvas.drawLine(left + radius, box.bottom, left + radius + arm, box.bottom, cornerPaint);
            // Bottom-right
            canvas.drawLine(box.right, box.bottom - radius, box.right, box.bottom - radius - arm, cornerPaint);
            canvas.drawLine(box.right - radius, box.bottom, box.right - radius - arm, box.bottom, cornerPaint);
        }
    }
}
