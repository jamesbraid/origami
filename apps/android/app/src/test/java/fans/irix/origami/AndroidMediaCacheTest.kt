package fans.irix.origami

import java.io.File
import java.nio.file.Files
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

class AndroidMediaCacheTest {
    @Test fun movesDownloadsAndTheirPartialsWithoutMovingSockets() {
        withRoots { cache, storage ->
            val legacyMedia = File(cache, "media").apply { mkdir() }
            val partial = File(legacyMedia, "disk.chd.part").apply { writeText("download bytes") }
            val socketRoot = File(cache, "s").apply { mkdir() }
            File(socketRoot, "marker").writeText("socket directory")

            val current = androidMediaCache(cache, storage)

            assertEquals(File(storage, "media"), current)
            assertEquals("download bytes", File(current, partial.name).readText())
            assertFalse(legacyMedia.exists())
            assertEquals("socket directory", File(socketRoot, "marker").readText())
            assertEquals(current, androidMediaCache(cache, storage))
        }
    }

    @Test fun preservesAnExistingPersistentCache() {
        withRoots { cache, storage ->
            val legacy = File(cache, "media").apply { mkdir() }
            val current = File(storage, "media").apply { mkdir() }
            File(legacy, "disk.chd").writeText("old")
            File(current, "disk.chd").writeText("new")

            assertEquals(current, androidMediaCache(cache, storage))
            assertEquals("new", File(current, "disk.chd").readText())
            assertEquals("old", File(legacy, "disk.chd").readText())
        }
    }

    private fun withRoots(test: (File, File) -> Unit) {
        val build = File("build").apply { mkdirs() }
        val root = Files.createTempDirectory(build.toPath(), "media-cache-test-").toFile()
        try {
            test(File(root, "cache").apply { mkdir() }, File(root, "no_backup").apply { mkdir() })
        } finally {
            root.deleteRecursively()
        }
    }
}
