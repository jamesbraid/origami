package fans.irix.origami

import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.fail
import org.junit.Assume.assumeTrue
import org.junit.Test

internal object SpawnBench {
    // The test APK's own library directory: this library is not in the app under test.
    init {
        val dir = InstrumentationRegistry.getInstrumentation().context.applicationInfo.nativeLibraryDir
        System.load("$dir/libspawnbench.so")
    }
    external fun startBusy(threads: Int)
    external fun stopBusy()
    external fun started(): Int
    external fun spawnTrue(count: Int): Int
    external fun failedWith(): Int
}

/** A fork from translated arm64 code can hang on a translator lock; needs libspawnbench.so (spawn-bench.sh). */
class SpawnBenchTest {
    /** This process's children as the kernel shows them: one that never exec'd still has this process's name. */
    private fun children(): String {
        val me = android.os.Process.myPid()
        return File("/proc").listFiles().orEmpty().filter { it.name.all(Char::isDigit) }.mapNotNull { dir ->
            val stat = runCatching { File(dir, "stat").readText() }.getOrNull() ?: return@mapNotNull null
            val after = stat.substringAfterLast(") ").split(" ")
            if (after.getOrNull(1)?.toIntOrNull() != me) return@mapNotNull null
            val wchan = runCatching { File(dir, "wchan").readText() }.getOrDefault("?")
            "pid ${dir.name} ${stat.substringAfter("(").substringBeforeLast(")")} state ${after[0]} wchan $wchan"
        }.joinToString("; ")
    }

    @Test fun everyChildStartsWhileColdCodeRunsOnBusyThreads() {
        val args = InstrumentationRegistry.getArguments()
        assumeTrue(args.getString("spawnBench") == "true")
        val starts = args.getString("spawnBenchStarts")?.toInt() ?: 30
        val bound = args.getString("spawnBenchSeconds")?.toLong() ?: 15L
        // The product's spawn path is the service, which comes up with the core.
        SpawnService.ensure(File(InstrumentationRegistry.getInstrumentation().targetContext.cacheDir, "s"))
        SpawnBench.startBusy(4)
        val worker = Executors.newSingleThreadExecutor { Thread(it, "spawn-bench").apply { isDaemon = true } }
        try {
            val result = worker.submit<Int> { SpawnBench.spawnTrue(starts) }
            var seen = 0
            var since = System.nanoTime()
            while (!result.isDone) {
                Thread.sleep(50)
                val now = SpawnBench.started()
                if (now != seen) { seen = now; since = System.nanoTime() }
                if (System.nanoTime() - since > TimeUnit.SECONDS.toNanos(bound)) {
                    fail("start ${seen + 1} of $starts did not exec within $bound s ($seen exec'd before it); children: ${children()}")
                }
            }
            // Negative: -1 a start failed, -2 true failed, -3 it did not end; failedWith has the code behind it.
            assertEquals("every start exec'd and /system/bin/true ended (os error ${SpawnBench.failedWith()})", starts, result.get())
        } finally {
            worker.shutdownNow()
        }
    }
}
