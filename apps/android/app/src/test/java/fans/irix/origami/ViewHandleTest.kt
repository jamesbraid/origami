package fans.irix.origami

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ViewHandleTest {
    @Test fun aTopByteTaggedPointerIsAHandle() {
        val tagged = 0xb400007f12345678uL.toLong()
        assertTrue(tagged < 0)
        assertTrue(ViewHandle.attached(tagged))
    }

    @Test fun aPlainPointerIsAHandle() = assertTrue(ViewHandle.attached(0x00007fff12345678L))

    @Test fun statusesAndZeroAreNotHandles() {
        for (status in listOf(-1L, -12L, -4096L, 0L)) assertFalse("$status", ViewHandle.attached(status))
        assertTrue(ViewHandle.attached(-4097L))
    }
}
