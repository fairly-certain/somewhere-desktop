import AVFoundation
import CoreMedia
import CoreVideo
import Foundation
import PluggedInAppleSurface
import PluggedInFFI
import UIKit

/// Dedicated `AVCaptureSession` publisher producing 720p/30fps bi-planar NV12 frames
/// (`kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange`) for `PluggedInViewerSession.pushCameraNv12`.
///
/// Ownership and lifetime:
/// - A monotonic `captureGeneration` is incremented synchronously before every `start`,
///   `switchFacing`, or `stop`. `activePhysicalFacing` stays `nil` until an exact-position
///   `AVCaptureDeviceInput` is committed to the session for that generation.
/// - `stop()` clears the active state synchronously so callbacks drop immediately before calling
///   `stopRunning()` on the capture session queue.
/// - `AVCaptureConnection` rotates pixels upright once before `captureOutput`, so emitted frames
///   carry `rotationDeg: 0`.
/// Per-generation `AVCaptureVideoDataOutputSampleBufferDelegate` carrying immutable
/// `(generation, physicalFacing)` so a delayed callback queued on `outputQueue` from an earlier
/// lens can never inherit a newer generation or facing.
private final class GenerationOutputDelegate: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate {
    private weak var capturer: MobileCameraCapturer?
    private let generation: UInt64
    private let physicalFacing: PluggedInCameraFacing

    init(
        capturer: MobileCameraCapturer,
        generation: UInt64,
        physicalFacing: PluggedInCameraFacing
    ) {
        self.capturer = capturer
        self.generation = generation
        self.physicalFacing = physicalFacing
        super.init()
    }

    func captureOutput(
        _ output: AVCaptureOutput,
        didOutput sampleBuffer: CMSampleBuffer,
        from connection: AVCaptureConnection
    ) {
        capturer?.handleSampleBuffer(
            sampleBuffer,
            generation: generation,
            physicalFacing: physicalFacing
        )
    }
}

final class MobileCameraCapturer: NSObject, @unchecked Sendable {
    struct Nv12Frame: Sendable {
        let y: Data
        let uv: Data
        let width: Int32
        let height: Int32
        let yStride: Int32
        let uvStride: Int32
        let facing: PluggedInCameraFacing
        /// Always `0`: `AVCaptureConnection` rotates pixels upright once before `captureOutput`.
        let rotationDeg: Int32
        let generation: UInt64
        let captureTsUs: UInt64
    }

    private let sessionQueue = DispatchQueue(label: "dev.fairlycertain.somewhere.camera.session")
    private let outputQueue = DispatchQueue(label: "dev.fairlycertain.somewhere.camera.output", qos: .userInitiated)
    private let stateLock = NSLock()

    private var captureSession: AVCaptureSession?
    private var currentInput: AVCaptureDeviceInput?
    private var videoOutput: AVCaptureVideoDataOutput?
    private var outputDelegate: GenerationOutputDelegate?
    private var activeDevice: AVCaptureDevice?
    private var rotationCoordinatorStorage: Any?
    private var orientationObserver: NSObjectProtocol?
    private var captureGeneration: UInt64 = 0
    private var activePhysicalFacing: PluggedInCameraFacing?
    private var targetFacingValue: PluggedInCameraFacing = .front
    private var isActive = false
    private var frameInFlight = false
    private var onFrame: (@MainActor (Nv12Frame) -> Void)?
    private var onError: (@MainActor (String) -> Void)?

    var currentGeneration: UInt64 {
        stateLock.lock()
        let gen = captureGeneration
        stateLock.unlock()
        return gen
    }

    var isActiveState: Bool {
        stateLock.lock()
        let active = isActive
        stateLock.unlock()
        return active
    }

    var active: Bool {
        isActiveState
    }

    var targetFacing: PluggedInCameraFacing {
        stateLock.lock()
        let facing = targetFacingValue
        stateLock.unlock()
        return facing
    }

    /// Start capturing from `facing` (requires camera permission already granted).
    func start(
        facing: PluggedInCameraFacing,
        onFrame: @escaping @MainActor (Nv12Frame) -> Void,
        onError: @escaping @MainActor (String) -> Void
    ) {
        let authorized = AVCaptureDevice.authorizationStatus(for: .video) == .authorized
        guard authorized else {
            Task { @MainActor in onError("Camera permission required.") }
            return
        }

        stateLock.lock()
        captureGeneration &+= 1
        let gen = captureGeneration
        targetFacingValue = facing
        activePhysicalFacing = nil
        self.onFrame = onFrame
        self.onError = onError
        self.isActive = true
        self.frameInFlight = false
        stateLock.unlock()

        registerOrientationObserver()
        sessionQueue.async { [weak self] in
            self?.configureAndStartOnQueue(generation: gen, facing: facing)
        }
    }

    /// Switch between front and back camera lenses while active.
    func switchFacing(to facing: PluggedInCameraFacing) {
        stateLock.lock()
        guard isActive else {
            stateLock.unlock()
            return
        }
        captureGeneration &+= 1
        let gen = captureGeneration
        targetFacingValue = facing
        activePhysicalFacing = nil
        stateLock.unlock()

        sessionQueue.async { [weak self] in
            self?.reconfigureInputOnQueue(generation: gen, facing: facing)
        }
    }

    /// Immediately invalidate the active generation and tear down the `AVCaptureSession`.
    func stop() {
        unregisterOrientationObserver()
        stateLock.lock()
        captureGeneration &+= 1
        isActive = false
        activePhysicalFacing = nil
        frameInFlight = false
        onFrame = nil
        onError = nil
        let runningSession = captureSession
        stateLock.unlock()

        if let runningSession {
            sessionQueue.async { [weak self] in
                runningSession.stopRunning()
                self?.teardownOnQueue(session: runningSession)
            }
        } else {
            sessionQueue.async { [weak self] in
                guard let self, let session = self.captureSession else { return }
                session.stopRunning()
                self.teardownOnQueue(session: session)
            }
        }
    }

    deinit {
        unregisterOrientationObserver()
    }

    private func isCurrentGeneration(_ gen: UInt64) -> Bool {
        stateLock.lock()
        let ok = isActive && captureGeneration == gen
        stateLock.unlock()
        return ok
    }

    private func emitError(generation gen: UInt64, _ message: String) {
        stateLock.lock()
        guard captureGeneration == gen else {
            stateLock.unlock()
            return
        }
        let handler = onError
        stateLock.unlock()
        guard let handler else { return }
        Task { @MainActor in handler(message) }
    }

    private func stopOnFailure(generation gen: UInt64, _ message: String) {
        emitError(generation: gen, message)
        stateLock.lock()
        if captureGeneration == gen {
            captureGeneration &+= 1
            isActive = false
            activePhysicalFacing = nil
            frameInFlight = false
        }
        stateLock.unlock()
        unregisterOrientationObserver()
    }

    private func registerOrientationObserver() {
        unregisterOrientationObserver()
        let observer = NotificationCenter.default.addObserver(
            forName: UIDevice.orientationDidChangeNotification,
            object: nil,
            queue: nil
        ) { [weak self] _ in
            self?.sessionQueue.async { [weak self] in
                self?.refreshConnectionOrientationOnQueue()
            }
        }
        stateLock.lock()
        orientationObserver = observer
        stateLock.unlock()
        Task { @MainActor in
            UIDevice.current.beginGeneratingDeviceOrientationNotifications()
        }
    }

    private func unregisterOrientationObserver() {
        stateLock.lock()
        let observer = orientationObserver
        orientationObserver = nil
        stateLock.unlock()
        if let observer {
            NotificationCenter.default.removeObserver(observer)
            Task { @MainActor in
                UIDevice.current.endGeneratingDeviceOrientationNotifications()
            }
        }
    }

    private func refreshConnectionOrientationOnQueue() {
        stateLock.lock()
        guard isActive, let output = videoOutput, let device = activeDevice else {
            stateLock.unlock()
            return
        }
        stateLock.unlock()
        applyConnectionOrientation(output: output, device: device)
    }

    private func configureAndStartOnQueue(generation gen: UInt64, facing: PluggedInCameraFacing) {
        guard isCurrentGeneration(gen) else { return }
        if let existing = captureSession {
            existing.stopRunning()
            teardownOnQueue(session: existing)
        }

        guard let device = selectCamera(for: facing) else {
            stopOnFailure(
                generation: gen,
                "No \(facing == .back ? "back" : "front") camera available on this device."
            )
            return
        }

        let input: AVCaptureDeviceInput
        do {
            input = try AVCaptureDeviceInput(device: device)
        } catch {
            stopOnFailure(generation: gen, "Camera unavailable: \(error.localizedDescription)")
            return
        }

        let session = AVCaptureSession()
        session.beginConfiguration()
        if session.canSetSessionPreset(.hd1280x720) {
            session.sessionPreset = .hd1280x720
        } else if session.canSetSessionPreset(.vga640x480) {
            session.sessionPreset = .vga640x480
        }

        guard session.canAddInput(input) else {
            session.commitConfiguration()
            stopOnFailure(generation: gen, "Could not attach camera input.")
            return
        }
        session.addInput(input)

        let output = AVCaptureVideoDataOutput()
        output.videoSettings = [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        ]
        output.alwaysDiscardsLateVideoFrames = true
        let delegate = GenerationOutputDelegate(
            capturer: self,
            generation: gen,
            physicalFacing: facing
        )
        output.setSampleBufferDelegate(delegate, queue: outputQueue)

        guard session.canAddOutput(output) else {
            output.setSampleBufferDelegate(nil, queue: nil)
            session.commitConfiguration()
            stopOnFailure(generation: gen, "Could not attach camera video output.")
            return
        }
        session.addOutput(output)
        updateRotationCoordinator(for: device)
        applyConnectionOrientation(output: output, device: device)
        session.commitConfiguration()

        configureFrameRate(device: device, targetFps: 30)

        stateLock.lock()
        guard isActive, captureGeneration == gen else {
            stateLock.unlock()
            output.setSampleBufferDelegate(nil, queue: nil)
            return
        }
        captureSession = session
        currentInput = input
        videoOutput = output
        outputDelegate = delegate
        activeDevice = device
        activePhysicalFacing = facing
        stateLock.unlock()

        session.startRunning()
        if !isCurrentGeneration(gen) {
            session.stopRunning()
            teardownOnQueue(session: session)
        }
    }

    private func reconfigureInputOnQueue(generation gen: UInt64, facing: PluggedInCameraFacing) {
        guard isCurrentGeneration(gen) else { return }
        guard let session = captureSession else {
            // A rapid flip during initial setup may have superseded the opening generation before
            // `captureSession` was installed; recreate the session for the latest generation.
            configureAndStartOnQueue(generation: gen, facing: facing)
            return
        }
        guard let device = selectCamera(for: facing) else {
            stopOnFailure(
                generation: gen,
                "No \(facing == .back ? "back" : "front") camera available on this device."
            )
            session.stopRunning()
            teardownOnQueue(session: session)
            return
        }

        let nextInput: AVCaptureDeviceInput
        do {
            nextInput = try AVCaptureDeviceInput(device: device)
        } catch {
            stopOnFailure(generation: gen, "Could not switch camera: \(error.localizedDescription)")
            session.stopRunning()
            teardownOnQueue(session: session)
            return
        }

        // Detach the previous-generation delegate before swapping the lens input so no old-lens
        // callback can be scheduled after reconfiguration begins.
        if let output = videoOutput {
            output.setSampleBufferDelegate(nil, queue: nil)
        }

        session.beginConfiguration()
        if let oldInput = currentInput {
            session.removeInput(oldInput)
        }
        guard session.canAddInput(nextInput) else {
            session.commitConfiguration()
            stopOnFailure(generation: gen, "Could not switch camera input.")
            session.stopRunning()
            teardownOnQueue(session: session)
            return
        }
        session.addInput(nextInput)
        updateRotationCoordinator(for: device)
        if let output = videoOutput {
            applyConnectionOrientation(output: output, device: device)
        }
        session.commitConfiguration()
        configureFrameRate(device: device, targetFps: 30)

        // Drain any already-queued pre-flip callbacks on `outputQueue` before attaching the
        // new generation's delegate. Safe: `outputQueue` never blocks on `sessionQueue`.
        outputQueue.sync {}

        let nextDelegate = GenerationOutputDelegate(
            capturer: self,
            generation: gen,
            physicalFacing: facing
        )

        stateLock.lock()
        guard isActive, captureGeneration == gen else {
            stateLock.unlock()
            session.stopRunning()
            teardownOnQueue(session: session)
            return
        }
        currentInput = nextInput
        outputDelegate = nextDelegate
        activeDevice = device
        activePhysicalFacing = facing
        let outputToBind = videoOutput
        stateLock.unlock()

        outputToBind?.setSampleBufferDelegate(nextDelegate, queue: outputQueue)
    }

    private func teardownOnQueue(session: AVCaptureSession) {
        session.beginConfiguration()
        for input in session.inputs {
            session.removeInput(input)
        }
        for output in session.outputs {
            if let video = output as? AVCaptureVideoDataOutput {
                video.setSampleBufferDelegate(nil, queue: nil)
            }
            session.removeOutput(output)
        }
        session.commitConfiguration()

        stateLock.lock()
        if captureSession === session {
            captureSession = nil
            currentInput = nil
            videoOutput = nil
            outputDelegate = nil
            activeDevice = nil
            rotationCoordinatorStorage = nil
            activePhysicalFacing = nil
        }
        stateLock.unlock()
    }

    /// Strict lens match: NEVER fall back to `AVCaptureDevice.default(for: .video)`.
    private func selectCamera(for facing: PluggedInCameraFacing) -> AVCaptureDevice? {
        let position: AVCaptureDevice.Position = facing == .back ? .back : .front
        if let wide = AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: position),
           wide.position == position {
            return wide
        }
        let discovery = AVCaptureDevice.DiscoverySession(
            deviceTypes: [
                .builtInWideAngleCamera,
                .builtInUltraWideCamera,
                .builtInDualCamera,
                .builtInDualWideCamera,
                .builtInTripleCamera,
                .builtInTrueDepthCamera,
            ],
            mediaType: .video,
            position: position
        )
        return discovery.devices.first { $0.position == position }
    }

    private func updateRotationCoordinator(for device: AVCaptureDevice) {
        if #available(iOS 17.0, *) {
            rotationCoordinatorStorage = AVCaptureDevice.RotationCoordinator(
                device: device,
                previewLayer: nil
            )
        } else {
            rotationCoordinatorStorage = nil
        }
    }

    private func configureFrameRate(device: AVCaptureDevice, targetFps: Double) {
        let supported = device.activeFormat.videoSupportedFrameRateRanges.contains {
            $0.minFrameRate <= targetFps && targetFps <= $0.maxFrameRate
        }
        guard supported else { return }
        do {
            try device.lockForConfiguration()
            defer { device.unlockForConfiguration() }
            let duration = CMTime(value: 1, timescale: CMTimeScale(targetFps))
            device.activeVideoMinFrameDuration = duration
            device.activeVideoMaxFrameDuration = duration
        } catch {
            // Non-fatal: continue with the device's default frame rate.
        }
    }

    private func applyConnectionOrientation(output: AVCaptureVideoDataOutput, device: AVCaptureDevice) {
        guard let connection = output.connection(with: .video) else { return }
        if #available(iOS 17.0, *) {
            let coordinator = (rotationCoordinatorStorage as? AVCaptureDevice.RotationCoordinator)
                ?? AVCaptureDevice.RotationCoordinator(device: device, previewLayer: nil)
            let angle = coordinator.videoRotationAngleForHorizonLevelCapture
            if connection.isVideoRotationAngleSupported(angle) {
                connection.videoRotationAngle = angle
            }
        } else if connection.isVideoOrientationSupported {
            if let orientation = Self.videoOrientation(for: UIDevice.current.orientation) {
                connection.videoOrientation = orientation
            }
        }
    }

    private static func videoOrientation(for deviceOrientation: UIDeviceOrientation) -> AVCaptureVideoOrientation? {
        switch deviceOrientation {
        case .portrait:
            return .portrait
        case .portraitUpsideDown:
            return .portraitUpsideDown
        case .landscapeLeft:
            // Device rotated left means the camera needs landscapeRight output to stay upright.
            return .landscapeRight
        case .landscapeRight:
            return .landscapeLeft
        case .faceUp, .faceDown, .unknown:
            return nil
        @unknown default:
            return nil
        }
    }

    fileprivate func handleSampleBuffer(
        _ sampleBuffer: CMSampleBuffer,
        generation frameGeneration: UInt64,
        physicalFacing confirmedFacing: PluggedInCameraFacing
    ) {
        // Call the C clock function directly to avoid hopping to @MainActor before frame copy;
        // this is the exact clock domain wrapped by PluggedInViewerSession.monotonicUs().
        let capturedTsUs = plugged_in_ios_monotonic_us()

        stateLock.lock()
        guard isActive,
              !frameInFlight,
              captureGeneration == frameGeneration,
              activePhysicalFacing == confirmedFacing,
              let handler = onFrame
        else {
            stateLock.unlock()
            return
        }
        frameInFlight = true
        stateLock.unlock()

        let releaseInFlight: () -> Void = { [weak self] in
            guard let self else { return }
            self.stateLock.lock()
            self.frameInFlight = false
            self.stateLock.unlock()
        }

        guard capturedTsUs > 0 else {
            releaseInFlight()
            return
        }
        guard let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else {
            releaseInFlight()
            return
        }
        let status = CVPixelBufferLockBaseAddress(pixelBuffer, .readOnly)
        guard status == kCVReturnSuccess else {
            releaseInFlight()
            return
        }
        defer { CVPixelBufferUnlockBaseAddress(pixelBuffer, .readOnly) }

        guard CVPixelBufferGetPlaneCount(pixelBuffer) >= 2 else {
            releaseInFlight()
            return
        }
        let width = CVPixelBufferGetWidth(pixelBuffer)
        let height = CVPixelBufferGetHeight(pixelBuffer)
        guard width >= 16, height >= 16, width % 2 == 0, height % 2 == 0 else {
            releaseInFlight()
            return
        }
        let yStride = CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 0)
        let uvStride = CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 1)
        guard yStride >= width, uvStride >= width,
              let yBase = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 0),
              let uvBase = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 1)
        else {
            releaseInFlight()
            return
        }

        let yLen = yStride * height
        let uvLen = uvStride * (height / 2)
        let yData = Data(bytes: yBase, count: yLen)
        let uvData = Data(bytes: uvBase, count: uvLen)
        let frame = Nv12Frame(
            y: yData,
            uv: uvData,
            width: Int32(width),
            height: Int32(height),
            yStride: Int32(yStride),
            uvStride: Int32(uvStride),
            facing: confirmedFacing,
            rotationDeg: 0, // Upright output from AVCaptureConnection.
            generation: frameGeneration,
            captureTsUs: capturedTsUs
        )

        guard isCurrentGeneration(frameGeneration) else {
            releaseInFlight()
            return
        }

        Task { @MainActor [weak self] in
            defer { releaseInFlight() }
            guard let self, self.isCurrentGeneration(frameGeneration) else { return }
            handler(frame)
        }
    }
}
