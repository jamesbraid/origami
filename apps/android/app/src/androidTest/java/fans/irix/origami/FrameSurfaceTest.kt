package fans.irix.origami

import android.graphics.PixelFormat
import android.media.ImageReader
import android.view.Surface
import android.view.View
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.os.Handler
import android.os.HandlerThread
import android.view.InputDevice
import android.view.MotionEvent
import android.os.SystemClock
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import android.content.Context
import java.io.File
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.FutureTask
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import uniffi.origami_ffi.*

class FrameSurfaceTest {
    @Test fun attachesDestroysAndRecreatesSurface() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("fakeRenderer") == "true")
        val context = ApplicationProvider.getApplicationContext<Context>()
        val root = File(context.cacheDir, "surface-${System.nanoTime()}").apply { mkdirs() }
        val prom = File(root, "prom.bin").apply { writeBytes(ByteArray(16)) }
        val core = openAndroidCore(root.absolutePath, context.applicationInfo.nativeLibraryDir,
            root.absolutePath, "", context.cacheDir.absolutePath, null)
        try {
            val operation = core.createMachine(OrigamiCreateRequest("Display", "fake.1", null, null,
                prom.absolutePath, null, null, null, null))
            assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
            val machine = core.startMachine(requireNotNull(operation.resultMachine()))
            try {
                val handle = machine.framePlaneHandle().toLong()
                assertNotEquals(0L, handle)
                var workerStopped = true
                try {
                    ActivityScenario.launch<MainActivity>(MainActivity::class.java).use { scenario ->
                        val first = CountDownLatch(1)
                        val second = CountDownLatch(1)
                        val count = AtomicInteger()
                        val frames = AtomicInteger()
                        var firstAttached = false
                        var secondAttached = false
                        lateinit var surface: FrameSurface
                        scenario.onActivity { activity ->
                            surface = FrameSurface(activity, handle, onPresented = { frames.incrementAndGet() }) { attached ->
                                if (count.getAndIncrement() == 0) {
                                    firstAttached = attached
                                    first.countDown()
                                } else {
                                    secondAttached = attached
                                    second.countDown()
                                }
                            }
                            activity.setContentView(surface)
                        }
                        assertTrue("first surface timed out", first.await(10, TimeUnit.SECONDS))
                        assertTrue("native attach failed", firstAttached)
                        val initialDeadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
                        while (frames.get() == 0 && System.nanoTime() < initialDeadline) Thread.sleep(50)
                        assertTrue("initial frame was not presented", frames.get() > 0)
                        val baseline = frames.get()
                        core.javaClass.getMethod("fakeAdvanceFrame", String::class.java)
                            .invoke(core, requireNotNull(operation.resultMachine()))
                        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
                        while (frames.get() <= baseline && System.nanoTime() < deadline) Thread.sleep(50)
                        assertTrue("new fake frame was not presented", frames.get() > baseline)
                        lateinit var input: GuestInput
                        val beforeZoom = frames.get()
                        scenario.onActivity {
                            input = GuestInput(machine)
                            input.guestWidth = 8
                            input.guestHeight = 8
                            surface.guestInput = input
                            input.attach(surface)
                            surface.pictureCommand(PictureCommand.DOUBLE_SIZE)
                        }
                        val zoomDeadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
                        val zoomVisible = AtomicBoolean()
                        while (!zoomVisible.get() && System.nanoTime() < zoomDeadline) {
                            scenario.onActivity { zoomVisible.set(frames.get() > beforeZoom && surface.picturePoint(0f, 0f) == null &&
                                    surface.picturePoint(surface.width / 2f + 5f, surface.height / 2f)?.first == 6) }
                            if (!zoomVisible.get()) Thread.sleep(50)
                        }
                        assertTrue("zoomed frame was not presented", zoomVisible.get())
                        scenario.onActivity {
                            assertEquals(4 to 4, surface.picturePoint(surface.width / 2f, surface.height / 2f))
                            assertEquals(null, surface.picturePoint(0f, 0f))
                        }
                        val pinchVisible = AtomicBoolean()
                        scenario.onActivity {
                            val cx = surface.width / 2f
                            val cy = surface.height / 2f
                            val downTime = SystemClock.uptimeMillis()
                            fun touch(action: Int, points: List<Pair<Float, Float>>, time: Long) {
                                val properties = points.indices.map { index -> MotionEvent.PointerProperties().apply {
                                    id = index
                                    toolType = MotionEvent.TOOL_TYPE_FINGER
                                } }.toTypedArray()
                                val coordinates = points.map { point -> MotionEvent.PointerCoords().apply {
                                    x = point.first
                                    y = point.second
                                    pressure = 1f
                                    size = 1f
                                } }.toTypedArray()
                                val event = MotionEvent.obtain(downTime, time, action, points.size, properties, coordinates,
                                    0, 0, 1f, 1f, 0, 0, InputDevice.SOURCE_TOUCHSCREEN, 0)
                                surface.dispatchTouchEvent(event)
                                event.recycle()
                            }
                            val start = listOf(cx - 20f to cy, cx + 20f to cy)
                            val spread = listOf(cx - 40f to cy, cx + 40f to cy)
                            touch(MotionEvent.ACTION_DOWN, start.take(1), downTime)
                            touch(MotionEvent.ACTION_POINTER_DOWN or (1 shl MotionEvent.ACTION_POINTER_INDEX_SHIFT), start, downTime + 1)
                            touch(MotionEvent.ACTION_MOVE, spread, downTime + 2)
                            touch(MotionEvent.ACTION_POINTER_UP or (1 shl MotionEvent.ACTION_POINTER_INDEX_SHIFT), spread, downTime + 3)
                            touch(MotionEvent.ACTION_UP, spread.take(1), downTime + 4)
                        }
                        val pinchDeadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
                        while (!pinchVisible.get() && System.nanoTime() < pinchDeadline) {
                            scenario.onActivity {
                                pinchVisible.set(surface.picturePoint(surface.width / 2f + 5f, surface.height / 2f)?.first == 5)
                            }
                            if (!pinchVisible.get()) Thread.sleep(50)
                        }
                        assertTrue("pinched frame was not presented", pinchVisible.get())
                        val resets = AtomicInteger()
                        scenario.onActivity {
                            input.onInputFocusLost = { resets.incrementAndGet() }
                            assertTrue(input.releaseAllKeys())
                            assertEquals(1, resets.get())
                        }
                        val released = CountDownLatch(1)
                        scenario.onActivity { input.detach { released.countDown() } }
                        assertTrue("guest input detach timed out", released.await(10, TimeUnit.SECONDS))
                        val resetsAfterDetach = resets.get()
                        scenario.onActivity { assertFalse(input.releaseAllKeys()) }
                        assertEquals(resetsAfterDetach, resets.get())
                        scenario.onActivity { activity -> activity.setContentView(View(activity)) }
                        scenario.onActivity { activity -> activity.setContentView(surface) }
                        assertTrue("second surface timed out", second.await(10, TimeUnit.SECONDS))
                        assertTrue("native reattach failed", secondAttached)
                        scenario.onActivity { activity -> activity.setContentView(View(activity)) }
                        val ready = CountDownLatch(1)
                        lateinit var probe: SurfaceView
                        scenario.onActivity { activity ->
                            probe = SurfaceView(activity)
                            probe.holder.addCallback(object : SurfaceHolder.Callback {
                                override fun surfaceCreated(holder: SurfaceHolder) = Unit
                                override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
                                    if (width > 0 && height > 0) ready.countDown()
                                }
                                override fun surfaceDestroyed(holder: SurfaceHolder) = Unit
                            })
                            activity.setContentView(probe)
                        }
                        assertTrue("probe surface timed out", ready.await(10, TimeUnit.SECONDS))
                        val thread = HandlerThread("surface-backend-test").apply { isDaemon = true; start() }
                        val worker = Handler(thread.looper)
                        fun <T> onWorker(block: () -> T): T {
                            val task = FutureTask(block)
                            worker.post(task)
                            return task.get(10, TimeUnit.SECONDS)
                        }
                        try {
                            core.javaClass.getMethod("fakeAdvanceFrame", String::class.java)
                                .invoke(core, requireNotNull(operation.resultMachine()))
                            val copy = onWorker {
                                NativeDisplay.attach(handle, 0, probe.holder.surface, probe.width, probe.height, 1.0)
                            }
                            assertNotEquals("a second view could not attach", 0L, copy)
                            try {
                                var status = 0
                                repeat(20) {
                                    if (status != 1) {
                                        status = onWorker { NativeDisplay.present(copy) }
                                        if (status != 1) Thread.sleep(16)
                                    }
                                }
                                assertEquals("a second view did not present the fake frame", 1, status)
                            } finally {
                                onWorker { NativeDisplay.detach(copy) }
                            }
                        } finally {
                            thread.quitSafely()
                            thread.join(5_000)
                            workerStopped = !thread.isAlive
                            assertTrue("display test worker did not stop", workerStopped)
                        }
                        scenario.onActivity { activity -> activity.setContentView(View(activity)) }
                    }
                } finally {
                    if (workerStopped) NativeDisplay.releaseMachine(handle)
                }
            } finally {
                machine.close()
            }
        } finally {
            core.shutdown()
            core.close()
        }
    }

    /** The start-screen cube and a guest view draw on one GPU device while the view is remade and resized. */
    @Test fun cubeAndGuestViewDrawTogetherWithoutAFailure() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("fakeRenderer") == "true")
        val context = ApplicationProvider.getApplicationContext<Context>()
        val root = File(context.cacheDir, "surface-${System.nanoTime()}").apply { mkdirs() }
        val prom = File(root, "prom.bin").apply { writeBytes(ByteArray(16)) }
        val core = openAndroidCore(root.absolutePath, context.applicationInfo.nativeLibraryDir,
            root.absolutePath, "", context.cacheDir.absolutePath, null)
        try {
            val operation = core.createMachine(OrigamiCreateRequest("Display", "fake.1", null, null,
                prom.absolutePath, null, null, null, null))
            assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
            val machine = core.startMachine(requireNotNull(operation.resultMachine()))
            try {
                val handle = machine.framePlaneHandle().toLong()
                core.javaClass.getMethod("fakeAdvanceFrame", String::class.java)
                    .invoke(core, requireNotNull(operation.resultMachine()))
                // Each surface needs a consumer, or a swapchain waits for a buffer nobody frees.
                val sink = HandlerThread("surface-sink").apply { isDaemon = true; start() }
                fun reader() = ImageReader.newInstance(320, 240, PixelFormat.RGBA_8888, 12).apply {
                    setOnImageAvailableListener({ runCatching { it.acquireLatestImage()?.close() } }, Handler(sink.looper))
                }
                val cubeReader = reader()
                val viewReader = reader()
                val cubeSurface = cubeReader.surface
                val viewSurface = viewReader.surface
                val failures = ConcurrentLinkedQueue<String>()
                val done = AtomicBoolean()
                val cube = thread(name = "origami-cube-test") {
                    val cube = NativeCube.attach(cubeSurface, 320, 240, 1.0, -1)
                    if (cube == 0L) { failures.add("the cube did not attach"); return@thread }
                    try {
                        while (!done.get() && failures.isEmpty()) {
                            val status = NativeCube.present(cube)
                            if (status < 0) failures.add("cube present: status $status")
                        }
                    } finally {
                        NativeCube.detach(cube)
                    }
                }
                try {
                    repeat(150) { round ->
                        if (failures.isNotEmpty()) return@repeat
                        val view = NativeDisplay.attach(handle, 0, viewSurface, 320, 240, 1.0)
                        if (view == 0L) { failures.add("round $round: the view did not attach"); return@repeat }
                        try {
                            repeat(3) { step ->
                                val present = NativeDisplay.present(view)
                                if (present < 0) failures.add("round $round: present status $present")
                                val resize = NativeDisplay.resize(view, 200 + 40 * step, 150 + 30 * step)
                                if (resize < 0) failures.add("round $round: resize status $resize")
                            }
                        } finally {
                            NativeDisplay.detach(view)
                        }
                    }
                } finally {
                    done.set(true)
                    cube.join(10_000)
                    assertFalse("the cube thread did not stop", cube.isAlive)
                    NativeDisplay.releaseMachine(handle)
                    cubeReader.close()
                    viewReader.close()
                    sink.quitSafely()
                }
                assertTrue(failures.joinToString("\n"), failures.isEmpty())
            } finally {
                machine.close()
            }
        } finally {
            core.shutdown()
            core.close()
        }
    }
}
