package fans.irix.origami

import android.content.Context
import android.util.Log
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import uniffi.origami_ffi.*

class PrivateQemuLaunchTest {
    @Test fun startsOfflineOctaneWithPrivateSocketsAndOverlay() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("privateQemu") == "true")
        val context = ApplicationProvider.getApplicationContext<Context>()
        val fixture = File(context.filesDir, "fixture")
        val prom = File(fixture, "ip30prom.bin")
        val disk = File(fixture, "octane.chd")
        assertTrue("PROM fixture missing", prom.isFile)
        assertTrue("disk fixture missing", disk.isFile)
        val root = File(context.filesDir, "launch-${System.nanoTime()}")
        val data = File(context.filesDir, "qemu")
        val digest = copyQemuRuntimeData(context.assets, data)
        val core = openAndroidCore(root.absolutePath, context.applicationInfo.nativeLibraryDir,
            data.absolutePath, digest, context.cacheDir.absolutePath, null)
        try {
            core.setAndroidMemoryInfo(androidHostMemory(context))
            val offering = core.catalogue().first { it.engine == "qemu" && it.product == "octane2" }
            val create = core.createMachine(localMachineRequest("Private Octane", offering.id, "qemu",
                prom.absolutePath, disk.absolutePath))
            // The create copies the 1.4 GB disk; it ends when the copy does.
            val created = create.wait(null)
            assertEquals("create: $created", OrigamiOperationState.Succeeded, created)
            val key = requireNotNull(create.resultMachine())
            val machine = core.openMachine(key)
            try {
                machine.setNetwork(OrigamiNetworkMode.NONE, "", null, null)
                assertEquals(OrigamiNetworkMode.NONE, machine.settings().network.mode)
                val start = machine.start()
                val started = start.wait(120_000uL)
                assertEquals("start: $started; view=${machine.view()}", OrigamiOperationState.Succeeded, started)
                try {
                    assertEquals(OrigamiMachineState.RUNNING, machine.view().state)
                    val run = File(key, "state/run.json")
                    assertTrue("run record missing", run.isFile)
                    val record = JSONObject(run.readText())
                    assertEquals(0, record.getInt("qmp_port"))
                    assertEquals(0, record.getInt("control_port"))
                    assertEquals(0, record.getInt("console_port"))
                    assertNotNull(record.optString("qmp_socket").takeIf { it.isNotBlank() })
                    assertNotNull(record.optString("control_socket").takeIf { it.isNotBlank() })
                    Log.i("OrigamiLaunch", "machine=$key record=$record")
                } finally {
                    val stop = machine.stop(OrigamiStopKind.FORCE)
                    val stopped = stop.wait(30_000uL)
                    assertEquals("stop: $stopped", OrigamiOperationState.Succeeded, stopped)
                }
            } finally {
                machine.close()
            }
        } finally {
            core.shutdown()
            core.close()
        }
    }
}
