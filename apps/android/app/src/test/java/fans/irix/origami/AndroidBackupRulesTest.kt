package fans.irix.origami

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test
import org.w3c.dom.Element

class AndroidBackupRulesTest {
    @Test fun excludesLargeMachineSharedAndStagingDataFromBackupAndDeviceTransfer() {
        val manifest = parse("src/main/AndroidManifest.xml").documentElement
        val application = manifest.getElementsByTagName("application").item(0) as Element
        assertEquals("true", application.getAttributeNS(ANDROID_NS, "allowBackup"))
        assertEquals("@xml/backup_rules", application.getAttributeNS(ANDROID_NS, "fullBackupContent"))
        assertEquals("@xml/data_extraction_rules", application.getAttributeNS(ANDROID_NS, "dataExtractionRules"))

        val expected = setOf("machines/", "qemu/", "media-staging/", "external-staging/", "cache/", "shared/")
        assertEquals(expected, exclusions(parse("src/main/res/xml/backup_rules.xml").documentElement))

        val extraction = parse("src/main/res/xml/data_extraction_rules.xml").documentElement
        val cloud = extraction.getElementsByTagName("cloud-backup").item(0) as Element
        val transfer = extraction.getElementsByTagName("device-transfer").item(0) as Element
        assertEquals(expected, exclusions(cloud))
        assertEquals(expected, exclusions(transfer))
        assertFalse(hasSharedPreferencesExclusion(extraction))
    }

    private fun exclusions(element: Element): Set<String> =
        (0 until element.getElementsByTagName("exclude").length).map { index ->
            val item = element.getElementsByTagName("exclude").item(index) as Element
            assertEquals("file", item.getAttribute("domain"))
            item.getAttribute("path")
        }.toSet()

    private fun hasSharedPreferencesExclusion(element: Element): Boolean {
        val nodes = element.getElementsByTagName("exclude")
        return (0 until nodes.length).any { index ->
            (nodes.item(index) as Element).getAttribute("domain") == "sharedpref"
        }
    }

    private fun parse(path: String) = DocumentBuilderFactory.newInstance().apply { isNamespaceAware = true }
        .newDocumentBuilder().parse(File(path))

    private companion object {
        const val ANDROID_NS = "http://schemas.android.com/apk/res/android"
    }
}
