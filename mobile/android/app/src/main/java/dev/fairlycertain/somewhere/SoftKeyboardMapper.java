package dev.fairlycertain.somewhere;

/**
 * Pure-JVM US-ANSI ASCII/punctuation to USB HID Usage Page {@code 0x07} mapper and IME composing
 * text diff engine for the Android software keyboard.
 *
 * Zero Android SDK dependencies so it runs directly under JUnit on the host JVM.
 */
final class SoftKeyboardMapper {
    static final int HID_LEFT_SHIFT = 0xE1;
    static final int HID_ENTER = 0x28;
    static final int HID_ESCAPE = 0x29;
    static final int HID_BACKSPACE = 0x2A;
    static final int HID_TAB = 0x2B;
    static final int HID_SPACE = 0x2C;
    static final int HID_DELETE = 0x4C;

    /** Maximum backspaces/deletes emitted from a single external IME delete call. */
    static final int MAX_DELETE_BURST = 64;

    // Android KeyEvent action/keycode constants mirrored here so routeKeyEvent runs on host JVM.
    static final int ACTION_DOWN = 0;
    static final int ACTION_UP = 1;
    static final int ACTION_MULTIPLE = 2;
    static final int KEYCODE_TAB = 61;
    static final int KEYCODE_ENTER = 66;
    static final int KEYCODE_DEL = 67;
    static final int KEYCODE_NUMPAD_ENTER = 160;

    interface KeyEmitter {
        void emit(int hidUsage, boolean pressed);
    }

    interface KeyRouteHost {
        void emitHid(int hidUsage, boolean pressed);
        boolean isShiftLatched();
        boolean hasNonShiftModifierLatched();
        void releaseNonShiftModifiers();
        void consumeLatchedModifiers();
        void restartInput();
        boolean fallbackKeyEvent();
    }

    /**
     * Pure-JVM router for {@code InputConnection.sendKeyEvent} so Android's fallback down/up
     * invariant (never calling {@code imm.restartInput()} in the fallback branch, which would
     * deactivate the InputConnection and drop {@code ACTION_UP}) is unit-tested directly.
     */
    static boolean routeKeyEvent(
            ComposingBuffer composing,
            int action,
            int keyCode,
            boolean isModifierKey,
            boolean chordModifierHeld,
            int unicodeChar,
            String legacyChars,
            KeyRouteHost host) {
        if (action == ACTION_DOWN) {
            if (keyCode == KEYCODE_DEL) {
                composing.deleteBeforeCodePoints(1, host::emitHid);
                host.consumeLatchedModifiers();
                return true;
            }
            if (keyCode == KEYCODE_ENTER || keyCode == KEYCODE_NUMPAD_ENTER) {
                composing.finishComposing();
                host.emitHid(HID_ENTER, true);
                host.emitHid(HID_ENTER, false);
                host.consumeLatchedModifiers();
                return true;
            }
            if (keyCode == KEYCODE_TAB) {
                composing.finishComposing();
                host.emitHid(HID_TAB, true);
                host.emitHid(HID_TAB, false);
                host.consumeLatchedModifiers();
                return true;
            }
            int unicode = chordModifierHeld ? 0 : unicodeChar;
            if (unicode > 0 && unicode < 0x10000) {
                HidStroke stroke = mapChar((char) unicode);
                if (stroke != null) {
                    boolean shortcut = host.hasNonShiftModifierLatched();
                    composing.finishComposing();
                    emitStroke(stroke, host.isShiftLatched(), host::emitHid);
                    host.consumeLatchedModifiers();
                    if (shortcut) {
                        composing.reset();
                        host.restartInput();
                    }
                    return true;
                }
            }
            // Forward navigation, Esc, Home/End, F-keys, Forward Delete, and Ctrl combos directly.
            // Never call host.restartInput() here: deactivating the InputConnection on ACTION_DOWN
            // causes Android to drop the matching ACTION_UP, leaving the key stuck held on host.
            if (host.fallbackKeyEvent()) {
                composing.finishComposing();
                return true;
            }
        } else if (action == ACTION_UP) {
            if (keyCode == KEYCODE_DEL
                    || keyCode == KEYCODE_ENTER
                    || keyCode == KEYCODE_NUMPAD_ENTER
                    || keyCode == KEYCODE_TAB) {
                return true;
            }
            if (host.fallbackKeyEvent()) {
                if (!isModifierKey) {
                    host.consumeLatchedModifiers();
                }
                return true;
            }
        } else if (action == ACTION_MULTIPLE) {
            if (legacyChars != null && !legacyChars.isEmpty()) {
                boolean shortcutFired = composing.commit(
                        legacyChars,
                        host.isShiftLatched(),
                        host.hasNonShiftModifierLatched(),
                        host::emitHid,
                        host::consumeLatchedModifiers,
                        host::releaseNonShiftModifiers);
                if (shortcutFired) {
                    composing.reset();
                    host.restartInput();
                }
                return true;
            }
        }
        return false;
    }

    static final class HidStroke {
        final int hid;
        final boolean shift;

        HidStroke(int hid, boolean shift) {
            this.hid = hid;
            this.shift = shift;
        }
    }

    private SoftKeyboardMapper() {}

    /**
     * Normalize smart punctuation (commonly injected by dictation or clipboard paste) to plain
     * ASCII before HID lookup.
     */
    static char normalizeChar(char ch) {
        switch (ch) {
            case '\u2018': // left single quote
            case '\u2019': // right single quote
                return '\'';
            case '\u201C': // left double quote
            case '\u201D': // right double quote
                return '"';
            case '\u2013': // en dash
            case '\u2014': // em dash
                return '-';
            case '\u00A0': // non-breaking space
                return ' ';
            default:
                return ch;
        }
    }

    /**
     * Map one character to its USB HID Usage Page {@code 0x07} code and shift requirement (US-ANSI
     * layout), or {@code null} for unmapped non-ASCII characters.
     */
    static HidStroke mapChar(char raw) {
        char ch = normalizeChar(raw);
        if (ch >= 'a' && ch <= 'z') {
            return new HidStroke(0x04 + (ch - 'a'), false);
        }
        if (ch >= 'A' && ch <= 'Z') {
            return new HidStroke(0x04 + (ch - 'A'), true);
        }
        if (ch >= '1' && ch <= '9') {
            return new HidStroke(0x1E + (ch - '1'), false);
        }
        switch (ch) {
            case '0': return new HidStroke(0x27, false);
            case '\n':
            case '\r': return new HidStroke(HID_ENTER, false);
            case '\t': return new HidStroke(HID_TAB, false);
            case '\b': return new HidStroke(HID_BACKSPACE, false);
            case '\u001B': return new HidStroke(HID_ESCAPE, false);
            case ' ': return new HidStroke(HID_SPACE, false);
            case '!': return new HidStroke(0x1E, true);
            case '@': return new HidStroke(0x1F, true);
            case '#': return new HidStroke(0x20, true);
            case '$': return new HidStroke(0x21, true);
            case '%': return new HidStroke(0x22, true);
            case '^': return new HidStroke(0x23, true);
            case '&': return new HidStroke(0x24, true);
            case '*': return new HidStroke(0x25, true);
            case '(': return new HidStroke(0x26, true);
            case ')': return new HidStroke(0x27, true);
            case '-': return new HidStroke(0x2D, false);
            case '_': return new HidStroke(0x2D, true);
            case '=': return new HidStroke(0x2E, false);
            case '+': return new HidStroke(0x2E, true);
            case '[': return new HidStroke(0x2F, false);
            case '{': return new HidStroke(0x2F, true);
            case ']': return new HidStroke(0x30, false);
            case '}': return new HidStroke(0x30, true);
            case '\\': return new HidStroke(0x31, false);
            case '|': return new HidStroke(0x31, true);
            case ';': return new HidStroke(0x33, false);
            case ':': return new HidStroke(0x33, true);
            case '\'': return new HidStroke(0x34, false);
            case '"': return new HidStroke(0x34, true);
            case '`': return new HidStroke(0x35, false);
            case '~': return new HidStroke(0x35, true);
            case ',': return new HidStroke(0x36, false);
            case '<': return new HidStroke(0x36, true);
            case '.': return new HidStroke(0x37, false);
            case '>': return new HidStroke(0x37, true);
            case '/': return new HidStroke(0x38, false);
            case '?': return new HidStroke(0x38, true);
            default: return null;
        }
    }

    /**
     * Project raw IME text to the exact host-visible characters that will be emitted:
     * normalise smart punctuation, collapse CRLF to LF, and drop unmapped characters.
     */
    static String projectToHostText(String raw) {
        if (raw == null || raw.isEmpty()) {
            return "";
        }
        StringBuilder out = new StringBuilder(raw.length());
        for (int i = 0; i < raw.length(); i++) {
            char c = raw.charAt(i);
            if (c == '\r' && i + 1 < raw.length() && raw.charAt(i + 1) == '\n') {
                continue;
            }
            char norm = normalizeChar(c);
            if (norm == '\r') {
                norm = '\n';
            }
            if (mapChar(norm) != null) {
                out.append(norm);
            }
        }
        return out.toString();
    }

    /** Emit a single HID key tap, optionally wrapping with temporary Left Shift. */
    static void emitStroke(HidStroke stroke, boolean shiftAlreadyLatched, KeyEmitter emitter) {
        if (stroke == null || emitter == null) {
            return;
        }
        boolean tempShift = stroke.shift && !shiftAlreadyLatched;
        if (tempShift) {
            emitter.emit(HID_LEFT_SHIFT, true);
        }
        emitter.emit(stroke.hid, true);
        emitter.emit(stroke.hid, false);
        if (tempShift) {
            emitter.emit(HID_LEFT_SHIFT, false);
        }
    }

    /**
     * Stateful IME composition differ so Gboard, Samsung Keyboard, SwiftKey, voice dictation, and
     * clipboard paste never duplicate composing characters or over-delete unmapped characters on
     * the remote host.
     */
    static final class ComposingBuffer {
        private String rawComposing = "";
        private String hostComposing = "";

        String currentComposing() {
            return hostComposing;
        }

        void reset() {
            rawComposing = "";
            hostComposing = "";
        }

        /** Convenience overload without non-Shift modifier awareness (used by unit tests). */
        void setComposing(
                CharSequence rawText,
                boolean shiftLatched,
                KeyEmitter emitter,
                Runnable onCommittedChar) {
            setComposing(rawText, shiftLatched, false, emitter, onCommittedChar, null);
        }

        /**
         * Handle {@code InputConnection.setComposingText}: emit minimal host-visible backspace +
         * new suffix. Returns {@code true} if a non-Shift shortcut chord was fired and the caller
         * should call {@code imm.restartInput} to avoid recording the shortcut key as text.
         */
        boolean setComposing(
                CharSequence rawText,
                boolean shiftLatched,
                boolean nonShiftModifierLatched,
                KeyEmitter emitter,
                Runnable onCommittedChar,
                Runnable onReleaseNonShiftModifiers) {
            String nextRaw = rawText != null ? rawText.toString() : "";
            String nextHost = projectToHostText(nextRaw);
            boolean shortcutFired = applyDelta(
                    nextHost,
                    shiftLatched,
                    nonShiftModifierLatched,
                    emitter,
                    onCommittedChar,
                    onReleaseNonShiftModifiers);
            if (shortcutFired) {
                rawComposing = "";
                hostComposing = "";
                return true;
            }
            rawComposing = nextRaw;
            hostComposing = nextHost;
            return false;
        }

        /** Convenience overload without non-Shift modifier awareness (used by unit tests). */
        void commit(
                CharSequence rawText,
                boolean shiftLatched,
                KeyEmitter emitter,
                Runnable onCommittedChar) {
            commit(rawText, shiftLatched, false, emitter, onCommittedChar, null);
        }

        /** Handle {@code InputConnection.commitText}: emit minimal delta and clear composing. */
        boolean commit(
                CharSequence rawText,
                boolean shiftLatched,
                boolean nonShiftModifierLatched,
                KeyEmitter emitter,
                Runnable onCommittedChar,
                Runnable onReleaseNonShiftModifiers) {
            String nextRaw = rawText != null ? rawText.toString() : "";
            String nextHost = projectToHostText(nextRaw);
            boolean shortcutFired = applyDelta(
                    nextHost,
                    shiftLatched,
                    nonShiftModifierLatched,
                    emitter,
                    onCommittedChar,
                    onReleaseNonShiftModifiers);
            rawComposing = "";
            hostComposing = "";
            return shortcutFired;
        }

        /** Handle {@code InputConnection.finishComposingText}: characters are already on host. */
        void finishComposing() {
            rawComposing = "";
            hostComposing = "";
        }

        /**
         * Handle {@code InputConnection.deleteSurroundingText}: {@code beforeLength} is in UTF-16
         * code units (per Android contract). Trims raw composing text in UTF-16 units and emits
         * only the corresponding host-visible backspaces.
         */
        void deleteBefore(int beforeLength, KeyEmitter emitter) {
            int count = Math.min(Math.max(0, beforeLength), MAX_DELETE_BURST);
            if (count <= 0) {
                return;
            }
            int hostDeletes;
            if (!rawComposing.isEmpty()) {
                int trimRaw = Math.min(count, rawComposing.length());
                String remainingRaw = rawComposing.substring(0, rawComposing.length() - trimRaw);
                String remainingHost = projectToHostText(remainingRaw);
                int hostInside = Math.max(0, hostComposing.length() - remainingHost.length());
                int outside = count - trimRaw;
                rawComposing = remainingRaw;
                hostComposing = remainingHost;
                hostDeletes = Math.min(hostInside + outside, MAX_DELETE_BURST);
            } else {
                hostDeletes = count;
            }
            for (int i = 0; i < hostDeletes; i++) {
                emitter.emit(HID_BACKSPACE, true);
                emitter.emit(HID_BACKSPACE, false);
            }
        }

        /**
         * Handle {@code KEYCODE_DEL} and {@code InputConnection.deleteSurroundingTextInCodePoints}:
         * trims raw composing text by Unicode code points so surrogate-pair emoji clear in one
         * Backspace without swallowing the next Backspace.
         */
        void deleteBeforeCodePoints(int beforeCodePoints, KeyEmitter emitter) {
            int count = Math.min(Math.max(0, beforeCodePoints), MAX_DELETE_BURST);
            if (count <= 0) {
                return;
            }
            int hostDeletes;
            if (!rawComposing.isEmpty()) {
                String remainingRaw = rawComposing;
                int remainingToDelete = count;
                while (remainingToDelete > 0 && !remainingRaw.isEmpty()) {
                    int prevIdx = Character.offsetByCodePoints(remainingRaw, remainingRaw.length(), -1);
                    remainingRaw = remainingRaw.substring(0, prevIdx);
                    remainingToDelete--;
                }
                String remainingHost = projectToHostText(remainingRaw);
                int hostInside = Math.max(0, hostComposing.length() - remainingHost.length());
                int outside = remainingToDelete;
                rawComposing = remainingRaw;
                hostComposing = remainingHost;
                hostDeletes = Math.min(hostInside + outside, MAX_DELETE_BURST);
            } else {
                hostDeletes = count;
            }
            for (int i = 0; i < hostDeletes; i++) {
                emitter.emit(HID_BACKSPACE, true);
                emitter.emit(HID_BACKSPACE, false);
            }
        }

        /** Handle forward delete ({@code deleteSurroundingText} {@code afterLength}). */
        void deleteAfter(int afterLength, KeyEmitter emitter) {
            int count = Math.min(Math.max(0, afterLength), MAX_DELETE_BURST);
            for (int i = 0; i < count; i++) {
                emitter.emit(HID_DELETE, true);
                emitter.emit(HID_DELETE, false);
            }
        }

        private boolean applyDelta(
                String nextHost,
                boolean shiftLatched,
                boolean nonShiftModifierLatched,
                KeyEmitter emitter,
                Runnable onCommittedChar,
                Runnable onReleaseNonShiftModifiers) {
            int common = 0;
            int minLen = Math.min(hostComposing.length(), nextHost.length());
            while (common < minLen && hostComposing.charAt(common) == nextHost.charAt(common)) {
                common++;
            }
            // Deletions here are strictly bounded by what we actually sent to the host, so never
            // clamp to MAX_DELETE_BURST (clamping would leave a stale prefix and duplicate text).
            int deletes = hostComposing.length() - common;
            boolean nonShiftActive = nonShiftModifierLatched;
            if (deletes > 0 && nonShiftActive && onReleaseNonShiftModifiers != null) {
                // Never turn a composition autocorrect delete into Ctrl+Backspace / Alt+Backspace.
                onReleaseNonShiftModifiers.run();
                nonShiftActive = false;
            }
            for (int i = 0; i < deletes; i++) {
                emitter.emit(HID_BACKSPACE, true);
                emitter.emit(HID_BACKSPACE, false);
            }
            boolean shift = shiftLatched;
            boolean shortcutFired = false;
            for (int i = common; i < nextHost.length(); i++) {
                char c = nextHost.charAt(i);
                HidStroke stroke = mapChar(c);
                if (stroke != null) {
                    if (nonShiftActive) {
                        shortcutFired = true;
                    }
                    emitStroke(stroke, shift, emitter);
                    if (onCommittedChar != null) {
                        onCommittedChar.run();
                        shift = false;
                        nonShiftActive = false;
                    }
                }
            }
            return shortcutFired;
        }
    }
}
