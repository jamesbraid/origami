package fans.irix.origami

import java.io.ByteArrayInputStream
import java.io.DataInputStream
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SpawnRequestTest {
    private fun bytes(hex: String) = ByteArray(hex.length / 2) { hex.substring(2 * it, 2 * it + 2).toInt(16).toByte() }
    private fun read(hex: String) = readSpawnRequest(DataInputStream(ByteArrayInputStream(bytes(hex))))

    // The bytes the Rust client's `the_request_is_laid_out_as_the_service_reads_it` test produces.
    private val golden = "01" + "00000009" + "2f62696e2f6563686f" + "00000001" + "0000000161" +
        "00000002" + "000000014c" + "000000014d" + "0000000150" + "0000000151" + "01" + "00000004" + "2f746d70" + "000101"

    @Test fun readsWhatTheClientSends() {
        val request = read(golden)
        assertTrue(request.tied)
        assertEquals("/bin/echo", request.program)
        assertEquals(listOf("a"), request.args)
        assertEquals(mapOf("L" to "M", "P" to "Q"), request.env)
        assertEquals("/tmp", request.cwd)
        assertArrayEquals(intArrayOf(0, 1, 1), request.kinds)
    }

    @Test fun readsARequestWithoutADirectory() {
        val request = read("00" + "00000001" + "78" + "00000000" + "00000000" + "00" + "000000")
        assertEquals(false, request.tied)
        assertNull(request.cwd)
        assertEquals(emptyList<String>(), request.args)
    }

    @Test(expected = java.io.IOException::class) fun refusesAStreamKindItDoesNotKnow() {
        read("00" + "00000001" + "78" + "00000000" + "00000000" + "00" + "000200")
    }

    @Test(expected = java.io.IOException::class) fun refusesAHugeString() {
        read("00" + "ffffffff")
    }

    @Test fun theProcessTextGivesItsPid() {
        assertEquals(4242, SpawnService.pidFromText("Process[pid=4242, hasExited=false]"))
        assertEquals(7, SpawnService.pidFromText("Process[pid=7 ,hasExited=true, exitcode=0]"))
    }

    @Test(expected = java.io.IOException::class) fun aProcessTextWithoutAPidIsAnError() {
        SpawnService.pidFromText("java.lang.ProcessImpl@1f")
    }

    @Test fun aTranslatedHostGetsTheGuestLoaderNames() {
        val env = mapOf("LD_LIBRARY_PATH" to "/lib/arm64", "PATH" to "/system/bin", "NDK_TRANSLATION_GUEST_LD_LIBRARY_PATH" to "/stale")
        assertEquals(
            mapOf("PATH" to "/system/bin", "NDK_TRANSLATION_GUEST_LD_LIBRARY_PATH" to "/lib/arm64"),
            SpawnService.guestLoaderEnvironment(env, translated = true),
        )
        assertEquals(env, SpawnService.guestLoaderEnvironment(env, translated = false))
    }
}
