package dev.fairlycertain.somewhere;

import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.text.InputType;
import android.view.KeyEvent;
import android.view.View;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;

/**
 * Hidden 1x1 focusable IME anchor view bridging Android's native software keyboard (Gboard,
 * Samsung Keyboard, SwiftKey, voice dictation, paste) directly to USB HID Usage Page {@code 0x07}
 * events without full-screen extract UI, personalized learning, or autocorrect duplication.
 */
final class RemoteKeyboardInputView extends View {
    interface Bridge {
        void emitHid(int hidUsage, boolean pressed);
        boolean isShiftLatched();
        boolean hasNonShiftModifierLatched();
        void releaseNonShiftModifiers();
        void consumeLatchedModifiers();
        boolean fallbackKeyEvent(KeyEvent event);
        boolean supportsTextCommit();
        boolean sendTextCommit(String utf8Text);
        void cancelTextCommits();
        void onAsciiOnlySkipped();
        void onTextCommitRejected();
    }

    private final Bridge bridge;
    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final SoftKeyboardMapper.ComposingBuffer composing = new SoftKeyboardMapper.ComposingBuffer();
    private final SoftKeyboardMapper.StrokeQueue strokeQueue;
    private boolean drainScheduled = false;

    private final Runnable drainRunnable = new Runnable() {
        @Override
        public void run() {
            drainScheduled = false;
            if (!isAttachedToWindow()) {
                cancelPendingQueue();
                return;
            }
            strokeQueue.drainChunk(SoftKeyboardMapper.BULK_CHUNK_SIZE, bridge::emitHid);
            if (!strokeQueue.isEmpty()) {
                scheduleDrain();
            }
        }
    };

    RemoteKeyboardInputView(Context context, Bridge bridge) {
        super(context);
        this.bridge = bridge;
        this.strokeQueue = new SoftKeyboardMapper.StrokeQueue(this::scheduleDrain);
        setAlpha(0f);
        setFocusable(true);
        setFocusableInTouchMode(true);
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
    }

    private void scheduleDrain() {
        if (drainScheduled) {
            return;
        }
        drainScheduled = true;
        mainHandler.postDelayed(drainRunnable, SoftKeyboardMapper.BULK_TICK_MS);
    }

    boolean hasPendingQueue() {
        return !strokeQueue.isEmpty();
    }

    void cancelPendingTextCommits() {
        bridge.cancelTextCommits();
    }

    void cancelLegacyStrokeQueueForUnicode() {
        if (!strokeQueue.isEmpty()) {
            drainScheduled = false;
            mainHandler.removeCallbacks(drainRunnable);
            strokeQueue.cancel(null);
            composing.reset();
        }
    }

    void cancelPendingQueue() {
        boolean hadPending = !strokeQueue.isEmpty();
        drainScheduled = false;
        mainHandler.removeCallbacks(drainRunnable);
        bridge.cancelTextCommits();
        strokeQueue.cancel(bridge::consumeLatchedModifiers);
        if (hadPending) {
            composing.reset();
        }
    }

    void cancelPendingQueueWithoutReleasingModifiers() {
        boolean hadPending = !strokeQueue.isEmpty();
        drainScheduled = false;
        mainHandler.removeCallbacks(drainRunnable);
        bridge.cancelTextCommits();
        strokeQueue.cancel(null);
        if (hadPending) {
            // Unsent queued composing characters were discarded; reset composing and inform the
            // IME so a subsequent clear/commit never backspaces through pre-existing remote text.
            composing.reset();
            if (hasFocus()) {
                InputMethodManager imm = getContext().getSystemService(InputMethodManager.class);
                if (imm != null) {
                    imm.restartInput(this);
                }
            }
        }
    }

    private void cancelPendingQueueForFallback() {
        drainScheduled = false;
        mainHandler.removeCallbacks(drainRunnable);
        bridge.cancelTextCommits();
        // Do not call imm.restartInput() during ACTION_DOWN fallback so ACTION_UP still arrives.
        strokeQueue.cancel(null);
        composing.reset();
    }

    @Override
    protected void onDetachedFromWindow() {
        cancelPendingQueue();
        super.onDetachedFromWindow();
    }

    void showKeyboard() {
        composing.reset();
        requestFocus();
        InputMethodManager imm = getContext().getSystemService(InputMethodManager.class);
        if (imm != null) {
            // Explicit user tap on Type: pass 0 (not SHOW_IMPLICIT) so Android shows the IME reliably.
            imm.showSoftInput(this, 0);
        }
    }

    void hideKeyboard() {
        cancelPendingQueue();
        composing.reset();
        InputMethodManager imm = getContext().getSystemService(InputMethodManager.class);
        if (imm != null) {
            imm.hideSoftInputFromWindow(getWindowToken(), 0);
        }
        clearFocus();
    }

    void resetComposing() {
        composing.reset();
    }

    /**
     * Clear any in-flight IME composition and inform the IME after an accessory bar key or
     * modifier shortcut moved the remote caret/state.
     */
    void resetComposingAndRestartInput() {
        if (!strokeQueue.isEmpty()) {
            cancelPendingQueue();
        }
        composing.reset();
        if (hasFocus()) {
            InputMethodManager imm = getContext().getSystemService(InputMethodManager.class);
            if (imm != null) {
                imm.restartInput(this);
            }
        }
    }

    @Override
    public boolean onCheckIsTextEditor() {
        return true;
    }

    @Override
    public InputConnection onCreateInputConnection(EditorInfo outAttrs) {
        composing.reset();
        // Terminal/code-safe text mode: no suggestions/autocorrect, no personalized learning for
        // remote passwords, and NEVER allow landscape full-screen extract UI to cover the desktop.
        outAttrs.inputType = InputType.TYPE_CLASS_TEXT
                | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
                | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD;
        outAttrs.imeOptions = EditorInfo.IME_ACTION_NONE
                | EditorInfo.IME_FLAG_NO_FULLSCREEN
                | EditorInfo.IME_FLAG_NO_EXTRACT_UI
                | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING;
        return new RemoteInputConnection(this);
    }

    private final class RemoteInputConnection extends BaseInputConnection {
        RemoteInputConnection(View targetView) {
            super(targetView, false);
        }

        @Override
        public boolean setComposingText(CharSequence text, int newCursorPosition) {
            boolean nonShiftLatched = bridge.hasNonShiftModifierLatched();
            boolean supportsUnicode = bridge.supportsTextCommit();
            if (!nonShiftLatched && supportsUnicode) {
                cancelLegacyStrokeQueueForUnicode();
                SoftKeyboardMapper.TextCommitOutcome outcome = composing.setComposingUnicode(
                        text,
                        bridge.isShiftLatched(),
                        bridge::emitHid,
                        bridge::sendTextCommit,
                        bridge::consumeLatchedModifiers);
                if (outcome == SoftKeyboardMapper.TextCommitOutcome.COMMITTED) {
                    return true;
                }
                if (outcome == SoftKeyboardMapper.TextCommitOutcome.REJECTED) {
                    bridge.onTextCommitRejected();
                    return true;
                }
            }
            if (!nonShiftLatched
                    && !supportsUnicode
                    && text != null
                    && SoftKeyboardMapper.containsUnmappedAsciiOnlyChars(text.toString())) {
                bridge.onAsciiOnlySkipped();
            }
            boolean shortcutFired = composing.setComposing(
                    text,
                    bridge.isShiftLatched(),
                    nonShiftLatched,
                    bridge::emitHid,
                    bridge::consumeLatchedModifiers,
                    bridge::releaseNonShiftModifiers,
                    strokeQueue);
            if (shortcutFired) {
                resetComposingAndRestartInput();
            }
            return true;
        }

        @Override
        public boolean commitText(CharSequence text, int newCursorPosition) {
            boolean nonShiftLatched = bridge.hasNonShiftModifierLatched();
            boolean supportsUnicode = bridge.supportsTextCommit();
            if (!nonShiftLatched && supportsUnicode) {
                cancelLegacyStrokeQueueForUnicode();
                SoftKeyboardMapper.TextCommitOutcome outcome = composing.commitUnicode(
                        text,
                        bridge.isShiftLatched(),
                        bridge::emitHid,
                        bridge::sendTextCommit,
                        bridge::consumeLatchedModifiers);
                if (outcome == SoftKeyboardMapper.TextCommitOutcome.COMMITTED) {
                    return true;
                }
                if (outcome == SoftKeyboardMapper.TextCommitOutcome.REJECTED) {
                    bridge.onTextCommitRejected();
                    return true;
                }
            }
            if (!nonShiftLatched
                    && !supportsUnicode
                    && text != null
                    && SoftKeyboardMapper.containsUnmappedAsciiOnlyChars(text.toString())) {
                bridge.onAsciiOnlySkipped();
            }
            boolean shortcutFired = composing.commit(
                    text,
                    bridge.isShiftLatched(),
                    nonShiftLatched,
                    bridge::emitHid,
                    bridge::consumeLatchedModifiers,
                    bridge::releaseNonShiftModifiers,
                    strokeQueue);
            if (shortcutFired) {
                resetComposingAndRestartInput();
            }
            return true;
        }

        @Override
        public boolean finishComposingText() {
            composing.finishComposing();
            return true;
        }

        @Override
        public boolean setComposingRegion(int start, int end) {
            return true;
        }

        @Override
        public boolean deleteSurroundingText(int beforeLength, int afterLength) {
            if (!bridge.hasNonShiftModifierLatched() && bridge.supportsTextCommit()) {
                if (beforeLength <= 0 && afterLength <= 0) {
                    return true;
                }
                cancelLegacyStrokeQueueForUnicode();
                SoftKeyboardMapper.TextCommitOutcome outcome = composing.deleteSurroundingUnicode(
                        beforeLength, afterLength, false, bridge::sendTextCommit);
                if (outcome == SoftKeyboardMapper.TextCommitOutcome.COMMITTED) {
                    bridge.consumeLatchedModifiers();
                    return true;
                }
                if (outcome == SoftKeyboardMapper.TextCommitOutcome.REJECTED) {
                    bridge.onTextCommitRejected();
                    return true;
                }
            }
            boolean wasQueued = !strokeQueue.isEmpty();
            if (wasQueued && (beforeLength > 0 || afterLength > 0)) {
                bridge.consumeLatchedModifiers();
            }
            boolean didDelete = false;
            if (beforeLength > 0) {
                composing.deleteBefore(beforeLength, bridge::emitHid, strokeQueue);
                didDelete = true;
            }
            if (afterLength > 0) {
                composing.deleteAfter(afterLength, bridge::emitHid, strokeQueue);
                didDelete = true;
            }
            if (didDelete && !wasQueued) {
                bridge.consumeLatchedModifiers();
            }
            return true;
        }

        @Override
        public boolean deleteSurroundingTextInCodePoints(int beforeLength, int afterLength) {
            if (!bridge.hasNonShiftModifierLatched() && bridge.supportsTextCommit()) {
                if (beforeLength <= 0 && afterLength <= 0) {
                    return true;
                }
                cancelLegacyStrokeQueueForUnicode();
                SoftKeyboardMapper.TextCommitOutcome outcome = composing.deleteSurroundingUnicode(
                        beforeLength, afterLength, true, bridge::sendTextCommit);
                if (outcome == SoftKeyboardMapper.TextCommitOutcome.COMMITTED) {
                    bridge.consumeLatchedModifiers();
                    return true;
                }
                if (outcome == SoftKeyboardMapper.TextCommitOutcome.REJECTED) {
                    bridge.onTextCommitRejected();
                    return true;
                }
            }
            boolean wasQueued = !strokeQueue.isEmpty();
            if (wasQueued && (beforeLength > 0 || afterLength > 0)) {
                bridge.consumeLatchedModifiers();
            }
            boolean didDelete = false;
            if (beforeLength > 0) {
                composing.deleteBeforeCodePoints(beforeLength, bridge::emitHid, strokeQueue);
                didDelete = true;
            }
            if (afterLength > 0) {
                composing.deleteAfter(afterLength, bridge::emitHid, strokeQueue);
                didDelete = true;
            }
            if (didDelete && !wasQueued) {
                bridge.consumeLatchedModifiers();
            }
            return true;
        }

        @Override
        public boolean performEditorAction(int editorAction) {
            if (!bridge.hasNonShiftModifierLatched() && bridge.supportsTextCommit()) {
                cancelLegacyStrokeQueueForUnicode();
                if (bridge.sendTextCommit("\n")) {
                    composing.finishComposing();
                    bridge.consumeLatchedModifiers();
                    return true;
                }
                bridge.onTextCommitRejected();
                return true;
            }
            composing.finishComposing();
            if (!strokeQueue.isEmpty()) {
                bridge.consumeLatchedModifiers();
                strokeQueue.enqueueStroke(
                        new SoftKeyboardMapper.HidStroke(SoftKeyboardMapper.HID_ENTER, false));
                return true;
            }
            bridge.emitHid(SoftKeyboardMapper.HID_ENTER, true);
            bridge.emitHid(SoftKeyboardMapper.HID_ENTER, false);
            bridge.consumeLatchedModifiers();
            return true;
        }

        @Override
        public boolean sendKeyEvent(KeyEvent event) {
            if (event == null) {
                return false;
            }
            int action = event.getAction();
            int code = event.getKeyCode();
            boolean chordModifierHeld =
                    event.isCtrlPressed() || event.isAltPressed() || event.isMetaPressed();
            int unicode = action == KeyEvent.ACTION_DOWN ? event.getUnicodeChar() : 0;
            String legacyChars = action == KeyEvent.ACTION_MULTIPLE ? getLegacyCharacters(event) : null;
            return SoftKeyboardMapper.routeKeyEvent(
                    composing,
                    action,
                    code,
                    KeyEvent.isModifierKey(code),
                    chordModifierHeld,
                    unicode,
                    legacyChars,
                    new SoftKeyboardMapper.KeyRouteHost() {
                        @Override
                        public void emitHid(int hidUsage, boolean pressed) {
                            bridge.emitHid(hidUsage, pressed);
                        }

                        @Override
                        public boolean isShiftLatched() {
                            return bridge.isShiftLatched();
                        }

                        @Override
                        public boolean hasNonShiftModifierLatched() {
                            return bridge.hasNonShiftModifierLatched();
                        }

                        @Override
                        public void releaseNonShiftModifiers() {
                            bridge.releaseNonShiftModifiers();
                        }

                        @Override
                        public void consumeLatchedModifiers() {
                            bridge.consumeLatchedModifiers();
                        }

                        @Override
                        public void restartInput() {
                            resetComposingAndRestartInput();
                        }

                        @Override
                        public boolean fallbackKeyEvent() {
                            return bridge.fallbackKeyEvent(event);
                        }

                        @Override
                        public SoftKeyboardMapper.StrokeQueue strokeQueue() {
                            return strokeQueue;
                        }

                        @Override
                        public void onFallbackKeyCancelQueue() {
                            cancelPendingQueueForFallback();
                        }

                        @Override
                        public boolean supportsTextCommit() {
                            return bridge.supportsTextCommit();
                        }

                        @Override
                        public boolean sendTextCommit(String utf8Text) {
                            return bridge.sendTextCommit(utf8Text);
                        }

                        @Override
                        public void onUnicodeKeyCancelLegacyQueue() {
                            cancelLegacyStrokeQueueForUnicode();
                        }

                        @Override
                        public void onTextCommitRejected() {
                            bridge.onTextCommitRejected();
                        }
                    });
        }

        @SuppressWarnings("deprecation")
        private String getLegacyCharacters(KeyEvent event) {
            return event.getCharacters();
        }
    }
}
