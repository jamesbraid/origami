package fans.irix.origami

import android.animation.ValueAnimator
import android.content.Context
import android.database.ContentObserver
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.SystemClock
import android.graphics.SurfaceTexture
import android.provider.Settings
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.Surface
import android.view.TextureView
import android.view.View
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner

internal interface CubeRenderer {
    fun attach(surface: Surface, width: Int, height: Int, density: Double, chassis: Int): Long
    fun attachAbout(surface: Surface, width: Int, height: Int, density: Double, scene: Int): Long
    fun resize(handle: Long, width: Int, height: Int, density: Double): Int
    fun present(handle: Long): Int
    fun selectScene(handle: Long, scene: Int): Int
    fun detach(handle: Long)
}

internal object NativeCube : CubeRenderer {
    init { System.loadLibrary("origami_ffi") }
    private external fun attachSurface(surface: Surface, width: Int, height: Int, density: Double): Long
    private external fun useStudio(handle: Long, chassis: Int): Int
    private external fun useScene(handle: Long, scene: Int): Int
    external override fun resize(handle: Long, width: Int, height: Int, density: Double): Int
    external override fun present(handle: Long): Int
    external override fun detach(handle: Long)
    external fun sceneForTime(hour: Int, minute: Int): Int

    override fun attach(surface: Surface, width: Int, height: Int, density: Double, chassis: Int): Long =
        attachSurface(surface, width, height, density).takeIf { it != 0L }?.let { cube ->
            if (useStudio(cube, chassis) == 0) cube else { detach(cube); 0L }
        } ?: 0L

    override fun attachAbout(surface: Surface, width: Int, height: Int, density: Double, scene: Int): Long =
        if (scene < 0) 0L else attachSurface(surface, width, height, density).takeIf { it != 0L }?.let { cube ->
            if (useScene(cube, scene) == 0) cube else { detach(cube); 0L }
        } ?: 0L

    override fun selectScene(handle: Long, scene: Int): Int = if (scene < 0) -2 else useScene(handle, scene)
}

private object CubeThread {
    private var users = 0
    private var retiring = 0
    private var thread: HandlerThread? = null

    @Synchronized fun acquire(): HandlerThread? {
        if (users >= 2) return null
        val current = thread ?: HandlerThread("origami-cube").also { it.start(); thread = it }
        users++
        return current
    }

    @Synchronized fun beginClose() { retiring++ }

    @Synchronized fun release() {
        users--
        retiring--
        if (users == 0) {
            thread?.quitSafely()
            thread = null
        }
    }
}

internal class NativeCubeSurface(
    context: Context,
    private val chassis: Int,
    private val onPresented: () -> Unit,
    private val onFailure: () -> Unit,
    private val renderer: () -> CubeRenderer = { NativeCube },
    private val animationsEnabled: () -> Boolean = { ValueAnimator.areAnimatorsEnabled() },
    private val initialScene: Int? = null,
    private val onSurfaceReady: () -> Unit = {},
    private val onShiftClick: (() -> Unit)? = null,
) : TextureView(context), TextureView.SurfaceTextureListener {
    private val main = Handler(Looper.getMainLooper())
    private var session: CubeSession? = null
    @Volatile private var currentScene = initialScene

    init {
        surfaceTextureListener = this
        isClickable = onShiftClick != null
        if (onShiftClick != null) importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (onShiftClick != null && event.metaState and KeyEvent.META_SHIFT_ON != 0 &&
            event.isFromSource(InputDevice.SOURCE_MOUSE)
        ) {
            if (event.actionMasked == MotionEvent.ACTION_UP) onShiftClick.invoke()
            return true
        }
        return super.onTouchEvent(event)
    }

    override fun onSurfaceTextureAvailable(texture: SurfaceTexture, width: Int, height: Int) {
        onSurfaceReady()
        val thread = CubeThread.acquire()
        if (thread == null) {
            onFailure()
            return
        }
        val surface = runCatching { Surface(texture) }.getOrNull()
        if (surface == null) {
            CubeThread.beginClose()
            CubeThread.release()
            onFailure()
            return
        }
        val current = CubeSession(texture, surface, thread, width, height)
        session = current
        current.start()
    }

    override fun onSurfaceTextureSizeChanged(texture: SurfaceTexture, width: Int, height: Int) {
        session?.resize(width, height)
    }

    override fun onSurfaceTextureDestroyed(texture: SurfaceTexture): Boolean {
        val current = session ?: return true
        session = null
        current.close()
        return false
    }

    override fun onSurfaceTextureUpdated(texture: SurfaceTexture) = Unit

    fun selectScene(scene: Int) {
        // About selects on the input and again when it recomposes with the new scene; the second is a no-op.
        if (scene == currentScene) return
        currentScene = scene
        session?.selectScene(scene)
    }

    private inner class CubeSession(
        private val texture: SurfaceTexture,
        private val surface: Surface,
        private val thread: HandlerThread,
        width: Int,
        height: Int,
    ) {
        private val worker = Handler(thread.looper)
        private val density = resources.displayMetrics.density.toDouble()
        @Volatile private var active = true
        @Volatile private var width = width
        @Volatile private var height = height
        private var handle = 0L
        private var backend: CubeRenderer? = null
        private var nextFrameAt = 0L
        private var reported = false
        private val frame = Runnable { draw() }
        private val change = Runnable { updateSurface() }

        fun start() { worker.post(change) }

        fun selectScene(scene: Int) { worker.post { selectSceneOnWorker(scene) } }

        private fun selectSceneOnWorker(scene: Int) {
            if (!active || handle == 0L) return
            val result = runCatching { backend!!.selectScene(handle, scene) }.getOrDefault(-1)
            if (result < 0) {
                fail()
            } else {
                requestDraw()
            }
        }

        fun resize(width: Int, height: Int) {
            this.width = width
            this.height = height
            worker.removeCallbacks(change)
            worker.post(change)
        }

        private fun updateSurface() {
            if (!active || width <= 0 || height <= 0) return
            val ok = runCatching {
                if (handle == 0L) {
                    val selected = renderer()
                    val scene = this@NativeCubeSurface.currentScene
                    val attached = if (scene == null) {
                        selected.attach(surface, width, height, density, chassis)
                    } else {
                        selected.attachAbout(surface, width, height, density, scene)
                    }
                    if (attached != 0L) {
                        backend = selected
                        handle = attached
                    }
                    attached != 0L
                } else {
                    backend!!.resize(handle, width, height, density) == 0
                }
            }.getOrDefault(false)
            if (!active) return
            if (!ok) fail() else requestDraw()
        }

        private fun requestDraw() {
            if (!active) return
            worker.removeCallbacks(frame)
            worker.postAtTime(frame, maxOf(SystemClock.uptimeMillis(), nextFrameAt))
        }

        private fun draw() {
            if (!active || handle == 0L || !animationsEnabled()) return
            val result = runCatching { backend!!.present(handle) }.getOrDefault(-1)
            if (!active) return
            if (result < 0) {
                fail()
                return
            }
            if (result in 1..2 && !reported) {
                reported = true
                main.post { if (active) onPresented() }
            }
            if (result == 2 || result == 3) {
                nextFrameAt = SystemClock.uptimeMillis() + 34
                requestDraw()
            }
        }

        private fun fail() { main.post { if (active) onFailure() } }

        fun close() {
            active = false
            CubeThread.beginClose()
            worker.removeCallbacks(change)
            worker.removeCallbacks(frame)
            worker.post {
                try {
                    if (handle != 0L) runCatching { backend?.detach(handle) }
                    surface.release()
                    texture.release()
                } finally {
                    CubeThread.release()
                }
            }
        }
    }
}

@Composable
internal fun rememberCubeSurfaceEnabled(): Boolean {
    val context = LocalContext.current
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    var started by remember(lifecycle) {
        mutableStateOf(lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED))
    }
    var animations by remember { mutableStateOf(ValueAnimator.areAnimatorsEnabled()) }
    DisposableEffect(lifecycle, context) {
        val observer = LifecycleEventObserver { _, _ ->
            started = lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
            animations = ValueAnimator.areAnimatorsEnabled()
        }
        val settings = object : ContentObserver(Handler(Looper.getMainLooper())) {
            override fun onChange(selfChange: Boolean) {
                animations = ValueAnimator.areAnimatorsEnabled()
            }
        }
        lifecycle.addObserver(observer)
        context.contentResolver.registerContentObserver(
            Settings.Global.getUriFor(Settings.Global.ANIMATOR_DURATION_SCALE), false, settings,
        )
        onDispose {
            lifecycle.removeObserver(observer)
            context.contentResolver.unregisterContentObserver(settings)
        }
    }
    return started && animations
}

@Composable
internal fun StartingCube(
    product: String?,
    renderer: () -> CubeRenderer = { NativeCube },
    animationsEnabled: () -> Boolean = { ValueAnimator.areAnimatorsEnabled() },
) {
    val context = LocalContext.current
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    var started by remember(lifecycle) { mutableStateOf(lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)) }
    var animations by remember { mutableStateOf(animationsEnabled()) }
    var failed by remember(product) { mutableStateOf(false) }
    var presented by remember(product, started, animations) { mutableStateOf(false) }
    val chassis = product?.let { identityChassisColor(it)?.toArgb()?.and(0xffffff) } ?: -1
    DisposableEffect(lifecycle, context) {
        val observer = LifecycleEventObserver { _, _ ->
            started = lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
            animations = animationsEnabled()
        }
        val settings = object : ContentObserver(Handler(Looper.getMainLooper())) {
            override fun onChange(selfChange: Boolean) { animations = animationsEnabled() }
        }
        lifecycle.addObserver(observer)
        context.contentResolver.registerContentObserver(Settings.Global.getUriFor(Settings.Global.ANIMATOR_DURATION_SCALE), false, settings)
        onDispose {
            lifecycle.removeObserver(observer)
            context.contentResolver.unregisterContentObserver(settings)
        }
    }
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        if (started && animations && !failed) {
            key(chassis) {
                AndroidView(
                    factory = { NativeCubeSurface(it, chassis, { presented = true }, { failed = true }, renderer, animationsEnabled) },
                    modifier = Modifier.fillMaxSize().testTag("starting-cube-native"),
                )
            }
        }
        if (!presented || failed || !animations || !started) {
            IdentityCube(Modifier.size(96.dp).testTag("starting-cube-static"))
        }
    }
}
