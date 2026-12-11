package fans.irix.origami

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.security.MessageDigest
import java.util.concurrent.TimeUnit
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import uniffi.origami_ffi.OrigamiCore

class RealRuntimeTest {
    @Test fun installedEnginesAndRunnerAreUsable() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("realRuntime") == "true")
        val context = ApplicationProvider.getApplicationContext<Context>()
        val native = File(context.applicationInfo.nativeLibraryDir)
        val payloads = listOf("liborigami.so", "libqemu-system-mips64.so", "libqemu-img.so", "libqemu-sgi-machine-init.so")
        for (name in payloads) {
            val file = File(native, name)
            assertTrue("missing $name", file.isFile)
            assertTrue("not executable: $name", file.canExecute())
            assertFalse("writable: $name", file.canWrite())
        }
        val (data, digest) = copyAndCheckQemuRuntime(context)
        OrigamiCore.openAndroid(File(context.filesDir, "machines").absolutePath, native.absolutePath,
            data.absolutePath, digest, context.cacheDir.absolutePath, null).use { core ->
            try {
                assertEquals(setOf("qemu", "iris"), core.engines().map { it.id }.toSet())
                assertSupportedOfferings(core)
            } finally {
                core.shutdown()
            }
        }
        val process = ProcessBuilder(File(native, "liborigami.so").absolutePath, "--version")
            .redirectErrorStream(true).apply { environment()["LD_LIBRARY_PATH"] = native.absolutePath }.start()
        val finished = process.waitFor(20, TimeUnit.SECONDS)
        if (!finished) process.destroyForcibly()
        val output = process.inputStream.bufferedReader().readText()
        assertTrue("runner timed out: $output", finished)
        assertEquals(output, 0, process.exitValue())
        assertTrue(output, output.contains("origami", ignoreCase = true))
    }

    @Test fun qemuAndIrisCataloguesAreAvailable() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("staticCatalogue") == "true")
        val context = ApplicationProvider.getApplicationContext<Context>()
        val (data, digest) = copyAndCheckQemuRuntime(context)
        OrigamiCore.openAndroid(File(context.filesDir, "machines").absolutePath,
            context.applicationInfo.nativeLibraryDir, data.absolutePath, digest, context.cacheDir.absolutePath, null).use { core ->
            try {
                assertSupportedOfferings(core)
            } finally {
                core.shutdown()
            }
        }
    }

    private fun copyAndCheckQemuRuntime(context: Context): Pair<File, String> {
        val data = File(context.filesDir, "qemu")
        val assets = context.assets
        val bundled = assets.list("qemu").orEmpty()
        val digest = copyQemuRuntimeData(assets, data)

        assertFalse("published APK contains a QEMU catalogue", "sgi-machines.json" in bundled)
        assertTrue("published APK contains QEMU keymaps", assets.list("qemu/keymaps").isNullOrEmpty())
        assertFalse("a copied catalogue could bypass QMP", File(data, "sgi-machines.json").exists())
        val provenance = assets.open("qemu/release.json").use { it.readBytes() }
        assertArrayEquals(provenance, File(data, "release.json").readBytes())
        assertEquals(provenance.sha256(), digest)

        val files = JSONObject(provenance.toString(Charsets.UTF_8)).getJSONObject("files")
        val receipt = assets.open("qemu/android-build-receipt.json").use { it.readBytes() }
        assertEquals(files.getString("assets/qemu/android-build-receipt.json"), receipt.sha256())
        val build = JSONObject(receipt.toString(Charsets.UTF_8))
        assertEquals("arm64-android", build.getString("triplet"))
        val programs = build.getJSONObject("programs")
        for ((name, receiptName) in mapOf(
            "libqemu-system-mips64.so" to "qemu-system-mips64",
            "libqemu-img.so" to "qemu-img",
            "libqemu-sgi-machine-init.so" to "tools/sgi/qemu-sgi-machine-init",
        )) {
            assertEquals(
                programs.getJSONObject(receiptName).getString("stripped_sha256"),
                files.getString("lib/arm64-v8a/$name"),
            )
        }
        return data to digest
    }

    private fun assertSupportedOfferings(core: OrigamiCore) {
        val offerings = core.catalogue().map { it.engine to it.product }.toSet()
        assertEquals(setOf("iris" to "indy", "qemu" to "octane2"), offerings)
    }

    private fun ByteArray.sha256(): String =
        MessageDigest.getInstance("SHA-256").digest(this).joinToString("") { "%02x".format(it) }
}
