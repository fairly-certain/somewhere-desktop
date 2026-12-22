import PluggedInAppleSurface
import SwiftUI
import UIKit

/// Pure US-ANSI ASCII/punctuation to USB HID Usage Page `0x07` mapper for iOS software typing,
/// dictation, and clipboard paste (normalising smart quotes/dashes to plain ASCII).
enum SoftKeyboardHidMapper {
    static let hidLeftShift: UInt16 = 0xE1
    static let hidEnter: UInt16 = 0x28
    static let hidEscape: UInt16 = 0x29
    static let hidBackspace: UInt16 = 0x2A
    static let hidTab: UInt16 = 0x2B
    static let hidSpace: UInt16 = 0x2C
    static let hidDelete: UInt16 = 0x4C

    static let immediateScalarLimit = 16
    static let maxBulkCommitScalars = 4096
    static let maxTextCommitUtf8Bytes = 16 * 512
    static let maxQueuedStrokes = maxBulkCommitScalars * 2
    static let bulkChunkSize = 12
    static let bulkTickInterval: DispatchTimeInterval = .milliseconds(12)

    struct HidStroke: Equatable {
        let hid: UInt16
        let shift: Bool
    }

    static func normalizeScalar(_ scalar: Unicode.Scalar) -> Unicode.Scalar {
        switch scalar.value {
        case 0x2018, 0x2019: return "'"
        case 0x201C, 0x201D: return "\""
        case 0x2013, 0x2014: return "-"
        case 0x00A0: return " "
        default: return scalar
        }
    }

    static func mapScalar(_ raw: Unicode.Scalar) -> HidStroke? {
        let s = normalizeScalar(raw)
        let v = s.value
        if v >= 0x61 && v <= 0x7A { // a..z
            return HidStroke(hid: UInt16(0x04 + (v - 0x61)), shift: false)
        }
        if v >= 0x41 && v <= 0x5A { // A..Z
            return HidStroke(hid: UInt16(0x04 + (v - 0x41)), shift: true)
        }
        if v >= 0x31 && v <= 0x39 { // 1..9
            return HidStroke(hid: UInt16(0x1E + (v - 0x31)), shift: false)
        }
        switch s {
        case "0": return HidStroke(hid: 0x27, shift: false)
        case "\n", "\r": return HidStroke(hid: hidEnter, shift: false)
        case "\t": return HidStroke(hid: hidTab, shift: false)
        case "\u{08}": return HidStroke(hid: hidBackspace, shift: false)
        case "\u{1B}": return HidStroke(hid: hidEscape, shift: false)
        case " ": return HidStroke(hid: hidSpace, shift: false)
        case "!": return HidStroke(hid: 0x1E, shift: true)
        case "@": return HidStroke(hid: 0x1F, shift: true)
        case "#": return HidStroke(hid: 0x20, shift: true)
        case "$": return HidStroke(hid: 0x21, shift: true)
        case "%": return HidStroke(hid: 0x22, shift: true)
        case "^": return HidStroke(hid: 0x23, shift: true)
        case "&": return HidStroke(hid: 0x24, shift: true)
        case "*": return HidStroke(hid: 0x25, shift: true)
        case "(": return HidStroke(hid: 0x26, shift: true)
        case ")": return HidStroke(hid: 0x27, shift: true)
        case "-": return HidStroke(hid: 0x2D, shift: false)
        case "_": return HidStroke(hid: 0x2D, shift: true)
        case "=": return HidStroke(hid: 0x2E, shift: false)
        case "+": return HidStroke(hid: 0x2E, shift: true)
        case "[": return HidStroke(hid: 0x2F, shift: false)
        case "{": return HidStroke(hid: 0x2F, shift: true)
        case "]": return HidStroke(hid: 0x30, shift: false)
        case "}": return HidStroke(hid: 0x30, shift: true)
        case "\\": return HidStroke(hid: 0x31, shift: false)
        case "|": return HidStroke(hid: 0x31, shift: true)
        case ";": return HidStroke(hid: 0x33, shift: false)
        case ":": return HidStroke(hid: 0x33, shift: true)
        case "'": return HidStroke(hid: 0x34, shift: false)
        case "\"": return HidStroke(hid: 0x34, shift: true)
        case "`": return HidStroke(hid: 0x35, shift: false)
        case "~": return HidStroke(hid: 0x35, shift: true)
        case ",": return HidStroke(hid: 0x36, shift: false)
        case "<": return HidStroke(hid: 0x36, shift: true)
        case ".": return HidStroke(hid: 0x37, shift: false)
        case ">": return HidStroke(hid: 0x37, shift: true)
        case "/": return HidStroke(hid: 0x38, shift: false)
        case "?": return HidStroke(hid: 0x38, shift: true)
        default: return nil
        }
    }

    static func isModifierHid(_ usage: UInt16) -> Bool {
        usage >= 0xE0 && usage <= 0xE7
    }

    static func containsUnmappedAsciiOnlyChars(_ text: String) -> Bool {
        for scalar in text.unicodeScalars {
            if scalar.value < 0x20 || scalar.value == 0x7F {
                continue
            }
            if mapScalar(scalar) == nil {
                return true
            }
        }
        return false
    }

    static func mapText(_ text: String, maxScalars: Int = maxBulkCommitScalars) -> [HidStroke] {
        var strokes: [HidStroke] = []
        var seen = 0
        var pendingCR = false
        for scalar in text.unicodeScalars {
            if pendingCR {
                pendingCR = false
                if scalar == "\n" {
                    continue
                }
            }
            if seen >= maxScalars {
                break
            }
            seen += 1
            if scalar == "\r" {
                pendingCR = true
                strokes.append(HidStroke(hid: hidEnter, shift: false))
                continue
            }
            if let stroke = mapScalar(scalar) {
                strokes.append(stroke)
            }
        }
        return strokes
    }

    static func emitText(
        _ text: String,
        shiftLatched: Bool,
        sendKey: (UInt16, Bool) -> Void,
        onCharSent: () -> Void
    ) {
        let scalars = Array(text.unicodeScalars)
        var shift = shiftLatched
        var idx = 0
        while idx < scalars.count {
            let scalar = scalars[idx]
            if scalar == "\r", idx + 1 < scalars.count, scalars[idx + 1] == "\n" {
                idx += 1
                continue
            }
            if let stroke = mapScalar(scalar) {
                let tempShift = stroke.shift && !shift
                if tempShift {
                    sendKey(hidLeftShift, true)
                }
                sendKey(stroke.hid, true)
                sendKey(stroke.hid, false)
                if tempShift {
                    sendKey(hidLeftShift, false)
                }
                onCharSent()
                shift = false
            }
            idx += 1
        }
    }
}

/// Invisible 1x1 `UIKeyInput` responder that presents the native iOS software keyboard with
/// terminal-safe input traits and a single-row programmer accessory bar (`Esc`, `Tab`, `Ctrl`,
/// `Alt`, `Cmd`, `Shift`, arrows, `Home`, `End`, `Del`, `Done`).
///
/// Holds focus (`canResignFirstResponder == !holdsFocus`) while presented so tapping, panning, or
/// dragging the trackpad on `PluggedInMetalVideoView` never steals first responder and dismisses
/// the keyboard. Tapping `Done`, toggling `isPresented = false`, backgrounding, or stopping clears
/// `holdsFocus`, resigns cleanly, and hands first responder back to `PluggedInMetalVideoView` so
/// hardware keyboards keep working immediately.
final class RemoteKeyboardProxyView: UIView, UIKeyInput {
    var sendKey: ((UInt16, Bool) -> Void)? {
        didSet {
            if sendKey == nil {
                cancelPendingQueue(releaseModifiers: false)
                if let oldSend = oldValue {
                    codeKeysController?.releaseAllModifiers(sendKey: oldSend)
                    syncModifierStyles()
                }
            }
        }
    }
    var supportsTextCommit: (() -> Bool)?
    var sendTextCommit: ((String) -> Bool)?
    var cancelTextCommits: (() -> Void)?
    var onAsciiOnlySkipped: (() -> Void)?
    var onTextCommitRejected: (() -> Void)?
    var onDidResignFirstResponder: (() -> Void)?
    weak var codeKeysController: CodeKeysController?

    /// Prevents `PluggedInMetalVideoView.touchesBegan` from stealing focus while typing.
    var holdsFocus: Bool = false

    private var pendingStrokes: [SoftKeyboardHidMapper.HidStroke] = []
    private var pendingHeadIndex = 0
    private var bulkDrainWorkItem: DispatchWorkItem?
    private var modifierButtons: [UInt16: UIButton] = [:]
    private lazy var accessoryToolbar: UIInputView = buildAccessoryBar()

    // Terminal/code-safe UITextInputTraits: no autocorrect, no smart quotes/dashes.
    var autocorrectionType: UITextAutocorrectionType = .no
    var autocapitalizationType: UITextAutocapitalizationType = .none
    var spellCheckingType: UITextSpellCheckingType = .no
    var smartQuotesType: UITextSmartQuotesType = .no
    var smartDashesType: UITextSmartDashesType = .no
    var smartInsertDeleteType: UITextSmartInsertDeleteType = .no
    var keyboardType: UIKeyboardType = .asciiCapable
    var returnKeyType: UIReturnKeyType = .default

    override var canBecomeFirstResponder: Bool { true }
    override var canResignFirstResponder: Bool { !holdsFocus }
    override var inputAccessoryView: UIView? { accessoryToolbar }

    // Always true so Backspace fires `deleteBackward()` even on an empty proxy.
    var hasText: Bool { true }

    @discardableResult
    override func resignFirstResponder() -> Bool {
        let resigned = super.resignFirstResponder()
        if resigned {
            holdsFocus = false
            cancelPendingQueue(releaseModifiers: true)
            restoreVideoViewFirstResponder()
            onDidResignFirstResponder?()
        }
        return resigned
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window == nil {
            cancelPendingQueue(releaseModifiers: true)
        }
    }

    func dismissExplicitly() {
        holdsFocus = false
        cancelPendingQueue(releaseModifiers: true)
        if isFirstResponder {
            _ = resignFirstResponder()
        } else {
            restoreVideoViewFirstResponder()
            onDidResignFirstResponder?()
        }
    }

    private func cancelLegacyHidQueue() {
        bulkDrainWorkItem?.cancel()
        bulkDrainWorkItem = nil
        pendingStrokes.removeAll(keepingCapacity: false)
        pendingHeadIndex = 0
    }

    func cancelPendingQueue(releaseModifiers: Bool = true) {
        cancelLegacyHidQueue()
        cancelTextCommits?()
        if releaseModifiers {
            releaseLatchedModifiers()
        }
    }

    private func hasNonShiftModifierLatched() -> Bool {
        guard let latched = codeKeysController?.latchedModifiers else { return false }
        return latched.contains { $0 != CodeKeysController.modifierShift }
    }

    private func notifyTextCommitRejected() {
        UINotificationFeedbackGenerator().notificationOccurred(.warning)
        onTextCommitRejected?()
    }

    func insertText(_ text: String) {
        guard let sendKey else { return }
        let nonShiftLatched = hasNonShiftModifierLatched()
        let hostSupportsTextCommit = supportsTextCommit?() ?? false
        if !nonShiftLatched && hostSupportsTextCommit {
            cancelLegacyHidQueue()
            guard !text.isEmpty else { return }
            if text.utf8.count > SoftKeyboardHidMapper.maxTextCommitUtf8Bytes {
                notifyTextCommitRejected()
                return
            }
            let shiftLatched = codeKeysController?.latchedModifiers.contains(CodeKeysController.modifierShift) ?? false
            let effectiveText: String
            if shiftLatched, let first = text.first, first.isLowercase {
                effectiveText = String(first).uppercased() + text.dropFirst()
            } else {
                effectiveText = text
            }
            if effectiveText.utf8.count > SoftKeyboardHidMapper.maxTextCommitUtf8Bytes {
                notifyTextCommitRejected()
                return
            }
            if sendTextCommit?(effectiveText) == true {
                if shiftLatched {
                    releaseLatchedModifiers()
                }
                return
            }
            notifyTextCommitRejected()
            return
        }
        if !nonShiftLatched && !hostSupportsTextCommit && SoftKeyboardHidMapper.containsUnmappedAsciiOnlyChars(text) {
            onAsciiOnlySkipped?()
        }
        let isShort = text.unicodeScalars
            .prefix(SoftKeyboardHidMapper.immediateScalarLimit + 1)
            .count <= SoftKeyboardHidMapper.immediateScalarLimit
        let queueEmpty = pendingHeadIndex >= pendingStrokes.count
        if queueEmpty && isShort {
            let shiftLatched = codeKeysController?.latchedModifiers.contains(CodeKeysController.modifierShift) ?? false
            SoftKeyboardHidMapper.emitText(
                text,
                shiftLatched: shiftLatched,
                sendKey: sendKey,
                onCharSent: { [weak self] in
                    self?.releaseLatchedModifiers()
                }
            )
            return
        }
        let queuedCount = pendingStrokes.count - pendingHeadIndex
        let room = max(0, SoftKeyboardHidMapper.maxQueuedStrokes - queuedCount)
        let cap = min(SoftKeyboardHidMapper.maxBulkCommitScalars, room)
        guard cap > 0 else { return }
        let mapped = SoftKeyboardHidMapper.mapText(text, maxScalars: cap)
        guard !mapped.isEmpty else { return }
        // Queued bulk operations never combine with live modifiers.
        releaseLatchedModifiers()
        pendingStrokes.append(contentsOf: mapped)
        scheduleNextBulkDrain()
    }

    func deleteBackward() {
        guard let sendKey else { return }
        if !hasNonShiftModifierLatched() && (supportsTextCommit?() ?? false) {
            cancelLegacyHidQueue()
            if sendTextCommit?("\u{08}") == true {
                let shiftLatched = codeKeysController?.latchedModifiers.contains(CodeKeysController.modifierShift) ?? false
                if shiftLatched {
                    releaseLatchedModifiers()
                }
                return
            }
            notifyTextCommitRejected()
            return
        }
        cancelTextCommits?()
        if pendingHeadIndex < pendingStrokes.count {
            let queuedCount = pendingStrokes.count - pendingHeadIndex
            guard queuedCount < SoftKeyboardHidMapper.maxQueuedStrokes else { return }
            releaseLatchedModifiers()
            pendingStrokes.append(
                SoftKeyboardHidMapper.HidStroke(hid: SoftKeyboardHidMapper.hidBackspace, shift: false)
            )
            scheduleNextBulkDrain()
            return
        }
        sendKey(SoftKeyboardHidMapper.hidBackspace, true)
        sendKey(SoftKeyboardHidMapper.hidBackspace, false)
        releaseLatchedModifiers()
    }

    private func scheduleNextBulkDrain() {
        guard bulkDrainWorkItem == nil, pendingHeadIndex < pendingStrokes.count else { return }
        let item = DispatchWorkItem { [weak self] in
            self?.drainNextBulkChunk()
        }
        bulkDrainWorkItem = item
        DispatchQueue.main.asyncAfter(deadline: .now() + SoftKeyboardHidMapper.bulkTickInterval, execute: item)
    }

    private func drainNextBulkChunk() {
        bulkDrainWorkItem = nil
        guard window != nil, let sendKey else {
            cancelPendingQueue(releaseModifiers: true)
            return
        }
        let end = min(pendingHeadIndex + SoftKeyboardHidMapper.bulkChunkSize, pendingStrokes.count)
        // Each queued stroke is self-contained; never read live modifier state while draining.
        while pendingHeadIndex < end {
            let stroke = pendingStrokes[pendingHeadIndex]
            pendingHeadIndex += 1
            if stroke.shift {
                sendKey(SoftKeyboardHidMapper.hidLeftShift, true)
            }
            sendKey(stroke.hid, true)
            sendKey(stroke.hid, false)
            if stroke.shift {
                sendKey(SoftKeyboardHidMapper.hidLeftShift, false)
            }
        }
        if pendingHeadIndex >= pendingStrokes.count {
            pendingStrokes.removeAll(keepingCapacity: false)
            pendingHeadIndex = 0
        } else {
            if pendingHeadIndex >= 256 {
                pendingStrokes.removeFirst(pendingHeadIndex)
                pendingHeadIndex = 0
            }
            scheduleNextBulkDrain()
        }
    }

    // Forward physical hardware keyboard events directly to USB HID when this proxy is first responder.
    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        var handled = false
        for press in presses {
            if let key = press.key {
                let usage = UInt16(truncatingIfNeeded: key.keyCode.rawValue)
                if usage != 0 {
                    if !handled {
                        cancelPendingQueue(releaseModifiers: false)
                    }
                    sendKey?(usage, true)
                    handled = true
                }
            }
        }
        if !handled {
            super.pressesBegan(presses, with: event)
        }
    }

    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        var handled = false
        var sawNonModifier = false
        for press in presses {
            if let key = press.key {
                let usage = UInt16(truncatingIfNeeded: key.keyCode.rawValue)
                if usage != 0 {
                    sendKey?(usage, false)
                    handled = true
                    if !SoftKeyboardHidMapper.isModifierHid(usage) {
                        sawNonModifier = true
                    }
                }
            }
        }
        if sawNonModifier {
            releaseLatchedModifiers()
        }
        if !handled {
            super.pressesEnded(presses, with: event)
        }
    }

    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        pressesEnded(presses, with: event)
    }

    func syncModifierStyles() {
        let latched = codeKeysController?.latchedModifiers ?? []
        for (hid, btn) in modifierButtons {
            let active = latched.contains(hid)
            var cfg = btn.configuration ?? UIButton.Configuration.filled()
            cfg.baseBackgroundColor = active
                ? UIColor.systemBlue
                : UIColor(white: 1.0, alpha: 0.16)
            btn.configuration = cfg
            btn.accessibilityValue = active ? "Latched" : "Off"
        }
    }

    private func releaseLatchedModifiers() {
        guard let sendKey else { return }
        codeKeysController?.releaseAllModifiers(sendKey: sendKey)
        syncModifierStyles()
    }

    /// Hand first responder back to `PluggedInMetalVideoView` after dismissing the software
    /// keyboard so attached hardware keyboards continue working immediately without a canvas tap.
    func restoreVideoViewFirstResponder() {
        guard let root = window, root.windowScene?.activationState == .foregroundActive else { return }
        if let videoView = Self.findVideoView(in: root), videoView.canBecomeFirstResponder {
            DispatchQueue.main.async { [weak videoView] in
                guard let videoView,
                      let w = videoView.window,
                      w.windowScene?.activationState == .foregroundActive else { return }
                _ = videoView.becomeFirstResponder()
            }
        }
    }

    private static func findVideoView(in view: UIView) -> PluggedInMetalVideoView? {
        if let video = view as? PluggedInMetalVideoView {
            return video
        }
        for sub in view.subviews {
            if let found = findVideoView(in: sub) {
                return found
            }
        }
        return nil
    }

    private func buildAccessoryBar() -> UIInputView {
        let container = UIInputView(frame: .zero, inputViewStyle: .keyboard)
        container.allowsSelfSizing = true
        container.translatesAutoresizingMaskIntoConstraints = false
        container.backgroundColor = UIColor(red: 0.08, green: 0.10, blue: 0.14, alpha: 0.96)

        let barRow = UIView()
        barRow.translatesAutoresizingMaskIntoConstraints = false
        container.addSubview(barRow)

        let scroll = UIScrollView()
        scroll.translatesAutoresizingMaskIntoConstraints = false
        scroll.showsHorizontalScrollIndicator = false
        barRow.addSubview(scroll)

        let doneButton = makeAccessoryButton(title: "Done", accessibilityLabel: "Hide keyboard", accent: true)
        doneButton.translatesAutoresizingMaskIntoConstraints = false
        doneButton.addAction(UIAction { [weak self] _ in
            self?.dismissExplicitly()
        }, for: .touchUpInside)
        barRow.addSubview(doneButton)

        // Pin barRow to safeAreaLayoutGuide so the home indicator is respected when a hardware
        // keyboard is attached and only the accessory bar sits at the bottom edge.
        NSLayoutConstraint.activate([
            barRow.leadingAnchor.constraint(equalTo: container.safeAreaLayoutGuide.leadingAnchor),
            barRow.trailingAnchor.constraint(equalTo: container.safeAreaLayoutGuide.trailingAnchor),
            barRow.topAnchor.constraint(equalTo: container.topAnchor, constant: 4),
            barRow.bottomAnchor.constraint(equalTo: container.safeAreaLayoutGuide.bottomAnchor, constant: -4),
            barRow.heightAnchor.constraint(equalToConstant: 48),

            doneButton.trailingAnchor.constraint(equalTo: barRow.trailingAnchor, constant: -8),
            doneButton.centerYAnchor.constraint(equalTo: barRow.centerYAnchor),
            doneButton.heightAnchor.constraint(equalToConstant: 44),

            scroll.leadingAnchor.constraint(equalTo: barRow.leadingAnchor, constant: 6),
            scroll.trailingAnchor.constraint(equalTo: doneButton.leadingAnchor, constant: -6),
            scroll.topAnchor.constraint(equalTo: barRow.topAnchor),
            scroll.bottomAnchor.constraint(equalTo: barRow.bottomAnchor),
        ])

        let stack = UIStackView()
        stack.axis = .horizontal
        stack.alignment = .center
        stack.spacing = 6
        stack.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor, constant: 2),
            stack.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor, constant: -2),
            stack.topAnchor.constraint(equalTo: scroll.frameLayoutGuide.topAnchor),
            stack.bottomAnchor.constraint(equalTo: scroll.frameLayoutGuide.bottomAnchor),
        ])

        let items: [CodeKeyItem] = [
            CodeKeyItem("Esc", hid: 0x29, a11y: "Escape"),
            CodeKeyItem("Tab", hid: 0x2B, a11y: "Tab"),
            CodeKeyItem("Ctrl", hid: 0xE0, a11y: "Control", modifier: true),
            CodeKeyItem("Alt", hid: 0xE2, a11y: "Alt", modifier: true),
            CodeKeyItem("Cmd", hid: 0xE3, a11y: "Command", modifier: true),
            CodeKeyItem("Shift", hid: 0xE1, a11y: "Shift", modifier: true),
            CodeKeyItem("←", hid: 0x50, a11y: "Left arrow"),
            CodeKeyItem("↓", hid: 0x51, a11y: "Down arrow"),
            CodeKeyItem("↑", hid: 0x52, a11y: "Up arrow"),
            CodeKeyItem("→", hid: 0x4F, a11y: "Right arrow"),
            CodeKeyItem("Home", hid: 0x4A, a11y: "Home"),
            CodeKeyItem("End", hid: 0x4D, a11y: "End"),
            CodeKeyItem("Del", hid: 0x4C, a11y: "Delete"),
        ]

        for item in items {
            let btn = makeAccessoryButton(title: item.label, accessibilityLabel: item.accessibilityLabel, accent: false)
            btn.addAction(UIAction { [weak self] _ in
                guard let self, let sendKey = self.sendKey else { return }
                let orderedPayload: String?
                switch item.hidUsage {
                case SoftKeyboardHidMapper.hidTab:
                    orderedPayload = "\t"
                case SoftKeyboardHidMapper.hidEnter:
                    orderedPayload = "\n"
                case 0x4C:
                    orderedPayload = "\u{7F}"
                default:
                    orderedPayload = nil
                }
                if let payload = orderedPayload,
                   (self.codeKeysController?.latchedModifiers.isEmpty ?? true),
                   (self.supportsTextCommit?() ?? false) {
                    self.cancelLegacyHidQueue()
                    if self.sendTextCommit?(payload) != true {
                        self.notifyTextCommitRejected()
                    }
                    return
                }
                self.cancelPendingQueue(releaseModifiers: false)
                self.codeKeysController?.handleTap(item, sendKey: sendKey)
                self.syncModifierStyles()
            }, for: .touchUpInside)
            if item.isModifier {
                modifierButtons[item.hidUsage] = btn
            }
            stack.addArrangedSubview(btn)
        }
        return container
    }

    private func makeAccessoryButton(title: String, accessibilityLabel: String, accent: Bool) -> UIButton {
        var cfg = UIButton.Configuration.filled()
        var attrTitle = AttributedString(title)
        attrTitle.font = UIFont.monospacedSystemFont(ofSize: 13, weight: .semibold)
        cfg.attributedTitle = attrTitle
        cfg.baseForegroundColor = .white
        cfg.baseBackgroundColor = accent ? UIColor.systemBlue : UIColor(white: 1.0, alpha: 0.16)
        cfg.background.cornerRadius = 8
        cfg.contentInsets = NSDirectionalEdgeInsets(top: 6, leading: 10, bottom: 6, trailing: 10)
        let btn = UIButton(configuration: cfg)
        btn.accessibilityLabel = accessibilityLabel
        btn.widthAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
        btn.heightAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
        return btn
    }
}

/// Synchronous main-actor cancellation channel so remote pointer clicks cancel pending bulk
/// keyboard pastes immediately without waiting for a SwiftUI render pass.
@MainActor
final class RemoteKeyboardCancelBus {
    var onCancelPendingPaste: (() -> Void)?

    func cancelPendingPaste() {
        onCancelPendingPaste?()
    }
}

/// Invisible 1x1 SwiftUI bridge controlling `RemoteKeyboardProxyView`'s first-responder state.
struct RemoteSoftwareKeyboardBridge: UIViewRepresentable {
    @Binding var isPresented: Bool
    var isSceneActive: Bool
    @ObservedObject var codeKeys: CodeKeysController
    let cancelBus: RemoteKeyboardCancelBus
    let sendKey: (UInt16, Bool) -> Void
    let supportsTextCommit: () -> Bool
    let sendTextCommit: (String) -> Bool
    let cancelTextCommits: () -> Void
    var onAsciiOnlySkipped: (() -> Void)? = nil
    var onTextCommitRejected: (() -> Void)? = nil

    final class Coordinator {
        var parent: RemoteSoftwareKeyboardBridge
        var desiredPresented: Bool = false
        var wasSceneActive: Bool = true

        init(parent: RemoteSoftwareKeyboardBridge) {
            self.parent = parent
        }
    }

    func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    func makeUIView(context: Context) -> RemoteKeyboardProxyView {
        let view = RemoteKeyboardProxyView(frame: CGRect(x: 0, y: 0, width: 1, height: 1))
        // Keep `isHidden = false` with tiny alpha so UIKit always allows `becomeFirstResponder()`.
        view.isHidden = false
        view.alpha = 0.01
        view.isUserInteractionEnabled = false
        view.isAccessibilityElement = false
        view.codeKeysController = codeKeys
        view.sendKey = sendKey
        view.supportsTextCommit = supportsTextCommit
        view.sendTextCommit = sendTextCommit
        view.cancelTextCommits = cancelTextCommits
        view.onAsciiOnlySkipped = onAsciiOnlySkipped
        view.onTextCommitRejected = onTextCommitRejected
        cancelBus.onCancelPendingPaste = { [weak view] in
            view?.cancelPendingQueue(releaseModifiers: false)
        }
        let coordinator = context.coordinator
        view.onDidResignFirstResponder = { [weak coordinator] in
            DispatchQueue.main.async {
                guard let coordinator else { return }
                coordinator.desiredPresented = false
                if coordinator.parent.isPresented {
                    coordinator.parent.isPresented = false
                }
            }
        }
        return view
    }

    func updateUIView(_ uiView: RemoteKeyboardProxyView, context: Context) {
        let becameActive = isSceneActive && !context.coordinator.wasSceneActive
        context.coordinator.wasSceneActive = isSceneActive
        context.coordinator.parent = self
        context.coordinator.desiredPresented = isPresented
        uiView.codeKeysController = codeKeys
        uiView.sendKey = sendKey
        uiView.supportsTextCommit = supportsTextCommit
        uiView.sendTextCommit = sendTextCommit
        uiView.cancelTextCommits = cancelTextCommits
        uiView.onAsciiOnlySkipped = onAsciiOnlySkipped
        uiView.onTextCommitRejected = onTextCommitRejected
        cancelBus.onCancelPendingPaste = { [weak uiView] in
            uiView?.cancelPendingQueue(releaseModifiers: false)
        }
        uiView.syncModifierStyles()

        if becameActive && !isPresented && !uiView.isFirstResponder {
            uiView.restoreVideoViewFirstResponder()
        }

        if isPresented != uiView.isFirstResponder {
            let coordinator = context.coordinator
            DispatchQueue.main.async { [weak uiView, weak coordinator] in
                guard let uiView, let coordinator else { return }
                if coordinator.desiredPresented {
                    if !uiView.isFirstResponder {
                        guard uiView.window != nil else {
                            uiView.holdsFocus = false
                            coordinator.desiredPresented = false
                            if coordinator.parent.isPresented {
                                coordinator.parent.isPresented = false
                            }
                            return
                        }
                        uiView.holdsFocus = true
                        if !uiView.becomeFirstResponder() {
                            // Never strand the user with `isPresented == true` (toolbar hidden)
                            // if UIKit refused first responder.
                            uiView.holdsFocus = false
                            coordinator.desiredPresented = false
                            if coordinator.parent.isPresented {
                                coordinator.parent.isPresented = false
                            }
                        }
                    }
                } else if uiView.isFirstResponder {
                    uiView.holdsFocus = false
                    _ = uiView.resignFirstResponder()
                }
            }
        }
    }

    static func dismantleUIView(_ uiView: RemoteKeyboardProxyView, coordinator: Coordinator) {
        coordinator.desiredPresented = false
        uiView.holdsFocus = false
        uiView.cancelPendingQueue(releaseModifiers: true)
        uiView.supportsTextCommit = nil
        uiView.sendTextCommit = nil
        uiView.cancelTextCommits = nil
        uiView.onAsciiOnlySkipped = nil
        uiView.onTextCommitRejected = nil
        if uiView.isFirstResponder {
            _ = uiView.resignFirstResponder()
        }
    }
}
