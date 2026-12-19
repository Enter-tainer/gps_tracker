package moe.mgt.traceveil.ui.tools

import moe.mgt.traceveil.core.ble.BleLogEntry
import moe.mgt.traceveil.core.ble.BleLogLevel
import moe.mgt.traceveil.core.cloud.CloudBootstrapStats
import moe.mgt.traceveil.core.cloud.CloudCredentials
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.TimeZone

class ToolsScreenTest {
    @Test
    fun recentLogsShowsNewestFirstAndCapsAtThirty() {
        val logs =
            (1..35).map { index ->
                BleLogEntry(
                    id = "log-$index",
                    time = index.toLong() * 1000L,
                    level = BleLogLevel.INFO,
                    message = "message-$index",
                )
            }

        val visible = recentLogs(logs)

        assertEquals(TOOLS_LOG_LIMIT, visible.size)
        assertEquals("log-35", visible.first().id)
        assertEquals("log-6", visible.last().id)
        assertEquals(visible.map { it.time }, visible.map { it.time }.sortedDescending())
    }

    @Test
    fun recentLogsHandlesEmptyShortAndNonPositiveLimits() {
        assertTrue(recentLogs(emptyList()).isEmpty())

        val logs =
            (1..3).map { index ->
                BleLogEntry(id = "log-$index", time = index.toLong(), message = "m$index")
            }
        assertEquals(listOf("log-3", "log-2", "log-1"), recentLogs(logs).map { it.id })
        assertEquals(listOf("log-3", "log-2"), recentLogs(logs, limit = 2).map { it.id })
        assertTrue(recentLogs(logs, limit = 0).isEmpty())
    }

    @Test
    fun formatLogTimeIncludesMilliseconds() {
        val utc = TimeZone.getTimeZone("UTC")
        assertEquals("22:13:20.123", formatLogTime(1_700_000_000_123L, utc))
        assertEquals("00:00:00.000", formatLogTime(0L, utc))
    }

    @Test
    fun publicKeyPreviewUsesFirstTwelveBytesOnly() {
        val publicKey = ByteArray(57) { index -> index.toByte() }
        assertEquals(
            "公钥: 000102030405060708090a0b…",
            formatPublicKeyPreview(publicKey),
        )
    }

    @Test
    fun findMyEpochIsFormattedLocallyWithMinutes() {
        val epochSec = 1_700_000_000L
        assertEquals(
            "2023年11月14日 22:13",
            formatFindMyEpoch(epochSec * 1000L, TimeZone.getTimeZone("UTC")),
        )
        assertEquals(
            "2023年11月15日 06:13",
            formatFindMyEpoch(epochSec * 1000L, TimeZone.getTimeZone("Asia/Shanghai")),
        )
    }

    @Test
    fun credentialLabelMatchesIosFallbacks() {
        assertEquals("alice@example.com", credentialDisplayName(credentials(email = "alice@example.com")))
        assertEquals("本地开发模式", credentialDisplayName(credentials(email = null, localDev = true)))
        assertEquals("Cloudflare Access 已授权", credentialDisplayName(credentials(email = "  ", localDev = false)))
    }

    @Test
    fun cloudStatsLabelsUseUsDecimalAndVisitedRegionCount() {
        val stats =
            CloudBootstrapStats(
                trackCount = 3,
                totalPoints = 120,
                totalDistanceM = 1234.5,
                totalDurationS = 3600,
                totalElevGainM = 20.0,
                visitedTilesZ15 = 4,
                exploredCellsZ21 = 9,
                exploredAreaKm2 = 12.34,
            )
        assertEquals(
            listOf("3 条轨迹", "12.3 km² 迷雾", "7 区域"),
            cloudStatsLabels(stats, visitedRegionCount = 7),
        )
    }

    @Test
    fun loginRequiresNonBlankServerUrl() {
        assertFalse(canSubmitServerUrl(""))
        assertFalse(canSubmitServerUrl("   \n\t "))
        assertTrue(canSubmitServerUrl("https://trace.example.com"))
        assertTrue(canSubmitServerUrl("  trace.example.com  "))
    }

    @Test
    fun authErrorTakesPrecedenceOverSyncError() {
        assertEquals("auth failed", cloudErrorText("auth failed", "sync failed"))
        assertEquals("sync failed", cloudErrorText(null, "sync failed"))
        assertEquals("sync failed", cloudErrorText("   ", "sync failed"))
        assertNull(cloudErrorText(null, null))
        assertNull(cloudErrorText("", " "))
    }

    @Test
    fun logLevelPrefixIsNotColourOnly() {
        assertEquals("[信息]", logLevelPrefix(BleLogLevel.INFO))
        assertEquals("[OK]", logLevelPrefix(BleLogLevel.OK))
        assertEquals("[警告]", logLevelPrefix(BleLogLevel.WARN))
        assertEquals("[错误]", logLevelPrefix(BleLogLevel.ERROR))
    }

    private fun credentials(
        email: String?,
        localDev: Boolean = false,
    ): CloudCredentials =
        CloudCredentials(
            url = "https://trace.example.com",
            localDev = localDev,
            resource = "https://trace.example.com",
            clientId = "test-client",
            authorizationEndpoint = "https://auth.example.com/authorize",
            tokenEndpoint = "https://auth.example.com/token",
            redirectUri = "http://localhost:8400/callback",
            accessToken = "token",
            expiresAt = 0L,
            email = email,
            updatedAt = 0L,
        )
}
