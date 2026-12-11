package fans.irix.origami

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Rect
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.PixelCopy
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import uniffi.origami_ffi.*

class HardwareGuestTest {
    @Test fun irisIndyPresentsGuestPixels() = checkGuest("iris", "indy", "ip24prom.bin", "indy.chd")

    @Test fun qemuOctane2PresentsGuestPixels() = checkGuest("qemu", "octane2", "ip30prom.bin", "octane.chd")

    private fun checkGuest(engine: String, product: String, promName: String, diskName: String) {
        val args = InstrumentationRegistry.getArguments()
        assumeTrue(args.getString("privateGuestDisplay") == product)
        val copyMode = args.getString("privateGuestDisplayCopy") == "true"
        val managedMedia = args.getString("privateGuestManagedMedia") == "true"
        val startSeconds = args.seconds("privateGuestStartSeconds", 120uL)
        val serialSeconds = args.seconds("privateGuestSerialSeconds", 180uL)
        val displaySeconds = args.seconds("privateGuestDisplaySeconds", 120uL)
        if (!copyMode) assertTrue("JNI omitted the hardware renderer", NativeDisplay.hardwareRendererBuilt())

        val context = ApplicationProvider.getApplicationContext<Context>()
        val fixture = File(context.filesDir, "fixture")
        val prom = File(fixture, promName)
        val disk = File(fixture, diskName)
        assertTrue("PROM fixture missing: $promName", prom.isFile)
        assertTrue("disk fixture missing: $diskName", disk.isFile)
        val root = File(context.filesDir, "display-$product-${System.nanoTime()}")
        val data = File(context.filesDir, "qemu")
        val digest = copyQemuRuntimeData(context.assets, data)

        OrigamiCore.openAndroid(
            root.absolutePath, context.applicationInfo.nativeLibraryDir,
            data.absolutePath, digest, context.cacheDir.absolutePath, null,
        ).use { core ->
            try {
                core.setAndroidCopyMode(copyMode)
                core.setAndroidMemoryInfo(androidHostMemory(context))
                val offering = core.catalogue().first {
                    it.engine == engine && it.id == "$product.1" && it.hasDisplay
                }
                val request = OrigamiCreateRequest(
                    "Display $product", offering.id, null, null,
                    prom.absolutePath, null, engine,
                    OrigamiSystemDisk.Image(disk.absolutePath, managedMedia, true), null,
                )
                val operation = if (managedMedia) {
                    core.checkAndroidMedia(disk.absolutePath, prom.absolutePath, offering.id, engine)
                    core.createAndroidMachine(request)
                } else {
                    core.createMachine(request)
                }
                val key = operation.use { create ->
                    assertEquals("create $product", OrigamiOperationState.Succeeded, create.wait(startSeconds * 1000u))
                    requireNotNull(create.resultMachine())
                }
                core.openMachine(key).use { machine ->
                    machine.setNetwork(OrigamiNetworkMode.NONE, "", null, null)
                    ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                        val started = machine.start().use { it.wait(startSeconds * 1000u) }
                        assertEquals("start $product: ${machine.view()}", OrigamiOperationState.Succeeded, started)
                        try {
                            assertTrue(
                                "the running guest did not expose an in-app frame source",
                                machine.androidDisplayCounters() != null,
                            )
                            verifyFrames(scenario, machine, copyMode, displaySeconds)
                            awaitSerialLogin(machine, serialSeconds)
                        } finally {
                            val stopped = machine.stop(OrigamiStopKind.FORCE).use { it.wait(30_000uL) }
                            assertEquals("stop $product", OrigamiOperationState.Succeeded, stopped)
                        }
                    }
                }
            } finally {
                core.shutdown()
            }
        }
    }

    private fun verifyFrames(
        scenario: ActivityScenario<MainActivity>,
        machine: OrigamiMachine,
        copyMode: Boolean,
        seconds: ULong,
    ) {
        val handle = machine.framePlaneHandle().toLong()
        assertTrue("no frame plane", handle != 0L)
        try {
            val deadline = deadline(seconds)
            val attached = CountDownLatch(1)
            val frames = AtomicInteger()
            val error = AtomicInteger()
            var surfaceReady = false
            lateinit var surface: FrameSurface
            scenario.onActivity { activity ->
                surface = FrameSurface(
                    activity, handle, copyMode,
                    onPresented = { frames.incrementAndGet() },
                    onError = { error.set(it) },
                ) { ok ->
                    surfaceReady = ok
                    attached.countDown()
                }
                activity.setContentView(surface)
            }
            val remaining = (deadline - System.nanoTime()).coerceAtLeast(0)
            assertTrue("display attachment timed out", attached.await(remaining, TimeUnit.NANOSECONDS))
            assertTrue("display renderer could not attach", surfaceReady)

            var first: IntArray? = null
            var second: IntArray? = null
            var capturedFrame = 0
            while (System.nanoTime() < deadline && second == null) {
                assertEquals("presentation failed", 0, error.get())
                val frame = frames.get()
                if (frame == capturedFrame) {
                    Thread.sleep(50)
                    continue
                }
                val head = machine.view().heads.firstOrNull { it.index == 0u && it.active }
                if (head == null || head.width == 0u || head.height == 0u) {
                    Thread.sleep(50)
                    continue
                }
                val pixels = captureGuestPixels(surface, head) ?: continue
                capturedFrame = frame
                if (pixels.all { it == pixels[0] }) continue
                val prior = first
                if (prior == null) first = pixels else if (!prior.contentEquals(pixels)) second = pixels
            }
            val counters = requireNotNull(machine.androidDisplayCounters())
            Log.i("OrigamiGuestDisplay", "mode=${if (copyMode) "copy" else "hardware"} " +
                "presented=${frames.get()} first=${first?.contentHashCode()} second=${second?.contentHashCode()} $counters")
            assertTrue("two distinct guest pictures were not presented", second != null && frames.get() >= 2)
            assertTrue("no display lines received", counters.lines > 0uL)
            if (copyMode) {
                assertEquals("copy control imported scanlines", 0uL, counters.importedLines)
                assertTrue("copy control did not copy pixel bytes", counters.copiedBytes > 0uL)
            } else {
                assertTrue("no imported scanlines", counters.importedLines > 0uL)
                assertEquals("viewer CPU-copied pixel bytes", 0uL, counters.copiedBytes)
            }
        } finally {
            try {
                scenario.onActivity { it.setContentView(android.view.View(it)) }
            } finally {
                NativeDisplay.releaseMachine(handle)
            }
        }
    }

    private fun captureGuestPixels(surface: FrameSurface, head: OrigamiHeadView): IntArray? {
        val bounds = surface.holder.surfaceFrame
        val fit = minOf(bounds.width().toDouble() / head.width.toDouble(), bounds.height().toDouble() / head.height.toDouble())
        val scale = if (fit >= 1) kotlin.math.floor(fit) else fit
        val halfWidth = (head.width.toDouble() * scale * 0.375).toInt()
        val halfHeight = (head.height.toDouble() * scale * 0.375).toInt()
        if (halfWidth == 0 || halfHeight == 0) return null
        val x = bounds.width() / 2
        val y = bounds.height() / 2
        val crop = Rect(x - halfWidth, y - halfHeight, x + halfWidth, y + halfHeight)
        val bitmap = Bitmap.createBitmap(96, 96, Bitmap.Config.ARGB_8888)
        try {
            val done = CountDownLatch(1)
            var status = -1
            PixelCopy.request(surface, crop, bitmap, { status = it; done.countDown() }, Handler(Looper.getMainLooper()))
            assertTrue("PixelCopy timed out", done.await(3, TimeUnit.SECONDS))
            if (status == PixelCopy.ERROR_SOURCE_NO_DATA) return null
            assertEquals("PixelCopy", PixelCopy.SUCCESS, status)
            val pixels = IntArray(bitmap.width * bitmap.height)
            bitmap.getPixels(pixels, 0, bitmap.width, 0, 0, bitmap.width, bitmap.height)
            for (index in pixels.indices) pixels[index] = pixels[index] and 0x00ffffff
            return pixels
        } finally {
            bitmap.recycle()
        }
    }

    private fun awaitSerialLogin(machine: OrigamiMachine, seconds: ULong) {
        val deadline = deadline(seconds)
        var offset = 0uL
        val tail = StringBuilder()
        while (System.nanoTime() < deadline) {
            val chunk = machine.consoleRead(offset, 65536u)
            offset = chunk.next
            tail.append(chunk.bytes.toString(Charsets.UTF_8))
            if (tail.contains("login:", ignoreCase = true)) return
            if (tail.length > 4096) tail.delete(0, tail.length - 4096)
            Thread.sleep(250)
        }
        throw AssertionError("serial login not reached: $tail")
    }

    private fun Bundle.seconds(key: String, default: ULong): ULong =
        getString(key)?.toULong()?.also { require(it in 1uL..1800uL) { "$key must be 1 to 1800 seconds" } }
            ?: default

    private fun deadline(seconds: ULong): Long = System.nanoTime() + TimeUnit.SECONDS.toNanos(seconds.toLong())
}
