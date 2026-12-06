package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PictureViewportTest {
    @Test fun fitRejectsMargins() {
        val viewport = PictureViewport(400, 400, 400, 200)
        assertEquals(1f, viewport.scale, 0.0001f)
        assertNull(viewport.guestPoint(200f, 99f))
        assertEquals(200 to 100, viewport.guestPoint(200f, 200f))
    }

    @Test fun fitFillsWithFractionalScaleAboveOne() {
        val viewport = PictureViewport(1500, 1200, 1000, 800)
        assertEquals(1.5f, viewport.scale, 0.0001f)
        assertEquals(500 to 400, viewport.guestPoint(750f, 600f))
    }

    @Test fun zoomKeepsThePointUnderTheFingersAndClampsPan() {
        val viewport = PictureViewport(400, 400, 400, 400)
        viewport.zoomAt(2f, 100f, 100f)
        assertEquals(100 to 100, viewport.guestPoint(100f, 100f))
        viewport.panBy(1000f, 1000f)
        assertEquals(0 to 0, viewport.guestPoint(0f, 0f))
    }

    @Test fun pinchStartsSmoothlyFromPresetsOutsideTheFitZoomRange() {
        val smallView = PictureViewport(400, 300, 1280, 1024)
        smallView.doubleSize()
        smallView.zoomAt(0.99f, 200f, 150f)
        assertEquals(1.98f, smallView.scale, 0.0001f)
        val largeView = PictureViewport(2000, 1600, 1000, 800)
        largeView.actualSize()
        largeView.zoomAt(1.01f, 1000f, 800f)
        assertEquals(1.01f, largeView.scale, 0.0001f)
    }

    @Test fun actualSizeUsesGuestPixelsEvenWhenFitDownsamples() {
        val viewport = PictureViewport(400, 300, 800, 600)
        viewport.actualSize()
        assertEquals(1f, viewport.scale, 0.0001f)
        assertEquals(400 to 300, viewport.guestPoint(200f, 150f))
        viewport.doubleSize()
        assertEquals(2f, viewport.scale, 0.0001f)
    }
}
