package moe.mgt.traceveil.ui.files

import moe.mgt.traceveil.core.cloud.CloudTrackMetadata
import moe.mgt.traceveil.core.cloud.IngestAllResult
import moe.mgt.traceveil.core.track.PreviewCoord
import moe.mgt.traceveil.core.track.StoredTrackRecord
import moe.mgt.traceveil.ui.components.Formatters
import moe.mgt.traceveil.ui.explore.MapStyleChoice
import java.util.Locale
import kotlin.math.cos
import kotlin.math.max
import kotlin.math.min

// Pure logic behind FilesScreen (同步与轨迹), mirroring the behaviour of
// `ios/Traceveil/Views/FilesView.swift` without depending on Android/Compose so it can be
// covered by plain JVM unit tests.

/** Index of the 「设备 Flash」 segment. */
internal const val FILES_TAB_DEVICE = 0

/** Index of the 「本机离线」 segment. */
internal const val FILES_TAB_LOCAL = 1

/** Copy shown when a single record is ingested while Cloudflare Access is not signed in. */
internal const val FILES_NOT_SIGNED_IN_MESSAGE =
    "尚未登录云端账号，请先前往「工具」页完成 Cloudflare Access 登录"

/**
 * `StoredTrackRecord.downloadedAt` is epoch milliseconds on Android (the store serialises it as
 * epoch seconds since 2001 only in JSON). Defensive guard: values that are obviously epoch
 * seconds (anything below ~1973 in milliseconds) are promoted to milliseconds before formatting.
 */
internal const val EPOCH_MILLIS_THRESHOLD = 100_000_000_000L

internal fun normalizeDownloadedAtMillis(raw: Long): Long = if (raw in 1L until EPOCH_MILLIS_THRESHOLD) raw * 1000L else raw

/** "下载于 12月19日 12:11 · 1.2 MB" metadata line of a local track card. */
internal fun trackDownloadedLine(record: StoredTrackRecord): String =
    "下载于 ${Formatters.dateTime(normalizeDownloadedAtMillis(record.downloadedAt))} · ${Formatters.bytes(record.rawByteCount.toLong())}"

/** Key used by [moe.mgt.traceveil.core.cloud.CloudSyncStore] for `ingestingRecordIds`. */
internal fun trackCloudRecordId(record: StoredTrackRecord): String = record.id.toString().uppercase(Locale.US)

/** Number of local records that still need to be ingested into the cloud. */
internal fun pendingLocalCount(tracks: List<StoredTrackRecord>): Int = tracks.count { !it.isUploaded }

/**
 * Parent directory of a device Flash path, mirroring iOS `parentPath(of:)`:
 * trailing slashes are dropped (except for root), then the last path component is removed.
 * The root is always "/".
 */
internal fun filesParentPath(path: String): String {
    var trimmed = path
    while (trimmed.length > 1 && trimmed.endsWith('/')) trimmed = trimmed.dropLast(1)
    if (trimmed.isEmpty() || trimmed == "/") return "/"
    val slash = trimmed.lastIndexOf('/')
    if (slash < 0) return "/"
    var parent = trimmed.substring(0, slash)
    while (parent.length > 1 && parent.endsWith('/')) parent = parent.dropLast(1)
    return if (parent.isEmpty()) "/" else parent
}

/** iOS: `entry.name.lowercased().hasSuffix(".gpz") || hasSuffix(".gpsl0")`. */
internal fun isTrackFileName(name: String): Boolean {
    val lower = name.lowercase(Locale.ROOT)
    return lower.endsWith(".gpz") || lower.endsWith(".gpsl0")
}

/** iOS `\ge` check for the mini map preview button. */
internal fun hasPreview(record: StoredTrackRecord): Boolean = record.previewCoords.size >= 2

/**
 * Two-line basemap credit for local track thumbnails, matching the OpenFreeMap credit shown by
 * Dashboard and Explore. Satellite snapshots use Esri World Imagery + OpenFreeMap labels; every
 * vector style uses OpenFreeMap / OpenMapTiles. Both variants credit OpenStreetMap contributors.
 */
internal fun previewAttributionLines(style: MapStyleChoice): List<String> =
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

internal fun downloadFailureMessage(detail: String): String = "下载失败: $detail"

internal fun ingestFailureMessage(detail: String): String = "入库失败: $detail"

internal fun exportFailureMessage(detail: String): String = "导出失败: $detail"

internal fun deleteFailureMessage(detail: String): String = "删除失败: $detail"

/** "已保存 {displayTitle}（{pointCount} 点 · {distance}）" shown after a successful download. */
internal fun trackDownloadedMessage(saved: StoredTrackRecord): String =
    "已保存 ${saved.displayTitle}（${saved.stats.pointCount} 点 · ${Formatters.distance(saved.stats.distanceMeters)}）"

/** "已入库 {title}（{point_count} 点 · {distance}）" using the metadata returned by the cloud. */
internal fun trackIngestedMessage(uploaded: CloudTrackMetadata): String =
    "已入库 ${uploaded.title}（${uploaded.pointCount} 点 · ${Formatters.distance(uploaded.distanceM)}）"

/** Outcome text of `ingestAllPending`: either a green summary or a red partial-failure summary. */
internal data class BatchIngestFeedback(
    val isError: Boolean,
    val message: String,
)

internal fun batchIngestFeedback(result: IngestAllResult): BatchIngestFeedback =
    if (result.failed == 0) {
        BatchIngestFeedback(isError = false, message = "全部入库完成：成功 ${result.succeeded} 条轨迹")
    } else {
        BatchIngestFeedback(
            isError = true,
            message = "入库完成：成功 ${result.succeeded} 条，失败 ${result.failed} 条（${result.lastError ?: ""}）",
        )
    }

/** A projected point of the offline track silhouette, in pixels. */
internal data class TrackPreviewPoint(
    val x: Float,
    val y: Float,
)

/**
 * Equirectangular projection of preview coordinates into a canvas of [width] x [height],
 * aspect-corrected with `cos(midLat)` and letterboxed inside [padding]. Port of the iOS
 * `TrackMiniCanvas` layout so north is up and the track is centred on any canvas size.
 * Coordinates with fewer than two points produce an empty list.
 */
internal fun projectPreviewCoords(
    coords: List<PreviewCoord>,
    width: Float,
    height: Float,
    padding: Float,
): List<TrackPreviewPoint> {
    if (coords.size < 2 || width <= 0f || height <= 0f) return emptyList()
    if (coords.any { !it.lat.isFinite() || !it.lon.isFinite() }) return emptyList()
    var minLat = Double.POSITIVE_INFINITY
    var maxLat = Double.NEGATIVE_INFINITY
    var minLon = Double.POSITIVE_INFINITY
    var maxLon = Double.NEGATIVE_INFINITY
    for (c in coords) {
        if (c.lat < minLat) minLat = c.lat
        if (c.lat > maxLat) maxLat = c.lat
        if (c.lon < minLon) minLon = c.lon
        if (c.lon > maxLon) maxLon = c.lon
    }
    if (!minLat.isFinite() || !maxLat.isFinite() || !minLon.isFinite() || !maxLon.isFinite()) return emptyList()
    val pad = padding.coerceAtLeast(0f)
    val drawW = max(1f, width - pad * 2f)
    val drawH = max(1f, height - pad * 2f)
    val midLatRad = Math.toRadians((minLat + maxLat) * 0.5)
    val lonScale = max(0.2, cos(midLatRad))
    val rawSpanX = (maxLon - minLon) * lonScale
    val rawSpanY = maxLat - minLat
    // A zero extent (a single point or a perfectly north-south / east-west line) contributes no
    // size along that axis, so the track stays centred instead of being pushed into a corner.
    val spanX = max(1e-6, rawSpanX)
    val spanY = max(1e-6, rawSpanY)
    val scale = min(drawW / spanX, drawH / spanY)
    val contentW = if (rawSpanX <= 0.0) 0f else (rawSpanX * scale).toFloat()
    val contentH = if (rawSpanY <= 0.0) 0f else (rawSpanY * scale).toFloat()
    val offsetX = (width - contentW) * 0.5f
    val offsetY = (height - contentH) * 0.5f
    return coords.map { c ->
        TrackPreviewPoint(
            x = offsetX + ((c.lon - minLon) * lonScale * scale).toFloat(),
            y = height - offsetY - ((c.lat - minLat) * scale).toFloat(),
        )
    }
}
