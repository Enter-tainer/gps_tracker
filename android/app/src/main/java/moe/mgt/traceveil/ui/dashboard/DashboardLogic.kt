package moe.mgt.traceveil.ui.dashboard

import java.time.Instant
import java.time.OffsetDateTime
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import moe.mgt.traceveil.core.ble.AgnssInfo
import moe.mgt.traceveil.core.ble.AgnssStateKind
import moe.mgt.traceveil.core.ble.AgnssValidityStatus
import moe.mgt.traceveil.core.ble.ConnectionPhase
import moe.mgt.traceveil.core.ble.DisplayBrightnessMode
import moe.mgt.traceveil.core.ble.GpsStateKind
import moe.mgt.traceveil.core.ble.SysInfo
import moe.mgt.traceveil.core.ble.TrackProfile
import moe.mgt.traceveil.core.epo.CachedEpoBundle
import moe.mgt.traceveil.core.epo.EpoCacheManager
import moe.mgt.traceveil.core.track.PreviewCoord
import moe.mgt.traceveil.ui.components.Formatters

/**
 * Pure view-model rules for the Device tab (DashboardView.swift + DeviceHubView.swift).
 * Keeping the thresholds, wording and geometry here lets them be unit tested without Compose.
 */

// ---------------------------------------------------------------------------
// Connection / hero
// ---------------------------------------------------------------------------

/** iOS: `ble.phase == .disconnected ? "未连接到追踪器" : ble.phase.displayText`. */
internal fun disconnectedHeroTitle(phase: ConnectionPhase): String =
    if (phase == ConnectionPhase.Disconnected) "未连接到追踪器" else phase.displayText

internal fun heroGpsState(info: SysInfo?): GpsStateKind = info?.gpsState ?: GpsStateKind.INITIALIZING

internal fun heroGpsStateLabel(info: SysInfo?): String = heroGpsState(info).label

internal fun heroStationaryLabel(info: SysInfo?): String =
    if (info?.isStationary == true) "静止" else "运动中"

/** Rounded speed value, only while the device reports a valid fix. */
internal fun heroSpeedText(info: SysInfo?): String? {
    if (info?.locationValid != true) return null
    val speed = if (info.speed.isFinite()) max(0f, info.speed) else 0f
    return String.format(Locale.US, "%.1f", speed)
}

/** Big clock fallback when there is no valid fix. */
internal fun heroClockText(info: SysInfo?): String = info?.formattedLocalTime ?: "--:--:--"

internal fun heroCourseText(info: SysInfo?): String? {
    if (info?.locationValid != true) return null
    val course = if (info.course.isFinite()) info.course else 0f
    return "${Formatters.compassDirection(course)} ${course.roundToInt()}°"
}

/** Secondary line in the hero: local time while fixed, else date or waiting text. */
internal fun heroSecondaryText(info: SysInfo?): String =
    if (info?.locationValid == true) info.formattedLocalTime else info?.formattedLocalDate ?: "等待时钟同步"

// ---------------------------------------------------------------------------
// Telemetry grid
// ---------------------------------------------------------------------------

internal enum class BatteryTier { LOW, MEDIUM, NORMAL }

/** iOS battery colour thresholds: <=20 rose, <=45 amber, else emerald. */
internal fun batteryTier(percent: Int): BatteryTier = when {
    percent <= 20 -> BatteryTier.LOW
    percent <= 45 -> BatteryTier.MEDIUM
    else -> BatteryTier.NORMAL
}

internal enum class BatteryIconKind { LOW, MEDIUM, FULL }

/** iOS battery icon thresholds: <=20 battery.25, <=60 battery.50, else battery.100. */
internal fun batteryIconKind(percent: Int): BatteryIconKind = when {
    percent <= 20 -> BatteryIconKind.LOW
    percent <= 60 -> BatteryIconKind.MEDIUM
    else -> BatteryIconKind.FULL
}

internal fun batteryPercentText(info: SysInfo?): String = info?.let { "${it.batteryPercent}%" } ?: "--"

internal fun batteryVoltageText(info: SysInfo?): String? =
    info?.let { String.format(Locale.US, "%.2f V", it.batteryVoltage) }

internal fun satelliteCountText(info: SysInfo?): String = info?.let { "${it.satellites} 颗" } ?: "--"

/** iOS: EPE first (`±x.x m`), otherwise HDOP from sysInfo. */
internal fun accuracyDetailText(epeMeters: Double?, info: SysInfo?): String? {
    if (epeMeters != null && epeMeters.isFinite()) {
        return String.format(Locale.US, "±%.1f m", epeMeters)
    }
    if (info == null) return null
    return if (info.hdop.isFinite() && info.hdop < 99f) {
        String.format(Locale.US, "HDOP %.1f", info.hdop)
    } else {
        "HDOP --"
    }
}

internal fun altitudeValueText(info: SysInfo?): String {
    if (info?.locationValid != true) return "--"
    return String.format(Locale.US, "%.1f m", info.altitude)
}

internal fun altitudeDetailText(info: SysInfo?): String {
    val p = info?.pressurePa
    return if (p != null && p.isFinite() && p > 1000f) {
        String.format(Locale.US, "%.1f hPa", p / 100.0)
    } else {
        "GNSS 椭球高"
    }
}

internal fun temperatureValueText(info: SysInfo?): String {
    val t = info?.temperatureC
    return if (t != null && t.isFinite()) String.format(Locale.US, "%.1f °C", t) else "--"
}

internal fun temperatureDetailText(info: SysInfo?): String =
    if (info?.isStationary == true) "IMU 静止" else "IMU 活跃"

// ---------------------------------------------------------------------------
// Live coordinates
// ---------------------------------------------------------------------------

internal fun coordinatePairText(lat: Double, lon: Double): String =
    String.format(Locale.US, "%.6f, %.6f", lat, lon)

internal fun latitudeText(lat: Double): String = String.format(Locale.US, "%.6f°", lat)

internal fun longitudeText(lon: Double): String = String.format(Locale.US, "%.6f°", lon)

internal fun copyCoordinateFeedback(lat: Double, lon: Double): String =
    "已复制坐标 ${coordinatePairText(lat, lon)}"

// ---------------------------------------------------------------------------
// Quick controls
// ---------------------------------------------------------------------------

internal val KEEP_ALIVE_PRESETS: List<Pair<String, Int>> = listOf(
    "30 分" to 30,
    "1 小时" to 60,
    "2 小时" to 120,
    "4 小时" to 240,
    "8 小时" to 480,
    "12 小时" to 720,
)

internal const val KEEP_ALIVE_CUSTOM_MIN = 15
internal const val KEEP_ALIVE_CUSTOM_MAX = 720
internal const val KEEP_ALIVE_CUSTOM_STEP = 15

internal fun formatMinutesLabel(minutes: Int): String = Formatters.minutesLabel(minutes)

internal fun clampCustomKeepAlive(minutes: Int): Int =
    minutes.coerceIn(KEEP_ALIVE_CUSTOM_MIN, KEEP_ALIVE_CUSTOM_MAX)

internal fun stepCustomKeepAlive(minutes: Int, delta: Int): Int =
    (minutes + delta).coerceIn(KEEP_ALIVE_CUSTOM_MIN, KEEP_ALIVE_CUSTOM_MAX)

internal fun keepAliveGuardMessage(minutes: Int, info: SysInfo?): String? =
    if (minutes > 0 && info != null && info.keepAliveRemainingS == 0) {
        "设备未响应保活（请检查电量是否过低）"
    } else {
        null
    }

internal fun keepAliveSuccessMessage(minutes: Int): String =
    if (minutes == 0) "已关闭 Keep-Alive" else "已开启保活 ${formatMinutesLabel(minutes)}"

/** Fixed button order from DashboardView.swift: walk, auto (car/train), flight. */
internal val PROFILE_BUTTON_ORDER: List<TrackProfile> = listOf(
    TrackProfile.WALK,
    TrackProfile.AUTO,
    TrackProfile.FLIGHT,
)

/** Brightness buttons in iOS `DisplayBrightnessMode.allCases` order: auto, dim, normal, bright. */
internal val BRIGHTNESS_BUTTON_ORDER: List<DisplayBrightnessMode> = listOf(
    DisplayBrightnessMode.AUTO,
    DisplayBrightnessMode.DIM,
    DisplayBrightnessMode.NORMAL,
    DisplayBrightnessMode.BRIGHT,
)

internal fun displayBrightnessSuccessMessage(mode: DisplayBrightnessMode): String =
    "屏幕亮度已切换为${mode.title}"

// ---------------------------------------------------------------------------
// A-GNSS card
// ---------------------------------------------------------------------------

internal data class DashboardMessage(
    val text: String,
    val isError: Boolean = false,
    val isSuccess: Boolean = false,
)

/** EPO validity pill shown next to the title (DeviceHubView.swift:311-330). */
internal fun agnssStatusPillText(info: AgnssInfo): String = when (info.validityStatus()) {
    AgnssValidityStatus.Injecting -> "写入中"
    AgnssValidityStatus.Failed -> "写入失败"
    AgnssValidityStatus.Empty -> "未注入"
    AgnssValidityStatus.Expired -> "已过期"
    is AgnssValidityStatus.PartialExpired -> "需续期"
    is AgnssValidityStatus.ExpiringSoon -> "即将过期"
    is AgnssValidityStatus.Valid -> "有效"
    AgnssValidityStatus.VerifiedNoTimestamp -> "已生效"
}

/** Message produced by the refresh icon after a successful `getAgnssInfo()`. */
internal fun agnssRefreshMessage(info: AgnssInfo): DashboardMessage =
    if (info.isCasic) {
        val text = if (info.state == AgnssStateKind.INJECTING) {
            "L76K 正在注入 CASIC 星历 (${info.sentRecords}/${info.totalRecords})"
        } else {
            "L76K 就绪（CASIC 实时模式，不支持剩余时长查询）"
        }
        DashboardMessage(text)
    } else {
        DashboardMessage("已刷新：${info.headlineSummary()}")
    }

internal fun casicPushSuccessMessage(packetCount: Int, hadLocation: Boolean): String {
    val posTag = if (hadLocation) "（含参考位置）" else "（无定位，仅时间+星历）"
    return "已注入 $packetCount 条 CASIC 星历报文$posTag"
}

internal fun epoPushOutcome(settled: AgnssInfo?): DashboardMessage = when {
    settled != null && settled.state == AgnssStateKind.VERIFIED_OK ->
        DashboardMessage("写入校验完成 · ${settled.headlineSummary()}", isSuccess = true)

    settled != null && settled.state == AgnssStateKind.FAILED ->
        DashboardMessage("LC76G 写入校验失败 (错误码 ${settled.lastError})", isError = true)

    else -> DashboardMessage("已下发至设备，请稍后点刷新确认结果")
}

internal fun epoCacheUpdateOutcome(outcome: EpoCacheManager.RefreshOutcome): DashboardMessage = when (outcome) {
    is EpoCacheManager.RefreshOutcome.Downloaded ->
        DashboardMessage("星历已缓存 (${outcome.bundle.manifest.records} 条记录)，后续可完全离线推送", isSuccess = true)

    is EpoCacheManager.RefreshOutcome.AlreadyUpToDate ->
        DashboardMessage("星历已缓存 (${outcome.bundle.manifest.records} 条记录)，后续可完全离线推送", isSuccess = true)

    is EpoCacheManager.RefreshOutcome.SkippedCooldown ->
        outcome.bundle?.let {
            DashboardMessage("星历已缓存 (${it.manifest.records} 条记录)，后续可完全离线推送", isSuccess = true)
        } ?: DashboardMessage("星历更新仍在进行中，请稍后重试")

    is EpoCacheManager.RefreshOutcome.Failed ->
        DashboardMessage("下载失败: ${outcome.message}", isError = true)
}

internal fun parseIso8601Millis(text: String?): Long? {
    val raw = text?.trim()?.takeIf { it.isNotEmpty() } ?: return null
    return runCatching { OffsetDateTime.parse(raw).toInstant().toEpochMilli() }.getOrNull()
        ?: runCatching { Instant.parse(raw).toEpochMilli() }.getOrNull()
}

internal fun formatCacheTimestamp(epochMs: Long): String =
    DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm", Locale.US)
        .withZone(ZoneId.systemDefault())
        .format(Instant.ofEpochMilli(epochMs))

/** Second line of the offline-cache row: manifest version date or cache time fallback. */
internal fun epoCacheTimestampLine(bundle: CachedEpoBundle): String {
    val generatedAt = parseIso8601Millis(bundle.manifest.generatedAt)
    return if (generatedAt != null) {
        "星历版本: ${formatCacheTimestamp(generatedAt)}"
    } else {
        "缓存时间: ${formatCacheTimestamp(bundle.fetchedAt)}"
    }
}

internal fun epeLabel(meters: Double): String = String.format(Locale.US, "EPE ±%.1f m", meters)

// ---------------------------------------------------------------------------
// LiveMiniMapPreview geometry
// ---------------------------------------------------------------------------

internal data class MapPoint(val x: Float, val y: Float)

internal data class TrailPreview(
    val segments: List<List<MapPoint>>,
    val marker: MapPoint,
    val epeRadiusPx: Float,
    val epeLabel: String?,
    val synthetic: Boolean,
)

/**
 * Projects live trail segments into a centred mini-map preview. Real points are mapped through a
 * local tangent plane around the current fix; with no trail yet a deterministic stylised path is
 * returned so the preview still looks alive.
 */
internal fun buildTrailPreview(
    currentLat: Double,
    currentLon: Double,
    segments: List<List<PreviewCoord>>,
    widthPx: Float,
    heightPx: Float,
    epeMeters: Double?,
): TrailPreview {
    val w = max(widthPx, 1f)
    val h = max(heightPx, 1f)
    val shortSide = min(w, h)
    val validEpe = epeMeters?.takeIf { it.isFinite() && it > 0.0 }

    val trail = segments
        .map { seg ->
            seg.mapNotNull { pt ->
                if (!pt.lat.isFinite() || !pt.lon.isFinite() || abs(pt.lat) > 90.0 || abs(pt.lon) > 180.0) null else pt
            }
        }
        .filter { it.size >= 2 }

    if (trail.sumOf { it.size } >= 2) {
        val cosLat = max(0.01, cos(Math.toRadians(currentLat)))
        fun east(lon: Double): Double = (lon - currentLon) * 111_320.0 * cosLat
        fun north(lat: Double): Double = (lat - currentLat) * 111_320.0

        var maxRadius = 0.0
        trail.forEach { seg ->
            seg.forEach { p ->
                maxRadius = max(maxRadius, hypot(east(p.lon), north(p.lat)))
            }
        }
        val usable = shortSide * 0.40
        val pxPerMeter = usable / max(maxRadius, 25.0)
        val marker = MapPoint(w / 2f, h / 2f)
        val mapped = trail.map { seg ->
            seg.map { p ->
                MapPoint(
                    marker.x + (east(p.lon) * pxPerMeter).toFloat(),
                    marker.y - (north(p.lat) * pxPerMeter).toFloat(),
                )
            }
        }
        val ring = ((validEpe ?: 4.0) * pxPerMeter).toFloat()
            .coerceIn(shortSide * 0.055f, shortSide * 0.28f)
        return TrailPreview(
            segments = mapped,
            marker = marker,
            epeRadiusPx = ring,
            epeLabel = validEpe?.let(::epeLabel),
            synthetic = false,
        )
    }

    // Deterministic abstract trail that winds in from the lower-left toward the fix marker.
    val markerX = max(w * 0.56f, shortSide * 0.99f + 2f).coerceAtMost(w - 4f)
    val marker = MapPoint(markerX, h * 0.50f)
    val u = shortSide
    val offsets = listOf(
        -0.98f to 0.44f,
        -0.82f to 0.36f,
        -0.66f to 0.30f,
        -0.54f to 0.14f,
        -0.40f to 0.06f,
        -0.32f to -0.10f,
        -0.18f to -0.18f,
        -0.08f to -0.08f,
    )
    val points = offsets.map { (dx, dy) -> MapPoint(marker.x + dx * u, marker.y + dy * u) } + marker
    val ring = ((validEpe ?: 4.0) * (u / 150.0)).toFloat()
        .coerceIn(shortSide * 0.06f, shortSide * 0.26f)
    return TrailPreview(
        segments = listOf(points),
        marker = marker,
        epeRadiusPx = ring,
        epeLabel = validEpe?.let(::epeLabel),
        synthetic = true,
    )
}
