package fans.irix.origami

import android.system.Os
import org.junit.runner.notification.RunListener

/** Runs before any test (`-e listener`), so wgpu reads WGPU_DEBUG=0 when it first creates an instance. */
class WgpuEnvListener : RunListener() {
    init { Os.setenv("WGPU_DEBUG", "0", true) }
}
