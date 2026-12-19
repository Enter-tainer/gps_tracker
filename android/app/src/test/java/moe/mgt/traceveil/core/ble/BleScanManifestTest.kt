package moe.mgt.traceveil.core.ble

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.w3c.dom.Element
import java.io.File
import javax.xml.parsers.DocumentBuilderFactory

/**
 * Static manifest checks for BLE scanning on Android 12+:
 * the app never derives location from BLE scans, so BLUETOOTH_SCAN must carry
 * `android:usesPermissionFlags="neverForLocation"`. That lets scanning proceed when the user grants
 * only approximate (COARSE) location, as MainActivity now accepts.
 */
class BleScanManifestTest {
    private val androidNs = "http://schemas.android.com/apk/res/android"

    private fun manifestRoot(): Element {
        val candidates =
            listOf(
                File("src/main/AndroidManifest.xml"),
                File("android/app/src/main/AndroidManifest.xml"),
            )
        val file =
            candidates.firstOrNull { it.isFile }
                ?: error("AndroidManifest.xml not found from ${File(".").absolutePath}")
        val factory = DocumentBuilderFactory.newInstance().apply { isNamespaceAware = true }
        return factory.newDocumentBuilder().parse(file).documentElement
    }

    @Test
    fun bluetoothScanRequestsNeverForLocationSoApproximateLocationCanScan() {
        val root = manifestRoot()
        val permissionNodes = root.getElementsByTagName("uses-permission")
        val permissions = (0 until permissionNodes.length).map { permissionNodes.item(it) as Element }

        val scan = permissions.firstOrNull { it.getAttributeNS(androidNs, "name") == "android.permission.BLUETOOTH_SCAN" }
        assertNotNull("BLUETOOTH_SCAN must be declared", scan)
        assertEquals(
            "BLUETOOTH_SCAN must declare neverForLocation so COARSE-only (approximate) permission can scan",
            "neverForLocation",
            scan!!.getAttributeNS(androidNs, "usesPermissionFlags"),
        )
        // BLUETOOTH_SCAN itself must not be capped to old Android versions.
        assertEquals("", scan.getAttributeNS(androidNs, "maxSdkVersion"))

        val names = permissions.map { it.getAttributeNS(androidNs, "name") }
        assertTrue("BLUETOOTH_CONNECT is still required for connectGatt", names.contains("android.permission.BLUETOOTH_CONNECT"))
        assertTrue("COARSE location stays declared for PhoneLocationHelper", names.contains("android.permission.ACCESS_COARSE_LOCATION"))
        // Legacy permissions stay capped at API 30; only request them where they exist.
        val scanLegacy = permissions.firstOrNull { it.getAttributeNS(androidNs, "name") == "android.permission.BLUETOOTH" }
        assertNotNull(scanLegacy)
        assertEquals("30", scanLegacy!!.getAttributeNS(androidNs, "maxSdkVersion"))
    }
}
