package dev.fairlycertain.somewhere;

import android.annotation.SuppressLint;
import android.content.Context;
import android.graphics.ImageFormat;
import android.hardware.camera2.CameraAccessException;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.Image;
import android.media.ImageReader;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Range;
import android.util.Size;
import android.view.Display;
import android.view.Surface;
import android.view.WindowManager;

import java.nio.ByteBuffer;
import java.util.Collections;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicLong;

import dev.pluggedin.surface.PluggedInNativeBridge;
import dev.pluggedin.surface.PluggedInViewerSession;

/**
 * Dedicated Camera2 + {@link ImageReader} ({@code YUV_420_888}) publisher converting frames into
 * tightly packed NV12 planes and forwarding them to {@link PluggedInViewerSession#pushCameraNv12}.
 *
 * <p>A single {@code HandlerThread("somewhere-cam")} stays alive across start/stop/switchFacing
 * cycles until {@link #release()}. Closing {@link CameraCaptureSession}, {@link CameraDevice},
 * and {@link ImageReader} is strictly serialized onto that thread so {@code imageReader.close()}
 * never races an in-flight {@code onImageAvailable} read. Every open binds an immutable
 * {@code (openGen, physicalFacing, sensorOrientation)} tuple to its callbacks so stale frames and
 * obsolete {@code onOpened} deliveries fail closed.
 */
final class MobileCameraCapturer {
    interface ErrorListener {
        void onError(String message);
    }

    private static final int TARGET_WIDTH = 1280;
    private static final int TARGET_HEIGHT = 720;
    private static final long RELEASE_JOIN_MS = 250L;

    private final Context context;
    private final CameraManager cameraManager;
    private final AtomicLong captureGeneration = new AtomicLong(0L);
    private final AtomicBoolean released = new AtomicBoolean(false);
    private final Object lock = new Object();

    private volatile boolean active = false;
    private volatile int targetFacing = PluggedInNativeBridge.CAMERA_FACING_FRONT;

    private HandlerThread thread;
    private Handler handler;
    private CameraDevice cameraDevice;
    private CameraCaptureSession captureSession;
    private ImageReader imageReader;
    private PluggedInViewerSession viewerSession;
    private ErrorListener errorListener;
    private byte[] yBuffer;
    private byte[] uvBuffer;

    MobileCameraCapturer(Context context) {
        this.context = context.getApplicationContext();
        this.cameraManager = (CameraManager) this.context.getSystemService(Context.CAMERA_SERVICE);
    }

    boolean isActive() {
        return active && !released.get();
    }

    int targetFacing() {
        return targetFacing;
    }

    void start(int facing, PluggedInViewerSession session, ErrorListener onError) {
        if (cameraManager == null) {
            if (onError != null) {
                onError.onError("Camera service unavailable.");
            }
            return;
        }
        final long openGen;
        final Handler h;
        synchronized (lock) {
            if (released.get()) {
                return;
            }
            openGen = captureGeneration.incrementAndGet();
            this.viewerSession = session;
            this.errorListener = onError;
            this.targetFacing = facing;
            this.active = true;
            ensureThreadLocked();
            h = handler;
        }
        h.post(() -> {
            closeSessionResourcesOnCameraThread();
            openCameraOnThread(openGen, facing, session);
        });
    }

    void switchFacing(int facing) {
        final long openGen;
        final Handler h;
        final PluggedInViewerSession session;
        synchronized (lock) {
            if (released.get() || !active || handler == null) {
                return;
            }
            openGen = captureGeneration.incrementAndGet();
            this.targetFacing = facing;
            h = handler;
            session = viewerSession;
        }
        h.post(() -> {
            closeSessionResourcesOnCameraThread();
            openCameraOnThread(openGen, facing, session);
        });
    }

    /**
     * Synchronously invalidate the active generation and schedule closing Camera2 resources on
     * the camera thread so {@code imageReader.close()} never races {@code onImageAvailable}.
     */
    void stop() {
        captureGeneration.incrementAndGet();
        active = false;
        final Handler h;
        synchronized (lock) {
            h = handler;
        }
        if (h != null) {
            h.post(this::closeSessionResourcesOnCameraThread);
        }
    }

    /** Stop capture, close resources on the camera thread, and quit the thread (call from {@code onDestroy}). */
    void release() {
        released.set(true);
        active = false;
        captureGeneration.incrementAndGet();
        final HandlerThread oldThread;
        final Handler oldHandler;
        synchronized (lock) {
            oldThread = thread;
            oldHandler = handler;
            thread = null;
            handler = null;
            viewerSession = null;
            errorListener = null;
        }
        if (oldHandler != null && oldThread != null) {
            oldHandler.post(() -> {
                closeSessionResourcesOnCameraThread();
                oldThread.quitSafely();
            });
            try {
                oldThread.join(RELEASE_JOIN_MS);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
        } else if (oldThread != null) {
            oldThread.quitSafely();
        }
    }

    private void ensureThreadLocked() {
        if (thread == null) {
            thread = new HandlerThread("somewhere-cam");
            thread.start();
            handler = new Handler(thread.getLooper());
        }
    }

    @SuppressLint("MissingPermission")
    private void openCameraOnThread(long openGen, int requestedFacing, PluggedInViewerSession session) {
        if (released.get() || openGen != captureGeneration.get() || session == null) {
            return;
        }
        try {
            String cameraId = findCameraId(requestedFacing);
            if (cameraId == null) {
                failForGeneration(openGen,
                        "No " + (requestedFacing == PluggedInNativeBridge.CAMERA_FACING_BACK ? "back" : "front")
                                + " camera available on this device.");
                return;
            }
            CameraCharacteristics chars = cameraManager.getCameraCharacteristics(cameraId);
            Integer lens = chars.get(CameraCharacteristics.LENS_FACING);
            int expectedLens = requestedFacing == PluggedInNativeBridge.CAMERA_FACING_BACK
                    ? CameraCharacteristics.LENS_FACING_BACK
                    : CameraCharacteristics.LENS_FACING_FRONT;
            if (lens == null || lens != expectedLens) {
                failForGeneration(openGen, "Requested camera lens is unavailable.");
                return;
            }
            final int physicalFacing = requestedFacing;
            Integer orient = chars.get(CameraCharacteristics.SENSOR_ORIENTATION);
            final int sensorOrientation = orient != null ? orient : 0;

            StreamConfigurationMap map = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
            Size size = chooseSize(map);
            if (size == null) {
                failForGeneration(openGen, "Camera has no supported YUV_420_888 size.");
                return;
            }
            int w = size.getWidth();
            int h = size.getHeight();
            yBuffer = new byte[w * h];
            uvBuffer = new byte[w * (h / 2)];

            final Handler callbackHandler;
            synchronized (lock) {
                if (released.get() || openGen != captureGeneration.get() || handler == null) {
                    return;
                }
                callbackHandler = handler;
            }

            ImageReader reader = ImageReader.newInstance(w, h, ImageFormat.YUV_420_888, 2);
            reader.setOnImageAvailableListener(
                    r -> onImageAvailable(r, openGen, physicalFacing, sensorOrientation, session),
                    callbackHandler);
            synchronized (lock) {
                if (released.get() || openGen != captureGeneration.get()) {
                    reader.close();
                    return;
                }
                imageReader = reader;
            }

            cameraManager.openCamera(cameraId, new CameraDevice.StateCallback() {
                @Override
                public void onOpened(CameraDevice camera) {
                    if (released.get() || openGen != captureGeneration.get()) {
                        camera.close();
                        return;
                    }
                    synchronized (lock) {
                        if (released.get() || openGen != captureGeneration.get()) {
                            camera.close();
                            return;
                        }
                        cameraDevice = camera;
                    }
                    createCaptureSession(openGen, camera, reader, chars);
                }

                @Override
                public void onDisconnected(CameraDevice camera) {
                    camera.close();
                    synchronized (lock) {
                        if (cameraDevice == camera) {
                            cameraDevice = null;
                        }
                    }
                    failForGeneration(openGen, "Camera disconnected.");
                }

                @Override
                public void onError(CameraDevice camera, int error) {
                    camera.close();
                    synchronized (lock) {
                        if (cameraDevice == camera) {
                            cameraDevice = null;
                        }
                    }
                    failForGeneration(openGen, "Camera error (" + error + ").");
                }
            }, callbackHandler);
        } catch (CameraAccessException | SecurityException | IllegalArgumentException e) {
            closeSessionResourcesOnCameraThread();
            failForGeneration(openGen, "Camera unavailable: " + e.getMessage());
        }
    }

    @SuppressWarnings("deprecation")
    private void createCaptureSession(
            long openGen,
            CameraDevice camera,
            ImageReader reader,
            CameraCharacteristics chars) {
        if (released.get() || openGen != captureGeneration.get()) {
            return;
        }
        try {
            final Handler callbackHandler;
            synchronized (lock) {
                if (released.get() || openGen != captureGeneration.get() || handler == null) {
                    return;
                }
                callbackHandler = handler;
            }
            Surface target = reader.getSurface();
            CaptureRequest.Builder req = camera.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
            req.addTarget(target);
            Range<Integer> fpsRange = chooseFpsRange(chars);
            if (fpsRange != null) {
                req.set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, fpsRange);
            }
            camera.createCaptureSession(
                    Collections.singletonList(target),
                    new CameraCaptureSession.StateCallback() {
                        @Override
                        public void onConfigured(CameraCaptureSession session) {
                            synchronized (lock) {
                                if (released.get()
                                        || openGen != captureGeneration.get()
                                        || cameraDevice != camera) {
                                    session.close();
                                    return;
                                }
                                captureSession = session;
                            }
                            try {
                                session.setRepeatingRequest(req.build(), null, callbackHandler);
                            } catch (CameraAccessException | IllegalStateException e) {
                                failForGeneration(openGen, "Camera preview failed: " + e.getMessage());
                            }
                        }

                        @Override
                        public void onConfigureFailed(CameraCaptureSession session) {
                            session.close();
                            failForGeneration(openGen, "Camera session configuration failed.");
                        }
                    },
                    callbackHandler);
        } catch (CameraAccessException | IllegalStateException e) {
            failForGeneration(openGen, "Camera session failed: " + e.getMessage());
        }
    }

    private void onImageAvailable(
            ImageReader reader,
            long openGen,
            int physicalFacing,
            int sensorOrientation,
            PluggedInViewerSession session) {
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
            final long capturedTsUs = PluggedInViewerSession.monotonicUs();
            if (released.get() || openGen != captureGeneration.get() || session == null) {
                return;
            }
            int width = image.getWidth();
            int height = image.getHeight();
            if (width < 16 || height < 16 || (width & 1) != 0 || (height & 1) != 0) {
                return;
            }
            Image.Plane[] planes = image.getPlanes();
            if (planes == null || planes.length < 3) {
                return;
            }
            int expectedY = width * height;
            int expectedUv = width * (height / 2);
            if (yBuffer == null || yBuffer.length < expectedY) {
                yBuffer = new byte[expectedY];
            }
            if (uvBuffer == null || uvBuffer.length < expectedUv) {
                uvBuffer = new byte[expectedUv];
            }
            if (!packYuv420ToNv12(planes, width, height, yBuffer, uvBuffer)) {
                return;
            }
            int rotationDeg = computeRotationDeg(physicalFacing, sensorOrientation);
            if (released.get() || openGen != captureGeneration.get() || capturedTsUs <= 0L) {
                return;
            }
            session.pushCameraNv12(
                    yBuffer,
                    uvBuffer,
                    width,
                    height,
                    width,
                    width,
                    physicalFacing,
                    rotationDeg,
                    capturedTsUs);
        } finally {
            image.close();
        }
    }

    /**
     * Safely pack {@code YUV_420_888} planes into tightly packed NV12 ({@code yOut} length
     * {@code width*height}, {@code uvOut} length {@code width*(height/2)}) handling arbitrary
     * {@code rowStride} and {@code pixelStride} for all three planes.
     */
    static boolean packYuv420ToNv12(
            Image.Plane[] planes,
            int width,
            int height,
            byte[] yOut,
            byte[] uvOut) {
        Image.Plane yPlane = planes[0];
        Image.Plane uPlane = planes[1];
        Image.Plane vPlane = planes[2];

        ByteBuffer yBuf = yPlane.getBuffer().duplicate();
        int yRowStride = yPlane.getRowStride();
        int yPixelStride = yPlane.getPixelStride();
        int yLimit = yBuf.limit();

        for (int row = 0; row < height; row++) {
            int rowBase = row * yRowStride;
            int dstBase = row * width;
            if (yPixelStride == 1) {
                if (rowBase + width > yLimit) {
                    return false;
                }
                yBuf.position(rowBase);
                yBuf.get(yOut, dstBase, width);
            } else {
                for (int col = 0; col < width; col++) {
                    int idx = rowBase + col * yPixelStride;
                    if (idx >= yLimit) {
                        return false;
                    }
                    yOut[dstBase + col] = yBuf.get(idx);
                }
            }
        }

        ByteBuffer uBuf = uPlane.getBuffer().duplicate();
        ByteBuffer vBuf = vPlane.getBuffer().duplicate();
        int uRowStride = uPlane.getRowStride();
        int vRowStride = vPlane.getRowStride();
        int uPixelStride = uPlane.getPixelStride();
        int vPixelStride = vPlane.getPixelStride();
        int uLimit = uBuf.limit();
        int vLimit = vBuf.limit();

        int chromaHeight = height / 2;
        int chromaWidth = width / 2;
        for (int row = 0; row < chromaHeight; row++) {
            int uRowBase = row * uRowStride;
            int vRowBase = row * vRowStride;
            int dstBase = row * width;
            for (int col = 0; col < chromaWidth; col++) {
                int uIdx = uRowBase + col * uPixelStride;
                int vIdx = vRowBase + col * vPixelStride;
                if (uIdx >= uLimit || vIdx >= vLimit) {
                    return false;
                }
                uvOut[dstBase + col * 2] = uBuf.get(uIdx);
                uvOut[dstBase + col * 2 + 1] = vBuf.get(vIdx);
            }
        }
        return true;
    }

    private String findCameraId(int desiredFacing) throws CameraAccessException {
        int wantLens = desiredFacing == PluggedInNativeBridge.CAMERA_FACING_BACK
                ? CameraCharacteristics.LENS_FACING_BACK
                : CameraCharacteristics.LENS_FACING_FRONT;
        for (String id : cameraManager.getCameraIdList()) {
            CameraCharacteristics chars = cameraManager.getCameraCharacteristics(id);
            Integer lens = chars.get(CameraCharacteristics.LENS_FACING);
            if (lens != null && lens == wantLens) {
                return id;
            }
        }
        return null;
    }

    private static Size chooseSize(StreamConfigurationMap map) {
        if (map == null) {
            return null;
        }
        Size[] sizes = map.getOutputSizes(ImageFormat.YUV_420_888);
        if (sizes == null || sizes.length == 0) {
            return null;
        }
        Size best = null;
        int bestAreaDiff = Integer.MAX_VALUE;
        int targetArea = TARGET_WIDTH * TARGET_HEIGHT;
        for (Size s : sizes) {
            int w = s.getWidth();
            int h = s.getHeight();
            if (w < 16 || h < 16 || (w & 1) != 0 || (h & 1) != 0) {
                continue;
            }
            if (w == TARGET_WIDTH && h == TARGET_HEIGHT) {
                return s;
            }
            if (w <= TARGET_WIDTH && h <= TARGET_HEIGHT) {
                int diff = Math.abs(targetArea - w * h);
                if (diff < bestAreaDiff) {
                    bestAreaDiff = diff;
                    best = s;
                }
            }
        }
        if (best != null) {
            return best;
        }
        for (Size s : sizes) {
            int w = s.getWidth();
            int h = s.getHeight();
            if (w >= 16 && h >= 16 && (w & 1) == 0 && (h & 1) == 0) {
                return s;
            }
        }
        return null;
    }

    private static Range<Integer> chooseFpsRange(CameraCharacteristics chars) {
        Range<Integer>[] ranges = chars.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES);
        if (ranges == null) {
            return null;
        }
        Range<Integer> best = null;
        for (Range<Integer> r : ranges) {
            if (r.getUpper() == 30 && r.getLower() == 30) {
                return r;
            }
            if (r.getUpper() == 30 && (best == null || r.getLower() > best.getLower())) {
                best = r;
            }
        }
        return best;
    }

    @SuppressWarnings("deprecation")
    private int computeRotationDeg(int physicalFacing, int sensorOrientation) {
        int displayDeg = 0;
        WindowManager wm = (WindowManager) context.getSystemService(Context.WINDOW_SERVICE);
        if (wm != null) {
            Display display = wm.getDefaultDisplay();
            if (display != null) {
                switch (display.getRotation()) {
                    case Surface.ROTATION_90:
                        displayDeg = 90;
                        break;
                    case Surface.ROTATION_180:
                        displayDeg = 180;
                        break;
                    case Surface.ROTATION_270:
                        displayDeg = 270;
                        break;
                    default:
                        displayDeg = 0;
                        break;
                }
            }
        }
        int raw = physicalFacing == PluggedInNativeBridge.CAMERA_FACING_FRONT
                ? (sensorOrientation + displayDeg) % 360
                : (sensorOrientation - displayDeg + 360) % 360;
        // Snap strictly to the 0/90/180/270 degrees accepted by validate_camera_nv12_ffi.
        return ((raw + 45) / 90) * 90 % 360;
    }

    private void closeSessionResourcesOnCameraThread() {
        final CameraCaptureSession cs;
        final CameraDevice cd;
        final ImageReader ir;
        synchronized (lock) {
            cs = captureSession;
            cd = cameraDevice;
            ir = imageReader;
            captureSession = null;
            cameraDevice = null;
            imageReader = null;
        }
        closeQuietly(cs, cd, ir);
    }

    private static void closeQuietly(CameraCaptureSession cs, CameraDevice cd, ImageReader ir) {
        if (cs != null) {
            try {
                cs.close();
            } catch (Exception ignored) {
                // Already closed.
            }
        }
        if (cd != null) {
            try {
                cd.close();
            } catch (Exception ignored) {
                // Already closed.
            }
        }
        if (ir != null) {
            try {
                ir.close();
            } catch (Exception ignored) {
                // Already closed.
            }
        }
    }

    private void failForGeneration(long openGen, String message) {
        final ErrorListener listener;
        synchronized (lock) {
            if (released.get() || openGen != captureGeneration.get()) {
                return;
            }
            active = false;
            listener = errorListener;
        }
        if (listener != null) {
            listener.onError(message);
        }
    }
}
