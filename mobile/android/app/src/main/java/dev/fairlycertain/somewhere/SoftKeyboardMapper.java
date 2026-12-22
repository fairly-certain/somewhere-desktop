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
        default StrokeQueue strokeQueue() {
            return null;
        }
        /** Called before forwarding an IME fallback ACTION_DOWN when queued paste strokes exist. */
        default void onFallbackKeyCancelQueue() {}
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
            return false;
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
                return false;
            }
            rawComposing = "";
            hostComposing = "";
            return result.shortcutFired;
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

        private void applyDeleteBefore(
                int count,
                boolean codePoints,
                KeyEmitter emitter,
                StrokeQueue queue) {
            if (count <= 0) {
                return;
            }
            final String remainingRaw;
            final String remainingHost;
            final int hostInside;
            final int hostDeletes;
            if (!rawComposing.isEmpty()) {
                if (codePoints) {
                    String trimmed = rawComposing;
                    int remainingToDelete = count;
                    while (remainingToDelete > 0 && !trimmed.isEmpty()) {
                        int prevIdx = Character.offsetByCodePoints(trimmed, trimmed.length(), -1);
                        trimmed = trimmed.substring(0, prevIdx);
                        remainingToDelete--;
                    }
                    remainingRaw = trimmed;
                    remainingHost = projectToHostText(remainingRaw);
                    hostInside = Math.max(0, hostComposing.length() - remainingHost.length());
                    hostDeletes = Math.min(hostInside + remainingToDelete, MAX_DELETE_BURST);
                } else {
                    int trimRaw = Math.min(count, rawComposing.length());
                    remainingRaw = rawComposing.substring(0, rawComposing.length() - trimRaw);
                    remainingHost = projectToHostText(remainingRaw);
                    hostInside = Math.max(0, hostComposing.length() - remainingHost.length());
                    int outside = count - trimRaw;
                    hostDeletes = Math.min(hostInside + outside, MAX_DELETE_BURST);
                }
            } else {
                remainingRaw = "";
                remainingHost = "";
                hostInside = 0;
                hostDeletes = count;
            }
            if (queue != null && !queue.isEmpty()) {
                int accepted = hostDeletes > 0
                        ? queue.enqueueRepeated(HID_BACKSPACE, false, hostDeletes)
                        : 0;
                if (!rawComposing.isEmpty()) {
                    if (accepted >= hostInside) {
                        rawComposing = remainingRaw;
                        hostComposing = remainingHost;
                    } else {
                        String nextHost = hostComposing.substring(0, hostComposing.length() - accepted);
                        rawComposing = nextHost;
                        hostComposing = nextHost;
                    }
                }
                return;
            }
            if (!rawComposing.isEmpty()) {
                rawComposing = remainingRaw;
                hostComposing = remainingHost;
            }
            for (int i = 0; i < hostDeletes; i++) {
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
            int common = 0;
            int minLen = Math.min(hostComposing.length(), nextHost.length());
            while (common < minLen && hostComposing.charAt(common) == nextHost.charAt(common)) {
                common++;
            }
            // Deletions here are strictly bounded by what we actually sent to the host, so never
            // clamp to MAX_DELETE_BURST (clamping would leave a stale prefix and duplicate text).
            int deletes = hostComposing.length() - common;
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
                String resultingHost = hostComposing.substring(0, hostComposing.length() - acceptedDeletes)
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
