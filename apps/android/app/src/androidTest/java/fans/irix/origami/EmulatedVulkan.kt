package fans.irix.origami

import android.os.Build
import org.junit.Assume.assumeFalse

internal fun runsOnEmulator() = Build.HARDWARE == "ranchu" || Build.HARDWARE == "goldfish"

/** Skips on the emulator, where gfxstream's Vulkan never signals the fence that the diagnostic present waits on. */
internal fun assumeVulkanPresentWorks() = assumeFalse(
    "the emulator's gfxstream Vulkan never signals the present fence: vkWaitForFences hangs in testVulkanPattern",
    runsOnEmulator(),
)
