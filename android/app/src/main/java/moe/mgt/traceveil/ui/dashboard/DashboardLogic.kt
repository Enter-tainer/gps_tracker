package moe.mgt.traceveil.ui.dashboard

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
import moe.mgt.traceveil.ui.explore.MapStyleChoice
import moe.mgt.traceveil.ui.preview.MapPreviewCamera
import moe.mgt.traceveil.ui.preview.MapPreviewProjection
import moe.mgt.traceveil.ui.preview.previewCameraIsFinite
import java.time.Instant
import java.time.OffsetDateTime
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.roundToInt

// Pure view-model rules for the Device tab (DashboardView.swift + DeviceHubView.swift).
// Keeping the thresholds, wording and geometry here lets them be unit tested without Compose.

// ---------------------------------------------------------------------------
// Connection / hero
// ---------------------------------------------------------------------------

/** iOS: `ble.phase == .disconnected ? "未连接到追踪器" : ble.phase.displayText`. */
internal fun disconnectedHeroTitle(phase: ConnectionPhase): String =
    if (phase == ConnectionPhase.Disconnected) "未连接到追踪器" else phase.displayText

internal fun heroGpsState(info: SysInfo?): GpsStateKind = info?.gpsState ?: GpsStateKind.INITIALIZING

internal fun heroGpsStateLabel(info: SysInfo?): String = heroGpsState(info).label

internal fun heroStationaryLabel(info: SysInfo?): String = if (info?.isStationary == true) "静止" else "运动中"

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
internal fun batteryTier(percent: Int): BatteryTier =
    when {
        percent <= 20 -> BatteryTier.LOW
        percent <= 45 -> BatteryTier.MEDIUM
        else -> BatteryTier.NORMAL
    }

internal enum class BatteryIconKind { LOW, MEDIUM, FULL }

/** iOS battery icon thresholds: <=20 battery.25, <=60 battery.50, else battery.100. */
internal fun batteryIconKind(percent: Int): BatteryIconKind =
    when {
        percent <= 20 -> BatteryIconKind.LOW
        percent <= 60 -> BatteryIconKind.MEDIUM
        else -> BatteryIconKind.FULL
    }

internal fun batteryPercentText(info: SysInfo?): String = info?.let { "${it.batteryPercent}%" } ?: "--"

internal fun batteryVoltageText(info: SysInfo?): String? = info?.let { String.format(Locale.US, "%.2f V", it.batteryVoltage) }

internal fun satelliteCountText(info: SysInfo?): String = info?.let { "${it.satellites} 颗" } ?: "--"

/** iOS: EPE first (`±x.x m`), otherwise HDOP from sysInfo. */
internal fun accuracyDetailText(
    epeMeters: Double?,
    info: SysInfo?,
): String? {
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

internal fun temperatureDetailText(info: SysInfo?): String = if (info?.isStationary == true) "IMU 静止" else "IMU 活跃"

// ---------------------------------------------------------------------------
// Live coordinates
// ---------------------------------------------------------------------------

internal fun coordinatePairText(
    lat: Double,
    lon: Double,
): String = String.format(Locale.US, "%.6f, %.6f", lat, lon)

internal fun latitudeText(lat: Double): String = String.format(Locale.US, "%.6f°", lat)

internal fun longitudeText(lon: Double): String = String.format(Locale.US, "%.6f°", lon)

internal fun copyCoordinateFeedback(
    lat: Double,
    lon: Double,
): String = "已复制坐标 ${coordinatePairText(lat, lon)}"

// ---------------------------------------------------------------------------
// Quick controls
// ---------------------------------------------------------------------------

internal val KEEP_ALIVE_PRESETS: List<Pair<String, Int>> =
    listOf(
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

internal fun clampCustomKeepAlive(minutes: Int): Int = minutes.coerceIn(KEEP_ALIVE_CUSTOM_MIN, KEEP_ALIVE_CUSTOM_MAX)

internal fun stepCustomKeepAlive(
    minutes: Int,
    delta: Int,
): Int = (minutes + delta).coerceIn(KEEP_ALIVE_CUSTOM_MIN, KEEP_ALIVE_CUSTOM_MAX)

internal fun keepAliveGuardMessage(
    minutes: Int,
    info: SysInfo?,
): String? =
    if (minutes > 0 && info != null && info.keepAliveRemainingS == 0) {
        "设备未响应保活（请检查电量是否过低）"
    } else {
        null
    }

internal fun keepAliveSuccessMessage(minutes: Int): String = if (minutes == 0) "已关闭 Keep-Alive" else "已开启保活 ${formatMinutesLabel(minutes)}"

/** Fixed button order from DashboardView.swift: walk, auto (car/train), flight. */
internal val PROFILE_BUTTON_ORDER: List<TrackProfile> =
    listOf(
        TrackProfile.WALK,
        TrackProfile.AUTO,
        TrackProfile.FLIGHT,
    )

/** Brightness buttons in iOS `DisplayBrightnessMode.allCases` order: auto, dim, normal, bright. */
internal val BRIGHTNESS_BUTTON_ORDER: List<DisplayBrightnessMode> =
    listOf(
        DisplayBrightnessMode.AUTO,
        DisplayBrightnessMode.DIM,
        DisplayBrightnessMode.NORMAL,
        DisplayBrightnessMode.BRIGHT,
    )

internal fun displayBrightnessSuccessMessage(mode: DisplayBrightnessMode): String = "屏幕亮度已切换为${mode.title}"

// ---------------------------------------------------------------------------
// A-GNSS card
// ---------------------------------------------------------------------------

internal data class DashboardMessage(
    val text: String,
    val isError: Boolean = false,
    val isSuccess: Boolean = false,
)

/** EPO validity pill shown next to the title (DeviceHubView.swift:311-330). */
internal fun agnssStatusPillText(info: AgnssInfo): String =
    when (info.validityStatus()) {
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
        val text =
            if (info.state == AgnssStateKind.INJECTING) {
                "L76K 正在注入 CASIC 星历 (${info.sentRecords}/${info.totalRecords})"
            } else {
                "L76K 就绪（CASIC 实时模式，不支持剩余时长查询）"
            }
        DashboardMessage(text)
    } else {
        DashboardMessage("已刷新：${info.headlineSummary()}")
    }

internal fun casicPushSuccessMessage(
    packetCount: Int,
    hadLocation: Boolean,
): String {
    val posTag = if (hadLocation) "（含参考位置）" else "（无定位，仅时间+星历）"
    return "已注入 $packetCount 条 CASIC 星历报文$posTag"
}

internal fun epoPushOutcome(settled: AgnssInfo?): DashboardMessage =
    when {
        settled != null && settled.state == AgnssStateKind.VERIFIED_OK -> {
            DashboardMessage("写入校验完成 · ${settled.headlineSummary()}", isSuccess = true)
        }

        settled != null && settled.state == AgnssStateKind.FAILED -> {
            DashboardMessage("LC76G 写入校验失败 (错误码 ${settled.lastError})", isError = true)
        }

        else -> {
            DashboardMessage("已下发至设备，请稍后点刷新确认结果")
        }
    }

internal fun epoCacheUpdateOutcome(outcome: EpoCacheManager.RefreshOutcome): DashboardMessage =
    when (outcome) {
        is EpoCacheManager.RefreshOutcome.Downloaded -> {
            DashboardMessage("星历已缓存 (${outcome.bundle.manifest.records} 条记录)，后续可完全离线推送", isSuccess = true)
        }

        is EpoCacheManager.RefreshOutcome.AlreadyUpToDate -> {
            DashboardMessage("星历已缓存 (${outcome.bundle.manifest.records} 条记录)，后续可完全离线推送", isSuccess = true)
        }

        is EpoCacheManager.RefreshOutcome.SkippedCooldown -> {
            outcome.bundle?.let {
                DashboardMessage("星历已缓存 (${it.manifest.records} 条记录)，后续可完全离线推送", isSuccess = true)
            } ?: DashboardMessage("星历更新仍在进行中，请稍后重试")
        }

        is EpoCacheManager.RefreshOutcome.Failed -> {
            DashboardMessage("下载失败: ${outcome.message}", isError = true)
        }
    }

internal fun parseIso8601Millis(text: String?): Long? {
    val raw = text?.trim()?.takeIf { it.isNotEmpty() } ?: return null
    return runCatching { OffsetDateTime.parse(raw).toInstant().toEpochMilli() }.getOrNull()
        ?: runCatching { Instant.parse(raw).toEpochMilli() }.getOrNull()
}

internal fun formatCacheTimestamp(epochMs: Long): String =
    DateTimeFormatter
        .ofPattern("yyyy-MM-dd HH:mm", Locale.US)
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
// LiveMiniMapPreview geometry / HUD rules (real data only: live fix + sampled real trail)
// ---------------------------------------------------------------------------

/** iOS `TrackerPinView` shows the course arrow only while moving at >= 1.5 km/h. */
internal const val LIVE_MAP_HEADING_MIN_SPEED_KMH: Float = 1.5f

/** Dashboard ready-map attribution, consistent with the OpenFreeMap credit shown in Explore. */
internal fun liveMapAttributionLines(style: MapStyleChoice): List<String> =
    when (style) {
        MapStyleChoice.SATELLITE -> {
            listOf(
                "© Esri World Imagery · OpenFreeMap",
                "© OpenStreetMap contributors",
            )
        }

        else -> {
            listOf(
                "© OpenFreeMap · OpenMapTiles",
                "© OpenStreetMap contributors",
            )
        }
    }

/**
 * iOS `TrackerPinView(course:isMoving:)` semantics: a valid course arrow is drawn only when
 * the tracker is actually moving ([LIVE_MAP_HEADING_MIN_SPEED_KMH]); a stationary fix keeps the
 * plain location dot.
 */
internal fun showLiveHeadingArrow(
    speedKmh: Float,
    courseDegrees: Float,
): Boolean = speedKmh.isFinite() && speedKmh >= LIVE_MAP_HEADING_MIN_SPEED_KMH && courseDegrees.isFinite()

/** Maximum real trail points passed to the dashboard live overlay. */
internal const val MAX_LIVE_MAP_TRAIL_POINTS: Int = 160

/** Returns [coord] when it is a finite WGS-84 coordinate, otherwise null. */
internal fun sanitizeLiveMapCoord(coord: PreviewCoord): PreviewCoord? =
    if (
        coord.lat.isFinite() && coord.lon.isFinite() &&
        abs(coord.lat) <= 90.0 && abs(coord.lon) <= 180.0
    ) {
        coord
    } else {
        null
    }

private fun pickEvenly(
    points: List<PreviewCoord>,
    count: Int,
): List<PreviewCoord> {
    if (count >= points.size) return points
    if (count <= 1) return listOf(points.first())
    val last = points.size - 1
    val denominator = count - 1
    return List(count) { index ->
        val source = ((index.toLong() * last + denominator / 2) / denominator).toInt().coerceIn(0, last)
        points[source]
    }
}

/**
 * Samples REAL trail segments to at most [maxPoints] points, preserving segment boundaries,
 * order, and both endpoints of every multi-point segment that fits the budget. No points are
 * ever synthesized or interpolated: every returned point is one of the supplied real points.
 */
internal fun sampleTrailSegments(
    segments: List<List<PreviewCoord>>,
    maxPoints: Int = MAX_LIVE_MAP_TRAIL_POINTS,
): List<List<PreviewCoord>> {
    val cleaned =
        segments.mapNotNull { segment ->
            segment.mapNotNull(::sanitizeLiveMapCoord).takeIf { it.isNotEmpty() }
        }
    if (cleaned.isEmpty() || maxPoints <= 0) return emptyList()
    val total = cleaned.sumOf { it.size }
    if (total <= maxPoints) return cleaned

    // Multi-point segments keep both endpoints; single-point segments keep their one point.
    val minimums = cleaned.map { minOf(it.size, 2) }
    val minimumTotal = minimums.sum()
    if (minimumTotal >= maxPoints) {
        val kept = ArrayList<List<PreviewCoord>>(cleaned.size)
        var budget = maxPoints
        for ((index, segment) in cleaned.withIndex()) {
            val needed = minimums[index]
            if (needed <= budget) {
                kept += pickEvenly(segment, needed)
                budget -= needed
            }
        }
        return kept
    }

    val spare = IntArray(cleaned.size) { cleaned[it].size - minimums[it] }
    val totalSpare = spare.sum()
    val extraBudget = maxPoints - minimumTotal
    val targets =
        IntArray(cleaned.size) { index ->
            minimums[index] + ((extraBudget.toLong() * spare[index]) / totalSpare).toInt()
        }
    var assigned = targets.sum()
    var cursor = 0
    while (assigned < maxPoints) {
        val index = cursor % cleaned.size
        if (targets[index] - minimums[index] < spare[index]) {
            targets[index]++
            assigned++
        }
        cursor++
        if (cursor > cleaned.size * (maxPoints + 1)) break
    }
    return cleaned.mapIndexed { index, segment -> pickEvenly(segment, targets[index]) }
}

/**
 * Real-only overlay model for the dashboard live card.
 *
 * [trail] only contains real sampled trail segments with at least two points (nothing when no
 * drawable real trail has been recorded yet). [marker] is the valid live fix, or null when the fix
 * is absent/invalid. The model is null when neither a fix nor a drawable trail exists; no synthetic
 * anchors or points are ever added.
 */
internal data class LiveMapPath(
    val trail: List<List<PreviewCoord>>,
    val marker: PreviewCoord?,
)

internal fun buildLiveMapPath(
    currentFix: PreviewCoord?,
    trailSegments: List<List<PreviewCoord>>,
    maxTrailPoints: Int = MAX_LIVE_MAP_TRAIL_POINTS,
): LiveMapPath? {
    val fix = currentFix?.let(::sanitizeLiveMapCoord)
    val sampled = sampleTrailSegments(trailSegments, maxTrailPoints.coerceAtLeast(2))
    val trail = sampled.filter { it.size >= 2 }
    if (fix == null && trail.isEmpty()) return null
    return LiveMapPath(trail = trail, marker = fix)
}

/** A projected map pixel (origin at the top-left of the cached snapshot/card). */
internal data class LiveMapPxPoint(
    val x: Float,
    val y: Float,
)

/** Real WGS-84 geometry projected into the cached snapshot's physical-pixel frame. */
internal data class LiveMapGeometry(
    val trail: List<List<LiveMapPxPoint>>,
    val marker: LiveMapPxPoint?,
    val epeRadiusPx: Float?,
)

/**
 * Projects [path] and its real EPE radius through [MapPreviewProjection] for the exact camera,
 * physical viewport and display density used to render the cached MapPreviewSnapshotter basemap.
 * The same overlay function draws Ready and Unavailable states, so no fit-based OSM viewport or
 * artificial EPE minimum/clamp is involved. Invalid cameras/sizes yield an empty geometry.
 */
internal fun buildLiveMapGeometry(
    path: LiveMapPath,
    epeMeters: Double?,
    camera: MapPreviewCamera?,
    widthPx: Int,
    heightPx: Int,
    density: Float,
): LiveMapGeometry {
    if (
        camera == null || !previewCameraIsFinite(camera) ||
        widthPx <= 0 || heightPx <= 0 || !density.isFinite() || density <= 0f
    ) {
        return LiveMapGeometry(trail = emptyList(), marker = null, epeRadiusPx = null)
    }
    val projection = MapPreviewProjection(camera, widthPx, heightPx, density)

    fun project(coord: PreviewCoord): LiveMapPxPoint {
        val point = projection.project(coord.lat, coord.lon)
        return LiveMapPxPoint(point.x, point.y)
    }
    val trail = path.trail.map { segment -> segment.map(::project) }
    val markerPx = path.marker?.let(::project)
    val epeRadiusPx = path.marker?.let { fix -> projection.epeRadiusPx(fix.lat, fix.lon, epeMeters) }
    return LiveMapGeometry(
        trail = trail,
        marker = markerPx,
        epeRadiusPx = epeRadiusPx,
    )
}
