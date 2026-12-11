package fans.irix.origami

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
    // The copy remembers the first digest it saw, so each test starts without one.
    @Before @After fun forgetDigest() = forgetReleaseDigestForTest()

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
        val digest = copyQemuRuntimeData(assets("{}"), root)
        assertEquals(false, catalogue.exists())
        assertEquals("{}", release.readText())
        assertEquals(sha256("{}"), digest)
    }

    @Test fun mismatchedProvenanceLeavesPreviousRuntimeFilesUntouched() {
        val root = newRoot("qemu-mismatch").apply { mkdirs() }
        val catalogue = File(root, "sgi-machines.json").apply { writeText("old catalogue") }
        val release = File(root, "release.json").apply { writeText("old release") }
        copyQemuRuntimeData(assets("[]"), newRoot("qemu-first").apply { mkdirs() })
        val failure = assertThrows(RuntimeAssetsException::class.java) { copyQemuRuntimeData(assets("{}"), root) }
        assertEquals(RuntimeAssetsProblem.PROVENANCE_CHANGED, failure.problem)
        assertEquals("old catalogue", catalogue.readText())
        assertEquals("old release", release.readText())
    }

    @Test fun missingProvenanceLeavesPreviousRuntimeFilesUntouched() {
        val root = newRoot("qemu-missing").apply { mkdirs() }
        val catalogue = File(root, "sgi-machines.json").apply { writeText("old catalogue") }
        val release = File(root, "release.json").apply { writeText("old release") }
        val failure = assertThrows(RuntimeAssetsException::class.java) { copyQemuRuntimeData(assets(null), root) }
        assertEquals(RuntimeAssetsProblem.NO_PROVENANCE, failure.problem)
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
        val failure = assertThrows(RuntimeAssetsException::class.java) { copyQemuRuntimeData(assets("{}"), root) }
        assertEquals(RuntimeAssetsProblem.DIRECTORY_IS_A_LINK, failure.problem)
        assertEquals("outside file", untouched.readText())
    }
}
