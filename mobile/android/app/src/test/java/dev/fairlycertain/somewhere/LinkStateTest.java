package dev.fairlycertain.somewhere;

import static org.junit.Assert.assertEquals;

import dev.fairlycertain.somewhere.LinkState.Shown;
import org.junit.Test;

public final class LinkStateTest {
    private static final String HOST = "192.168.1.5:41000";

    @Test
    public void saysWhenTheHostEndsTheSession() {
        LinkState link = new LinkState();
        assertEquals("not connected yet is not ended", Shown.WAITING, link.update("waiting", null));
        assertEquals(Shown.WAITING, link.update("waiting", HOST));
        assertEquals(Shown.LIVE, link.update("live", HOST));
        assertEquals("a still screen is live", Shown.LIVE, link.update("idle_skipping", HOST));
        assertEquals(Shown.RECONNECTING, link.update("reconnecting", HOST));
        assertEquals(Shown.LIVE, link.update("live", HOST));
        assertEquals(Shown.ENDED, link.update("waiting", null));
    }

    @Test
    public void aNewSessionStartsAfresh() {
        LinkState link = new LinkState();
        link.update("live", HOST);
        assertEquals(Shown.ENDED, link.update("waiting", null));
        link.reset();
        assertEquals(Shown.WAITING, link.update("waiting", null));
    }
}
