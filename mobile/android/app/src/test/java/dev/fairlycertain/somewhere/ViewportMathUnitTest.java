package dev.fairlycertain.somewhere;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import dev.pluggedin.surface.PluggedInNativeBridge;
import dev.pluggedin.surface.PluggedInViewportMath;
import org.junit.Test;

public final class ViewportMathUnitTest {
    @Test
    public void unpacksViewportFlagsAndVideoDimensions() {
        float[] state = new float[PluggedInNativeBridge.VIEWPORT_STATE_FLOAT_LEN];
        int flags = PluggedInNativeBridge.VIEWPORT_FLAG_ZOOMED
                | PluggedInNativeBridge.VIEWPORT_FLAG_HAPTIC
                | PluggedInNativeBridge.VIEWPORT_FLAG_PINCH_ACTIVE;
        state[PluggedInViewportMath.IDX_FLAGS_BITS] = Float.intBitsToFloat(flags);
        assertEquals(flags, PluggedInViewportMath.unpackFlags(state));

        long packed = PluggedInViewportMath.packVideoSize(2560, 1600);
        assertEquals(2560, PluggedInViewportMath.unpackVideoWidth(packed));
        assertEquals(1600, PluggedInViewportMath.unpackVideoHeight(packed));
    }

    @Test
    public void inverseMappingRejectsLetterboxAndMapsZoomedPoint() {
        float[] out = new float[2];
        // Zoomed 2x content shifted left by 200 px and up by 100 px.
        assertFalse(PluggedInViewportMath.inverseMapPixelToNorm(
                -250f, 100f, -200f, -100f, 1600f, 900f, out));
        assertTrue(PluggedInViewportMath.inverseMapPixelToNorm(
                600f, 350f, -200f, -100f, 1600f, 900f, out));
        assertEquals(0.5f, out[0], 1e-4f);
        assertEquals(0.5f, out[1], 1e-4f);
    }

    @Test
    public void dpAndPixelConversionGuardsInvalidDensity() {
        assertEquals(100f, PluggedInViewportMath.pxToDp(300f, 3.0f), 1e-4f);
        assertEquals(300f, PluggedInViewportMath.dpToPx(100f, 3.0f), 1e-4f);
        assertEquals(50f, PluggedInViewportMath.pxToDp(50f, 0f), 1e-4f);
    }
}
