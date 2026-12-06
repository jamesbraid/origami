package fans.irix.origami

import android.system.Os
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.io.InputStream
import java.nio.file.Files
import java.security.MessageDigest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Before
import org.junit.Test

class RuntimeAssetsTest {
    private val variable = "ORIGAMI_ANDROID_QEMU_PROVENANCE_SHA256"
    private var previous: String? = null

    // The copy records the digest in the process environment, so each test starts without one.
    @Before fun saveDigest() {
        previous = Os.getenv(variable)
        Os.unsetenv(variable)
    }

    @After fun restoreDigest() {
        val saved = previous
        if (saved == null) Os.unsetenv(variable) else Os.setenv(variable, saved, true)
    }

    private fun assets(release: String?) = object : QemuRuntimeAssets {
        override fun list(path: String): Array<String> {
            assertEquals("qemu", path)
            return if (release == null) emptyArray() else arrayOf("release.json", "android-build-receipt.json")
        }

        override fun open(path: String): InputStream {
            assertEquals("qemu/release.json", path)
            return release!!.byteInputStream()
        }
    }

    private fun newRoot(name: String) =
        File(InstrumentationRegistry.getInstrumentation().targetContext.cacheDir, "$name-${System.nanoTime()}")

    private fun sha256(text: String) =
        MessageDigest.getInstance("SHA-256").digest(text.toByteArray()).joinToString("") { "%02x".format(it) }

    @Test fun updatesTheReleaseProvenanceAndRemovesAnOldCatalogue() {
        val root = newRoot("qemu-update").apply { mkdirs() }
        val catalogue = File(root, "sgi-machines.json").apply { writeText("old catalogue") }
        val release = File(root, "release.json").apply { writeText("old release") }
        copyQemuRuntimeData(assets("{}"), root)
        assertEquals(false, catalogue.exists())
        assertEquals("{}", release.readText())
        assertEquals(sha256("{}"), Os.getenv(variable))
    }

    @Test fun mismatchedProvenanceLeavesPreviousRuntimeFilesUntouched() {
        val root = newRoot("qemu-mismatch").apply { mkdirs() }
        val catalogue = File(root, "sgi-machines.json").apply { writeText("old catalogue") }
        val release = File(root, "release.json").apply { writeText("old release") }
        Os.setenv(variable, "0".repeat(64), true)
        val failure = assertThrows(IllegalStateException::class.java) { copyQemuRuntimeData(assets("{}"), root) }
        assertEquals("The signed QEMU runtime provenance changed", failure.message)
        assertEquals("old catalogue", catalogue.readText())
        assertEquals("old release", release.readText())
    }

    @Test fun missingProvenanceLeavesPreviousRuntimeFilesUntouched() {
        val root = newRoot("qemu-missing").apply { mkdirs() }
        val catalogue = File(root, "sgi-machines.json").apply { writeText("old catalogue") }
        val release = File(root, "release.json").apply { writeText("old release") }
        val failure = assertThrows(IllegalStateException::class.java) { copyQemuRuntimeData(assets(null), root) }
        assertEquals("The APK has no QEMU release provenance.", failure.message)
        assertEquals("old catalogue", catalogue.readText())
        assertEquals("old release", release.readText())
    }

    @Test fun theCopyNeedsNoStagedKeymaps() {
        val root = newRoot("qemu-release")
        copyQemuRuntimeData(assets("{}"), root)
        assertEquals("{}", File(root, "release.json").readText())
        assertEquals(false, File(root, "keymaps").exists())
    }

    @Test fun symlinkedRuntimeDirectoryLeavesOutsideFileUntouched() {
        val cache = InstrumentationRegistry.getInstrumentation().targetContext.cacheDir
        val outside = File(cache, "outside-qemu-${System.nanoTime()}").apply { mkdirs() }
        val untouched = File(outside, "release.json").apply { writeText("outside file") }
        val root = File(cache, "linked-qemu-${System.nanoTime()}")
        Files.createSymbolicLink(root.toPath(), outside.toPath())
        val failure = assertThrows(IllegalStateException::class.java) { copyQemuRuntimeData(assets("{}"), root) }
        assertEquals("The QEMU runtime directory must not be a symbolic link.", failure.message)
        assertEquals("outside file", untouched.readText())
    }
}
