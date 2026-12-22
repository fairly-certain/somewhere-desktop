package dev.fairlycertain.somewhere;

import java.util.ArrayDeque;
import java.util.HashSet;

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

    /** Maximum raw characters retained in an active IME composition buffer. */
    static final int MAX_COMPOSING_CHARS = 512;
    /** Maximum backspaces/deletes emitted from a single external IME delete call. */
    static final int MAX_DELETE_BURST = 64;
    /** Threshold above which a commit is queued and chunk-paced instead of emitted synchronously. */
    static final int IMMEDIATE_STROKE_LIMIT = 16;
    /** Maximum characters/strokes accepted from a single bulk commit/paste. */
    static final int MAX_BULK_COMMIT_CHARS = 4096;
    /** Maximum UTF-8 byte budget accepted for a single Unicode text commit/paste (16 * 512). */
    static final int MAX_TEXT_COMMIT_UTF8_BYTES = 16 * 512;
    /** Hard cap on raw UTF-16 code units before copying/normalising a Unicode commit (allows 8,192 CRLF pairs). */
    static final int MAX_RAW_TEXT_COMMIT_CHARS = MAX_TEXT_COMMIT_UTF8_BYTES * 2;
    /** Maximum total strokes retained in a pending bulk queue. */
    static final int MAX_QUEUED_STROKES = MAX_BULK_COMMIT_CHARS * 2;
    /** Maximum strokes emitted per paced drain tick. */
    static final int BULK_CHUNK_SIZE = 12;
    /** Delay between paced bulk drain ticks. */
    static final long BULK_TICK_MS = 12L;

    // Android KeyEvent action/keycode constants mirrored here so routeKeyEvent runs on host JVM.
    static final int ACTION_DOWN = 0;
    static final int ACTION_UP = 1;
    static final int ACTION_MULTIPLE = 2;
    static final int KEYCODE_TAB = 61;
    static final int KEYCODE_ENTER = 66;
    static final int KEYCODE_DEL = 67;
    static final int KEYCODE_FORWARD_DEL = 112;
    static final int KEYCODE_NUMPAD_ENTER = 160;

    interface KeyEmitter {
        void emit(int hidUsage, boolean pressed);
    }

    enum TextCommitOutcome {
        COMMITTED,
        UNSUPPORTED,
        REJECTED
    }

    interface TextCommitEmitter {
        boolean emitText(String utf8Text);
    }

    interface KeyRouteHost {
        void emitHid(int hidUsage, boolean pressed);
        boolean isShiftLatched();
        boolean hasNonShiftModifierLatched();
        void releaseNonShiftModifiers();
        void consumeLatchedModifiers();
        void restartInput();
        boolean fallbackKeyEvent();
        default StrokeQueue strokeQueue() {
            return null;
        }
        /** Called before forwarding an IME fallback ACTION_DOWN when queued paste strokes exist. */
        default void onFallbackKeyCancelQueue() {}
        default boolean supportsTextCommit() {
            return false;
        }
        default boolean sendTextCommit(String utf8Text) {
            return false;
        }
        default void onUnicodeKeyCancelLegacyQueue() {}
        default void onTextCommitRejected() {}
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
            StrokeQueue queue = host.strokeQueue();
            boolean queueActive = queue != null && !queue.isEmpty();
            if (keyCode == KEYCODE_DEL) {
                if (!host.hasNonShiftModifierLatched() && host.supportsTextCommit()) {
                    host.onUnicodeKeyCancelLegacyQueue();
                    TextCommitOutcome outcome =
                            composing.deleteBeforeCodePointsUnicode(1, host::sendTextCommit);
                    if (outcome == TextCommitOutcome.COMMITTED) {
                        host.consumeLatchedModifiers();
                        return true;
                    }
                    if (outcome == TextCommitOutcome.REJECTED) {
                        host.onTextCommitRejected();
                        return true;
                    }
                    queueActive = queue != null && !queue.isEmpty();
                }
                if (queueActive) {
                    host.consumeLatchedModifiers();
                }
                composing.deleteBeforeCodePoints(1, host::emitHid, queue);
                if (!queueActive) {
                    host.consumeLatchedModifiers();
                }
                return true;
            }
            if (keyCode == KEYCODE_ENTER || keyCode == KEYCODE_NUMPAD_ENTER) {
                if (!host.hasNonShiftModifierLatched() && host.supportsTextCommit()) {
                    host.onUnicodeKeyCancelLegacyQueue();
                    if (host.sendTextCommit("\n")) {
                        composing.finishComposing();
                        host.consumeLatchedModifiers();
                        return true;
                    }
                    host.onTextCommitRejected();
                    return true;
                }
                composing.finishComposing();
                if (queueActive) {
                    host.consumeLatchedModifiers();
                    queue.enqueueStroke(new HidStroke(HID_ENTER, false));
                } else {
                    host.emitHid(HID_ENTER, true);
                    host.emitHid(HID_ENTER, false);
                    host.consumeLatchedModifiers();
                }
                return true;
            }
            if (keyCode == KEYCODE_TAB) {
                if (!host.hasNonShiftModifierLatched() && host.supportsTextCommit()) {
                    host.onUnicodeKeyCancelLegacyQueue();
                    if (host.sendTextCommit("\t")) {
                        composing.finishComposing();
                        host.consumeLatchedModifiers();
                        return true;
                    }
                    host.onTextCommitRejected();
                    return true;
                }
                composing.finishComposing();
                if (queueActive) {
                    host.consumeLatchedModifiers();
                    queue.enqueueStroke(new HidStroke(HID_TAB, false));
                } else {
                    host.emitHid(HID_TAB, true);
                    host.emitHid(HID_TAB, false);
                    host.consumeLatchedModifiers();
                }
                return true;
            }
            if (keyCode == KEYCODE_FORWARD_DEL) {
                if (!chordModifierHeld
                        && !host.hasNonShiftModifierLatched()
                        && !host.isShiftLatched()
                        && host.supportsTextCommit()) {
                    host.onUnicodeKeyCancelLegacyQueue();
                    composing.markSyntheticDown(keyCode);
                    if (host.sendTextCommit("\u007f")) {
                        composing.finishComposing();
                        host.consumeLatchedModifiers();
                        return true;
                    }
                    host.onTextCommitRejected();
                    return true;
                }
                if (!chordModifierHeld) {
                    composing.finishComposing();
                    if (queueActive) {
                        host.consumeLatchedModifiers();
                        queue.enqueueStroke(new HidStroke(HID_DELETE, false));
                    } else {
                        host.emitHid(HID_DELETE, true);
                        host.emitHid(HID_DELETE, false);
                        host.consumeLatchedModifiers();
                    }
                    composing.markSyntheticDown(keyCode);
                    return true;
                }
            }
            int unicode = chordModifierHeld ? 0 : unicodeChar;
            if (unicode > 0 && unicode < 0x10000) {
                HidStroke stroke = mapChar((char) unicode);
                if (stroke != null) {
                    boolean shortcut = host.hasNonShiftModifierLatched();
                    composing.finishComposing();
                    composing.markSyntheticDown(keyCode);
                    if (queueActive) {
                        host.consumeLatchedModifiers();
                        queue.enqueueStroke(stroke);
                    } else {
                        emitStroke(stroke, host.isShiftLatched(), host::emitHid);
                        host.consumeLatchedModifiers();
                        if (shortcut) {
                            composing.reset();
                            host.restartInput();
                        }
                    }
                    return true;
                }
            }
            // Forward navigation, Esc, Home/End, F-keys, Forward Delete, and Ctrl combos directly.
            // Cancel any pending bulk queue BEFORE forwarding so direct nav/chords never overtake
            // queued paste strokes. Never call host.restartInput() here: deactivating the
            // InputConnection on ACTION_DOWN causes Android to drop the matching ACTION_UP.
            if (queueActive) {
                queue.cancel(null);
                composing.reset();
                host.onFallbackKeyCancelQueue();
            }
            if (host.fallbackKeyEvent()) {
                composing.consumeSyntheticDown(keyCode);
                composing.finishComposing();
                return true;
            }
        } else if (action == ACTION_UP) {
            if (keyCode == KEYCODE_DEL
                    || keyCode == KEYCODE_ENTER
                    || keyCode == KEYCODE_NUMPAD_ENTER
                    || keyCode == KEYCODE_TAB
                    || composing.consumeSyntheticDown(keyCode)) {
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
                        host::releaseNonShiftModifiers,
                        host.strokeQueue());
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

    /**
     * Project raw IME text for Unicode-capable hosts: strip NUL bytes, collapse CRLF and standalone
     * CR to LF, and preserve all Unicode scalars (accents, Irish fadas, Polish, emoji, CJK).
     */
    static String projectToUnicodeHostText(CharSequence raw) {
        if (raw == null || raw.length() == 0) {
            return "";
        }
        if (raw.length() > MAX_RAW_TEXT_COMMIT_CHARS) {
            return null;
        }
        int len = raw.length();
        StringBuilder out = new StringBuilder(Math.min(len, MAX_TEXT_COMMIT_UTF8_BYTES));
        for (int i = 0; i < len; i++) {
            char c = raw.charAt(i);
            if (c == '\0') {
                continue;
            }
            if (c == '\r') {
                if (i + 1 < len && raw.charAt(i + 1) == '\n') {
                    continue;
                }
                out.append('\n');
                continue;
            }
            out.append(c);
        }
        return out.toString();
    }

    /**
     * Return {@code true} if projecting {@code raw} for Unicode hosts (stripping NULs and
     * collapsing CRLF/CR to LF) would exceed {@code maxBytes} UTF-8 bytes, without allocating a
     * normalised copy.
     */
    static boolean exceedsUnicodeUtf8Budget(CharSequence raw, int maxBytes) {
        if (raw == null || raw.length() == 0) {
            return false;
        }
        if (raw.length() > MAX_RAW_TEXT_COMMIT_CHARS) {
            return true;
        }
        int len = raw.length();
        int bytes = 0;
        for (int i = 0; i < len; ) {
            char c = raw.charAt(i);
            if (c == '\0') {
                i++;
                continue;
            }
            if (c == '\r') {
                if (i + 1 < len && raw.charAt(i + 1) == '\n') {
                    i++;
                    continue;
                }
                bytes += 1;
                i++;
            } else if (c < 0x80) {
                bytes += 1;
                i++;
            } else if (c < 0x800) {
                bytes += 2;
                i++;
            } else if (Character.isHighSurrogate(c)
                    && i + 1 < len
                    && Character.isLowSurrogate(raw.charAt(i + 1))) {
                bytes += 4;
                i += 2;
            } else {
                bytes += 3;
                i++;
            }
            if (bytes > maxBytes) {
                return true;
            }
        }
        return false;
    }

    /**
     * Return {@code true} if {@code raw} contains any non-control character that the US-ANSI
     * ASCII-only HID mapper drops.
     */
    static boolean containsUnmappedAsciiOnlyChars(String raw) {
        if (raw == null || raw.isEmpty()) {
            return false;
        }
        for (int i = 0; i < raw.length(); ) {
            int cp = raw.codePointAt(i);
            i += Character.charCount(cp);
            if (cp < 0x20 || cp == 0x7F) {
                continue;
            }
            if (cp > 0xFFFF || mapChar((char) cp) == null) {
                return true;
            }
        }
        return false;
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
     * Pure-JVM bounded FIFO queue for pacing large pastes and dictation bursts without blocking
     * the UI thread or flooding thousands of datagrams synchronously.
     */
    static final class StrokeQueue {
        private final ArrayDeque<HidStroke> queue = new ArrayDeque<>();
        private final Runnable onEnqueued;

        StrokeQueue() {
            this(null);
        }

        StrokeQueue(Runnable onEnqueued) {
            this.onEnqueued = onEnqueued;
        }

        boolean isEmpty() {
            return queue.isEmpty();
        }

        int size() {
            return queue.size();
        }

        int remainingCapacity() {
            return Math.max(0, MAX_QUEUED_STROKES - queue.size());
        }

        boolean enqueueStroke(HidStroke stroke) {
            if (stroke == null || queue.size() >= MAX_QUEUED_STROKES) {
                return false;
            }
            queue.addLast(stroke);
            notifyEnqueued();
            return true;
        }

        int enqueueRepeated(int hidUsage, boolean shift, int count) {
            if (count <= 0) {
                return 0;
            }
            int added = 0;
            HidStroke stroke = new HidStroke(hidUsage, shift);
            while (added < count && queue.size() < MAX_QUEUED_STROKES) {
                queue.addLast(stroke);
                added++;
            }
            if (added > 0) {
                notifyEnqueued();
            }
            return added;
        }

        int enqueueText(String hostText, int startIndex) {
            if (hostText == null || startIndex >= hostText.length()) {
                return 0;
            }
            int limit = Math.min(hostText.length() - startIndex, MAX_BULK_COMMIT_CHARS);
            int added = 0;
            for (int i = 0; i < limit && queue.size() < MAX_QUEUED_STROKES; i++) {
                HidStroke stroke = mapChar(hostText.charAt(startIndex + i));
                if (stroke != null) {
                    queue.addLast(stroke);
                    added++;
                }
            }
            if (added > 0) {
                notifyEnqueued();
            }
            return added;
        }

        /**
         * Drain up to {@code maxStrokes} self-contained queued strokes. Never reads live modifier
         * state so queued bulk pastes cannot combine with latched Shift/Ctrl/Alt/Cmd.
         */
        int drainChunk(int maxStrokes, KeyEmitter emitter) {
            if (emitter == null || maxStrokes <= 0 || queue.isEmpty()) {
                return 0;
            }
            int count = Math.min(maxStrokes, queue.size());
            for (int i = 0; i < count; i++) {
                HidStroke stroke = queue.removeFirst();
                emitStroke(stroke, false, emitter);
            }
            return count;
        }

        void cancel(Runnable onCancel) {
            queue.clear();
            if (onCancel != null) {
                onCancel.run();
            }
        }

        private void notifyEnqueued() {
            if (onEnqueued != null) {
                onEnqueued.run();
            }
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
        private boolean hostReceivedUnicode = false;
        private final HashSet<Integer> syntheticDownKeyCodes = new HashSet<>();

        String currentComposing() {
            return hostComposing;
        }

        String currentRawComposing() {
            return rawComposing;
        }

        void markSyntheticDown(int keyCode) {
            if (keyCode > 0) {
                syntheticDownKeyCodes.add(keyCode);
            }
        }

        boolean consumeSyntheticDown(int keyCode) {
            return keyCode > 0 && syntheticDownKeyCodes.remove(keyCode);
        }

        void reset() {
            rawComposing = "";
            hostComposing = "";
            hostReceivedUnicode = false;
            syntheticDownKeyCodes.clear();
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
            return setComposing(
                    rawText,
                    shiftLatched,
                    nonShiftModifierLatched,
                    emitter,
                    onCommittedChar,
                    onReleaseNonShiftModifiers,
                    null);
        }

        private static final class DeltaResult {
            final boolean shortcutFired;
            final int acceptedDeletes;
            final int expectedDeletes;
            final String resultingHost;

            DeltaResult(
                    boolean shortcutFired,
                    int acceptedDeletes,
                    int expectedDeletes,
                    String resultingHost) {
                this.shortcutFired = shortcutFired;
                this.acceptedDeletes = acceptedDeletes;
                this.expectedDeletes = expectedDeletes;
                this.resultingHost = resultingHost;
            }
        }

        private static String truncateCodeUnitsSafe(String s, int maxChars) {
            if (s.length() <= maxChars) {
                return s;
            }
            int end = maxChars;
            if (end > 0 && Character.isHighSurrogate(s.charAt(end - 1))) {
                end--;
            }
            return s.substring(0, end);
        }

        private static int commonPrefixCodePointSafe(String a, String b) {
            int i = 0;
            int minLen = Math.min(a.length(), b.length());
            while (i < minLen) {
                int cpA = a.codePointAt(i);
                int cpB = b.codePointAt(i);
                if (cpA != cpB) {
                    break;
                }
                i += Character.charCount(cpA);
            }
            return i;
        }

        private static String applyShiftToFirstCodePoint(String text, boolean shiftLatched) {
            if (!shiftLatched || text.isEmpty()) {
                return text;
            }
            int cp = text.codePointAt(0);
            int upperCp = Character.toUpperCase(cp);
            if (upperCp == cp) {
                return text;
            }
            return new String(Character.toChars(upperCp)) + text.substring(Character.charCount(cp));
        }

        private static String trimTrailingCodePoints(String s, int count) {
            if (count <= 0 || s.isEmpty()) {
                return s;
            }
            int end = s.length();
            int remaining = count;
            while (remaining > 0 && end > 0) {
                end = Character.offsetByCodePoints(s, end, -1);
                remaining--;
            }
            return s.substring(0, end);
        }

        private static int offsetByCodePointsClamped(String s, int codePointCount) {
            if (codePointCount <= 0 || s.isEmpty()) {
                return 0;
            }
            int idx = 0;
            int remaining = codePointCount;
            while (remaining > 0 && idx < s.length()) {
                idx = Character.offsetByCodePoints(s, idx, 1);
                remaining--;
            }
            return idx;
        }

        private String prevUnicodeComparablePrefix() {
            return hostReceivedUnicode ? projectToUnicodeHostText(rawComposing) : hostComposing;
        }

        private String projectForCurrentMode(String raw) {
            return hostReceivedUnicode ? projectToUnicodeHostText(raw) : projectToHostText(raw);
        }

        boolean setComposing(
                CharSequence rawText,
                boolean shiftLatched,
                boolean nonShiftModifierLatched,
                KeyEmitter emitter,
                Runnable onCommittedChar,
                Runnable onReleaseNonShiftModifiers,
                StrokeQueue queue) {
            String nextRaw = rawText != null ? rawText.toString() : "";
            if (nextRaw.length() > MAX_COMPOSING_CHARS) {
                nextRaw = truncateCodeUnitsSafe(nextRaw, MAX_COMPOSING_CHARS);
            }
            String nextHost = projectToHostText(nextRaw);
            DeltaResult result = applyDelta(
                    nextHost,
                    shiftLatched,
                    nonShiftModifierLatched,
                    emitter,
                    onCommittedChar,
                    onReleaseNonShiftModifiers,
                    queue);
            if (result.shortcutFired) {
                rawComposing = "";
                hostComposing = "";
                hostReceivedUnicode = false;
                return true;
            }
            // If the queue truncated deletes or inserts, align rawComposing to the exact accepted
            // host text so future deletions can never re-project unaccepted raw characters.
            if (!result.resultingHost.equals(nextHost)) {
                rawComposing = result.resultingHost;
                hostComposing = result.resultingHost;
            } else {
                rawComposing = nextRaw;
                hostComposing = nextHost;
            }
            hostReceivedUnicode = false;
            return false;
        }

        /**
         * Handle {@code InputConnection.setComposingText} on Unicode-capable hosts: diff raw IME
         * text against {@code rawComposing} on Unicode code-point boundaries (preserving any
         * previously shifted prefix in {@code hostComposing}) and send
         * {@code "\b".repeat(deletes) + effectiveSuffix} in one atomic {@code textEmitter} call.
         * On rejection, leaves {@code hostComposing} and {@code rawComposing} completely unchanged.
         */
        TextCommitOutcome setComposingUnicode(
                CharSequence rawText,
                boolean shiftLatched,
                KeyEmitter keyEmitter,
                TextCommitEmitter textEmitter,
                Runnable onConsumedShift) {
            if (textEmitter == null) {
                return TextCommitOutcome.UNSUPPORTED;
            }
            if (rawText != null
                    && (rawText.length() > MAX_RAW_TEXT_COMMIT_CHARS
                            || exceedsUnicodeUtf8Budget(rawText, MAX_TEXT_COMMIT_UTF8_BYTES))) {
                return TextCommitOutcome.REJECTED;
            }
            String nextRaw = rawText != null ? rawText.toString() : "";
            if (nextRaw.length() > MAX_COMPOSING_CHARS) {
                nextRaw = truncateCodeUnitsSafe(nextRaw, MAX_COMPOSING_CHARS);
            }
            String nextProjected = projectToUnicodeHostText(nextRaw);
            if (nextProjected == null) {
                return TextCommitOutcome.REJECTED;
            }
            String prevComparable = prevUnicodeComparablePrefix();
            int common = commonPrefixCodePointSafe(prevComparable, nextProjected);
            int keptCodePoints = prevComparable.codePointCount(0, common);
            int hostPrefixEnd = offsetByCodePointsClamped(hostComposing, keptCodePoints);
            int deletes = hostComposing.codePointCount(hostPrefixEnd, hostComposing.length());
            String hostPrefix = hostComposing.substring(0, hostPrefixEnd);
            String rawSuffix = nextProjected.substring(common);
            String effectiveSuffix = applyShiftToFirstCodePoint(rawSuffix, shiftLatched);
            if (exceedsUnicodeUtf8Budget(effectiveSuffix, MAX_TEXT_COMMIT_UTF8_BYTES - deletes)) {
                return TextCommitOutcome.REJECTED;
            }
            String combined = (deletes > 0 ? "\b".repeat(deletes) : "") + effectiveSuffix;
            if (combined.isEmpty()) {
                return TextCommitOutcome.COMMITTED;
            }
            if (!textEmitter.emitText(combined)) {
                return TextCommitOutcome.REJECTED;
            }
            if (!effectiveSuffix.isEmpty() && shiftLatched && onConsumedShift != null) {
                onConsumedShift.run();
            }
            hostComposing = hostPrefix + effectiveSuffix;
            rawComposing = hostComposing.isEmpty() ? "" : nextRaw;
            hostReceivedUnicode = !hostComposing.isEmpty();
            return TextCommitOutcome.COMMITTED;
        }

        /**
         * Handle {@code InputConnection.commitText} on Unicode-capable hosts: reject oversized
         * inputs before allocating a normalised copy, diff against {@code rawComposing} on Unicode
         * code-point boundaries, and send {@code "\b".repeat(deletes) + effectiveSuffix} in one
         * atomic {@code textEmitter} call. On rejection, leaves {@code hostComposing} and
         * {@code rawComposing} unchanged.
         */
        TextCommitOutcome commitUnicode(
                CharSequence rawText,
                boolean shiftLatched,
                KeyEmitter keyEmitter,
                TextCommitEmitter textEmitter,
                Runnable onConsumedShift) {
            if (textEmitter == null) {
                return TextCommitOutcome.UNSUPPORTED;
            }
            if (rawText != null
                    && (rawText.length() > MAX_RAW_TEXT_COMMIT_CHARS
                            || exceedsUnicodeUtf8Budget(rawText, MAX_TEXT_COMMIT_UTF8_BYTES))) {
                return TextCommitOutcome.REJECTED;
            }
            String nextProjected = projectToUnicodeHostText(rawText);
            if (nextProjected == null) {
                return TextCommitOutcome.REJECTED;
            }
            String prevComparable = prevUnicodeComparablePrefix();
            int common = commonPrefixCodePointSafe(prevComparable, nextProjected);
            int keptCodePoints = prevComparable.codePointCount(0, common);
            int hostPrefixEnd = offsetByCodePointsClamped(hostComposing, keptCodePoints);
            int deletes = hostComposing.codePointCount(hostPrefixEnd, hostComposing.length());
            String rawSuffix = nextProjected.substring(common);
            String effectiveSuffix = applyShiftToFirstCodePoint(rawSuffix, shiftLatched);
            if (exceedsUnicodeUtf8Budget(effectiveSuffix, MAX_TEXT_COMMIT_UTF8_BYTES - deletes)) {
                return TextCommitOutcome.REJECTED;
            }
            String combined = (deletes > 0 ? "\b".repeat(deletes) : "") + effectiveSuffix;
            if (!combined.isEmpty()) {
                if (!textEmitter.emitText(combined)) {
                    return TextCommitOutcome.REJECTED;
                }
                if (!effectiveSuffix.isEmpty() && shiftLatched && onConsumedShift != null) {
                    onConsumedShift.run();
                }
            }
            rawComposing = "";
            hostComposing = "";
            hostReceivedUnicode = false;
            return TextCommitOutcome.COMMITTED;
        }

        /** Convenience overload without non-Shift modifier awareness (used by unit tests). */
        void commit(
                CharSequence rawText,
                boolean shiftLatched,
                KeyEmitter emitter,
                Runnable onCommittedChar) {
            commit(rawText, shiftLatched, false, emitter, onCommittedChar, null, null);
        }

        /** Handle {@code InputConnection.commitText}: emit minimal delta and clear composing. */
        boolean commit(
                CharSequence rawText,
                boolean shiftLatched,
                boolean nonShiftModifierLatched,
                KeyEmitter emitter,
                Runnable onCommittedChar,
                Runnable onReleaseNonShiftModifiers) {
            return commit(
                    rawText,
                    shiftLatched,
                    nonShiftModifierLatched,
                    emitter,
                    onCommittedChar,
                    onReleaseNonShiftModifiers,
                    null);
        }

        boolean commit(
                CharSequence rawText,
                boolean shiftLatched,
                boolean nonShiftModifierLatched,
                KeyEmitter emitter,
                Runnable onCommittedChar,
                Runnable onReleaseNonShiftModifiers,
                StrokeQueue queue) {
            String nextRaw = rawText != null ? rawText.toString() : "";
            String nextHost = projectToHostText(nextRaw);
            if (nextHost.length() > MAX_BULK_COMMIT_CHARS) {
                nextHost = nextHost.substring(0, MAX_BULK_COMMIT_CHARS);
            }
            DeltaResult result = applyDelta(
                    nextHost,
                    shiftLatched,
                    nonShiftModifierLatched,
                    emitter,
                    onCommittedChar,
                    onReleaseNonShiftModifiers,
                    queue);
            if (result.acceptedDeletes < result.expectedDeletes) {
                rawComposing = result.resultingHost;
                hostComposing = result.resultingHost;
                hostReceivedUnicode = false;
                return false;
            }
            rawComposing = "";
            hostComposing = "";
            hostReceivedUnicode = false;
            return result.shortcutFired;
        }

        /** Handle {@code InputConnection.finishComposingText}: characters are already on host. */
        void finishComposing() {
            rawComposing = "";
            hostComposing = "";
            hostReceivedUnicode = false;
        }

        /**
         * Handle {@code InputConnection.deleteSurroundingText}: {@code beforeLength} is in UTF-16
         * code units (per Android contract). Trims raw composing text in UTF-16 units and emits
         * only the corresponding host-visible backspaces.
         */
        void deleteBefore(int beforeLength, KeyEmitter emitter) {
            deleteBefore(beforeLength, emitter, null);
        }

        void deleteBefore(int beforeLength, KeyEmitter emitter, StrokeQueue queue) {
            int count = Math.min(Math.max(0, beforeLength), MAX_DELETE_BURST);
            applyDeleteBefore(count, false, emitter, queue);
        }

        /**
         * Handle {@code KEYCODE_DEL} and {@code InputConnection.deleteSurroundingTextInCodePoints}:
         * trims raw composing text by Unicode code points so surrogate-pair emoji clear in one
         * Backspace without swallowing the next Backspace.
         */
        void deleteBeforeCodePoints(int beforeCodePoints, KeyEmitter emitter) {
            deleteBeforeCodePoints(beforeCodePoints, emitter, null);
        }

        void deleteBeforeCodePoints(int beforeCodePoints, KeyEmitter emitter, StrokeQueue queue) {
            int count = Math.min(Math.max(0, beforeCodePoints), MAX_DELETE_BURST);
            applyDeleteBefore(count, true, emitter, queue);
        }

        /**
         * Delete {@code beforeLength} UTF-16 code units before the caret on a Unicode-capable
         * host by emitting exact {@code "\b"} control characters in one atomic
         * {@code textEmitter} call. Only mutates composing state when emission succeeds.
         */
        TextCommitOutcome deleteBeforeUnicode(int beforeLength, TextCommitEmitter textEmitter) {
            return deleteSurroundingUnicode(beforeLength, 0, false, textEmitter);
        }

        /**
         * Delete {@code beforeCodePoints} Unicode code points before the caret on a
         * Unicode-capable host by emitting exact {@code "\b"} control characters in one atomic
         * {@code textEmitter} call. Only mutates composing state when emission succeeds.
         */
        TextCommitOutcome deleteBeforeCodePointsUnicode(
                int beforeCodePoints, TextCommitEmitter textEmitter) {
            return deleteSurroundingUnicode(beforeCodePoints, 0, true, textEmitter);
        }

        /**
         * Delete {@code beforeLength} units before the caret and {@code afterLength} units after
         * the caret on a Unicode-capable host in ONE ordered {@code textEmitter} call containing
         * {@code "\b".repeat(backspaces) + "\u007f".repeat(after)}. Only mutates composing state
         * when emission succeeds.
         */
        TextCommitOutcome deleteSurroundingUnicode(
                int beforeLength,
                int afterLength,
                boolean codePoints,
                TextCommitEmitter textEmitter) {
            int before = Math.min(Math.max(0, beforeLength), MAX_DELETE_BURST);
            int after = Math.min(Math.max(0, afterLength), MAX_DELETE_BURST);
            if (before <= 0 && after <= 0) {
                return TextCommitOutcome.COMMITTED;
            }
            if (textEmitter == null) {
                return TextCommitOutcome.UNSUPPORTED;
            }
            DeletePlan plan = before > 0 ? computeDeleteBefore(before, codePoints) : null;
            int backspaces = plan != null ? plan.hostDeletes : 0;
            if (backspaces > 0 || after > 0) {
                String payload = (backspaces > 0 ? "\b".repeat(backspaces) : "")
                        + (after > 0 ? "\u007f".repeat(after) : "");
                if (!textEmitter.emitText(payload)) {
                    return TextCommitOutcome.REJECTED;
                }
            }
            if (plan != null && !rawComposing.isEmpty()) {
                rawComposing = plan.remainingRaw;
                hostComposing = plan.remainingHost;
                if (hostComposing.isEmpty()) {
                    hostReceivedUnicode = false;
                }
            }
            return TextCommitOutcome.COMMITTED;
        }

        private static final class DeletePlan {
            final String remainingRaw;
            final String remainingHost;
            final int hostInside;
            final int hostDeletes;

            DeletePlan(String remainingRaw, String remainingHost, int hostInside, int hostDeletes) {
                this.remainingRaw = remainingRaw;
                this.remainingHost = remainingHost;
                this.hostInside = hostInside;
                this.hostDeletes = hostDeletes;
            }
        }

        private DeletePlan computeDeleteBefore(int count, boolean codePoints) {
            if (!rawComposing.isEmpty()) {
                if (codePoints) {
                    String trimmed = rawComposing;
                    int remainingToDelete = count;
                    while (remainingToDelete > 0 && !trimmed.isEmpty()) {
                        int prevIdx = Character.offsetByCodePoints(trimmed, trimmed.length(), -1);
                        trimmed = trimmed.substring(0, prevIdx);
                        remainingToDelete--;
                    }
                    String remainingProjected = projectForCurrentMode(trimmed);
                    int remainingCp = Character.codePointCount(
                            remainingProjected, 0, remainingProjected.length());
                    String remainingHost = hostReceivedUnicode
                            ? hostComposing.substring(
                                    0, offsetByCodePointsClamped(hostComposing, remainingCp))
                            : remainingProjected;
                    int hostInside = Math.max(
                            0,
                            Character.codePointCount(hostComposing, 0, hostComposing.length())
                                    - Character.codePointCount(remainingHost, 0, remainingHost.length()));
                    int hostDeletes = Math.min(hostInside + remainingToDelete, MAX_DELETE_BURST);
                    return new DeletePlan(trimmed, remainingHost, hostInside, hostDeletes);
                } else {
                    int trimRaw = Math.min(count, rawComposing.length());
                    int cut = rawComposing.length() - trimRaw;
                    if (cut > 0
                            && cut < rawComposing.length()
                            && Character.isLowSurrogate(rawComposing.charAt(cut))) {
                        cut--;
                    }
                    String remainingRaw = rawComposing.substring(0, cut);
                    String remainingProjected = projectForCurrentMode(remainingRaw);
                    int remainingCp = Character.codePointCount(
                            remainingProjected, 0, remainingProjected.length());
                    String remainingHost = hostReceivedUnicode
                            ? hostComposing.substring(
                                    0, offsetByCodePointsClamped(hostComposing, remainingCp))
                            : remainingProjected;
                    int hostInside = Math.max(
                            0,
                            Character.codePointCount(hostComposing, 0, hostComposing.length())
                                    - Character.codePointCount(remainingHost, 0, remainingHost.length()));
                    int outside = count - trimRaw;
                    int hostDeletes = Math.min(hostInside + outside, MAX_DELETE_BURST);
                    return new DeletePlan(remainingRaw, remainingHost, hostInside, hostDeletes);
                }
            }
            return new DeletePlan("", "", 0, count);
        }

        private void applyDeleteBefore(
                int count,
                boolean codePoints,
                KeyEmitter emitter,
                StrokeQueue queue) {
            if (count <= 0) {
                return;
            }
            DeletePlan plan = computeDeleteBefore(count, codePoints);
            if (queue != null && !queue.isEmpty()) {
                int accepted = plan.hostDeletes > 0
                        ? queue.enqueueRepeated(HID_BACKSPACE, false, plan.hostDeletes)
                        : 0;
                if (!rawComposing.isEmpty()) {
                    if (accepted >= plan.hostInside) {
                        rawComposing = plan.remainingRaw;
                        hostComposing = plan.remainingHost;
                    } else {
                        String nextHost = trimTrailingCodePoints(hostComposing, accepted);
                        rawComposing = nextHost;
                        hostComposing = nextHost;
                    }
                    if (hostComposing.isEmpty()) {
                        hostReceivedUnicode = false;
                    }
                }
                return;
            }
            if (!rawComposing.isEmpty()) {
                rawComposing = plan.remainingRaw;
                hostComposing = plan.remainingHost;
                if (hostComposing.isEmpty()) {
                    hostReceivedUnicode = false;
                }
            }
            for (int i = 0; i < plan.hostDeletes; i++) {
                emitter.emit(HID_BACKSPACE, true);
                emitter.emit(HID_BACKSPACE, false);
            }
        }

        /** Handle forward delete ({@code deleteSurroundingText} {@code afterLength}). */
        void deleteAfter(int afterLength, KeyEmitter emitter) {
            deleteAfter(afterLength, emitter, null);
        }

        void deleteAfter(int afterLength, KeyEmitter emitter, StrokeQueue queue) {
            int count = Math.min(Math.max(0, afterLength), MAX_DELETE_BURST);
            if (count <= 0) {
                return;
            }
            if (queue != null && !queue.isEmpty()) {
                queue.enqueueRepeated(HID_DELETE, false, count);
                return;
            }
            for (int i = 0; i < count; i++) {
                emitter.emit(HID_DELETE, true);
                emitter.emit(HID_DELETE, false);
            }
        }

        private DeltaResult applyDelta(
                String nextHost,
                boolean shiftLatched,
                boolean nonShiftModifierLatched,
                KeyEmitter emitter,
                Runnable onCommittedChar,
                Runnable onReleaseNonShiftModifiers,
                StrokeQueue queue) {
            int common = commonPrefixCodePointSafe(hostComposing, nextHost);
            // Deletions here are strictly bounded by what we actually sent to the host, so never
            // clamp to MAX_DELETE_BURST (clamping would leave a stale prefix and duplicate text).
            int deletes = hostComposing.codePointCount(common, hostComposing.length());
            int insertions = nextHost.length() - common;
            if (queue != null && (!queue.isEmpty() || deletes + insertions > IMMEDIATE_STROKE_LIMIT)) {
                // Queued bulk operations never combine with live modifiers: release all latched
                // modifiers before enqueuing self-contained strokes.
                if (deletes > 0 || insertions > 0) {
                    if (onCommittedChar != null) {
                        onCommittedChar.run();
                    } else if (onReleaseNonShiftModifiers != null) {
                        onReleaseNonShiftModifiers.run();
                    }
                }
                int acceptedDeletes = deletes > 0
                        ? queue.enqueueRepeated(HID_BACKSPACE, false, deletes)
                        : 0;
                int acceptedInserts = (acceptedDeletes == deletes && insertions > 0)
                        ? queue.enqueueText(nextHost, common)
                        : 0;
                String resultingHost = trimTrailingCodePoints(hostComposing, acceptedDeletes)
                        + nextHost.substring(common, common + acceptedInserts);
                return new DeltaResult(false, acceptedDeletes, deletes, resultingHost);
            }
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
            return new DeltaResult(shortcutFired, deletes, deletes, nextHost);
        }
    }
}
