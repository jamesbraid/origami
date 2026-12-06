package fans.irix.origami

import android.view.Surface
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.unit.dp
import androidx.compose.ui.test.junit4.createComposeRule
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

class NativeCubeSurfaceTest {
    @get:Rule val compose = createComposeRule()

    private class BlockingRenderer : CubeRenderer {
        val attaches = AtomicInteger()
        val detaches = AtomicInteger()
        val scenes = ConcurrentLinkedQueue<Int>()
        val firstPresent = CountDownLatch(1)
        val releaseFirst = CountDownLatch(1)

        override fun attach(surface: Surface, width: Int, height: Int, density: Double, chassis: Int) = 0L
        override fun attachAbout(surface: Surface, width: Int, height: Int, density: Double, scene: Int): Long {
            scenes.add(scene)
            return attaches.incrementAndGet().toLong()
        }
        override fun resize(handle: Long, width: Int, height: Int, density: Double) = 0
        override fun present(handle: Long): Int {
            if (handle == 1L) {
                firstPresent.countDown()
                releaseFirst.await(10, TimeUnit.SECONDS)
            }
            return 1
        }
        override fun selectScene(handle: Long, scene: Int) = 0
        override fun detach(handle: Long) { detaches.incrementAndGet() }
    }

    private class Renderer(private val succeeds: Boolean = true) : CubeRenderer {
        val presents = AtomicInteger()
        val detaches = AtomicInteger()
        val studioAttaches = AtomicInteger()
        val aboutAttaches = AtomicInteger()
        val aboutScene = AtomicInteger(-1)
        val sceneSelections = AtomicInteger()
        override fun attach(surface: Surface, width: Int, height: Int, density: Double, chassis: Int): Long {
            studioAttaches.incrementAndGet()
            return if (succeeds) 1L else 0L
        }
        override fun attachAbout(surface: Surface, width: Int, height: Int, density: Double, scene: Int): Long {
            aboutAttaches.incrementAndGet()
            aboutScene.set(scene)
            return if (succeeds) 1L else 0L
        }
        override fun resize(handle: Long, width: Int, height: Int, density: Double) = 0
        override fun present(handle: Long): Int {
            presents.incrementAndGet()
            return if (aboutAttaches.get() == 0) 2 else 1
        }
        override fun selectScene(handle: Long, scene: Int): Int {
            sceneSelections.incrementAndGet()
            aboutScene.set(scene)
            return 0
        }
        override fun detach(handle: Long) { detaches.incrementAndGet() }
    }

    @Test fun aboutSceneSelectionUsesTheSameSurfaceAndKeepsTheLatestScene() {
        val visible = mutableStateOf(true)
        val renderer = Renderer()
        val surface = AtomicReference<NativeCubeSurface?>()
        compose.setContent {
            if (visible.value) AndroidView(
                factory = {
                    NativeCubeSurface(it, -1, {}, {}, { renderer }, { true }, initialScene = 2).also {
                        surface.set(it)
                        it.selectScene(3)
                    }
                },
                modifier = Modifier.fillMaxSize(),
            )
        }
        compose.waitUntil(10_000) { renderer.presents.get() > 0 }
        assertEquals(0, renderer.studioAttaches.get())
        assertEquals(1, renderer.aboutAttaches.get())
        assertEquals(3, renderer.aboutScene.get())
        assertEquals(0, renderer.detaches.get())

        val before = renderer.presents.get()
        surface.get()!!.selectScene(4)
        compose.waitUntil(10_000) { renderer.presents.get() > before && renderer.sceneSelections.get() == 1 }
        assertEquals(4, renderer.aboutScene.get())
        assertEquals(1, renderer.aboutAttaches.get())
        assertEquals(0, renderer.detaches.get())

        compose.runOnIdle { visible.value = false }
        compose.waitUntil(10_000) { renderer.detaches.get() == 1 }
    }

    @Test fun aboutSceneSelectedWhileSurfaceIsZeroSizedIsUsedAfterResize() {
        val size = mutableStateOf(0.dp)
        val renderer = Renderer()
        compose.setContent {
            AndroidView(
                factory = {
                    NativeCubeSurface(it, -1, {}, {}, { renderer }, { true }, initialScene = 2).also {
                        it.selectScene(7)
                    }
                },
                modifier = Modifier.size(size.value),
            )
        }
        compose.runOnIdle { size.value = 96.dp }
        compose.waitUntil(10_000) { renderer.presents.get() > 0 }
        assertEquals(7, renderer.aboutScene.get())
        assertEquals(1, renderer.aboutAttaches.get())
    }

    @Test fun selectedSceneSurvivesBlockedSurfaceDestructionAndRecreation() {
        val firstVisible = mutableStateOf(true)
        val secondVisible = mutableStateOf(false)
        val renderer = BlockingRenderer()
        val firstSurface = AtomicReference<NativeCubeSurface?>()
        val failures = AtomicInteger()
        try {
            compose.setContent {
                Box(Modifier.fillMaxSize()) {
                    if (firstVisible.value) AndroidView(
                        factory = {
                            NativeCubeSurface(
                                it, -1, {}, { failures.incrementAndGet() }, { renderer }, { true },
                                initialScene = 2,
                            ).also { surface -> firstSurface.set(surface) }
                        },
                        modifier = Modifier.fillMaxSize(),
                    )
                    if (secondVisible.value) AndroidView(
                        factory = {
                            NativeCubeSurface(
                                it, -1, {}, { failures.incrementAndGet() }, { renderer }, { true },
                                initialScene = 7,
                            )
                        },
                        modifier = Modifier.fillMaxSize(),
                    )
                }
            }
            assertTrue(renderer.firstPresent.await(10, TimeUnit.SECONDS))
            firstSurface.get()!!.selectScene(7)
            compose.runOnIdle {
                firstVisible.value = false
                secondVisible.value = true
            }
            compose.waitForIdle()
            assertEquals(0, failures.get())
        } finally {
            renderer.releaseFirst.countDown()
        }
        compose.waitUntil(10_000) { renderer.attaches.get() == 2 && renderer.scenes.last() == 7 }
        assertEquals(0, failures.get())
        compose.runOnIdle { secondVisible.value = false }
        compose.waitUntil(10_000) { renderer.detaches.get() == 2 }
    }

    @Test fun removingSurfaceStopsFramesAndDetaches() {
        val visible = mutableStateOf(true)
        val renderer = Renderer()
        compose.setContent {
            if (visible.value) AndroidView(
                factory = { NativeCubeSurface(it, -1, {}, {}, { renderer }, { true }) },
                modifier = Modifier.fillMaxSize(),
            )
        }
        compose.waitUntil(10_000) { renderer.presents.get() > 0 }
        compose.runOnIdle { visible.value = false }
        compose.waitUntil(10_000) { renderer.detaches.get() == 1 }
        val stopped = renderer.presents.get()
        Thread.sleep(150)
        assertEquals(stopped, renderer.presents.get())
        assertEquals(1, renderer.detaches.get())
    }

    @Test fun closingOneViewKeepsTheOtherRendering() {
        val firstVisible = mutableStateOf(true)
        val secondVisible = mutableStateOf(true)
        val first = Renderer()
        val second = Renderer()
        compose.setContent {
            Row(Modifier.fillMaxSize()) {
                if (firstVisible.value) AndroidView(
                    factory = { NativeCubeSurface(it, -1, {}, {}, { first }, { true }) },
                    modifier = Modifier.weight(1f),
                )
                if (secondVisible.value) AndroidView(
                    factory = { NativeCubeSurface(it, -1, {}, {}, { second }, { true }) },
                    modifier = Modifier.weight(1f),
                )
            }
        }
        compose.waitUntil(10_000) { first.presents.get() > 0 && second.presents.get() > 0 }
        compose.runOnIdle { firstVisible.value = false }
        compose.waitUntil(10_000) { first.detaches.get() == 1 }
        val before = second.presents.get()
        compose.waitUntil(10_000) { second.presents.get() > before }
        assertEquals(0, second.detaches.get())
        compose.runOnIdle { secondVisible.value = false }
        compose.waitUntil(10_000) { second.detaches.get() == 1 }
    }

    @Test fun blockedPresentationKeepsTheSurfaceAliveUntilRelease() {
        val visible = mutableStateOf(true)
        val release = CountDownLatch(1)
        val entered = CountDownLatch(1)
        val detached = AtomicInteger()
        val failures = AtomicInteger()
        val renderer = object : CubeRenderer {
            override fun attach(surface: Surface, width: Int, height: Int, density: Double, chassis: Int) = 1L
            override fun attachAbout(surface: Surface, width: Int, height: Int, density: Double, scene: Int) = 1L
            override fun resize(handle: Long, width: Int, height: Int, density: Double) = 0
            override fun present(handle: Long): Int {
                entered.countDown()
                release.await(10, TimeUnit.SECONDS)
                return 1
            }
            override fun selectScene(handle: Long, scene: Int) = 0
            override fun detach(handle: Long) { detached.incrementAndGet() }
        }
        try {
            compose.setContent {
                if (visible.value) AndroidView(
                    factory = { NativeCubeSurface(it, -1, {}, { failures.incrementAndGet() }, { renderer }, { true }) },
                    modifier = Modifier.fillMaxSize(),
                )
            }
            assertEquals(true, entered.await(10, TimeUnit.SECONDS))
            compose.runOnIdle { visible.value = false }
            compose.waitForIdle()
            assertEquals(0, detached.get())
            release.countDown()
            compose.waitUntil(10_000) { detached.get() == 1 }
        } finally {
            release.countDown()
        }
        assertEquals(0, failures.get())
    }

    @Test fun failedAttachReportsFallbackWithoutDetachingAHandle() {
        val visible = mutableStateOf(true)
        val failures = AtomicInteger()
        val renderer = Renderer(succeeds = false)
        compose.setContent {
            if (visible.value) AndroidView(
                factory = { NativeCubeSurface(it, -1, {}, { failures.incrementAndGet() }, { renderer }, { true }) },
                modifier = Modifier.fillMaxSize(),
            )
        }
        compose.waitUntil(10_000) { failures.get() > 0 }
        compose.runOnIdle { visible.value = false }
        compose.waitForIdle()
        assertEquals(0, renderer.detaches.get())
        assertEquals(0, renderer.presents.get())
    }
}
