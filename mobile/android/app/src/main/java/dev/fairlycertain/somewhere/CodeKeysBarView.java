package dev.fairlycertain.somewhere;

import android.content.Context;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.view.Gravity;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;

import java.util.LinkedHashMap;
import java.util.Map;

/**
 * Collapsible 5-row USB HID Usage Page {@code 0x07} programmer keyboard bar with sticky modifier
 * latches ({@code Ctrl}, {@code Alt}, {@code Cmd}, {@code Shift}).
 */
final class CodeKeysBarView extends LinearLayout {
    interface KeyListener {
        boolean onKey(int hidUsage, boolean pressed);
    }

    interface KeyTapObserver {
        void onKeyTapped(int hidUsage, boolean isModifier, boolean needsShift);
    }

    private static final int HID_CTRL = 0xE0;
    private static final int HID_SHIFT = 0xE1;
    private static final int HID_ALT = 0xE2;
    private static final int HID_CMD = 0xE3;

    private static final int COLOR_BG_NORMAL = Color.argb(190, 28, 28, 34);
    private static final int COLOR_BG_LATCHED = Color.rgb(59, 130, 246);
    private static final int COLOR_STROKE_NORMAL = Color.argb(90, 255, 255, 255);
    private static final int COLOR_STROKE_LATCHED = Color.rgb(147, 197, 253);

    private static final class KeySpec {
        final String label;
        final String a11y;
        final int hid;
        final boolean shift;
        final boolean modifier;

        KeySpec(String label, int hid, String a11y, boolean shift, boolean modifier) {
            this.label = label;
            this.hid = hid;
            this.a11y = a11y;
            this.shift = shift;
            this.modifier = modifier;
        }
    }

    private static final KeySpec[][] ROWS = new KeySpec[][]{
            {
                    new KeySpec("Esc", 0x29, "Escape", false, false),
                    new KeySpec("Tab", 0x2B, "Tab", false, false),
                    new KeySpec("Ctrl", HID_CTRL, "Control", false, true),
                    new KeySpec("Alt", HID_ALT, "Alt", false, true),
                    new KeySpec("Cmd", HID_CMD, "Command", false, true),
                    new KeySpec("Shift", HID_SHIFT, "Shift", false, true),
                    new KeySpec("Bksp", 0x2A, "Backspace", false, false),
                    new KeySpec("Del", 0x4C, "Delete", false, false),
            },
            {
                    new KeySpec("`", 0x35, "Backtick", false, false),
                    new KeySpec("-", 0x2D, "Minus", false, false),
                    new KeySpec("=", 0x2E, "Equals", false, false),
                    new KeySpec("[", 0x2F, "Left bracket", false, false),
                    new KeySpec("]", 0x30, "Right bracket", false, false),
                    new KeySpec("\\", 0x31, "Backslash", false, false),
                    new KeySpec(";", 0x33, "Semicolon", false, false),
                    new KeySpec("'", 0x34, "Apostrophe", false, false),
            },
            {
                    new KeySpec("/", 0x38, "Slash", false, false),
                    new KeySpec(".", 0x37, "Period", false, false),
                    new KeySpec(",", 0x36, "Comma", false, false),
                    new KeySpec("~", 0x35, "Tilde", true, false),
                    new KeySpec("!", 0x1E, "Exclamation mark", true, false),
                    new KeySpec("@", 0x1F, "At sign", true, false),
                    new KeySpec("#", 0x20, "Hash", true, false),
                    new KeySpec("$", 0x21, "Dollar sign", true, false),
            },
            {
                    new KeySpec("(", 0x26, "Left parenthesis", true, false),
                    new KeySpec(")", 0x27, "Right parenthesis", true, false),
                    new KeySpec("{", 0x2F, "Left brace", true, false),
                    new KeySpec("}", 0x30, "Right brace", true, false),
                    new KeySpec("<", 0x36, "Less than", true, false),
                    new KeySpec(">", 0x37, "Greater than", true, false),
                    new KeySpec("|", 0x31, "Pipe", true, false),
                    new KeySpec("_", 0x2D, "Underscore", true, false),
            },
            {
                    new KeySpec("←", 0x50, "Left arrow", false, false),
                    new KeySpec("↓", 0x51, "Down arrow", false, false),
                    new KeySpec("↑", 0x52, "Up arrow", false, false),
                    new KeySpec("→", 0x4F, "Right arrow", false, false),
                    new KeySpec("Home", 0x4A, "Home", false, false),
                    new KeySpec("End", 0x4D, "End", false, false),
                    new KeySpec("Enter", 0x28, "Enter", false, false),
            },
    };

    private static final KeySpec[][] COMPACT_ROWS = new KeySpec[][]{
            {
                    new KeySpec("Esc", 0x29, "Escape", false, false),
                    new KeySpec("Tab", 0x2B, "Tab", false, false),
                    new KeySpec("Ctrl", HID_CTRL, "Control", false, true),
                    new KeySpec("Alt", HID_ALT, "Alt", false, true),
                    new KeySpec("Cmd", HID_CMD, "Command", false, true),
                    new KeySpec("Shift", HID_SHIFT, "Shift", false, true),
                    new KeySpec("Bksp", 0x2A, "Backspace", false, false),
                    new KeySpec("Del", 0x4C, "Delete", false, false),
                    new KeySpec("←", 0x50, "Left arrow", false, false),
                    new KeySpec("↓", 0x51, "Down arrow", false, false),
                    new KeySpec("↑", 0x52, "Up arrow", false, false),
                    new KeySpec("→", 0x4F, "Right arrow", false, false),
                    new KeySpec("Home", 0x4A, "Home", false, false),
                    new KeySpec("End", 0x4D, "End", false, false),
                    new KeySpec("Enter", 0x28, "Enter", false, false),
            },
            {
                    new KeySpec("`", 0x35, "Backtick", false, false),
                    new KeySpec("-", 0x2D, "Minus", false, false),
                    new KeySpec("=", 0x2E, "Equals", false, false),
                    new KeySpec("[", 0x2F, "Left bracket", false, false),
                    new KeySpec("]", 0x30, "Right bracket", false, false),
                    new KeySpec("\\", 0x31, "Backslash", false, false),
                    new KeySpec(";", 0x33, "Semicolon", false, false),
                    new KeySpec("'", 0x34, "Apostrophe", false, false),
                    new KeySpec("/", 0x38, "Slash", false, false),
                    new KeySpec(".", 0x37, "Period", false, false),
                    new KeySpec(",", 0x36, "Comma", false, false),
                    new KeySpec("~", 0x35, "Tilde", true, false),
                    new KeySpec("!", 0x1E, "Exclamation mark", true, false),
                    new KeySpec("@", 0x1F, "At sign", true, false),
                    new KeySpec("#", 0x20, "Hash", true, false),
                    new KeySpec("$", 0x21, "Dollar sign", true, false),
                    new KeySpec("(", 0x26, "Left parenthesis", true, false),
                    new KeySpec(")", 0x27, "Right parenthesis", true, false),
                    new KeySpec("{", 0x2F, "Left brace", true, false),
                    new KeySpec("}", 0x30, "Right brace", true, false),
                    new KeySpec("<", 0x36, "Less than", true, false),
                    new KeySpec(">", 0x37, "Greater than", true, false),
                    new KeySpec("|", 0x31, "Pipe", true, false),
                    new KeySpec("_", 0x2D, "Underscore", true, false),
            },
    };

    private static final KeySpec[][] ACCESSORY_ROWS = new KeySpec[][]{
            {
                    new KeySpec("Esc", 0x29, "Escape", false, false),
                    new KeySpec("Tab", 0x2B, "Tab", false, false),
                    new KeySpec("Ctrl", HID_CTRL, "Control", false, true),
                    new KeySpec("Alt", HID_ALT, "Alt", false, true),
                    new KeySpec("Cmd", HID_CMD, "Command", false, true),
                    new KeySpec("Shift", HID_SHIFT, "Shift", false, true),
                    new KeySpec("←", 0x50, "Left arrow", false, false),
                    new KeySpec("↓", 0x51, "Down arrow", false, false),
                    new KeySpec("↑", 0x52, "Up arrow", false, false),
                    new KeySpec("→", 0x4F, "Right arrow", false, false),
                    new KeySpec("Home", 0x4A, "Home", false, false),
                    new KeySpec("End", 0x4D, "End", false, false),
                    new KeySpec("Del", 0x4C, "Delete", false, false),
            },
    };

    private final KeyListener listener;
    private final Map<Integer, Boolean> latched = new LinkedHashMap<>();
    private final Map<Integer, Button> modifierButtons = new LinkedHashMap<>();
    private final Map<Integer, String> modifierNames = new LinkedHashMap<>();
    private Runnable accessoryDoneListener;
    private KeyTapObserver keyTapObserver;
    private Runnable nonModifierKeySentListener;
    private boolean compactMode = false;
    private boolean accessoryMode = false;

    CodeKeysBarView(Context context, KeyListener listener) {
        super(context);
        this.listener = listener;
        setOrientation(VERTICAL);
        // Consume touches in gaps between key buttons so taps never leak to the remote desktop.
        setClickable(true);
        float density = context.getResources().getDisplayMetrics().density;
        int pad = Math.round(6 * density);
        setPadding(pad, pad, pad, pad);

        GradientDrawable panelBg = new GradientDrawable();
        panelBg.setColor(Color.argb(215, 16, 18, 24));
        panelBg.setCornerRadius(14 * density);
        panelBg.setStroke(Math.max(1, Math.round(density)), Color.argb(55, 255, 255, 255));
        setBackground(panelBg);

        rebuildRows(context);
    }

    /** Switch between compact 2-row landscape layout and full 5-row portrait layout. */
    void setCompact(boolean compact) {
        if (this.compactMode == compact) {
            return;
        }
        this.compactMode = compact;
        rebuildRows(getContext());
    }

    /** Switch to a single-row modifier + arrow accessory strip above the software keyboard. */
    void setAccessoryMode(boolean accessory) {
        if (this.accessoryMode == accessory) {
            return;
        }
        this.accessoryMode = accessory;
        rebuildRows(getContext());
    }

    void setOnAccessoryDoneListener(Runnable listener) {
        this.accessoryDoneListener = listener;
        if (accessoryMode) {
            rebuildRows(getContext());
        }
    }

    void setOnAnyKeyTappedListener(KeyTapObserver listener) {
        this.keyTapObserver = listener;
    }

    void setOnNonModifierKeySentListener(Runnable listener) {
        this.nonModifierKeySentListener = listener;
    }

    boolean isShiftLatched() {
        return Boolean.TRUE.equals(latched.get(HID_SHIFT));
    }

    boolean hasNonShiftModifierLatched() {
        return Boolean.TRUE.equals(latched.get(HID_CTRL))
                || Boolean.TRUE.equals(latched.get(HID_ALT))
                || Boolean.TRUE.equals(latched.get(HID_CMD));
    }

    boolean hasAnyModifierLatched() {
        return isShiftLatched() || hasNonShiftModifierLatched();
    }

    /** Release latched Ctrl/Alt/Cmd without touching Shift (e.g. before IME autocorrect deletes). */
    void releaseNonShiftModifiers() {
        int[] nonShift = {HID_CTRL, HID_ALT, HID_CMD};
        for (int hid : nonShift) {
            if (Boolean.TRUE.equals(latched.get(hid))) {
                latched.put(hid, Boolean.FALSE);
                updateModifierVisual(hid, false);
                if (listener != null) {
                    listener.onKey(hid, false);
                }
            }
        }
    }

    private void rebuildRows(Context context) {
        removeAllViews();
        modifierButtons.clear();
        float density = context.getResources().getDisplayMetrics().density;
        int gap = Math.round(4 * density);
        int minTouch = Math.round(48 * density);
        KeySpec[][] activeRows = accessoryMode ? ACCESSORY_ROWS : (compactMode ? COMPACT_ROWS : ROWS);

        for (KeySpec[] row : activeRows) {
            HorizontalScrollView scroller = new HorizontalScrollView(context);
            scroller.setHorizontalScrollBarEnabled(false);
            LinearLayout rowView = new LinearLayout(context);
            rowView.setOrientation(HORIZONTAL);
            rowView.setGravity(Gravity.CENTER_VERTICAL);

            for (KeySpec spec : row) {
                Button btn = new Button(context);
                btn.setText(spec.label);
                btn.setAllCaps(false);
                btn.setTypeface(Typeface.MONOSPACE, Typeface.BOLD);
                btn.setTextColor(Color.WHITE);
                btn.setMinWidth(minTouch);
                btn.setMinimumWidth(minTouch);
                btn.setMinHeight(minTouch);
                btn.setMinimumHeight(minTouch);
                btn.setPadding(Math.round(8 * density), 0, Math.round(8 * density), 0);
                boolean isLatched = spec.modifier && Boolean.TRUE.equals(latched.get(spec.hid));
                btn.setBackground(keyBackground(isLatched, density));
                btn.setContentDescription(spec.modifier
                        ? spec.a11y + (isLatched ? ", latched" : ", off")
                        : spec.a11y);
                btn.setOnClickListener(v -> onKeyTapped(spec));

                LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.WRAP_CONTENT, minTouch);
                lp.setMarginEnd(gap);
                rowView.addView(btn, lp);

                if (spec.modifier) {
                    if (!latched.containsKey(spec.hid)) {
                        latched.put(spec.hid, Boolean.FALSE);
                    }
                    modifierButtons.put(spec.hid, btn);
                    modifierNames.put(spec.hid, spec.a11y);
                }
            }
            scroller.addView(rowView);
            if (accessoryMode && accessoryDoneListener != null) {
                LinearLayout accessoryRow = new LinearLayout(context);
                accessoryRow.setOrientation(HORIZONTAL);
                accessoryRow.setGravity(Gravity.CENTER_VERTICAL);
                LinearLayout.LayoutParams scrollLp = new LinearLayout.LayoutParams(
                        0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
                accessoryRow.addView(scroller, scrollLp);

                Button doneBtn = new Button(context);
                doneBtn.setText("Done");
                doneBtn.setAllCaps(false);
                doneBtn.setTypeface(Typeface.MONOSPACE, Typeface.BOLD);
                doneBtn.setTextColor(Color.WHITE);
                doneBtn.setMinWidth(minTouch);
                doneBtn.setMinimumWidth(minTouch);
                doneBtn.setMinHeight(minTouch);
                doneBtn.setMinimumHeight(minTouch);
                doneBtn.setPadding(Math.round(10 * density), 0, Math.round(10 * density), 0);
                doneBtn.setBackground(keyBackground(true, density));
                doneBtn.setContentDescription("Hide keyboard");
                doneBtn.setOnClickListener(v -> {
                    releaseAllModifiers();
                    if (accessoryDoneListener != null) {
                        accessoryDoneListener.run();
                    }
                });
                LinearLayout.LayoutParams doneLp = new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.WRAP_CONTENT, minTouch);
                doneLp.setMarginStart(gap);
                accessoryRow.addView(doneBtn, doneLp);

                addView(accessoryRow, new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
            } else {
                LinearLayout.LayoutParams rowLp = new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
                rowLp.bottomMargin = gap;
                addView(scroller, rowLp);
            }
        }
    }

    private void onKeyTapped(KeySpec spec) {
        if (keyTapObserver != null) {
            keyTapObserver.onKeyTapped(spec.hid, spec.modifier, spec.shift);
        }
        if (spec.modifier) {
            boolean nowLatched = !Boolean.TRUE.equals(latched.get(spec.hid));
            latched.put(spec.hid, nowLatched);
            updateModifierVisual(spec.hid, nowLatched);
            if (listener != null) {
                listener.onKey(spec.hid, nowLatched);
            }
            return;
        }
        if (listener == null) {
            return;
        }
        boolean shiftWasLatched = Boolean.TRUE.equals(latched.get(HID_SHIFT));
        boolean needsTempShift = spec.shift && !shiftWasLatched;
        if (needsTempShift) {
            listener.onKey(HID_SHIFT, true);
        }
        boolean accepted = listener.onKey(spec.hid, true);
        if (!accepted) {
            if (needsTempShift) {
                listener.onKey(HID_SHIFT, false);
            }
            return;
        }
        listener.onKey(spec.hid, false);
        if (needsTempShift) {
            listener.onKey(HID_SHIFT, false);
        }
        releaseAllModifiers();
        if (nonModifierKeySentListener != null) {
            nonModifierKeySentListener.run();
        }
    }

    /** Immediately send key-up for every latched modifier and clear latch UI state. */
    void releaseAllModifiers() {
        for (Map.Entry<Integer, Boolean> entry : latched.entrySet()) {
            if (Boolean.TRUE.equals(entry.getValue())) {
                int hid = entry.getKey();
                entry.setValue(Boolean.FALSE);
                updateModifierVisual(hid, false);
                if (listener != null) {
                    listener.onKey(hid, false);
                }
            }
        }
    }

    private void updateModifierVisual(int hid, boolean isLatched) {
        Button btn = modifierButtons.get(hid);
        if (btn == null) {
            return;
        }
        float density = getResources().getDisplayMetrics().density;
        btn.setBackground(keyBackground(isLatched, density));
        String name = modifierNames.get(hid);
        btn.setContentDescription((name != null ? name : "Modifier") + (isLatched ? ", latched" : ", off"));
    }

    private static GradientDrawable keyBackground(boolean isLatched, float density) {
        GradientDrawable bg = new GradientDrawable();
        bg.setColor(isLatched ? COLOR_BG_LATCHED : COLOR_BG_NORMAL);
        bg.setCornerRadius(8 * density);
        bg.setStroke(
                Math.max(1, Math.round(density)),
                isLatched ? COLOR_STROKE_LATCHED : COLOR_STROKE_NORMAL);
        return bg;
    }
}
