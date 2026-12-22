package dev.fairlycertain.somewhere;

import android.content.Context;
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
    }

    private final Bridge bridge;
    private final SoftKeyboardMapper.ComposingBuffer composing = new SoftKeyboardMapper.ComposingBuffer();

    RemoteKeyboardInputView(Context context, Bridge bridge) {
        super(context);
        this.bridge = bridge;
        setAlpha(0f);
        setFocusable(true);
        setFocusableInTouchMode(true);
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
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
            boolean shortcutFired = composing.setComposing(
                    text,
                    bridge.isShiftLatched(),
                    bridge.hasNonShiftModifierLatched(),
                    bridge::emitHid,
                    bridge::consumeLatchedModifiers,
                    bridge::releaseNonShiftModifiers);
            if (shortcutFired) {
                resetComposingAndRestartInput();
            }
            return true;
        }

        @Override
        public boolean commitText(CharSequence text, int newCursorPosition) {
            boolean shortcutFired = composing.commit(
                    text,
                    bridge.isShiftLatched(),
                    bridge.hasNonShiftModifierLatched(),
                    bridge::emitHid,
                    bridge::consumeLatchedModifiers,
                    bridge::releaseNonShiftModifiers);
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
            boolean didDelete = false;
            if (beforeLength > 0) {
                composing.deleteBefore(beforeLength, bridge::emitHid);
                didDelete = true;
            }
            if (afterLength > 0) {
                composing.deleteAfter(afterLength, bridge::emitHid);
                didDelete = true;
            }
            if (didDelete) {
                bridge.consumeLatchedModifiers();
            }
            return true;
        }

        @Override
        public boolean deleteSurroundingTextInCodePoints(int beforeLength, int afterLength) {
            boolean didDelete = false;
            if (beforeLength > 0) {
                composing.deleteBeforeCodePoints(beforeLength, bridge::emitHid);
                didDelete = true;
            }
            if (afterLength > 0) {
                composing.deleteAfter(afterLength, bridge::emitHid);
                didDelete = true;
            }
            if (didDelete) {
                bridge.consumeLatchedModifiers();
            }
            return true;
        }

        @Override
        public boolean performEditorAction(int editorAction) {
            composing.finishComposing();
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
                    });
        }

        @SuppressWarnings("deprecation")
        private String getLegacyCharacters(KeyEvent event) {
            return event.getCharacters();
        }
    }
}
