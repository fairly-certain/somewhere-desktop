import SwiftUI

/// Collapsible 5-row USB HID Usage Page `0x07` programmer keyboard bar with sticky modifier
/// latches (`Ctrl`, `Alt`, `Cmd`, `Shift`).
@MainActor
final class CodeKeysController: ObservableObject {
    @Published private(set) var latchedModifiers: Set<UInt16> = []

    static let modifierCtrl: UInt16 = 0xE0
    static let modifierShift: UInt16 = 0xE1
    static let modifierAlt: UInt16 = 0xE2
    static let modifierCmd: UInt16 = 0xE3

    private static let modifierOrder: [UInt16] = [
        modifierCtrl, modifierAlt, modifierCmd, modifierShift
    ]

    func handleTap(_ key: CodeKeyItem, sendKey: (UInt16, Bool) -> Void) {
        if key.isModifier {
            if latchedModifiers.contains(key.hidUsage) {
                latchedModifiers.remove(key.hidUsage)
                sendKey(key.hidUsage, false)
            } else {
                latchedModifiers.insert(key.hidUsage)
                sendKey(key.hidUsage, true)
            }
            return
        }

        let shiftWasLatched = latchedModifiers.contains(Self.modifierShift)
        let needsTempShift = key.requiresShift && !shiftWasLatched
        if needsTempShift {
            sendKey(Self.modifierShift, true)
        }
        sendKey(key.hidUsage, true)
        sendKey(key.hidUsage, false)
        if needsTempShift {
            sendKey(Self.modifierShift, false)
        }
        releaseAllModifiers(sendKey: sendKey)
    }

    func releaseAllModifiers(sendKey: (UInt16, Bool) -> Void) {
        guard !latchedModifiers.isEmpty else { return }
        for hid in Self.modifierOrder where latchedModifiers.contains(hid) {
            sendKey(hid, false)
        }
        latchedModifiers.removeAll()
    }
}

struct CodeKeyItem: Identifiable {
    let id: String
    let label: String
    let accessibilityLabel: String
    let hidUsage: UInt16
    let requiresShift: Bool
    let isModifier: Bool

    init(
        _ label: String,
        hid: UInt16,
        a11y: String? = nil,
        shift: Bool = false,
        modifier: Bool = false
    ) {
        self.id = "\(label)-\(hid)-\(shift)"
        self.label = label
        self.accessibilityLabel = a11y ?? label
        self.hidUsage = hid
        self.requiresShift = shift
        self.isModifier = modifier
    }

    static let rows: [[CodeKeyItem]] = [
        [
            CodeKeyItem("Esc", hid: 0x29, a11y: "Escape"),
            CodeKeyItem("Tab", hid: 0x2B, a11y: "Tab"),
            CodeKeyItem("Ctrl", hid: 0xE0, a11y: "Control", modifier: true),
            CodeKeyItem("Alt", hid: 0xE2, a11y: "Alt", modifier: true),
            CodeKeyItem("Cmd", hid: 0xE3, a11y: "Command", modifier: true),
            CodeKeyItem("Shift", hid: 0xE1, a11y: "Shift", modifier: true),
            CodeKeyItem("Bksp", hid: 0x2A, a11y: "Backspace"),
            CodeKeyItem("Del", hid: 0x4C, a11y: "Delete"),
        ],
        [
            CodeKeyItem("`", hid: 0x35, a11y: "Backtick"),
            CodeKeyItem("-", hid: 0x2D, a11y: "Minus"),
            CodeKeyItem("=", hid: 0x2E, a11y: "Equals"),
            CodeKeyItem("[", hid: 0x2F, a11y: "Left bracket"),
            CodeKeyItem("]", hid: 0x30, a11y: "Right bracket"),
            CodeKeyItem("\\", hid: 0x31, a11y: "Backslash"),
            CodeKeyItem(";", hid: 0x33, a11y: "Semicolon"),
            CodeKeyItem("'", hid: 0x34, a11y: "Apostrophe"),
        ],
        [
            CodeKeyItem("/", hid: 0x38, a11y: "Slash"),
            CodeKeyItem(".", hid: 0x37, a11y: "Period"),
            CodeKeyItem(",", hid: 0x36, a11y: "Comma"),
            CodeKeyItem("~", hid: 0x35, a11y: "Tilde", shift: true),
            CodeKeyItem("!", hid: 0x1E, a11y: "Exclamation mark", shift: true),
            CodeKeyItem("@", hid: 0x1F, a11y: "At sign", shift: true),
            CodeKeyItem("#", hid: 0x20, a11y: "Hash", shift: true),
            CodeKeyItem("$", hid: 0x21, a11y: "Dollar sign", shift: true),
        ],
        [
            CodeKeyItem("(", hid: 0x26, a11y: "Left parenthesis", shift: true),
            CodeKeyItem(")", hid: 0x27, a11y: "Right parenthesis", shift: true),
            CodeKeyItem("{", hid: 0x2F, a11y: "Left brace", shift: true),
            CodeKeyItem("}", hid: 0x30, a11y: "Right brace", shift: true),
            CodeKeyItem("<", hid: 0x36, a11y: "Less than", shift: true),
            CodeKeyItem(">", hid: 0x37, a11y: "Greater than", shift: true),
            CodeKeyItem("|", hid: 0x31, a11y: "Pipe", shift: true),
            CodeKeyItem("_", hid: 0x2D, a11y: "Underscore", shift: true),
        ],
        [
            CodeKeyItem("←", hid: 0x50, a11y: "Left arrow"),
            CodeKeyItem("↓", hid: 0x51, a11y: "Down arrow"),
            CodeKeyItem("↑", hid: 0x52, a11y: "Up arrow"),
            CodeKeyItem("→", hid: 0x4F, a11y: "Right arrow"),
            CodeKeyItem("Home", hid: 0x4A, a11y: "Home"),
            CodeKeyItem("End", hid: 0x4D, a11y: "End"),
            CodeKeyItem("Enter", hid: 0x28, a11y: "Enter"),
        ],
    ]
    /// Compact 2-row layout for landscape phones so the desktop remains visible.
    static let compactRows: [[CodeKeyItem]] = [
        rows[0] + rows[4],
        rows[1] + rows[2] + rows[3],
    ]
}

struct CodeKeysKeyboardBar: View {
    @ObservedObject var controller: CodeKeysController
    var compact: Bool = false
    let sendKey: (UInt16, Bool) -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let activeRows = compact ? CodeKeyItem.compactRows : CodeKeyItem.rows
        VStack(spacing: 4) {
            ForEach(Array(activeRows.enumerated()), id: \.offset) { _, row in
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 4) {
                        ForEach(row) { key in
                            let latched = key.isModifier && controller.latchedModifiers.contains(key.hidUsage)
                            Button {
                                controller.handleTap(key, sendKey: sendKey)
                            } label: {
                                Text(key.label)
                                    .font(.system(.caption, design: .monospaced).weight(.semibold))
                                    .lineLimit(1)
                                    .padding(.horizontal, 8)
                                    .frame(minWidth: 44, minHeight: 44)
                                    .background(
                                        latched ? Color.accentColor.opacity(0.85) : Color.white.opacity(0.14),
                                        in: RoundedRectangle(cornerRadius: 8, style: .continuous)
                                    )
                                    .overlay(
                                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                                            .stroke(latched ? Color.accentColor : Color.white.opacity(0.22), lineWidth: 1)
                                    )
                                    .foregroundStyle(.white)
                            }
                            .buttonStyle(.plain)
                            .accessibilityLabel(key.accessibilityLabel)
                            .accessibilityValue(key.isModifier ? (latched ? "Latched" : "Off") : "")
                            .accessibilityAddTraits(latched ? .isSelected : [])
                            .animation(reduceMotion ? nil : .easeInOut(duration: 0.12), value: latched)
                        }
                    }
                    .padding(.horizontal, 6)
                }
            }
        }
        .padding(.vertical, 6)
        .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .stroke(Color.white.opacity(0.16), lineWidth: 1)
        )
    }
}
