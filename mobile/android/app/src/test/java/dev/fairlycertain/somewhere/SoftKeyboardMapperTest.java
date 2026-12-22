package dev.fairlycertain.somewhere;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import java.util.ArrayList;
import java.util.List;
import org.junit.Test;

public final class SoftKeyboardMapperTest {
    /** Minimal simulated remote text buffer driven purely by HID key-down events. */
    private static final class HostSim {
        final StringBuilder text;
        boolean shiftDown = false;
        boolean ctrlDown = false;

        HostSim(String initial) {
            this.text = new StringBuilder(initial);
        }

        void onHid(int hid, boolean down) {
            if (hid == SoftKeyboardMapper.HID_LEFT_SHIFT) {
                shiftDown = down;
                return;
            }
            if (hid == 0xE0) {
                ctrlDown = down;
                return;
            }
            if (!down) {
                return;
            }
            if (hid == SoftKeyboardMapper.HID_BACKSPACE) {
                if (ctrlDown) {
                    // Simulate word-delete on Ctrl+Backspace so tests catch accidental Ctrl+Bksp!
                    while (text.length() > 0 && text.charAt(text.length() - 1) == ' ') {
                        text.setLength(text.length() - 1);
                    }
                    while (text.length() > 0 && text.charAt(text.length() - 1) != ' ') {
                        text.setLength(text.length() - 1);
                    }
                } else if (text.length() > 0) {
                    text.setLength(text.length() - 1);
                }
                return;
            }
            if (hid == SoftKeyboardMapper.HID_SPACE) {
                text.append(' ');
                return;
            }
            if (hid >= 0x04 && hid <= 0x1D) {
                char base = (char) ((shiftDown ? 'A' : 'a') + (hid - 0x04));
                if (!ctrlDown) {
                    text.append(base);
                }
            }
        }
    }

    @Test
    public void mapsAsciiLettersDigitsSymbolsAndSmartQuotes() {
        SoftKeyboardMapper.HidStroke a = SoftKeyboardMapper.mapChar('a');
        assertNotNull(a);
        assertEquals(0x04, a.hid);
        assertFalse(a.shift);

        SoftKeyboardMapper.HidStroke upperZ = SoftKeyboardMapper.mapChar('Z');
        assertNotNull(upperZ);
        assertEquals(0x1D, upperZ.hid);
        assertTrue(upperZ.shift);

        SoftKeyboardMapper.HidStroke smartQuote = SoftKeyboardMapper.mapChar('\u201C');
        assertNotNull(smartQuote);
        assertEquals(0x34, smartQuote.hid);
        assertTrue(smartQuote.shift);

        SoftKeyboardMapper.HidStroke pipe = SoftKeyboardMapper.mapChar('|');
        assertNotNull(pipe);
        assertEquals(0x31, pipe.hid);
        assertTrue(pipe.shift);

        assertNull(SoftKeyboardMapper.mapChar('\u2603'));
    }

    @Test
    public void composingBufferDiffsAutocorrectWithoutDuplicatingPrefix() {
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        List<String> log = new ArrayList<>();
        SoftKeyboardMapper.KeyEmitter emitter = (hid, down) ->
                log.add((down ? "D:" : "U:") + Integer.toHexString(hid));

        // User types "teh" via composing IME.
        buf.setComposing("teh", false, emitter, null);
        // IME autocorrects "teh" -> "the " on commit: common prefix "t", deletes 2 ("eh"), types "he ".
        log.clear();
        buf.commit("the ", false, emitter, null);

        // Expect: 2 backspaces (0x2a) + 'h' (0x0b) + 'e' (0x08) + space (0x2c) = 5 key taps = 10 events.
        assertEquals(10, log.size());
        assertEquals("D:2a", log.get(0));
        assertEquals("U:2a", log.get(1));
        assertEquals("D:2a", log.get(2));
        assertEquals("U:2a", log.get(3));
        assertEquals("D:b", log.get(4));
        assertEquals("D:8", log.get(6));
        assertEquals("D:2c", log.get(8));
        assertEquals("", buf.currentComposing());
    }

    @Test
    public void latchedModifierConsumesOnlyOnFirstTypedCharAndClampsDeleteBurst() {
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        List<Integer> downs = new ArrayList<>();
        int[] consumed = {0};

        buf.commit("cd", true, (hid, down) -> {
            if (down) downs.add(hid);
        }, () -> consumed[0]++);

        assertEquals(List.of(0x06, 0x07), downs);
        assertEquals(2, consumed[0]);

        downs.clear();
        buf.deleteBefore(500, (hid, down) -> {
            if (down) downs.add(hid);
        });
        assertEquals(SoftKeyboardMapper.MAX_DELETE_BURST, downs.size());
    }

    @Test
    public void uppercaseCommitWithLatchedShiftInjectsTempShiftForSecondCharAndCollapsesCrlf() {
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        List<String> events = new ArrayList<>();
        int[] consumed = {0};

        buf.commit("CD\r\n", true, (hid, down) ->
                events.add((down ? "D:" : "U:") + Integer.toHexString(hid)),
                () -> consumed[0]++);

        // 'C' uses already-latched Shift (no temp Shift); callback consumes Shift; 'D' wraps in
        // temp Shift (0xe1); "\r\n" collapses to a single Enter (0x28).
        assertEquals(
                List.of("D:6", "U:6", "D:e1", "D:7", "U:7", "U:e1", "D:28", "U:28"),
                events);
        assertEquals(3, consumed[0]);
    }

    @Test
    public void unmappedComposingCharsNeverOverDeleteRemoteText() {
        // Case 1: Compose "café", commit "cafe" -> host shows "cafe" (not "cae").
        HostSim host1 = new HostSim("");
        SoftKeyboardMapper.ComposingBuffer buf1 = new SoftKeyboardMapper.ComposingBuffer();
        buf1.setComposing("caf\u00E9", false, host1::onHid, null);
        assertEquals("caf", host1.text.toString());
        buf1.commit("cafe", false, host1::onHid, null);
        assertEquals("cafe", host1.text.toString());

        // Case 2: Host has "ls x", compose emoji, cancel -> host still shows "ls x".
        HostSim host2 = new HostSim("ls x");
        SoftKeyboardMapper.ComposingBuffer buf2 = new SoftKeyboardMapper.ComposingBuffer();
        buf2.setComposing("\uD83D\uDE00", false, host2::onHid, null);
        buf2.commit("", false, host2::onHid, null);
        assertEquals("ls x", host2.text.toString());

        // Case 3: Host has "ls x", compose "é", Backspace -> host still shows "ls x".
        HostSim host3 = new HostSim("ls x");
        SoftKeyboardMapper.ComposingBuffer buf3 = new SoftKeyboardMapper.ComposingBuffer();
        buf3.setComposing("\u00E9", false, host3::onHid, null);
        buf3.deleteBefore(1, host3::onHid);
        assertEquals("ls x", host3.text.toString());

        // Case 4: Host has "ls x", compose emoji (surrogate pair):
        //   - deleteBeforeCodePoints(1) removes the whole emoji (0 host deletes), then next deletes 'x'.
        //   - deleteBefore(2) (UTF-16 units from deleteSurroundingText(2, 0)) removes emoji with 0 host deletes.
        HostSim host4 = new HostSim("ls x");
        SoftKeyboardMapper.ComposingBuffer buf4 = new SoftKeyboardMapper.ComposingBuffer();
        buf4.setComposing("\uD83D\uDE00", false, host4::onHid, null);
        buf4.deleteBeforeCodePoints(1, host4::onHid);
        assertEquals("ls x", host4.text.toString());
        buf4.deleteBeforeCodePoints(1, host4::onHid);
        assertEquals("ls ", host4.text.toString());

        HostSim host5 = new HostSim("ls x");
        SoftKeyboardMapper.ComposingBuffer buf5 = new SoftKeyboardMapper.ComposingBuffer();
        buf5.setComposing("\uD83D\uDE00", false, host5::onHid, null);
        buf5.deleteBefore(2, host5::onHid);
        assertEquals("ls x", host5.text.toString());
    }

    @Test
    public void longCompositionCorrectionExceeding64CharsDoesNotDuplicateSuffix() {
        HostSim host = new HostSim("");
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        String longInitial = "teh " + "a".repeat(96);
        String longCorrected = "the " + "a".repeat(96);

        buf.setComposing(longInitial, false, host::onHid, null);
        assertEquals(longInitial, host.text.toString());

        buf.commit(longCorrected, false, host::onHid, null);
        assertEquals(longCorrected, host.text.toString());
    }

    @Test
    public void latchedCtrlReleasesBeforeAutocorrectDeleteAndFlagsShortcutCommit() {
        HostSim host = new HostSim("git ");
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        buf.setComposing("teh", false, host::onHid, null);

        // Latch Ctrl while composing, then IME corrects "teh" -> "the": Ctrl must release before
        // backspaces so Ctrl+Backspace never wipes "git ".
        host.onHid(0xE0, true);
        boolean[] ctrlLatched = {true};
        boolean shortcut = buf.commit(
                "the",
                false,
                ctrlLatched[0],
                host::onHid,
                () -> {
                    if (ctrlLatched[0]) {
                        host.onHid(0xE0, false);
                        ctrlLatched[0] = false;
                    }
                },
                () -> {
                    if (ctrlLatched[0]) {
                        host.onHid(0xE0, false);
                        ctrlLatched[0] = false;
                    }
                });
        assertFalse(shortcut);
        assertEquals("git the", host.text.toString());

        // Latch Ctrl on empty composition, type "c" -> fires Ctrl+C shortcut without keeping "c"
        // in composing buffer.
        host.onHid(0xE0, true);
        ctrlLatched[0] = true;
        boolean shortcut2 = buf.setComposing(
                "c",
                false,
                ctrlLatched[0],
                host::onHid,
                () -> {
                    if (ctrlLatched[0]) {
                        host.onHid(0xE0, false);
                        ctrlLatched[0] = false;
                    }
                },
                null);
        assertTrue(shortcut2);
        assertEquals("", buf.currentComposing());
    }

    @Test
    public void fallbackNavAndCtrlChordNeverDeactivateInputConnectionOrStickKeys() {
        // Model AOSP RemoteInputConnectionImpl: once restartInput() is called, the current
        // InputConnection is deactivated and drops all subsequent sendKeyEvent calls.
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        java.util.Set<Integer> heldKeys = new java.util.HashSet<>();
        boolean[] connectionActive = {true};
        int[] restartCount = {0};
        int[] consumeCount = {0};

        java.util.function.BiConsumer<Integer, Boolean> sendEvent = (keyCode, isDown) -> {
            if (!connectionActive[0]) {
                return; // Dropped by deactivated AOSP InputConnection!
            }
            int action = isDown ? SoftKeyboardMapper.ACTION_DOWN : SoftKeyboardMapper.ACTION_UP;
            boolean isCtrl = keyCode == 113; // KEYCODE_CTRL_LEFT
            boolean ctrlHeld = isCtrl ? isDown : heldKeys.contains(113);
            int unicode = (keyCode == 31 && !ctrlHeld) ? 'c' : 0; // KEYCODE_C
            SoftKeyboardMapper.routeKeyEvent(
                    buf,
                    action,
                    keyCode,
                    isCtrl,
                    ctrlHeld,
                    unicode,
                    null,
                    new SoftKeyboardMapper.KeyRouteHost() {
                        @Override public void emitHid(int hidUsage, boolean pressed) {}
                        @Override public boolean isShiftLatched() { return false; }
                        @Override public boolean hasNonShiftModifierLatched() { return false; }
                        @Override public void releaseNonShiftModifiers() {}
                        @Override public void consumeLatchedModifiers() { consumeCount[0]++; }
                        @Override public void restartInput() {
                            restartCount[0]++;
                            connectionActive[0] = false;
                        }
                        @Override public boolean fallbackKeyEvent() {
                            if (isDown) {
                                heldKeys.add(keyCode);
                            } else {
                                heldKeys.remove(keyCode);
                            }
                            return true;
                        }
                    });
        };

        // Sequence 1: DPAD_RIGHT down then up while composing -> must finish cleanly with 0 held.
        buf.setComposing("abc", false, (h, d) -> {}, null);
        sendEvent.accept(22, true);  // KEYCODE_DPAD_RIGHT down
        sendEvent.accept(22, false); // KEYCODE_DPAD_RIGHT up
        assertTrue("DPAD down/up must leave zero keys held", heldKeys.isEmpty());
        assertEquals(0, restartCount[0]);
        assertEquals(1, consumeCount[0]);
        assertEquals("", buf.currentComposing());

        // Sequence 2: Ctrl down -> C down -> C up -> Ctrl up -> must leave zero keys held.
        sendEvent.accept(113, true);  // KEYCODE_CTRL_LEFT down
        sendEvent.accept(31, true);   // KEYCODE_C down
        sendEvent.accept(31, false);  // KEYCODE_C up
        sendEvent.accept(113, false); // KEYCODE_CTRL_LEFT up
        assertTrue("Ctrl+C sequence must leave zero keys held", heldKeys.isEmpty());
        assertEquals(0, restartCount[0]);
        assertEquals(2, consumeCount[0]);
    }

    @Test
    public void syntheticPrintableActionDownSwallowsMatchingActionUpOnly() {
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        List<String> fallbackEvents = new ArrayList<>();
        List<String> emitted = new ArrayList<>();
        SoftKeyboardMapper.KeyRouteHost host = new SoftKeyboardMapper.KeyRouteHost() {
            @Override public void emitHid(int hidUsage, boolean pressed) {
                emitted.add((pressed ? "D:" : "U:") + Integer.toHexString(hidUsage));
            }
            @Override public boolean isShiftLatched() { return false; }
            @Override public boolean hasNonShiftModifierLatched() { return false; }
            @Override public void releaseNonShiftModifiers() {}
            @Override public void consumeLatchedModifiers() {}
            @Override public void restartInput() {}
            @Override public boolean fallbackKeyEvent() {
                fallbackEvents.add("fallback");
                return true;
            }
        };

        // Synthetic printable 'a' (KEYCODE_A = 29): emits tap on ACTION_DOWN, swallows ACTION_UP.
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, 29, false, false, 'a', null, host));
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_UP, 29, false, false, 0, null, host));
        assertEquals(List.of("D:4", "U:4"), emitted);
        assertTrue("Synthetic printable ACTION_UP must not reach fallback", fallbackEvents.isEmpty());

        // Subsequent genuine fallback chord (Ctrl+A) must forward both ACTION_DOWN and ACTION_UP.
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, 29, false, true, 'a', null, host));
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_UP, 29, false, true, 0, null, host));
        assertEquals(2, fallbackEvents.size());

        // Reset clears synthetic tracker so an orphaned ACTION_DOWN doesn't swallow a later UP.
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, 30, false, false, 'b', null, host));
        buf.reset();
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_UP, 30, false, false, 0, null, host));
        assertEquals(3, fallbackEvents.size());
    }

    @Test
    public void bulkCommitQueuePacesChunksPreservesFifoCapsSizeAndCancelsCleanly() {
        int[] scheduleCount = {0};
        SoftKeyboardMapper.StrokeQueue queue = new SoftKeyboardMapper.StrokeQueue(() -> scheduleCount[0]++);
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        HostSim host = new HostSim("");
        boolean[] shiftLatched = {false};
        boolean[] ctrlLatched = {false};
        Runnable consumeModifiers = () -> {
            if (shiftLatched[0]) {
                host.onHid(SoftKeyboardMapper.HID_LEFT_SHIFT, false);
                shiftLatched[0] = false;
            }
            if (ctrlLatched[0]) {
                host.onHid(0xE0, false);
                ctrlLatched[0] = false;
            }
        };

        // Short interactive typing emits immediately without queueing.
        buf.commit("hi", false, false, host::onHid, consumeModifiers, null, queue);
        assertEquals("hi", host.text.toString());
        assertTrue(queue.isEmpty());
        assertEquals(0, scheduleCount[0]);

        // Bulk commit (> IMMEDIATE_STROKE_LIMIT) queues instead of emitting synchronously.
        String bulk = "abcdefghijklmnopqrstuvwxyz";
        buf.commit(bulk, false, false, host::onHid, consumeModifiers, null, queue);
        assertEquals("hi", host.text.toString());
        assertEquals(bulk.length(), queue.size());
        assertTrue(scheduleCount[0] > 0);

        // Consecutive short commit + deleteBefore stay strictly FIFO behind the pending bulk commit.
        buf.commit("!", false, false, host::onHid, consumeModifiers, null, queue);
        buf.deleteBefore(1, host::onHid, queue);
        // Drain in chunks of BULK_CHUNK_SIZE (12).
        List<Integer> downs = new ArrayList<>();
        while (!queue.isEmpty()) {
            int drained = queue.drainChunk(
                    SoftKeyboardMapper.BULK_CHUNK_SIZE,
                    (hid, pressed) -> {
                        if (pressed) downs.add(hid);
                    });
            assertTrue(drained > 0 && drained <= SoftKeyboardMapper.BULK_CHUNK_SIZE);
        }
        // 26 letters + '!' (0x38? no 0x1E) + Backspace (0x2A) = 28 taps (plus temp Shift on '!').
        assertEquals(SoftKeyboardMapper.HID_BACKSPACE, (int) downs.get(downs.size() - 1));
        assertEquals(0x1E, (int) downs.get(downs.size() - 2)); // '!'
        assertEquals(SoftKeyboardMapper.HID_LEFT_SHIFT, (int) downs.get(downs.size() - 3));
        assertEquals(0x1D, (int) downs.get(downs.size() - 4)); // 'z'

        // Runaway paste is capped at MAX_BULK_COMMIT_CHARS.
        String huge = "a".repeat(SoftKeyboardMapper.MAX_BULK_COMMIT_CHARS + 2000);
        buf.commit(huge, false, false, host::onHid, consumeModifiers, null, queue);
        assertEquals(SoftKeyboardMapper.MAX_BULK_COMMIT_CHARS, queue.size());

        // Cancelling clears queue and releases latched Shift/Ctrl cleanly.
        shiftLatched[0] = true;
        ctrlLatched[0] = true;
        host.onHid(SoftKeyboardMapper.HID_LEFT_SHIFT, true);
        host.onHid(0xE0, true);
        queue.cancel(consumeModifiers);
        assertTrue(queue.isEmpty());
        assertFalse(shiftLatched[0]);
        assertFalse(ctrlLatched[0]);
        assertFalse(host.shiftDown);
        assertFalse(host.ctrlDown);
    }

    @Test
    public void oversizedComposingReplacementAndClearNeverDeletePreExistingHostText() {
        // Exact Astra Round 2 Blocker #3 reproduction:
        // pre-existing host text "keep:", compose 4,096 'a', replace with 4,096 'b' before
        // draining, drain completely, then clear composition ("") and drain again.
        HostSim host = new HostSim("keep:");
        SoftKeyboardMapper.StrokeQueue queue = new SoftKeyboardMapper.StrokeQueue();
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();

        buf.setComposing("a".repeat(4096), false, false, host::onHid, null, null, queue);
        assertEquals(SoftKeyboardMapper.MAX_COMPOSING_CHARS, buf.currentComposing().length());
        assertEquals(
                SoftKeyboardMapper.projectToHostText(buf.currentRawComposing()),
                buf.currentComposing());

        buf.setComposing("b".repeat(4096), false, false, host::onHid, null, null, queue);
        assertEquals(SoftKeyboardMapper.MAX_COMPOSING_CHARS, buf.currentComposing().length());
        assertEquals(
                SoftKeyboardMapper.projectToHostText(buf.currentRawComposing()),
                buf.currentComposing());

        while (!queue.isEmpty()) {
            queue.drainChunk(SoftKeyboardMapper.BULK_CHUNK_SIZE, host::onHid);
        }
        assertEquals("keep:" + "b".repeat(SoftKeyboardMapper.MAX_COMPOSING_CHARS), host.text.toString());

        buf.commit("", false, false, host::onHid, null, null, queue);
        while (!queue.isEmpty()) {
            queue.drainChunk(SoftKeyboardMapper.BULK_CHUNK_SIZE, host::onHid);
        }
        assertEquals("keep:", host.text.toString());
        assertEquals("", buf.currentComposing());
    }

    @Test
    public void composingAndDeleteTrackExactAcceptedQueueDeltaAtCapacity() {
        HostSim host = new HostSim("keep:");
        SoftKeyboardMapper.StrokeQueue queue = new SoftKeyboardMapper.StrokeQueue();
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();

        // Fill queue leaving only 3 slots.
        int prefill = SoftKeyboardMapper.MAX_QUEUED_STROKES - 3;
        assertEquals(prefill, queue.enqueueRepeated(0x2C, false, prefill)); // spaces
        assertEquals(3, queue.remainingCapacity());

        // Attempt to compose 6 unmapped+mapped chars: only 3 'a'..'c' fit.
        buf.setComposing("abcdef", false, false, host::onHid, null, null, queue);
        assertEquals("abc", buf.currentComposing());
        assertEquals("abc", buf.currentRawComposing());
        assertEquals(0, queue.remainingCapacity());

        // deleteBefore while full must not mutate composing state (0 backspaces accepted).
        buf.deleteBefore(2, host::onHid, queue);
        assertEquals("abc", buf.currentComposing());
        assertEquals("abc", buf.currentRawComposing());

        // deleteBeforeCodePoints while full must also leave composing intact.
        buf.deleteBeforeCodePoints(1, host::onHid, queue);
        assertEquals("abc", buf.currentComposing());

        // Drain queue; host should have "keep:" + prefill spaces + "abc".
        while (!queue.isEmpty()) {
            queue.drainChunk(SoftKeyboardMapper.BULK_CHUNK_SIZE, host::onHid);
        }
        String expectedPrefix = "keep:" + " ".repeat(prefill);
        assertEquals(expectedPrefix + "abc", host.text.toString());

        // Now clear composition -> deletes exactly 3, never touches expectedPrefix.
        buf.commit("", false, false, host::onHid, null, null, queue);
        while (!queue.isEmpty()) {
            queue.drainChunk(SoftKeyboardMapper.BULK_CHUNK_SIZE, host::onHid);
        }
        assertEquals(expectedPrefix, host.text.toString());

        // Partial delete acceptance: fill queue leaving 8 slots, compose "abcdef" (6 queued, 2 left),
        // then replace with "xyz" (wants 6 backspaces + 3 inserts; only 2 backspaces fit).
        HostSim host2 = new HostSim("keep:");
        SoftKeyboardMapper.StrokeQueue queue2 = new SoftKeyboardMapper.StrokeQueue();
        SoftKeyboardMapper.ComposingBuffer buf2 = new SoftKeyboardMapper.ComposingBuffer();
        int fill2 = SoftKeyboardMapper.MAX_QUEUED_STROKES - 8;
        assertEquals(fill2, queue2.enqueueRepeated(0x2C, false, fill2));
        buf2.setComposing("abcdef", false, false, host2::onHid, null, null, queue2);
        assertEquals("abcdef", buf2.currentComposing());
        assertEquals(2, queue2.remainingCapacity());

        buf2.setComposing("xyz", false, false, host2::onHid, null, null, queue2);
        assertEquals("abcd", buf2.currentComposing());
        assertEquals("abcd", buf2.currentRawComposing());
        assertEquals(0, queue2.remainingCapacity());

        // commit("") while full must retain the 4 undeleted composing chars.
        buf2.commit("", false, false, host2::onHid, null, null, queue2);
        assertEquals("abcd", buf2.currentComposing());
        assertEquals("abcd", buf2.currentRawComposing());

        while (!queue2.isEmpty()) {
            queue2.drainChunk(SoftKeyboardMapper.BULK_CHUNK_SIZE, host2::onHid);
        }
        String expectedPrefix2 = "keep:" + " ".repeat(fill2);
        assertEquals(expectedPrefix2 + "abcd", host2.text.toString());

        buf2.commit("", false, false, host2::onHid, null, null, queue2);
        while (!queue2.isEmpty()) {
            queue2.drainChunk(SoftKeyboardMapper.BULK_CHUNK_SIZE, host2::onHid);
        }
        assertEquals(expectedPrefix2, host2.text.toString());
        assertEquals("", buf2.currentComposing());
    }

    @Test
    public void bulkPasteReleasesLiveModifiersAndDrainIgnoresLiveShiftAndCtrl() {
        SoftKeyboardMapper.StrokeQueue queue = new SoftKeyboardMapper.StrokeQueue();
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        HostSim host = new HostSim("");
        boolean[] shiftLatched = {true};
        boolean[] ctrlLatched = {true};
        host.onHid(SoftKeyboardMapper.HID_LEFT_SHIFT, true);
        host.onHid(0xE0, true);
        Runnable consumeModifiers = () -> {
            if (shiftLatched[0]) {
                host.onHid(SoftKeyboardMapper.HID_LEFT_SHIFT, false);
                shiftLatched[0] = false;
            }
            if (ctrlLatched[0]) {
                host.onHid(0xE0, false);
                ctrlLatched[0] = false;
            }
        };

        // Queuing a bulk paste releases latched Shift and Ctrl BEFORE enqueueing.
        String bulk = "a".repeat(SoftKeyboardMapper.IMMEDIATE_STROKE_LIMIT + 4);
        buf.commit(bulk, shiftLatched[0], ctrlLatched[0], host::onHid, consumeModifiers, null, queue);
        assertFalse(shiftLatched[0]);
        assertFalse(ctrlLatched[0]);
        assertFalse(host.shiftDown);
        assertFalse(host.ctrlDown);

        // Even if Shift/Ctrl are somehow asserted on the host while draining, drainChunk emits
        // self-contained strokes (no reliance on live modifier state).
        host.onHid(SoftKeyboardMapper.HID_LEFT_SHIFT, true);
        host.onHid(0xE0, true);
        List<String> events = new ArrayList<>();
        queue.drainChunk(1, (hid, pressed) -> events.add((pressed ? "D:" : "U:") + Integer.toHexString(hid)));
        assertEquals(List.of("D:4", "U:4"), events);

        // Verify a queued lowercase 'a' on a fresh host stays lowercase 'a' (never Ctrl+A / 'A').
        HostSim cleanHost = new HostSim("");
        while (!queue.isEmpty()) {
            queue.drainChunk(SoftKeyboardMapper.BULK_CHUNK_SIZE, cleanHost::onHid);
        }
        assertEquals("a".repeat(bulk.length() - 1), cleanHost.text.toString());
    }

    @Test
    public void queueCapacityEnforcedAcrossEnqueueStrokeAndEnqueueRepeated() {
        SoftKeyboardMapper.StrokeQueue queue = new SoftKeyboardMapper.StrokeQueue();
        int accepted = queue.enqueueRepeated(
                SoftKeyboardMapper.HID_BACKSPACE,
                false,
                SoftKeyboardMapper.MAX_QUEUED_STROKES + 50);
        assertEquals(SoftKeyboardMapper.MAX_QUEUED_STROKES, accepted);
        assertEquals(SoftKeyboardMapper.MAX_QUEUED_STROKES, queue.size());
        assertEquals(0, queue.remainingCapacity());
        assertFalse(queue.enqueueStroke(new SoftKeyboardMapper.HidStroke(0x04, false)));
        assertEquals(0, queue.enqueueRepeated(0x04, false, 10));
        assertEquals(0, queue.enqueueText("hello", 0));
    }

    @Test
    public void cancellingMidDrainComposingResetsBufferAndNeverErasesPreExistingText() {
        SoftKeyboardMapper.StrokeQueue queue = new SoftKeyboardMapper.StrokeQueue();
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        HostSim host = new HostSim("0123456789abcdefghij"); // 20 pre-existing characters

        // Compose 32 characters, drain only 12, then cancel queue (e.g. user tapped Shift).
        buf.setComposing("a".repeat(32), false, false, host::onHid, null, null, queue);
        queue.drainChunk(12, host::onHid);
        assertEquals("0123456789abcdefghij" + "a".repeat(12), host.text.toString());

        // Mirror RemoteKeyboardInputView.cancelPendingQueueWithoutReleasingModifiers:
        if (!queue.isEmpty()) {
            queue.cancel(null);
            buf.reset();
        }
        // Subsequent empty commit must emit zero backspaces and never touch pre-existing text.
        buf.commit("", false, false, host::onHid, null, null, queue);
        assertEquals("0123456789abcdefghij" + "a".repeat(12), host.text.toString());
        assertEquals("", buf.currentComposing());
    }

    @Test
    public void imeFallbackKeyCancelsPendingBulkQueueBeforeForwardingAndPreservesActionUp() {
        SoftKeyboardMapper.StrokeQueue queue = new SoftKeyboardMapper.StrokeQueue();
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        HostSim host = new HostSim("");
        java.util.Set<Integer> heldFallbackKeys = new java.util.HashSet<>();
        int[] cancelCallbacks = {0};
        int[] restartCalls = {0};

        // Enqueue a bulk paste so the queue is actively draining.
        buf.commit("a".repeat(40), false, false, host::onHid, null, null, queue);
        queue.drainChunk(12, host::onHid);
        assertFalse(queue.isEmpty());

        SoftKeyboardMapper.KeyRouteHost downHost = new SoftKeyboardMapper.KeyRouteHost() {
            @Override public void emitHid(int hidUsage, boolean pressed) { host.onHid(hidUsage, pressed); }
            @Override public boolean isShiftLatched() { return false; }
            @Override public boolean hasNonShiftModifierLatched() { return false; }
            @Override public void releaseNonShiftModifiers() {}
            @Override public void consumeLatchedModifiers() {}
            @Override public void restartInput() { restartCalls[0]++; }
            @Override public SoftKeyboardMapper.StrokeQueue strokeQueue() { return queue; }
            @Override public void onFallbackKeyCancelQueue() { cancelCallbacks[0]++; }
            @Override public boolean fallbackKeyEvent() {
                // Pending queue MUST already be empty before forwarding the fallback key.
                assertTrue("Pending bulk queue must be cancelled before fallback key", queue.isEmpty());
                heldFallbackKeys.add(22); // KEYCODE_DPAD_RIGHT
                return true;
            }
        };
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, 22, false, false, 0, null, downHost));
        assertEquals(1, cancelCallbacks[0]);
        assertEquals(0, restartCalls[0]);

        // Matching ACTION_UP must still arrive and clear heldFallbackKeys cleanly.
        SoftKeyboardMapper.KeyRouteHost upHost = new SoftKeyboardMapper.KeyRouteHost() {
            @Override public void emitHid(int hidUsage, boolean pressed) {}
            @Override public boolean isShiftLatched() { return false; }
            @Override public boolean hasNonShiftModifierLatched() { return false; }
            @Override public void releaseNonShiftModifiers() {}
            @Override public void consumeLatchedModifiers() {}
            @Override public void restartInput() { restartCalls[0]++; }
            @Override public SoftKeyboardMapper.StrokeQueue strokeQueue() { return queue; }
            @Override public boolean fallbackKeyEvent() {
                heldFallbackKeys.remove(22);
                return true;
            }
        };
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_UP, 22, false, false, 0, null, upHost));
        assertTrue("Fallback key must be cleanly released", heldFallbackKeys.isEmpty());
        assertEquals(0, restartCalls[0]);
    }

    @Test
    public void unicodeCommitSendsIrishPolishEmojiAndCjkVerbatimInSingleCall() {
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        List<String> commits = new ArrayList<>();
        List<Integer> keyDowns = new ArrayList<>();
        SoftKeyboardMapper.KeyEmitter keys = (hid, down) -> {
            if (down) keyDowns.add(hid);
        };
        SoftKeyboardMapper.TextCommitEmitter text = s -> {
            commits.add(s);
            return true;
        };

        String irish = "Miche\u00E1l \u00D3 S\u00FAilleabh\u00E1in";
        buf.commitUnicode(irish, false, keys, text, null);
        assertEquals(List.of(irish), commits);
        assertTrue(keyDowns.isEmpty());
        assertEquals("", buf.currentComposing());

        commits.clear();
        String polish = "Za\u017C\u00F3\u0142\u0107 g\u0119\u015Bl\u0105 ja\u017A\u0144";
        buf.commitUnicode(polish, false, keys, text, null);
        assertEquals(List.of(polish), commits);

        commits.clear();
        String emojiAndCjk = "hello \uD83D\uDC4B\uD83C\uDF0D \u65E5\u672C\u8A9E";
        buf.commitUnicode(emojiAndCjk, false, keys, text, null);
        assertEquals(List.of(emojiAndCjk), commits);

        commits.clear();
        buf.commitUnicode("a\r\nb\rc\0d", false, keys, text, null);
        assertEquals(List.of("a\nb\ncd"), commits);
    }

    @Test
    public void unicodeComposingAutocorrectUsesCodePointBackspacesAndMinimalSuffix() {
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        List<String> commits = new ArrayList<>();
        List<Integer> backspaces = new ArrayList<>();
        SoftKeyboardMapper.KeyEmitter keys = (hid, down) -> {
            if (down) {
                assertEquals(SoftKeyboardMapper.HID_BACKSPACE, hid);
                backspaces.add(hid);
            }
        };
        SoftKeyboardMapper.TextCommitEmitter text = s -> {
            commits.add(s);
            return true;
        };

        // "café" -> "café ": 0 backspaces, sends only " ".
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("caf\u00E9", false, keys, text, null));
        assertEquals(List.of("caf\u00E9"), commits);
        assertTrue(backspaces.isEmpty());

        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.commitUnicode("caf\u00E9 ", false, keys, text, null));
        assertEquals(List.of(" "), commits);
        assertTrue(backspaces.isEmpty());
        assertEquals("", buf.currentComposing());

        // "teh" -> "the ": atomic single payload "\b\bhe ", 0 out-of-band HID backspaces.
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("teh", false, keys, text, null));
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.commitUnicode("the ", false, keys, text, null));
        assertTrue(backspaces.isEmpty());
        assertEquals(List.of("\b\bhe "), commits);

        // "Micheal" -> "Micheál": atomic single payload "\b\bál", 0 out-of-band HID backspaces.
        commits.clear();
        backspaces.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("Micheal", false, keys, text, null));
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("Miche\u00E1l", false, keys, text, null));
        assertTrue(backspaces.isEmpty());
        assertEquals(List.of("\b\b\u00E1l"), commits);
        assertEquals("Miche\u00E1l", buf.currentComposing());

        // Emoji swap sharing high surrogate (\uD83D): "😀" -> "😃" emits atomic "\b😃", 0 HID backspaces.
        buf.reset();
        commits.clear();
        backspaces.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("\uD83D\uDE00", false, keys, text, null));
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("\uD83D\uDE03", false, keys, text, null));
        assertTrue(backspaces.isEmpty());
        assertEquals(List.of("\b\uD83D\uDE03"), commits);
        assertEquals("\uD83D\uDE03", buf.currentComposing());

        // Accessory Shift uppercases first lowercase Unicode char on host while retaining raw IME text.
        buf.reset();
        commits.clear();
        backspaces.clear();
        int[] shiftConsumed = {0};
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("\u00E1b", true, keys, text, () -> shiftConsumed[0]++));
        assertEquals(List.of("\u00C1b"), commits);
        assertEquals(1, shiftConsumed[0]);
        assertEquals("\u00C1b", buf.currentComposing());
        assertEquals("\u00E1b", buf.currentRawComposing());
    }

    @Test
    public void deletingComposedEmojiOverUnicodeEmitsSingleBackspace() {
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        List<Integer> backspaces = new ArrayList<>();
        SoftKeyboardMapper.KeyEmitter keys = (hid, down) -> {
            if (down) {
                assertEquals(SoftKeyboardMapper.HID_BACKSPACE, hid);
                backspaces.add(hid);
            }
        };
        SoftKeyboardMapper.TextCommitEmitter text = s -> true;

        // Unicode mode: "a😀" (3 UTF-16 units, 2 code points).
        // deleteBefore(2) removes the surrogate pair -> emits 1 HID_BACKSPACE (not 2).
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("a\uD83D\uDE00", false, keys, text, null));
        buf.deleteBefore(2, keys);
        assertEquals(1, backspaces.size());
        assertEquals("a", buf.currentComposing());

        // Next deleteBefore(1) removes 'a' -> emits 1 more HID_BACKSPACE.
        buf.deleteBefore(1, keys);
        assertEquals(2, backspaces.size());
        assertEquals("", buf.currentComposing());

        // deleteBeforeCodePoints(1) on "a😀" also emits exactly 1 HID_BACKSPACE.
        backspaces.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("a\uD83D\uDE00", false, keys, text, null));
        buf.deleteBeforeCodePoints(1, keys);
        assertEquals(1, backspaces.size());
        assertEquals("a", buf.currentComposing());

        // Unicode mode preserves accented chars when deleting a following ASCII char: "aéb" -> "aé".
        backspaces.clear();
        buf.reset();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("a\u00E9b", false, keys, text, null));
        buf.deleteBefore(1, keys);
        assertEquals(1, backspaces.size());
        assertEquals("a\u00E9", buf.currentComposing());

        // ASCII-only mode: host never received the emoji, so deleteBefore(2) emits 0 backspaces.
        backspaces.clear();
        buf.reset();
        buf.setComposing("a\uD83D\uDE00", false, (hid, down) -> {}, null);
        buf.deleteBefore(2, keys);
        assertEquals(0, backspaces.size());
        assertEquals("a", buf.currentComposing());
    }

    @Test
    public void utf16DeleteBeforeSnapsToSurrogateBoundaryWithoutSplittingPair() {
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        List<String> commits = new ArrayList<>();
        List<Integer> backspaces = new ArrayList<>();
        SoftKeyboardMapper.KeyEmitter keys = (hid, down) -> {
            if (down) {
                backspaces.add(hid);
            }
        };

        // Unicode mode: "a😀" (3 UTF-16 units) with deleteBeforeUnicode(1) snaps cut from 2 to 1.
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("a\uD83D\uDE00", false, keys, s -> true, null));
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.deleteBeforeUnicode(1, s -> {
                    commits.add(s);
                    return true;
                }));
        assertTrue(backspaces.isEmpty());
        assertEquals(List.of("\b"), commits);
        assertEquals("a", buf.currentComposing());
        assertEquals("a", buf.currentRawComposing());

        // Failed deleteBeforeUnicode returns REJECTED and leaves composing buffer unchanged.
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.REJECTED,
                buf.deleteBeforeUnicode(1, s -> {
                    commits.add(s);
                    return false;
                }));
        assertEquals(List.of("\b"), commits);
        assertEquals("a", buf.currentComposing());
        assertEquals("a", buf.currentRawComposing());

        // HID mode also snaps UTF-16 deleteBefore(1) cleanly to "a" (no orphaned high surrogate).
        buf.reset();
        backspaces.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("a\uD83D\uDE00", false, keys, s -> true, null));
        buf.deleteBefore(1, keys);
        assertEquals(1, backspaces.size());
        assertEquals("a", buf.currentComposing());
        assertEquals("a", buf.currentRawComposing());
    }

    @Test
    public void unicodeSetComposingPreservesShiftedHostPrefixAcrossRawContinuationAndEdits() {
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        List<String> commits = new ArrayList<>();
        int[] shiftConsumed = {0};
        SoftKeyboardMapper.TextCommitEmitter text = s -> {
            commits.add(s);
            return true;
        };

        // Shift latched, IME composes "a" -> host receives "A", rawComposing stays "a".
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("a", true, null, text, () -> shiftConsumed[0]++));
        assertEquals(List.of("A"), commits);
        assertEquals(1, shiftConsumed[0]);
        assertEquals("A", buf.currentComposing());
        assertEquals("a", buf.currentRawComposing());

        // Next IME sends "ab" -> common prefix with rawComposing "a" is 1 -> 0 backspaces, sends "b".
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("ab", false, null, text, () -> shiftConsumed[0]++));
        assertEquals(List.of("b"), commits);
        assertEquals("Ab", buf.currentComposing());
        assertEquals("ab", buf.currentRawComposing());

        // Next IME sends "abc" -> 0 backspaces, sends "c", host text is "Abc".
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("abc", false, null, text, () -> shiftConsumed[0]++));
        assertEquals(List.of("c"), commits);
        assertEquals("Abc", buf.currentComposing());
        assertEquals("abc", buf.currentRawComposing());

        // Backspace trims raw "c" and host "c", preserving shifted "Ab".
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.deleteBeforeCodePointsUnicode(1, text));
        assertEquals(List.of("\b"), commits);
        assertEquals("Ab", buf.currentComposing());
        assertEquals("ab", buf.currentRawComposing());

        // IME edits earlier char: "ab" -> "axc" deletes 1 ("b"), sends "xc", host becomes "Axc".
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("axc", false, null, text, null));
        assertEquals(List.of("\bxc"), commits);
        assertEquals("Axc", buf.currentComposing());
        assertEquals("axc", buf.currentRawComposing());

        // Commit extending "axc" -> "axcd" emits only "d" and clears both buffers.
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.commitUnicode("axcd", false, null, text, null));
        assertEquals(List.of("d"), commits);
        assertEquals("", buf.currentComposing());
        assertEquals("", buf.currentRawComposing());
    }

    @Test
    public void deleteSurroundingUnicodeOrdersBackspaceAndForwardDeleteAtomically() {
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        List<String> commits = new ArrayList<>();
        SoftKeyboardMapper.TextCommitEmitter text = s -> {
            commits.add(s);
            return true;
        };

        // Combined before=1 and after=1 emits "\b\u007f" in ONE call.
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.deleteSurroundingUnicode(1, 1, false, text));
        assertEquals(List.of("\b\u007f"), commits);

        // With composing "a😀" (2 code points), before=1 code point + after=2 emits "\b\u007f\u007f".
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("a\uD83D\uDE00", false, null, text, null));
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.deleteSurroundingUnicode(1, 2, true, text));
        assertEquals(List.of("\b\u007f\u007f"), commits);
        assertEquals("a", buf.currentComposing());
        assertEquals("a", buf.currentRawComposing());

        // Rejection leaves composing buffer completely intact.
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.REJECTED,
                buf.deleteSurroundingUnicode(1, 1, true, s -> {
                    commits.add(s);
                    return false;
                }));
        assertEquals(List.of("\b\u007f"), commits);
        assertEquals("a", buf.currentComposing());
        assertEquals("a", buf.currentRawComposing());
    }

    @Test
    public void oversizedUnicodePasteIsRejectedWithoutTruncationOrComposingMutation() {
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        List<String> commits = new ArrayList<>();
        int[] shiftConsumed = {0};
        SoftKeyboardMapper.TextCommitEmitter text = s -> {
            commits.add(s);
            return true;
        };

        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("keep", false, null, text, null));
        commits.clear();

        // 8193 ASCII bytes exceeds MAX_TEXT_COMMIT_UTF8_BYTES (8192).
        String oversizedAscii = "a".repeat(SoftKeyboardMapper.MAX_TEXT_COMMIT_UTF8_BYTES + 1);
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.REJECTED,
                buf.commitUnicode(oversizedAscii, true, null, text, () -> shiftConsumed[0]++));
        assertTrue(commits.isEmpty());
        assertEquals(0, shiftConsumed[0]);
        assertEquals("keep", buf.currentComposing());
        assertEquals("keep", buf.currentRawComposing());

        // Multi-byte UTF-8: 2049 4-byte emoji = 8196 UTF-8 bytes (< 4096 UTF-16 chars? 4098 UTF-16 units).
        String oversizedEmoji = "\uD83D\uDE00".repeat((SoftKeyboardMapper.MAX_TEXT_COMMIT_UTF8_BYTES / 4) + 1);
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.REJECTED,
                buf.commitUnicode(oversizedEmoji, false, null, text, null));
        assertTrue(commits.isEmpty());
        assertEquals("keep", buf.currentComposing());

        // Exact budget (8192 bytes) after replacing "keep" would be 8196 bytes with 4 backspaces -> rejected.
        String exactAscii = "b".repeat(SoftKeyboardMapper.MAX_TEXT_COMMIT_UTF8_BYTES);
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.REJECTED,
                buf.commitUnicode(exactAscii, false, null, text, null));
        assertTrue(commits.isEmpty());
        assertEquals("keep", buf.currentComposing());

        // Exact budget on empty composing succeeds verbatim with zero truncation.
        buf.reset();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.commitUnicode(exactAscii, false, null, text, null));
        assertEquals(List.of(exactAscii), commits);
        assertEquals("", buf.currentComposing());

        // Null emitter reports UNSUPPORTED so callers can distinguish N-1 hosts from queue rejection.
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.UNSUPPORTED,
                buf.commitUnicode("ok", false, null, null, null));
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.UNSUPPORTED,
                buf.setComposingUnicode("ok", false, null, null, null));
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.UNSUPPORTED,
                buf.deleteSurroundingUnicode(1, 1, false, null));
    }

    @Test
    public void failedUnicodeTextCommitRollsBackAtomicallyLeavingHostComposingUnchanged() {
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        List<Integer> backspaces = new ArrayList<>();
        List<String> commits = new ArrayList<>();
        int[] shiftConsumed = {0};
        SoftKeyboardMapper.KeyEmitter keys = (hid, down) -> {
            if (down) {
                assertEquals(SoftKeyboardMapper.HID_BACKSPACE, hid);
                backspaces.add(hid);
            }
        };

        // Compose "Micheal", then fail when atomically replacing "al" -> "Ál".
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("Micheal", false, keys, s -> {
                    commits.add(s);
                    return true;
                }, () -> shiftConsumed[0]++));

        backspaces.clear();
        commits.clear();
        SoftKeyboardMapper.TextCommitOutcome outcome = buf.setComposingUnicode("Miche\u00E1l", true, keys, s -> {
            commits.add(s);
            return false;
        }, () -> shiftConsumed[0]++);
        assertEquals(SoftKeyboardMapper.TextCommitOutcome.REJECTED, outcome);
        assertTrue(backspaces.isEmpty());
        assertEquals(List.of("\b\b\u00C1l"), commits);
        assertEquals(0, shiftConsumed[0]);
        assertEquals("Micheal", buf.currentComposing());
        assertEquals("Micheal", buf.currentRawComposing());

        // Retry with succeeding emitter: emits atomic "\b\bál" with 0 HID backspaces.
        backspaces.clear();
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("Miche\u00E1l", false, keys, s -> {
                    commits.add(s);
                    return true;
                }, () -> shiftConsumed[0]++));
        assertTrue(backspaces.isEmpty());
        assertEquals(List.of("\b\b\u00E1l"), commits);
        assertEquals("Miche\u00E1l", buf.currentComposing());

        // commitUnicode failing on autocorrect returns REJECTED and leaves hostComposing unchanged.
        backspaces.clear();
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.REJECTED,
                buf.commitUnicode("Micheal", false, keys, s -> {
                    commits.add(s);
                    return false;
                }, null));
        assertTrue(backspaces.isEmpty());
        assertEquals(List.of("\b\bal"), commits);
        assertEquals("Miche\u00E1l", buf.currentComposing());
        assertEquals("Miche\u00E1l", buf.currentRawComposing());

        // Committing the exact remaining composing text clears composing cleanly with 0 emissions.
        backspaces.clear();
        commits.clear();
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.commitUnicode("Miche\u00E1l", false, keys, s -> {
                    commits.add(s);
                    return true;
                }, null));
        assertTrue(backspaces.isEmpty());
        assertTrue(commits.isEmpty());
        assertEquals("", buf.currentComposing());
    }

    @Test
    public void routeKeyEventOrdersDelEnterAndTabThroughTextCommitWithoutHidFallbackOnRejection() {
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        List<String> commits = new ArrayList<>();
        List<Integer> hidDowns = new ArrayList<>();
        int[] legacyCancelCalls = {0};
        int[] rejectedCalls = {0};
        boolean[] allowCommit = {true};
        boolean[] supportsUnicode = {true};
        SoftKeyboardMapper.KeyRouteHost host = new SoftKeyboardMapper.KeyRouteHost() {
            @Override public void emitHid(int hidUsage, boolean pressed) {
                if (pressed) {
                    hidDowns.add(hidUsage);
                }
            }
            @Override public boolean isShiftLatched() { return false; }
            @Override public boolean hasNonShiftModifierLatched() { return false; }
            @Override public void releaseNonShiftModifiers() {}
            @Override public void consumeLatchedModifiers() {}
            @Override public void restartInput() {}
            @Override public boolean fallbackKeyEvent() { return false; }
            @Override public boolean supportsTextCommit() { return supportsUnicode[0]; }
            @Override public boolean sendTextCommit(String utf8Text) {
                commits.add(utf8Text);
                return allowCommit[0];
            }
            @Override public void onUnicodeKeyCancelLegacyQueue() { legacyCancelCalls[0]++; }
            @Override public void onTextCommitRejected() { rejectedCalls[0]++; }
        };

        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, SoftKeyboardMapper.KEYCODE_DEL, false, false, 0, null, host));
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, SoftKeyboardMapper.KEYCODE_ENTER, false, false, 0, null, host));
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, SoftKeyboardMapper.KEYCODE_NUMPAD_ENTER, false, false, 0, null, host));
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, SoftKeyboardMapper.KEYCODE_TAB, false, false, 0, null, host));

        assertEquals(List.of("\b", "\n", "\n", "\t"), commits);
        assertEquals(4, legacyCancelCalls[0]);
        assertEquals(0, rejectedCalls[0]);
        assertTrue(hidDowns.isEmpty());

        // When sendTextCommit rejects on a Unicode-capable host, report rejection and emit 0 HID fallback keys.
        commits.clear();
        allowCommit[0] = false;
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("ab", false, null, s -> true, null));
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, SoftKeyboardMapper.KEYCODE_DEL, false, false, 0, null, host));
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, SoftKeyboardMapper.KEYCODE_ENTER, false, false, 0, null, host));
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, SoftKeyboardMapper.KEYCODE_TAB, false, false, 0, null, host));
        assertEquals(3, rejectedCalls[0]);
        assertTrue("Rejected Unicode keys must never fall back to HID", hidDowns.isEmpty());
        assertEquals("ab", buf.currentComposing());

        // On an N-1 host (supportsTextCommit == false), fall back to HID key taps cleanly.
        supportsUnicode[0] = false;
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, SoftKeyboardMapper.KEYCODE_DEL, false, false, 0, null, host));
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, SoftKeyboardMapper.KEYCODE_ENTER, false, false, 0, null, host));
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, SoftKeyboardMapper.KEYCODE_TAB, false, false, 0, null, host));
        assertEquals(
                List.of(
                        SoftKeyboardMapper.HID_BACKSPACE,
                        SoftKeyboardMapper.HID_ENTER,
                        SoftKeyboardMapper.HID_TAB),
                hidDowns);
    }

    @Test
    public void routeKeyEventOrdersForwardDeleteThroughTextCommitWithoutHidFallbackOnRejection() {
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        List<String> commits = new ArrayList<>();
        List<Integer> hidDowns = new ArrayList<>();
        List<Integer> hidUps = new ArrayList<>();
        int[] legacyCancelCalls = {0};
        int[] rejectedCalls = {0};
        boolean[] allowCommit = {true};
        boolean[] supportsUnicode = {true};
        SoftKeyboardMapper.KeyRouteHost host = new SoftKeyboardMapper.KeyRouteHost() {
            @Override public void emitHid(int hidUsage, boolean pressed) {
                if (pressed) {
                    hidDowns.add(hidUsage);
                } else {
                    hidUps.add(hidUsage);
                }
            }
            @Override public boolean isShiftLatched() { return false; }
            @Override public boolean hasNonShiftModifierLatched() { return false; }
            @Override public void releaseNonShiftModifiers() {}
            @Override public void consumeLatchedModifiers() {}
            @Override public void restartInput() {}
            @Override public boolean fallbackKeyEvent() { return false; }
            @Override public boolean supportsTextCommit() { return supportsUnicode[0]; }
            @Override public boolean sendTextCommit(String utf8Text) {
                commits.add(utf8Text);
                return allowCommit[0];
            }
            @Override public void onUnicodeKeyCancelLegacyQueue() { legacyCancelCalls[0]++; }
            @Override public void onTextCommitRejected() { rejectedCalls[0]++; }
        };

        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("ab", false, null, s -> true, null));
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, SoftKeyboardMapper.KEYCODE_FORWARD_DEL, false, false, 0, null, host));
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_UP, SoftKeyboardMapper.KEYCODE_FORWARD_DEL, false, false, 0, null, host));
        assertEquals(List.of("\u007f"), commits);
        assertEquals(1, legacyCancelCalls[0]);
        assertEquals(0, rejectedCalls[0]);
        assertTrue(hidDowns.isEmpty());
        assertTrue(hidUps.isEmpty());
        assertEquals("", buf.currentComposing());

        // When sendTextCommit rejects, preserve composing state, report rejection, and emit 0 HID fallback.
        commits.clear();
        allowCommit[0] = false;
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("xy", false, null, s -> true, null));
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, SoftKeyboardMapper.KEYCODE_FORWARD_DEL, false, false, 0, null, host));
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_UP, SoftKeyboardMapper.KEYCODE_FORWARD_DEL, false, false, 0, null, host));
        assertEquals(List.of("\u007f"), commits);
        assertEquals(1, rejectedCalls[0]);
        assertTrue("Rejected forward delete must never fall back to HID", hidDowns.isEmpty());
        assertTrue("Rejected forward delete must never emit HID key-up", hidUps.isEmpty());
        assertEquals("xy", buf.currentComposing());

        // On an N-1 host (supportsTextCommit == false), fall back to HID_DELETE cleanly.
        supportsUnicode[0] = false;
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_DOWN, SoftKeyboardMapper.KEYCODE_FORWARD_DEL, false, false, 0, null, host));
        assertTrue(SoftKeyboardMapper.routeKeyEvent(
                buf, SoftKeyboardMapper.ACTION_UP, SoftKeyboardMapper.KEYCODE_FORWARD_DEL, false, false, 0, null, host));
        assertEquals(List.of(SoftKeyboardMapper.HID_DELETE), hidDowns);
        assertEquals(List.of(SoftKeyboardMapper.HID_DELETE), hidUps);
    }

    @Test
    public void nulHeavyOversizedPasteAndComposingAreRejectedBeforeAllocation() {
        SoftKeyboardMapper.ComposingBuffer buf = new SoftKeyboardMapper.ComposingBuffer();
        List<String> commits = new ArrayList<>();
        SoftKeyboardMapper.TextCommitEmitter text = s -> {
            commits.add(s);
            return true;
        };

        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.COMMITTED,
                buf.setComposingUnicode("keep", false, null, text, null));
        commits.clear();

        String nulHeavy = "\0".repeat(20_000) + "hi";
        assertTrue(SoftKeyboardMapper.exceedsUnicodeUtf8Budget(
                nulHeavy, SoftKeyboardMapper.MAX_TEXT_COMMIT_UTF8_BYTES));
        assertNull(SoftKeyboardMapper.projectToUnicodeHostText(nulHeavy));
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.REJECTED,
                buf.commitUnicode(nulHeavy, false, null, text, null));
        assertEquals(
                SoftKeyboardMapper.TextCommitOutcome.REJECTED,
                buf.setComposingUnicode(nulHeavy, false, null, text, null));
        assertTrue(commits.isEmpty());
        assertEquals("keep", buf.currentComposing());
        assertEquals("keep", buf.currentRawComposing());
    }

    @Test
    public void containsUnmappedAsciiOnlyCharsDetectsNonAsciiAndAllowsNormalizedPunctuation() {
        assertTrue(SoftKeyboardMapper.containsUnmappedAsciiOnlyChars("Miche\u00E1l"));
        assertTrue(SoftKeyboardMapper.containsUnmappedAsciiOnlyChars("Za\u017C\u00F3\u0142\u0107"));
        assertTrue(SoftKeyboardMapper.containsUnmappedAsciiOnlyChars("\uD83D\uDE00"));
        assertTrue(SoftKeyboardMapper.containsUnmappedAsciiOnlyChars("\u65E5\u672C\u8A9E"));
        assertFalse(SoftKeyboardMapper.containsUnmappedAsciiOnlyChars("hello 'world' \u2014 test"));
        assertFalse(SoftKeyboardMapper.containsUnmappedAsciiOnlyChars(
                "line1\r\nline2\t\u201Cquoted\u201D\u00A0"));
        assertFalse(SoftKeyboardMapper.containsUnmappedAsciiOnlyChars(""));
        assertFalse(SoftKeyboardMapper.containsUnmappedAsciiOnlyChars(null));
    }
}
