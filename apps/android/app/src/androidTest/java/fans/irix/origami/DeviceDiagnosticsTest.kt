package fans.irix.origami

import android.content.Context
import android.os.Build
import android.system.Os
import android.system.OsConstants
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.security.MessageDigest

class DeviceDiagnosticsTest {
    @Test fun reportsInstalledApkAndDoesNotInventDisplayMeasurements() = runBlocking {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val report = deviceDiagnosticsReport(readDeviceIdentity(context), machine = null)
        val fields = report.lineSequence().associate { line ->
            line.substringBefore('=') to line.substringAfter('=')
        }
        val apk = File(context.applicationInfo.sourceDir)
        val expected = MessageDigest.getInstance("SHA-256").digest(apk.readBytes())
            .joinToString("") { "%02x".format(it.toInt() and 255) }
        assertEquals(expected, fields["Installed APK SHA-256"])
        assertEquals(Build.MODEL, fields["Device"])
        assertEquals(Os.uname().machine, fields["Kernel architecture"])
        assertEquals(Os.sysconf(OsConstants._SC_PAGESIZE).toString(), fields["Page size"])
        assertEquals("Unavailable", fields["Display path"])
        assertEquals("Unavailable", fields["Display counters"])
        assertTrue("missing build fingerprint", fields["Android build"].orEmpty().isNotEmpty())
    }
}
