package moe.mgt.traceveil.ui.explore

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Add
import androidx.compose.material.icons.rounded.ArrowBack
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.ChevronRight
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.Cloud
import androidx.compose.material.icons.rounded.CloudDone
import androidx.compose.material.icons.rounded.CloudOff
import androidx.compose.material.icons.rounded.CropFree
import androidx.compose.material.icons.rounded.Explore
import androidx.compose.material.icons.rounded.Info
import androidx.compose.material.icons.rounded.Layers
import androidx.compose.material.icons.rounded.LocationOn
import androidx.compose.material.icons.rounded.Map
import androidx.compose.material.icons.rounded.MyLocation
import androidx.compose.material.icons.rounded.OpenInFull
import androidx.compose.material.icons.rounded.Pause
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.Public
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.Route
import androidx.compose.material.icons.rounded.Schedule
import androidx.compose.material.icons.rounded.Search
import androidx.compose.material.icons.rounded.Speed
import androidx.compose.material.icons.rounded.Straighten
import androidx.compose.material.icons.rounded.Terrain
import androidx.compose.material.icons.rounded.Timeline
import androidx.compose.material.icons.rounded.Tune
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import moe.mgt.traceveil.AppContainer
import moe.mgt.traceveil.core.CoordTransform
import moe.mgt.traceveil.core.ble.ConnectionPhase
import moe.mgt.traceveil.core.cloud.CloudTrackMetadata
import moe.mgt.traceveil.core.cloud.CloudVisitedRegion
import moe.mgt.traceveil.core.cloud.SpatialQueryMatch
import moe.mgt.traceveil.core.native.FogRenderStyle
import moe.mgt.traceveil.core.track.GpsPoint
import moe.mgt.traceveil.core.track.PreviewCoord
import moe.mgt.traceveil.core.track.StoredTrackRecord
import moe.mgt.traceveil.ui.components.BannerMessage
import moe.mgt.traceveil.ui.components.ConnectionPill
import moe.mgt.traceveil.ui.components.DotPill
import moe.mgt.traceveil.ui.components.Formatters
import moe.mgt.traceveil.ui.components.OutlineActionButton
import moe.mgt.traceveil.ui.components.PrimaryActionButton
import moe.mgt.traceveil.ui.components.SoftDivider
import moe.mgt.traceveil.ui.components.StatusPill
import moe.mgt.traceveil.ui.components.TraceSegmentedControl
import moe.mgt.traceveil.ui.components.traceColors
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

private enum class ExploreDrawerDetent { MINI, MEDIUM, EXPANDED }

/** Saves the active camera request (including its token) across tab switches/configuration changes. */
private val MapCameraRequestSaver: Saver<MapCameraRequest?, String> =
    Saver(
        save = { req ->
            when (req) {
                null -> {
                    ""
                }

                is MapCameraRequest.Centered -> {
                    listOf<Any>("C", req.lat, req.lon, req.zoom, req.token).joinToString("|")
                }

                is MapCameraRequest.Fitting -> {
                    listOf<Any>(
                        "F",
                        req.minLat,
                        req.maxLat,
                        req.minLon,
                        req.maxLon,
                        req.padding,
                        req.insetLeftDp,
                        req.insetTopDp,
                        req.insetRightDp,
                        req.insetBottomDp,
                        req.token,
                    ).joinToString("|")
                }
            }
        },
        restore = { raw -> decodeCameraRequest(raw) },
    )

private fun decodeCameraRequest(raw: String): MapCameraRequest? {
    if (raw.isEmpty()) return null
    val p = raw.split('|')
    return when (p[0]) {
        "C" -> {
            if (p.size != 5) return null
            val lat = p[1].toDoubleOrNull() ?: return null
            val lon = p[2].toDoubleOrNull() ?: return null
            val zoom = p[3].toDoubleOrNull() ?: return null
            MapCameraRequest.Centered(lat, lon, zoom, p[4])
        }

        "F" -> {
            if (p.size != 11) return null
            val minLat = p[1].toDoubleOrNull() ?: return null
            val maxLat = p[2].toDoubleOrNull() ?: return null
            val minLon = p[3].toDoubleOrNull() ?: return null
            val maxLon = p[4].toDoubleOrNull() ?: return null
            val padding = p[5].toIntOrNull() ?: return null
            val left = p[6].toIntOrNull() ?: return null
            val top = p[7].toIntOrNull() ?: return null
            val right = p[8].toIntOrNull() ?: return null
            val bottom = p[9].toIntOrNull() ?: return null
            MapCameraRequest.Fitting(minLat, maxLat, minLon, maxLon, padding, left, top, right, bottom, p[10])
        }

        else -> {
            null
        }
    }
}

/** Saves the raw WGS-84 spatial-query pin (lat, lon); null/empty means no pin. */
private val PreviewPinSaver: Saver<PreviewCoord?, String> =
    Saver(
        save = { p -> if (p == null) "" else "${p.lat}|${p.lon}" },
        restore = { raw ->
            if (raw.isEmpty()) {
                null
            } else {
                val p = raw.split('|')
                val lat = p.getOrNull(0)?.toDoubleOrNull()
                val lon = p.getOrNull(1)?.toDoubleOrNull()
                if (p.size == 2 && lat != null && lon != null) PreviewCoord(lat, lon) else null
            }
        },
    )

/** Saves completed spatial-query matches so the restored pin banner keeps its result list. */
private val SpatialMatchesSaver =
    listSaver<List<SpatialQueryMatch>, String>(
        save = { list ->
            list.map {
                listOf(
                    it.trackId,
                    it.matchedPoints.toString(),
                    it.firstTs.toString(),
                    it.lastTs.toString(),
                    it.minDistanceM?.toString().orEmpty(),
                    it.closestTs?.toString().orEmpty(),
                ).joinToString("\u001F")
            }
        },
        restore = { saved ->
            saved.mapNotNull { row ->
                val p = row.split('\u001F')
                if (p.size < 4) return@mapNotNull null
                val matched = p[1].toLongOrNull() ?: return@mapNotNull null
                val first = p[2].toLongOrNull() ?: return@mapNotNull null
                val last = p[3].toLongOrNull() ?: return@mapNotNull null
                val minDist = p.getOrNull(4)?.takeIf { it.isNotEmpty() }?.toDoubleOrNull()
                val closest = p.getOrNull(5)?.takeIf { it.isNotEmpty() }?.toLongOrNull()
                SpatialQueryMatch(p[0], matched, first, last, minDist, closest)
            }
        },
    )

/** Saves the active spatial query shape (point+radius or WGS-84 bbox). */
private val SpatialShapeSaver: Saver<SpatialQueryShape?, String> =
    Saver(
        save = { shape ->
            when (shape) {
                null -> ""
                is SpatialQueryShape.Point -> "P|${shape.lat}|${shape.lon}|${shape.radiusMeters}"
                is SpatialQueryShape.Bbox -> "B|${shape.minLat}|${shape.minLon}|${shape.maxLat}|${shape.maxLon}"
            }
        },
        restore = { raw ->
            if (raw.isEmpty()) {
                null
            } else {
                val p = raw.split('|')
                when (p.firstOrNull()) {
                    "P" -> {
                        val lat = p.getOrNull(1)?.toDoubleOrNull()
                        val lon = p.getOrNull(2)?.toDoubleOrNull()
                        val rad = p.getOrNull(3)?.toDoubleOrNull()
                        if (lat != null && lon != null && rad != null) SpatialQueryShape.Point(lat, lon, rad) else null
                    }

                    "B" -> {
                        val minLat = p.getOrNull(1)?.toDoubleOrNull()
                        val minLon = p.getOrNull(2)?.toDoubleOrNull()
                        val maxLat = p.getOrNull(3)?.toDoubleOrNull()
                        val maxLon = p.getOrNull(4)?.toDoubleOrNull()
                        if (minLat != null && minLon != null && maxLat != null && maxLon != null) {
                            SpatialQueryShape.Bbox(minLat, minLon, maxLat, maxLon)
                        } else {
                            null
                        }
                    }

                    else -> {
                        null
                    }
                }
            }
        },
    )

private val SPATIAL_RADIUS_OPTIONS = listOf(50, 100, 200, 500, 1000)
private val SPATIAL_TIME_FMT: DateTimeFormatter = DateTimeFormatter.ofPattern("HH:mm", Locale.US)

/** Saves region drill-down as an ordered list of rids; region objects are re-resolved from cloud state. */
private val RegionRidStackSaver =
    listSaver<List<Int>, Int>(
        save = { it },
        restore = { it },
    )

data class ActiveExploreTrack(
    val id: String,
    val title: String,
    val date: String,
    val distanceM: Double,
    val elevGainM: Double,
    val minLat: Double,
    val maxLat: Double,
    val minLon: Double,
    val maxLon: Double,
    val isLocalOffline: Boolean,
    val localRecord: StoredTrackRecord? = null,
    val cloudTrack: CloudTrackMetadata? = null,
) {
    companion object {
        fun fromCloud(tr: CloudTrackMetadata) =
            ActiveExploreTrack(
                id = tr.id,
                title = tr.title,
                date = tr.date,
                distanceM = tr.distanceM,
                elevGainM = tr.elevGainM,
                minLat = tr.minLat,
                maxLat = tr.maxLat,
                minLon = tr.minLon,
                maxLon = tr.maxLon,
                isLocalOffline = false,
                cloudTrack = tr,
            )

        fun fromLocal(rec: StoredTrackRecord): ActiveExploreTrack {
            val coords = rec.previewCoords
            val date =
                if (rec.stats.startTimestamp != null && rec.stats.startTimestamp!! > 0) {
                    Formatters.dateOnly(rec.stats.startTimestamp!! * 1000L)
                } else {
                    Formatters.dateOnly(rec.downloadedAt)
                }
            return ActiveExploreTrack(
                id = "local-${rec.id}",
                title = rec.displayTitle,
                date = date,
                distanceM = rec.stats.distanceMeters,
                elevGainM = rec.stats.elevationGainMeters,
                minLat = coords.minOfOrNull { it.lat } ?: 31.23,
                maxLat = coords.maxOfOrNull { it.lat } ?: 31.23,
                minLon = coords.minOfOrNull { it.lon } ?: 121.47,
                maxLon = coords.maxOfOrNull { it.lon } ?: 121.47,
                isLocalOffline = true,
                localRecord = rec,
            )
        }
    }
}

@Composable
fun ExploreScreen(
    container: AppContainer,
    pendingReplay: StoredTrackRecord?,
    onConsumedReplay: () -> Unit,
    onOpenDevicePicker: () -> Unit,
    onNavigateToCloudLogin: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val cloudState by container.cloudSync.state.collectAsStateWithLifecycle()
    val blePhase by container.ble.phase.collectAsStateWithLifecycle()
    val sysInfo by container.ble.sysInfo.collectAsStateWithLifecycle()
    val liveTrail by container.ble.liveTrailSegments.collectAsStateWithLifecycle()
    val skyState by container.ble.skyModel.state
        .collectAsStateWithLifecycle()
    val authState by container.cloudAuth.state.collectAsStateWithLifecycle()
    val mapStyle by container.settings.mapStyle.collectAsStateWithLifecycle()
    val fogStyle by container.settings.fogStyle.collectAsStateWithLifecycle()
    val fogLod by container.settings.fogLod.collectAsStateWithLifecycle()
    val fogOpacity by container.settings.fogOpacity.collectAsStateWithLifecycle()
    val showRailway by container.settings.showRailway.collectAsStateWithLifecycle()
    val showTerrain by container.settings.showTerrain.collectAsStateWithLifecycle()
    val localTracks by container.trackStore.tracks.collectAsStateWithLifecycle()

    val scope = rememberCoroutineScope()
    val haptic = LocalHapticFeedback.current
    val density = LocalDensity.current

    var mode by rememberSaveable { mutableStateOf(ExploreMode.FOG) }
    var detent by rememberSaveable { mutableStateOf(ExploreDrawerDetent.MINI) }
    var searchText by rememberSaveable { mutableStateOf("") }
    var currentZoom by rememberSaveable { mutableFloatStateOf(5.0f) }
    var showFogSheet by remember { mutableStateOf(false) }
    var showConfirmRebuild by remember { mutableStateOf(false) }
    var rebuildMessage by remember { mutableStateOf<String?>(null) }
    var rebuildIsError by remember { mutableStateOf(false) }
    var showStyleMenu by remember { mutableStateOf(false) }
    var showModeMenu by remember { mutableStateOf(false) }

    var selectedTrack by remember { mutableStateOf<ActiveExploreTrack?>(null) }
    // The track object itself is not saveable; its stable id lets the restored tab reload metadata/points.
    var selectedTrackKey by rememberSaveable { mutableStateOf<String?>(null) }
    var selectedTrackPoints by remember { mutableStateOf<List<GpsPoint>?>(null) }
    var isLoadingTrackPoints by remember { mutableStateOf(false) }
    var playbackIndex by rememberSaveable { mutableIntStateOf(0) }
    var isPlaying by remember { mutableStateOf(false) }
    var isScrubbingPlayback by remember { mutableStateOf(false) }
    var playbackSpeed by rememberSaveable { mutableIntStateOf(8) }

    var regionParentRids by rememberSaveable(stateSaver = RegionRidStackSaver) {
        mutableStateOf<List<Int>>(emptyList())
    }
    val regionParentStack: List<CloudVisitedRegion> =
        remember(regionParentRids, cloudState.visitedRegions) {
            regionParentRids.mapNotNull { rid -> cloudState.visitedRegions.firstOrNull { it.rid == rid } }
        }
    var selectedRegionRid by rememberSaveable { mutableIntStateOf(0) }

    var spatialQueryPin by rememberSaveable(stateSaver = PreviewPinSaver) { mutableStateOf<PreviewCoord?>(null) }
    var spatialQueryShape by rememberSaveable(stateSaver = SpatialShapeSaver) { mutableStateOf<SpatialQueryShape?>(null) }
    var spatialPanelOpen by rememberSaveable { mutableStateOf(false) }
    var spatialTool by rememberSaveable { mutableStateOf(SpatialQueryTool.POINT) }
    var spatialRadiusMeters by rememberSaveable { mutableIntStateOf(200) }
    var isDrawingBbox by remember { mutableStateOf(false) }
    var spatialQueryMatches by rememberSaveable(stateSaver = SpatialMatchesSaver) {
        mutableStateOf<List<SpatialQueryMatch>>(emptyList())
    }
    var isQueryingSpatial by remember { mutableStateOf(false) }
    var spatialQueryError by rememberSaveable { mutableStateOf<String?>(null) }
    // False while a query is in flight (or was interrupted by leaving Explore). Persisted so a
    // restored pin never masquerades as a confirmed empty result.
    var spatialQueryCompleted by rememberSaveable { mutableStateOf(false) }
    var spatialQueryGeneration by remember { mutableIntStateOf(0) }
    var spatialQueryJob by remember { mutableStateOf<Job?>(null) }

    var cameraRequest by rememberSaveable(stateSaver = MapCameraRequestSaver) {
        mutableStateOf<MapCameraRequest?>(null)
    }
    var didInitialAutoFit by rememberSaveable { mutableStateOf(false) }
    val hasCloudStats = authState.isSignedIn || cloudState.tracks.isNotEmpty()

    fun fitWgsBounds(
        minLat: Double,
        maxLat: Double,
        minLon: Double,
        maxLon: Double,
        padding: Int = 120,
    ) {
        // The map fills the whole Explore canvas, but the HUD covers the top strip and the
        // three-detent drawer covers the bottom. Fit inside the visible map window so markers
        // and track vertices never land under the status bar, HUD or bottom sheet.
        val bottomInsetDp =
            when (detent) {
                ExploreDrawerDetent.MINI -> {
                    if (selectedTrack != null) {
                        if (hasCloudStats) 184 else 132
                    } else {
                        94
                    }
                }

                ExploreDrawerDetent.MEDIUM -> {
                    360
                }

                ExploreDrawerDetent.EXPANDED -> {
                    560
                }
            }
        cameraRequest =
            MapCameraRequest.Fitting(
                minLat = min(minLat, maxLat),
                maxLat = max(minLat, maxLat),
                minLon = min(minLon, maxLon),
                maxLon = max(minLon, maxLon),
                padding = padding,
                insetLeftDp = 22,
                insetTopDp = 154,
                insetRightDp = 84,
                insetBottomDp = bottomInsetDp,
            )
    }

    fun stopPlayback() {
        isPlaying = false
        isScrubbingPlayback = false
    }

    fun selectCloudTrack(tr: CloudTrackMetadata) {
        haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        stopPlayback()
        val target = ActiveExploreTrack.fromCloud(tr)
        selectedTrack = target
        selectedTrackKey = target.id
        selectedTrackPoints = null
        playbackIndex = 0
        isLoadingTrackPoints = true
        didInitialAutoFit = true
        if (detent == ExploreDrawerDetent.EXPANDED) detent = ExploreDrawerDetent.MINI
        fitWgsBounds(tr.minLat, tr.maxLat, tr.minLon, tr.maxLon, 140)
        val targetId = target.id
        scope.launch {
            val pts = runCatching { container.cloudSync.loadCloudTrackPoints(tr.id) }.getOrDefault(emptyList())
            if (selectedTrack?.id == targetId) {
                selectedTrackPoints = pts
                playbackIndex = 0
                isLoadingTrackPoints = false
            }
        }
    }

    fun selectLocalTrack(rec: StoredTrackRecord) {
        haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        stopPlayback()
        val target = ActiveExploreTrack.fromLocal(rec)
        selectedTrack = target
        selectedTrackKey = target.id
        selectedTrackPoints = null
        playbackIndex = 0
        isLoadingTrackPoints = true
        didInitialAutoFit = true
        detent = ExploreDrawerDetent.MINI
        fitWgsBounds(target.minLat, target.maxLat, target.minLon, target.maxLon, 140)
        val targetId = target.id
        scope.launch {
            val pts = runCatching { container.trackStore.loadFullPoints(rec) }.getOrDefault(emptyList())
            if (selectedTrack?.id == targetId) {
                selectedTrackPoints = pts
                playbackIndex = 0
                if (pts.isNotEmpty()) {
                    val minLat = pts.minOf { it.latitude }
                    val maxLat = pts.maxOf { it.latitude }
                    val minLon = pts.minOf { it.longitude }
                    val maxLon = pts.maxOf { it.longitude }
                    fitWgsBounds(minLat, maxLat, minLon, maxLon, 140)
                }
                isLoadingTrackPoints = false
            }
        }
    }

    fun flyToRegion(reg: CloudVisitedRegion) {
        selectedRegionRid = reg.rid
        if (reg.bbox.size == 4) {
            fitWgsBounds(reg.bbox[1], reg.bbox[3], reg.bbox[0], reg.bbox[2], 120)
        }
    }

    fun fitAllTracks() {
        if (cloudState.tracks.isEmpty()) return
        var minLat = 90.0
        var maxLat = -90.0
        var minLon = 180.0
        var maxLon = -180.0
        for (tr in cloudState.tracks) {
            minLat = min(minLat, tr.minLat)
            maxLat = max(maxLat, tr.maxLat)
            minLon = min(minLon, tr.minLon)
            maxLon = max(maxLon, tr.maxLon)
        }
        if (minLat <= maxLat && minLon <= maxLon) fitWgsBounds(minLat, maxLat, minLon, maxLon, 110)
    }

    fun cancelSpatialQuery() {
        spatialQueryGeneration++
        spatialQueryJob?.cancel()
        spatialQueryJob = null
    }

    fun runSpatialQuery(
        wgsLat: Double,
        wgsLon: Double,
        radiusMeters: Int = spatialRadiusMeters,
    ) {
        cancelSpatialQuery()
        val generation = spatialQueryGeneration
        spatialPanelOpen = true
        spatialTool = SpatialQueryTool.POINT
        isDrawingBbox = false
        spatialQueryPin = PreviewCoord(wgsLat, wgsLon)
        spatialQueryShape = SpatialQueryShape.Point(wgsLat, wgsLon, radiusMeters.toDouble())
        spatialQueryMatches = emptyList()
        spatialQueryError = null
        if (!authState.isSignedIn) {
            spatialQueryError = "请先登录云端账号再使用空间查询"
            spatialQueryCompleted = true
            isQueryingSpatial = false
            return
        }
        spatialQueryCompleted = false
        isQueryingSpatial = true
        spatialQueryJob =
            scope.launch {
                try {
                    val result = container.cloudSync.querySpatialVerified(wgsLat, wgsLon, radiusMeters.toDouble())
                    if (generation != spatialQueryGeneration) return@launch
                    spatialQueryMatches = result
                    spatialQueryError = null
                    spatialQueryCompleted = true
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    if (generation != spatialQueryGeneration) return@launch
                    spatialQueryMatches = emptyList()
                    spatialQueryError = e.message?.takeIf { it.isNotBlank() } ?: "空间查询失败，请稍后重试"
                    spatialQueryCompleted = true
                } finally {
                    if (generation == spatialQueryGeneration) {
                        isQueryingSpatial = false
                        spatialQueryJob = null
                    }
                }
            }
    }

    fun runSpatialBboxQuery(
        minLat: Double,
        minLon: Double,
        maxLat: Double,
        maxLon: Double,
    ) {
        cancelSpatialQuery()
        val generation = spatialQueryGeneration
        spatialPanelOpen = true
        spatialTool = SpatialQueryTool.BBOX
        isDrawingBbox = false
        spatialQueryPin = null
        spatialQueryShape = SpatialQueryShape.Bbox(minLat, minLon, maxLat, maxLon)
        spatialQueryMatches = emptyList()
        spatialQueryError = null
        if (!authState.isSignedIn) {
            spatialQueryError = "请先登录云端账号再使用空间查询"
            spatialQueryCompleted = true
            isQueryingSpatial = false
            return
        }
        spatialQueryCompleted = false
        isQueryingSpatial = true
        spatialQueryJob =
            scope.launch {
                try {
                    val result = container.cloudSync.querySpatialBboxVerified(minLat, minLon, maxLat, maxLon)
                    if (generation != spatialQueryGeneration) return@launch
                    spatialQueryMatches = result
                    spatialQueryError = null
                    spatialQueryCompleted = true
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    if (generation != spatialQueryGeneration) return@launch
                    spatialQueryMatches = emptyList()
                    spatialQueryError = e.message?.takeIf { it.isNotBlank() } ?: "框选空间查询失败，请稍后重试"
                    spatialQueryCompleted = true
                } finally {
                    if (generation == spatialQueryGeneration) {
                        isQueryingSpatial = false
                        spatialQueryJob = null
                    }
                }
            }
    }

    // If Explore is re-entered while a spatial query was in flight, its saved shape has
    // completed=false: restart it instead of showing a fake confirmed-empty result.
    LaunchedEffect(Unit) {
        if (!spatialQueryCompleted && !isQueryingSpatial && spatialQueryError == null) {
            when (val shape = spatialQueryShape) {
                is SpatialQueryShape.Point -> runSpatialQuery(shape.lat, shape.lon, shape.radiusMeters.roundToInt())
                is SpatialQueryShape.Bbox -> runSpatialBboxQuery(shape.minLat, shape.minLon, shape.maxLat, shape.maxLon)
                null -> spatialQueryPin?.let { runSpatialQuery(it.lat, it.lon) }
            }
        }
    }

    LaunchedEffect(pendingReplay?.id) {
        val rec = pendingReplay ?: return@LaunchedEffect
        selectLocalTrack(rec)
        onConsumedReplay()
    }

    // Restore a selected cloud/local track after its tab left composition (or after process
    // recreation, when metadata arrives later). Only metadata and the saved playback index/speed
    // return; points are reloaded without cancelling that load when the metadata lists refresh.
    LaunchedEffect(selectedTrackKey, cloudState.tracks, localTracks) {
        val key = selectedTrackKey ?: return@LaunchedEffect
        if (selectedTrack?.id == key) return@LaunchedEffect
        val cloud = cloudState.tracks.firstOrNull { it.id == key }
        if (cloud != null) {
            val target = ActiveExploreTrack.fromCloud(cloud)
            selectedTrack = target
            selectedTrackPoints = null
            isLoadingTrackPoints = true
            scope.launch {
                val pts = runCatching { container.cloudSync.loadCloudTrackPoints(cloud.id) }.getOrDefault(emptyList())
                if (selectedTrack?.id == key) {
                    selectedTrackPoints = pts
                    playbackIndex = if (pts.isEmpty()) 0 else playbackIndex.coerceIn(0, pts.size - 1)
                    isLoadingTrackPoints = false
                }
            }
            return@LaunchedEffect
        }
        val rec = localTracks.firstOrNull { "local-${it.id}" == key } ?: return@LaunchedEffect
        val target = ActiveExploreTrack.fromLocal(rec)
        selectedTrack = target
        selectedTrackPoints = null
        isLoadingTrackPoints = true
        scope.launch {
            val pts = runCatching { container.trackStore.loadFullPoints(rec) }.getOrDefault(emptyList())
            if (selectedTrack?.id == key) {
                selectedTrackPoints = pts
                playbackIndex = if (pts.isEmpty()) 0 else playbackIndex.coerceIn(0, pts.size - 1)
                isLoadingTrackPoints = false
            }
        }
    }

    LaunchedEffect(cloudState.tracks.size) {
        if (!didInitialAutoFit && cloudState.tracks.isNotEmpty()) {
            val tr = cloudState.tracks.first()
            didInitialAutoFit = true
            fitWgsBounds(tr.minLat, tr.maxLat, tr.minLon, tr.maxLon, 140)
        }
    }

    LaunchedEffect(mode, blePhase, sysInfo?.locationValid) {
        if (!didInitialAutoFit && cloudState.tracks.isEmpty()) {
            val info = sysInfo
            if (info != null && info.locationValid) {
                cameraRequest = MapCameraRequest.Centered(info.latitude, info.longitude, 15.0)
                didInitialAutoFit = true
            }
        }
    }

    LaunchedEffect(isPlaying, playbackSpeed, selectedTrackPoints) {
        if (!isPlaying) return@LaunchedEffect
        while (isActive && isPlaying) {
            delay(50)
            if (isScrubbingPlayback) continue
            val pts = selectedTrackPoints ?: break
            if (pts.size < 2) {
                isPlaying = false
                break
            }
            val next = playbackIndex + max(1, playbackSpeed)
            if (next >= pts.size - 1) {
                playbackIndex = pts.size - 1
                isPlaying = false
                break
            }
            playbackIndex = next
        }
    }

    val liveCoord: PreviewCoord? =
        sysInfo
            ?.takeIf { it.locationValid && it.latitude != 0.0 && it.longitude != 0.0 }
            ?.let { PreviewCoord(it.latitude, it.longitude) } ?: container.ble.lastLiveTrailCoord
    val requestedOverlayStrategy: MapOverlayStrategy =
        when (mode) {
            ExploreMode.FOG -> if (fogLod == FogLodPreference.HYBRID) MapOverlayStrategy.HYBRID else MapOverlayStrategy.FINE_ONLY
            ExploreMode.REGIONS -> MapOverlayStrategy.REGIONS_ONLY
            ExploreMode.TRACKS -> MapOverlayStrategy.NONE
        }
    // Fog / visited-region shading belongs to the signed-in or cached cloud world. With no cloud
    // data at all (fresh install, logged out) the OpenFreeMap basemap stays crisp and readable;
    // an empty Rust region state would otherwise dim the whole map and draw stray heat outlines.
    val hasCloudOverlayContext =
        authState.isSignedIn ||
            cloudState.tracks.isNotEmpty() ||
            cloudState.visitedRegions.isNotEmpty() ||
            cloudState.stats != null ||
            cloudState.fogRevision > 0L ||
            cloudState.regionRevision > 0L ||
            (runCatching { container.cloudSync.fogStats.tileCount }.getOrNull() ?: 0L) > 0L
    val activeOverlayStrategy: MapOverlayStrategy =
        if (hasCloudOverlayContext) requestedOverlayStrategy else MapOverlayStrategy.NONE
    val activeLodBadgeText: String? =
        when (activeOverlayStrategy) {
            MapOverlayStrategy.NONE -> {
                null
            }

            MapOverlayStrategy.FINE_ONLY -> {
                "精细街道迷雾"
            }

            MapOverlayStrategy.HYBRID -> {
                when {
                    currentZoom >= 10.5f -> "精细街道迷雾"
                    currentZoom < 3.5f -> "国家足迹"
                    currentZoom < 5.5f -> "省级足迹"
                    currentZoom < 7.5f -> "城市足迹"
                    else -> "区县足迹"
                }
            }

            MapOverlayStrategy.REGIONS_ONLY -> {
                when {
                    currentZoom < 3.5f -> "国家足迹"
                    currentZoom < 5.5f -> "省级足迹"
                    currentZoom < 7.5f -> "城市足迹"
                    else -> "区县足迹"
                }
            }
        }

    // Geometry snapshots (computed only when relevant inputs change).
    val overviewSegments: List<List<PreviewCoord>> =
        remember(cloudState.tracks, mode) {
            if (mode != ExploreMode.TRACKS) {
                emptyList()
            } else {
                cloudState.tracks.flatMap { tr ->
                    tr.overviewCoords.mapNotNull { seg ->
                        if (seg.size < 2) null else seg.mapNotNull { c -> if (c.size >= 2) PreviewCoord(c[1], c[0]) else null }
                    }
                }
            }
        }
    val selectedSegments: List<List<PreviewCoord>> =
        remember(selectedTrack?.id, selectedTrackPoints, isLoadingTrackPoints) {
            val pts = selectedTrackPoints
            if (pts != null && pts.size >= 2) {
                // Web parity: every fix, breaking only on a real >2 km haversine discontinuity.
                buildTrackSegments(pts)
            } else {
                val fallback = selectedTrack
                when {
                    fallback == null -> {
                        emptyList()
                    }

                    fallback.cloudTrack != null -> {
                        fallback.cloudTrack.overviewCoords.mapNotNull { seg ->
                            if (seg.size < 2) null else seg.mapNotNull { c -> if (c.size >= 2) PreviewCoord(c[1], c[0]) else null }
                        }
                    }

                    else -> {
                        listOf(fallback.localRecord?.previewCoords ?: emptyList())
                    }
                }
            }
        }
    val playbackPoint: PreviewCoord? =
        selectedTrackPoints
            ?.takeIf { it.isNotEmpty() }
            ?.let { pts -> pts[playbackIndex.coerceIn(0, pts.size - 1)] }
            ?.let { PreviewCoord(it.latitude, it.longitude) }
    val startPoint: PreviewCoord? =
        selectedTrackPoints
            ?.takeIf { it.size >= 2 }
            ?.let {
                val p = it.first()
                PreviewCoord(p.latitude, p.longitude)
            }
            ?: selectedTrack
                ?.cloudTrack
                ?.overviewCoords
                ?.firstOrNull()
                ?.takeIf { it.size >= 2 }
                ?.let { PreviewCoord(it.first()[1], it.first()[0]) }
            ?: selectedTrack
                ?.localRecord
                ?.previewCoords
                ?.takeIf { it.size >= 2 }
                ?.firstOrNull()
    val endPoint: PreviewCoord? =
        selectedTrackPoints
            ?.takeIf { it.size >= 2 }
            ?.let {
                val p = it.last()
                PreviewCoord(p.latitude, p.longitude)
            }
            ?: selectedTrack
                ?.cloudTrack
                ?.overviewCoords
                ?.lastOrNull()
                ?.takeIf { it.size >= 2 }
                ?.let { PreviewCoord(it.last()[1], it.last()[0]) }
            ?: selectedTrack
                ?.localRecord
                ?.previewCoords
                ?.takeIf { it.size >= 2 }
                ?.lastOrNull()

    val mapSnapshot =
        MapDataSnapshot(
            strategy = activeOverlayStrategy,
            fogHandle = container.cloudSync.fogHandle,
            regionHandle = container.cloudSync.regionHandle,
            visitedRegions = cloudState.visitedRegions,
            fogStyle = fogStyle,
            fogOpacity = fogOpacity,
            selectedRegionRid = if (mode == ExploreMode.REGIONS) selectedRegionRid else 0,
            overviewSegments = overviewSegments,
            selectedSegments = selectedSegments,
            playbackPoint = playbackPoint,
            liveCoord = liveCoord,
            liveEpeMeters = skyState.lastEpe?.epe2dM,
            liveTrailSegments = liveTrail,
            queryPin = spatialQueryPin,
            spatialShape = spatialQueryShape,
            startPoint = startPoint,
            endPoint = endPoint,
        )

    val currentLevelRegions: List<CloudVisitedRegion> =
        remember(cloudState.visitedRegions, regionParentStack, searchText) {
            val all = cloudState.visitedRegions
            val targetParentId = regionParentStack.lastOrNull()?.rid
            val list =
                if (targetParentId != null) {
                    all.filter { it.parentRid == targetParentId }
                } else {
                    val roots = all.filter { it.level == 0 || it.parentRid == null }
                    if (roots.isEmpty()) all else roots
                }
            val q = searchText.trim().lowercase()
            val filtered = if (q.isEmpty()) list else list.filter { it.nameZh.lowercase().contains(q) || it.nameEn.lowercase().contains(q) }
            filtered.sortedWith(compareByDescending<CloudVisitedRegion> { it.heat }.thenByDescending { it.exploredAreaKm2 })
        }
    val filteredTracks: List<CloudTrackMetadata> =
        remember(cloudState.tracks, searchText) {
            val q = searchText.trim().lowercase()
            if (q.isEmpty()) {
                cloudState.tracks
            } else {
                cloudState.tracks.filter {
                    it.title.lowercase().contains(q) || it.date.lowercase().contains(q) || it.id.lowercase().contains(q)
                }
            }
        }

    BoxWithConstraints(modifier.fillMaxSize().clipToBounds()) {
        val totalHeight = maxHeight
        val miniHeight =
            if (selectedTrack != null) {
                if (hasCloudStats) 184.dp else 132.dp
            } else {
                78.dp
            }
        val mediumHeight = maxOf(290.dp, minOf(380.dp, totalHeight * 0.44f))
        val expandedHeight = maxOf(440.dp, totalHeight * 0.78f)
        val maxDrawerHeight = totalHeight * 0.84f
        val sheetHeight = minOf(maxDrawerHeight, expandedHeight)
        val maxOffsetPx = with(density) { (sheetHeight - miniHeight).coerceAtLeast(0.dp).toPx() }

        fun targetOffsetPx(d: ExploreDrawerDetent): Float =
            with(density) {
                when (d) {
                    ExploreDrawerDetent.MINI -> (sheetHeight - miniHeight).coerceAtLeast(0.dp).toPx()
                    ExploreDrawerDetent.MEDIUM -> (sheetHeight - mediumHeight).coerceAtLeast(0.dp).toPx()
                    ExploreDrawerDetent.EXPANDED -> 0f
                }
            }
        val offset = remember { Animatable(targetOffsetPx(detent)) }
        var draggingDrawer by remember { mutableStateOf(false) }
        LaunchedEffect(detent, miniHeight, mediumHeight, expandedHeight) {
            if (!draggingDrawer) {
                offset.animateTo(targetOffsetPx(detent), spring(dampingRatio = 0.84f, stiffness = Spring.StiffnessMediumLow))
            }
        }

        // -------------------- Full-screen MapLibre map --------------------
        TraceveilMapView(
            snapshot = mapSnapshot,
            styleChoice = mapStyle,
            cameraRequest = cameraRequest,
            mvtFetcher = { z, x, y ->
                container.cloudSync.cachedRegionMvtTileSync(z, x, y)
                    ?: runCatching { container.cloudSync.fetchRegionMvtTile(z, x, y) }.getOrDefault(ByteArray(0))
            },
            onZoomChanged = { z ->
                if (abs(z - currentZoom) >= 0.25) currentZoom = z.toFloat()
            },
            onLongPressWgs = { lat, lon -> runSpatialQuery(lat, lon) },
            onStyleLoaded = {},
            showRailway = showRailway,
            showTerrain = showTerrain,
            isDrawingBbox = isDrawingBbox,
            onBboxDrawnWgs = { minLat, minLon, maxLat, maxLon ->
                haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                runSpatialBboxQuery(minLat, minLon, maxLat, maxLon)
            },
            modifier = Modifier.fillMaxSize(),
        )

        // Soft top scrim keeps the light status-bar icons legible over both bright and dark
        // basemaps (OpenFreeMap Bright can be nearly cream while the app uses a dark theme).
        Box(
            Modifier
                .align(Alignment.TopCenter)
                .fillMaxWidth()
                .height(112.dp)
                .background(
                    Brush.verticalGradient(
                        listOf(Color(0xA6000000), Color(0x66000000), Color.Transparent),
                    ),
                ),
        )

        // -------------------- Top floating HUD --------------------
        Column(
            Modifier
                .fillMaxWidth()
                .statusBarsPadding()
                .padding(top = 8.dp),
        ) {
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 14.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                // Compact glass capsule: 48 dp shell, 40 dp pills with 4 dp inset. Plain
                // selectable rows avoid M3 Surface's 48 dp minimum inflating each pill to 54 dp.
                Surface(
                    shape = CircleShape,
                    color = traceColors().glass,
                    border = BorderStroke(1.dp, traceColors().glassBorder),
                    shadowElevation = 6.dp,
                ) {
                    Row(Modifier.padding(4.dp), verticalAlignment = Alignment.CenterVertically) {
                        ExploreMode.entries.forEach { m ->
                            val selected = mode == m
                            val icon =
                                when (m) {
                                    ExploreMode.FOG -> Icons.Rounded.Cloud
                                    ExploreMode.REGIONS -> Icons.Rounded.Public
                                    ExploreMode.TRACKS -> Icons.Rounded.Timeline
                                }
                            val onSky = MaterialTheme.colorScheme.onSecondary
                            Row(
                                Modifier
                                    .height(40.dp)
                                    .clip(CircleShape)
                                    .background(if (selected) traceColors().sky else Color.Transparent)
                                    .selectable(
                                        selected = selected,
                                        role = Role.Tab,
                                        onClick = {
                                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                                            mode = m
                                            if (m == ExploreMode.REGIONS &&
                                                detent == ExploreDrawerDetent.MINI
                                            ) {
                                                detent = ExploreDrawerDetent.MEDIUM
                                            }
                                        },
                                    ).padding(horizontal = 8.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(4.dp),
                            ) {
                                Icon(
                                    icon,
                                    contentDescription = null,
                                    tint = if (selected) onSky else MaterialTheme.colorScheme.onSurface,
                                    modifier = Modifier.size(16.dp),
                                )
                                Text(
                                    m.label,
                                    style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                                    color = if (selected) onSky else MaterialTheme.colorScheme.onSurface,
                                    maxLines = 1,
                                )
                            }
                        }
                    }
                }
                Spacer(Modifier.weight(1f))
                // On narrow phones the signed-in refresh button also shares this row; cap the
                // pill so its device name ellipsizes instead of pushing controls off-screen.
                ConnectionPill(
                    phase = blePhase,
                    onClick = onOpenDevicePicker,
                    onMap = true,
                    modifier = Modifier.widthIn(max = 124.dp),
                )
                if (authState.isSignedIn) {
                    Surface(
                        onClick = {
                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            scope.launch { container.cloudSync.refreshFromCloud(container.trackStore.asCloudTrackStore()) }
                        },
                        enabled = !cloudState.isRefreshing,
                        shape = CircleShape,
                        color = traceColors().glass,
                        border = BorderStroke(1.dp, traceColors().glassBorder),
                        shadowElevation = 5.dp,
                    ) {
                        Box(Modifier.size(36.dp), contentAlignment = Alignment.Center) {
                            if (cloudState.isRefreshing) {
                                CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp, color = traceColors().sky)
                            } else {
                                Icon(
                                    Icons.Rounded.Refresh,
                                    contentDescription = "刷新云端数据",
                                    tint = MaterialTheme.colorScheme.onSurface,
                                    modifier = Modifier.size(18.dp),
                                )
                            }
                        }
                    }
                }
            }

            Row(
                Modifier.fillMaxWidth().padding(horizontal = 14.dp).padding(top = 10.dp),
                verticalAlignment = Alignment.Top,
            ) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    if (activeLodBadgeText != null) {
                        Surface(
                            shape = CircleShape,
                            color = traceColors().glass,
                            border = BorderStroke(1.dp, traceColors().glassBorder),
                            shadowElevation = 4.dp,
                        ) {
                            Row(
                                Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Box(
                                    Modifier
                                        .size(6.dp)
                                        .clip(CircleShape)
                                        .background(if (activeLodBadgeText.contains("精细")) traceColors().sky else traceColors().emerald),
                                )
                                Text(activeLodBadgeText, style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold))
                            }
                        }
                    }
                    if (spatialPanelOpen || spatialQueryShape != null || spatialQueryPin != null) {
                        SpatialQueryBanner(
                            tool = spatialTool,
                            radiusMeters = spatialRadiusMeters,
                            shape = spatialQueryShape,
                            isDrawingBbox = isDrawingBbox,
                            querying = isQueryingSpatial,
                            interrupted =
                                spatialQueryShape != null &&
                                    !isQueryingSpatial &&
                                    !spatialQueryCompleted &&
                                    spatialQueryError == null,
                            error = spatialQueryError,
                            matches = spatialQueryMatches,
                            tracks = cloudState.tracks,
                            onSelectTool = { next ->
                                spatialTool = next
                                if (next == SpatialQueryTool.BBOX) {
                                    isDrawingBbox = true
                                } else {
                                    isDrawingBbox = false
                                }
                            },
                            onSelectRadius = { nextRadius ->
                                spatialRadiusMeters = nextRadius
                                val currentPoint =
                                    (spatialQueryShape as? SpatialQueryShape.Point)
                                        ?: spatialQueryPin?.let {
                                            SpatialQueryShape.Point(it.lat, it.lon, nextRadius.toDouble())
                                        }
                                if (currentPoint != null) {
                                    runSpatialQuery(currentPoint.lat, currentPoint.lon, nextRadius)
                                }
                            },
                            onToggleDrawBbox = { isDrawingBbox = !isDrawingBbox },
                            onSelectMatch = { match ->
                                cloudState.tracks.firstOrNull { it.id == match.trackId }?.let { selectCloudTrack(it) }
                            },
                            onClose = {
                                cancelSpatialQuery()
                                spatialPanelOpen = false
                                isDrawingBbox = false
                                spatialQueryPin = null
                                spatialQueryShape = null
                                spatialQueryMatches = emptyList()
                                spatialQueryError = null
                                spatialQueryCompleted = false
                                isQueryingSpatial = false
                            },
                        )
                    }
                }
                Spacer(Modifier.width(10.dp))
                // Right floating controls: 48 dp touch boxes with 40 dp discs packed edge to edge
                // give an iOS-like 8 dp visual gap. The 4 dp x-offset recentres those discs on the
                // 14 dp HUD inset (boxes keep an invisible 4 dp margin inside the screen edge).
                Column(
                    modifier = Modifier.offset(x = 4.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(0.dp),
                ) {
                    Box {
                        MapRoundButton(icon = Icons.Rounded.Layers, label = "选择底图样式", active = false, onClick = { showStyleMenu = true })
                        DropdownMenu(expanded = showStyleMenu, onDismissRequest = { showStyleMenu = false }) {
                            MapStyleChoice.entries.forEach { choice ->
                                DropdownMenuItem(
                                    text = {
                                        Row(verticalAlignment = Alignment.CenterVertically) {
                                            Text(choice.label, style = MaterialTheme.typography.bodyMedium)
                                            Spacer(Modifier.width(8.dp))
                                            if (choice ==
                                                mapStyle
                                            ) {
                                                Icon(
                                                    Icons.Rounded.CheckCircle,
                                                    contentDescription = null,
                                                    tint = traceColors().emerald,
                                                    modifier = Modifier.size(16.dp),
                                                )
                                            }
                                        }
                                    },
                                    onClick = {
                                        container.settings.setMapStyle(choice)
                                        showStyleMenu = false
                                    },
                                )
                            }
                        }
                    }
                    MapRoundButton(
                        icon = Icons.Rounded.Tune,
                        label = "地图与迷雾设置",
                        active = activeOverlayStrategy != MapOverlayStrategy.NONE,
                        onClick = { showFogSheet = true },
                    )
                    MapRoundButton(
                        icon = Icons.Rounded.Search,
                        label = "空间反查",
                        active = spatialPanelOpen || spatialQueryShape != null,
                        onClick = {
                            if (spatialPanelOpen && spatialQueryShape == null) {
                                spatialPanelOpen = false
                                isDrawingBbox = false
                            } else {
                                spatialPanelOpen = true
                            }
                        },
                    )
                    if (cloudState.tracks.isNotEmpty()) {
                        MapRoundButton(icon = Icons.Rounded.OpenInFull, label = "适配全部轨迹", active = false, onClick = { fitAllTracks() })
                    }
                    if (liveCoord != null) {
                        MapRoundButton(icon = Icons.Rounded.MyLocation, label = "定位到实时位置", active = true, onClick = {
                            cameraRequest = MapCameraRequest.Centered(liveCoord!!.lat, liveCoord!!.lon, 15.2)
                        })
                    }
                }
            }
        }

        // -------------------- Bottom 3-detent drawer --------------------
        Surface(
            modifier =
                Modifier
                    .align(Alignment.BottomCenter)
                    .padding(horizontal = 10.dp)
                    .fillMaxWidth()
                    .height(sheetHeight)
                    .graphicsLayer { translationY = offset.value }
                    .shadow(14.dp, RoundedCornerShape(28.dp)),
            shape = RoundedCornerShape(28.dp),
            color =
                if (traceColors().isDark) {
                    MaterialTheme.colorScheme.surfaceContainerLow.copy(alpha = 0.97f)
                } else {
                    MaterialTheme.colorScheme.surfaceBright.copy(alpha = 0.98f)
                },
            border = BorderStroke(1.dp, traceColors().glassBorder),
            tonalElevation = 0.dp,
        ) {
            Column(Modifier.fillMaxSize()) {
                // Drag handle + compact header (drag gesture only here, list scrolls freely below)
                Column(
                    Modifier
                        .fillMaxWidth()
                        .pointerInput(Unit) {
                            detectVerticalDragGestures(
                                onDragStart = {
                                    draggingDrawer = true
                                    scope.launch { offset.stop() }
                                },
                                onVerticalDrag = { change, dragAmount ->
                                    change.consume()
                                    scope.launch {
                                        offset.snapTo((offset.value + dragAmount).coerceIn(0f, maxOffsetPx))
                                    }
                                },
                                onDragEnd = {
                                    draggingDrawer = false
                                    val current = offset.value
                                    val nearest =
                                        listOf(ExploreDrawerDetent.EXPANDED, ExploreDrawerDetent.MEDIUM, ExploreDrawerDetent.MINI)
                                            .minByOrNull { abs(targetOffsetPx(it) - current) } ?: ExploreDrawerDetent.MINI
                                    detent = nearest
                                    scope.launch {
                                        offset
                                            .animateTo(
                                                targetOffsetPx(nearest),
                                                spring(dampingRatio = 0.84f, stiffness = Spring.StiffnessMediumLow),
                                            )
                                    }
                                },
                                onDragCancel = {
                                    draggingDrawer = false
                                    scope.launch {
                                        offset
                                            .animateTo(
                                                targetOffsetPx(detent),
                                                spring(dampingRatio = 0.84f, stiffness = Spring.StiffnessMediumLow),
                                            )
                                    }
                                },
                            )
                        },
                ) {
                    Box(
                        Modifier
                            .padding(top = 9.dp)
                            .align(Alignment.CenterHorizontally)
                            .size(width = 38.dp, height = 4.dp)
                            .clip(CircleShape)
                            .background(MaterialTheme.colorScheme.outlineVariant),
                    )
                    val cycleDetent = {
                        detent =
                            when (detent) {
                                ExploreDrawerDetent.MINI -> ExploreDrawerDetent.MEDIUM
                                ExploreDrawerDetent.MEDIUM -> ExploreDrawerDetent.EXPANDED
                                ExploreDrawerDetent.EXPANDED -> ExploreDrawerDetent.MINI
                            }
                    }
                    if (!hasCloudStats && selectedTrack == null) {
                        UnsignedHeroPrompt(
                            modifier =
                                Modifier.clickable(
                                    interactionSource = remember { MutableInteractionSource() },
                                    indication = null,
                                ) { cycleDetent() },
                            onLogin = onNavigateToCloudLogin,
                        )
                    } else if (hasCloudStats) {
                        val fogStats = runCatching { container.cloudSync.fogStats }.getOrNull()
                        val area =
                            if ((fogStats?.tileCount ?: 0L) >
                                0
                            ) {
                                fogStats!!.exploredAreaKm2
                            } else {
                                (cloudState.stats?.exploredAreaKm2 ?: 0.0)
                            }
                        val leafRegions = cloudState.visitedRegions.count { it.level == 3 }
                        val regionDisplay = if (leafRegions > 0) leafRegions else cloudState.visitedRegions.size
                        DrawerHeaderStats(
                            areaKm2 = area,
                            trackCount = cloudState.tracks.size,
                            regionCount = regionDisplay,
                            modifier =
                                Modifier.clickable(
                                    interactionSource = remember { MutableInteractionSource() },
                                    indication = null,
                                ) { cycleDetent() },
                        )
                    }
                }
                // Playback controls stay outside the header drag gesture so horizontal slider
                // scrubbing and button taps are never claimed by drawer dragging.
                if (selectedTrack != null) {
                    PlaybackBar(
                        track = selectedTrack!!,
                        points = selectedTrackPoints,
                        isLoading = isLoadingTrackPoints,
                        playbackIndex = playbackIndex,
                        isPlaying = isPlaying,
                        speed = playbackSpeed,
                        onTogglePlay = {
                            if (isPlaying) {
                                stopPlayback()
                            } else {
                                val pts = selectedTrackPoints
                                if (pts != null && pts.size >= 2) {
                                    if (playbackIndex >= pts.size - 1) playbackIndex = 0
                                    isPlaying = true
                                }
                            }
                        },
                        onCycleSpeed = {
                            playbackSpeed =
                                when (playbackSpeed) {
                                    1 -> 8;
                                    8 -> 32;
                                    else -> 1
                                }
                        },
                        onScrubStart = { isScrubbingPlayback = true },
                        onScrub = { playbackIndex = it.coerceIn(0, (selectedTrackPoints?.size ?: 1) - 1) },
                        onScrubFinished = { isScrubbingPlayback = false },
                        onClose = {
                            stopPlayback()
                            selectedTrack = null
                            selectedTrackKey = null
                            selectedTrackPoints = null
                            playbackIndex = 0
                            isLoadingTrackPoints = false
                        },
                    )
                }
                SoftDivider(Modifier.padding(top = 2.dp))
                // Search & breadcrumb bar
                SearchAndBreadcrumb(
                    mode = mode,
                    searchText = searchText,
                    onSearchChange = { searchText = it },
                    stack = regionParentStack,
                    onGlobal = {
                        regionParentRids = emptyList()
                        selectedRegionRid = 0
                    },
                    onCrumb = { idx, reg ->
                        regionParentRids = regionParentRids.take(idx + 1)
                        flyToRegion(reg)
                    },
                )
                if (mode == ExploreMode.REGIONS) {
                    RegionBrowserList(
                        regions = currentLevelRegions,
                        allRegions = cloudState.visitedRegions,
                        selectedRid = selectedRegionRid,
                        onRegionClick = { reg ->
                            val hasChildren = cloudState.visitedRegions.any { it.parentRid == reg.rid }
                            selectedRegionRid = reg.rid
                            flyToRegion(reg)
                            if (hasChildren) regionParentRids = regionParentRids + reg.rid
                        },
                        modifier = Modifier.fillMaxWidth().weight(1f),
                    )
                } else {
                    TrackBrowserList(
                        tracks = filteredTracks,
                        hasAnyCloudTracks = cloudState.tracks.isNotEmpty(),
                        selectedTrackId = selectedTrack?.id,
                        onTrackClick = { tr -> selectCloudTrack(tr) },
                        modifier = Modifier.fillMaxWidth().weight(1f),
                    )
                }
            }
        }

        // -------------------- Fog settings bottom sheet --------------------
        if (showFogSheet) {
            FogSettingsSheet(
                fogLod = fogLod,
                fogStyle = fogStyle,
                fogOpacity = fogOpacity,
                showRailway = showRailway,
                showTerrain = showTerrain,
                isSignedIn = authState.isSignedIn,
                rebuildStage = cloudState.rebuildStage,
                rebuildMessage = rebuildMessage,
                rebuildIsError = rebuildIsError,
                onFogLodChange = { container.settings.setFogLod(it) },
                onFogStyleChange = { container.settings.setFogStyle(it) },
                onFogOpacityChange = { container.settings.setFogOpacity(it) },
                onShowRailwayChange = { container.settings.setShowRailway(it) },
                onShowTerrainChange = { container.settings.setShowTerrain(it) },
                onRequestRebuildFog = { showConfirmRebuild = true },
                onDismiss = { showFogSheet = false },
            )
        }

        if (showConfirmRebuild) {
            AlertDialog(
                onDismissRequest = { showConfirmRebuild = false },
                title = { Text("全量重刷全局迷雾？") },
                text = {
                    Text("将拉取云端全部 GPSL0 轨迹，在本机通过 Rust 重新光栅化迷雾与行政区划热力并写回云端。轨迹较多时可能需要数十秒。")
                },
                confirmButton = {
                    TextButton(
                        onClick = {
                            showConfirmRebuild = false
                            rebuildMessage = null
                            rebuildIsError = false
                            scope.launch {
                                runCatching { container.cloudSync.rebuildGlobalFog() }
                                    .onSuccess { stats ->
                                        rebuildIsError = false
                                        rebuildMessage =
                                            String.format(
                                                Locale.US,
                                                "全局迷雾重刷完成：%d 瓦片 · %.2f km²",
                                                stats.tileCount,
                                                stats.exploredAreaKm2,
                                            )
                                    }.onFailure { err ->
                                        rebuildIsError = true
                                        rebuildMessage = err.message ?: "全量重刷失败"
                                    }
                            }
                        },
                    ) {
                        Text("开始重刷")
                    }
                },
                dismissButton = {
                    TextButton(onClick = { showConfirmRebuild = false }) {
                        Text("取消")
                    }
                },
            )
        }
    }
}

@Composable
private fun MapRoundButton(
    icon: ImageVector,
    label: String,
    active: Boolean,
    onClick: () -> Unit,
) {
    // 48 dp Material touch target around a compact 40 dp glass disc.
    Box(
        Modifier
            .size(48.dp)
            .clip(CircleShape)
            .clickable(role = Role.Button, onClickLabel = label, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Surface(
            shape = CircleShape,
            color = traceColors().glass,
            border = BorderStroke(1.dp, traceColors().glassBorder),
            shadowElevation = 5.dp,
        ) {
            Box(Modifier.size(40.dp), contentAlignment = Alignment.Center) {
                Icon(
                    icon,
                    contentDescription = label,
                    tint = if (active) traceColors().sky else MaterialTheme.colorScheme.onSurface,
                    modifier = Modifier.size(20.dp),
                )
            }
        }
    }
}

@Composable
private fun UnsignedHeroPrompt(
    modifier: Modifier = Modifier,
    onLogin: () -> Unit,
) {
    val extra = traceColors()
    Row(
        modifier.fillMaxWidth().padding(horizontal = 14.dp).padding(top = 6.dp, bottom = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier.size(40.dp).clip(RoundedCornerShape(12.dp)).background(extra.sky.copy(alpha = 0.14f)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(Icons.Rounded.Cloud, contentDescription = null, tint = extra.sky, modifier = Modifier.size(22.dp))
        }
        Spacer(Modifier.width(10.dp))
        Column(Modifier.weight(1f)) {
            Text("登录云端同步探索迷雾", style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
            Text(
                "支持 Cloudflare Access OAuth，离线缓存随时查看",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Spacer(Modifier.width(8.dp))
        Surface(onClick = onLogin, shape = CircleShape, color = extra.sky) {
            Text(
                "去登录",
                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                color = MaterialTheme.colorScheme.onSecondary,
                modifier = Modifier.padding(horizontal = 13.dp, vertical = 7.dp),
            )
        }
    }
}

@Composable
private fun DrawerHeaderStats(
    areaKm2: Double,
    trackCount: Int,
    regionCount: Int,
    modifier: Modifier = Modifier,
) {
    val extra = traceColors()
    Row(
        modifier.fillMaxWidth().padding(horizontal = 12.dp).padding(top = 4.dp, bottom = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        MiniHeroStat(
            if (areaKm2 >= 100) String.format(Locale.US, "%.0f km²", areaKm2) else String.format(Locale.US, "%.1f km²", areaKm2),
            "已探索面积",
            extra.sky,
            Modifier.weight(1f),
        )
        Box(Modifier.width(1.dp).height(26.dp).background(MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f)))
        MiniHeroStat("$trackCount", "云端轨迹", extra.emerald, Modifier.weight(1f))
        Box(Modifier.width(1.dp).height(26.dp).background(MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f)))
        MiniHeroStat("$regionCount", "点亮区域", extra.amber, Modifier.weight(1f))
    }
}

@Composable
private fun MiniHeroStat(
    value: String,
    label: String,
    color: Color,
    modifier: Modifier = Modifier,
) {
    Column(modifier, horizontalAlignment = Alignment.CenterHorizontally) {
        Text(
            value,
            style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
            color = color,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Text(label, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1)
    }
}

@Composable
private fun PlaybackBar(
    track: ActiveExploreTrack,
    points: List<GpsPoint>?,
    isLoading: Boolean,
    playbackIndex: Int,
    isPlaying: Boolean,
    speed: Int,
    onTogglePlay: () -> Unit,
    onCycleSpeed: () -> Unit,
    onScrubStart: () -> Unit,
    onScrub: (Int) -> Unit,
    onScrubFinished: () -> Unit,
    onClose: () -> Unit,
) {
    val extra = traceColors()
    val cs = MaterialTheme.colorScheme
    Column(
        Modifier
            .fillMaxWidth()
            .padding(horizontal = 12.dp)
            .padding(bottom = 6.dp)
            .clip(RoundedCornerShape(16.dp))
            .background(cs.surfaceContainerHigh.copy(alpha = 0.7f))
            .padding(horizontal = 11.dp, vertical = 8.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                    Text(
                        track.title,
                        style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    if (track.isLocalOffline) StatusPill("本机预览", extra.indigo, container = extra.indigo.copy(alpha = 0.16f))
                }
                Text(
                    buildList {
                        if (!sameDayLabel(track.title, track.date)) add(track.date)
                        add(Formatters.distance(track.distanceM))
                        add("爬升 ${track.elevGainM.toInt()}m")
                    }.joinToString(" · "),
                    style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace, fontSize = 10.sp),
                    color = cs.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            if (isLoading) {
                CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp, color = extra.sky)
                Spacer(Modifier.width(6.dp))
            } else if (points != null && points.size >= 2) {
                Surface(onClick = onTogglePlay, shape = CircleShape, color = extra.sky) {
                    Box(Modifier.size(30.dp), contentAlignment = Alignment.Center) {
                        Icon(
                            if (isPlaying) Icons.Rounded.Pause else Icons.Rounded.PlayArrow,
                            contentDescription = if (isPlaying) "暂停" else "播放",
                            tint = MaterialTheme.colorScheme.onSecondary,
                            modifier = Modifier.size(18.dp),
                        )
                    }
                }
                Spacer(Modifier.width(6.dp))
                Surface(onClick = onCycleSpeed, shape = CircleShape, color = cs.onSurface.copy(alpha = 0.08f)) {
                    Text(
                        "$speed×",
                        style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Bold),
                        modifier =
                            Modifier
                                .padding(horizontal = 7.dp, vertical = 5.dp)
                                .semantics { contentDescription = "播放速度 $speed×，点按切换" },
                    )
                }
                Spacer(Modifier.width(5.dp))
            }
            IconButton(onClick = onClose, modifier = Modifier.size(48.dp)) {
                Icon(Icons.Rounded.Close, contentDescription = "关闭轨迹", tint = cs.onSurfaceVariant, modifier = Modifier.size(19.dp))
            }
        }
        val pts = points
        if (pts != null && pts.size >= 2) {
            val idx = playbackIndex.coerceIn(0, pts.size - 1)
            val cur = pts[idx]
            val speedKmh =
                remember(idx, pts) {
                    if (idx <= 0) {
                        0.0
                    } else {
                        val prev = pts[idx - 1]
                        val dt = if (cur.timestamp > prev.timestamp) (cur.timestamp - prev.timestamp).toDouble() else 0.0
                        if (dt <= 0) {
                            0.0
                        } else {
                            val d = CoordTransform.haversineMeters(prev.latitude, prev.longitude, cur.latitude, cur.longitude)
                            (d / dt * 3.6).let { v -> if (v <= 350) v else 0.0 }
                        }
                    }
                }
            Spacer(Modifier.height(2.dp))
            Slider(
                value = idx.toFloat(),
                onValueChange = { value ->
                    onScrubStart()
                    onScrub(value.roundToInt().coerceIn(0, pts.size - 1))
                },
                onValueChangeFinished = onScrubFinished,
                valueRange = 0f..(pts.size - 1).toFloat(),
                modifier = Modifier.height(26.dp),
                colors =
                    SliderDefaults
                        .colors(
                            thumbColor = Color(0xFFF97316),
                            activeTrackColor = Color(0xFFF97316),
                            inactiveTrackColor = Color(0xFFF97316).copy(alpha = 0.2f),
                        ),
            )
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    Formatters.timeOnly(cur.timestamp * 1000L),
                    style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace, fontSize = 10.sp),
                    color = cs.onSurfaceVariant,
                )
                Text(
                    String.format(Locale.US, "%.1f km/h", speedKmh),
                    style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace, fontSize = 10.sp),
                    color = cs.onSurfaceVariant,
                )
                Text(
                    String.format(Locale.US, "%.0f m", cur.altitudeM),
                    style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace, fontSize = 10.sp),
                    color = cs.onSurfaceVariant,
                )
                Spacer(Modifier.weight(1f))
                Text(
                    "${idx + 1}/${pts.size}",
                    style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace, fontSize = 10.sp),
                    color = cs.onSurfaceVariant,
                )
            }
        }
    }
}

@Composable
private fun SearchAndBreadcrumb(
    mode: ExploreMode,
    searchText: String,
    onSearchChange: (String) -> Unit,
    stack: List<CloudVisitedRegion>,
    onGlobal: () -> Unit,
    onCrumb: (Int, CloudVisitedRegion) -> Unit,
) {
    Column(Modifier.fillMaxWidth()) {
        if (mode == ExploreMode.REGIONS && stack.isNotEmpty()) {
            Row(
                Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState())
                    .padding(horizontal = 12.dp)
                    .padding(top = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Surface(onClick = onGlobal, shape = CircleShape, color = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.07f)) {
                    Text(
                        "全球",
                        style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold),
                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
                    )
                }
                stack.forEachIndexed { idx, reg ->
                    Icon(
                        Icons.Rounded.ChevronRight,
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.outline,
                        modifier = Modifier.size(12.dp),
                    )
                    val isLast = idx == stack.lastIndex
                    Surface(
                        onClick = { onCrumb(idx, reg) },
                        shape = CircleShape,
                        color =
                            if (isLast) {
                                traceColors().sky.copy(alpha = 0.16f)
                            } else {
                                MaterialTheme.colorScheme.onSurface
                                    .copy(alpha = 0.07f)
                            },
                    ) {
                        Text(
                            reg.displayName,
                            style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold),
                            color = if (isLast) traceColors().sky else MaterialTheme.colorScheme.onSurface,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp).widthIn(max = 108.dp),
                        )
                    }
                }
            }
        }
        Row(
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp)
                .padding(top = 8.dp, bottom = 6.dp)
                .clip(RoundedCornerShape(12.dp))
                .background(MaterialTheme.colorScheme.onSurface.copy(alpha = 0.055f))
                .padding(horizontal = 10.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                Icons.Rounded.Search,
                contentDescription = null,
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.size(16.dp),
            )
            Spacer(Modifier.width(6.dp))
            Box(Modifier.weight(1f), contentAlignment = Alignment.CenterStart) {
                if (searchText.isEmpty()) {
                    Text(
                        if (mode == ExploreMode.REGIONS) "搜索国家、省份、城市…" else "搜索日期或轨迹名称…",
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                BasicTextField(
                    value = searchText,
                    onValueChange = onSearchChange,
                    singleLine = true,
                    textStyle = MaterialTheme.typography.bodyMedium.copy(color = MaterialTheme.colorScheme.onSurface),
                    modifier = Modifier.fillMaxWidth(),
                )
            }
            if (searchText.isNotEmpty()) {
                IconButton(onClick = { onSearchChange("") }, modifier = Modifier.size(48.dp)) {
                    Icon(
                        Icons.Rounded.Close,
                        contentDescription = "清除搜索",
                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.size(17.dp),
                    )
                }
            }
        }
    }
}

@Composable
private fun TrackBrowserList(
    tracks: List<CloudTrackMetadata>,
    hasAnyCloudTracks: Boolean,
    selectedTrackId: String?,
    onTrackClick: (CloudTrackMetadata) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (tracks.isEmpty()) {
        Box(modifier.fillMaxWidth().padding(top = 28.dp, bottom = 24.dp), contentAlignment = Alignment.Center) {
            Text(
                if (hasAnyCloudTracks) "无匹配轨迹" else "暂无云端轨迹，可在「同步」页上传",
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        return
    }
    LazyColumn(
        modifier = modifier,
        contentPadding = PaddingValues(start = 12.dp, end = 12.dp, top = 2.dp, bottom = 18.dp),
        verticalArrangement = Arrangement.spacedBy(7.dp),
    ) {
        items(tracks, key = { it.id }) { tr ->
            val selected = selectedTrackId == tr.id
            Surface(
                onClick = { onTrackClick(tr) },
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(16.dp),
                color = if (selected) traceColors().sky.copy(alpha = 0.13f) else MaterialTheme.colorScheme.onSurface.copy(alpha = 0.035f),
                border = if (selected) BorderStroke(1.dp, traceColors().sky.copy(alpha = 0.4f)) else null,
            ) {
                Row(Modifier.padding(horizontal = 12.dp, vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            Text(
                                tr.title,
                                style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold),
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f, fill = false),
                            )
                            if (!sameDayLabel(tr.title, tr.date)) {
                                Text(
                                    tr.date,
                                    style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                        Spacer(Modifier.height(4.dp))
                        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                            TrackMeta(icon = Icons.Rounded.Straighten, text = Formatters.distance(tr.distanceM))
                            TrackMeta(icon = Icons.Rounded.Schedule, text = Formatters.duration(tr.durationS))
                            TrackMeta(icon = Icons.Rounded.Terrain, text = "↑${tr.elevGainM.toInt()}m")
                        }
                    }
                    Spacer(Modifier.width(6.dp))
                    Icon(
                        if (selected) Icons.Rounded.CheckCircle else Icons.Rounded.ChevronRight,
                        contentDescription = null,
                        tint = if (selected) traceColors().sky else MaterialTheme.colorScheme.outline.copy(alpha = 0.7f),
                        modifier = Modifier.size(18.dp),
                    )
                }
            }
        }
    }
}

@Composable
private fun TrackMeta(
    icon: ImageVector,
    text: String,
) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(3.dp)) {
        Icon(icon, contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.size(12.dp))
        Text(
            text,
            style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
        )
    }
}

/** True when a title is just the same calendar date as the date badge (e.g. 20261218 vs 2026-12-18). */
private fun sameDayLabel(
    title: String,
    date: String,
): Boolean {
    val titleDigits = title.filter { it.isDigit() }
    val dateDigits = date.filter { it.isDigit() }
    return titleDigits.length >= 8 && titleDigits == dateDigits
}

@Composable
private fun RegionBrowserList(
    regions: List<CloudVisitedRegion>,
    allRegions: List<CloudVisitedRegion>,
    selectedRid: Int,
    onRegionClick: (CloudVisitedRegion) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (regions.isEmpty()) {
        Box(modifier.fillMaxWidth().padding(top = 28.dp, bottom = 24.dp), contentAlignment = Alignment.Center) {
            Text(
                if (allRegions.isEmpty()) "暂无足迹行政区划数据" else "该层级无子区域记录",
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        return
    }
    LazyColumn(
        modifier = modifier,
        contentPadding = PaddingValues(start = 12.dp, end = 12.dp, top = 2.dp, bottom = 18.dp),
        verticalArrangement = Arrangement.spacedBy(7.dp),
    ) {
        items(regions, key = { it.rid }) { reg ->
            val hasChildren = allRegions.any { it.parentRid == reg.rid }
            val color = heatColor(reg.heat)
            val selected = reg.rid == selectedRid
            Surface(
                onClick = { onRegionClick(reg) },
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(16.dp),
                color = if (selected) color.copy(alpha = 0.12f) else MaterialTheme.colorScheme.onSurface.copy(alpha = 0.035f),
                border = if (selected) BorderStroke(1.dp, color.copy(alpha = 0.4f)) else null,
            ) {
                Column(Modifier.padding(horizontal = 12.dp, vertical = 10.dp)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            reg.displayName,
                            style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                        Spacer(Modifier.width(6.dp))
                        StatusPill(
                            reg.levelLabel,
                            MaterialTheme.colorScheme.onSurfaceVariant,
                            container = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.06f),
                        )
                        Spacer(Modifier.weight(1f))
                        Text(
                            String.format(Locale.US, "%.0f%%", (reg.heat.coerceIn(0.0, 1.0)) * 100),
                            style =
                                MaterialTheme.typography.labelMedium
                                    .copy(fontWeight = FontWeight.Bold, fontFamily = FontFamily.Monospace),
                            color = color,
                        )
                        if (hasChildren) {
                            Spacer(Modifier.width(3.dp))
                            Icon(
                                Icons.Rounded.ChevronRight,
                                contentDescription = null,
                                tint = MaterialTheme.colorScheme.outline,
                                modifier = Modifier.size(15.dp),
                            )
                        }
                    }
                    Spacer(Modifier.height(7.dp))
                    Box(
                        Modifier
                            .fillMaxWidth()
                            .height(5.dp)
                            .clip(CircleShape)
                            .background(MaterialTheme.colorScheme.onSurface.copy(alpha = 0.08f)),
                    ) {
                        Box(
                            Modifier
                                .fillMaxHeight()
                                .fillMaxWidth(
                                    reg.heat
                                        .coerceIn(0.0, 1.0)
                                        .toFloat()
                                        .coerceAtLeast(0.02f),
                                ).clip(CircleShape)
                                .background(color),
                        )
                    }
                    Spacer(Modifier.height(6.dp))
                    Row(horizontalArrangement = Arrangement.spacedBy(9.dp)) {
                        Text(
                            "探索 ${String.format(Locale.US, "%.2f", reg.exploredAreaKm2)} km²",
                            style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        if (reg.directChildCount >
                            0
                        ) {
                            Text(
                                "子区 ${reg.litDirectChildren}/${reg.directChildCount}",
                                style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        Text(
                            "${reg.trackCount} 条轨迹",
                            style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
}

private fun heatColor(heat: Double): Color =
    when {
        heat >= 0.75 -> Color(0xFF10B981)
        heat >= 0.45 -> Color(0xFF0EA5E9)
        heat >= 0.20 -> Color(0xFFF59E0B)
        else -> Color(0xFF6366F1)
    }

@Composable
private fun SpatialQueryBanner(
    tool: SpatialQueryTool,
    radiusMeters: Int,
    shape: SpatialQueryShape?,
    isDrawingBbox: Boolean,
    querying: Boolean,
    interrupted: Boolean,
    error: String?,
    matches: List<SpatialQueryMatch>,
    tracks: List<CloudTrackMetadata>,
    onSelectTool: (SpatialQueryTool) -> Unit,
    onSelectRadius: (Int) -> Unit,
    onToggleDrawBbox: () -> Unit,
    onSelectMatch: (SpatialQueryMatch) -> Unit,
    onClose: () -> Unit,
) {
    val extra = traceColors()
    val cs = MaterialTheme.colorScheme
    Surface(
        modifier = Modifier.widthIn(max = 286.dp),
        shape = RoundedCornerShape(18.dp),
        color = traceColors().glass,
        border = BorderStroke(1.dp, extra.indigo.copy(alpha = 0.35f)),
        shadowElevation = 8.dp,
    ) {
        Column(Modifier.padding(11.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(Icons.Rounded.Search, contentDescription = null, tint = extra.indigo, modifier = Modifier.size(15.dp))
                Spacer(Modifier.width(5.dp))
                Text(
                    "何时来过这里",
                    style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Bold),
                    color = extra.indigo,
                    modifier = Modifier.weight(1f),
                )
                IconButton(onClick = onClose, modifier = Modifier.size(32.dp)) {
                    Icon(
                        Icons.Rounded.Close,
                        contentDescription = "关闭空间查询",
                        tint = cs.onSurfaceVariant,
                        modifier = Modifier.size(16.dp),
                    )
                }
            }
            Spacer(Modifier.height(6.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                SpatialQueryTool.entries.forEach { t ->
                    val selected = tool == t
                    Surface(
                        onClick = { onSelectTool(t) },
                        shape = RoundedCornerShape(9.dp),
                        color = if (selected) extra.indigo else cs.surfaceContainerHighest.copy(alpha = 0.7f),
                    ) {
                        Text(
                            t.label,
                            style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold),
                            color = if (selected) Color.White else cs.onSurfaceVariant,
                            modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
                        )
                    }
                }
                if (tool == SpatialQueryTool.BBOX) {
                    Spacer(Modifier.weight(1f))
                    Surface(
                        onClick = onToggleDrawBbox,
                        shape = RoundedCornerShape(9.dp),
                        color = if (isDrawingBbox) extra.amber.copy(alpha = 0.18f) else extra.indigo.copy(alpha = 0.14f),
                    ) {
                        Row(
                            Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Icon(
                                Icons.Rounded.CropFree,
                                contentDescription = null,
                                tint = if (isDrawingBbox) extra.amber else extra.indigo,
                                modifier = Modifier.size(12.dp),
                            )
                            Spacer(Modifier.width(3.dp))
                            Text(
                                if (isDrawingBbox) "拖动中…" else "拖动画框",
                                style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold),
                                color = if (isDrawingBbox) extra.amber else extra.indigo,
                            )
                        }
                    }
                }
            }
            if (tool == SpatialQueryTool.POINT) {
                Spacer(Modifier.height(6.dp))
                Row(
                    Modifier.horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    SPATIAL_RADIUS_OPTIONS.forEach { r ->
                        val selected = radiusMeters == r
                        val label = if (r >= 1000) "${r / 1000}km" else "${r}m"
                        Surface(
                            onClick = { onSelectRadius(r) },
                            shape = RoundedCornerShape(8.dp),
                            color = if (selected) extra.indigo.copy(alpha = 0.2f) else Color.Transparent,
                            border =
                                BorderStroke(
                                    1.dp,
                                    if (selected) extra.indigo else cs.outlineVariant.copy(alpha = 0.6f),
                                ),
                        ) {
                            Text(
                                label,
                                style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace, fontSize = 10.sp),
                                color = if (selected) extra.indigo else cs.onSurfaceVariant,
                                modifier = Modifier.padding(horizontal = 7.dp, vertical = 3.dp),
                            )
                        }
                    }
                }
            }
            Spacer(Modifier.height(6.dp))
            when (shape) {
                is SpatialQueryShape.Point -> {
                    Text(
                        String.format(Locale.US, "%.5f°, %.5f° · 半径 %dm", shape.lat, shape.lon, shape.radiusMeters.roundToInt()),
                        style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace, fontSize = 10.sp),
                        color = cs.onSurfaceVariant,
                    )
                }

                is SpatialQueryShape.Bbox -> {
                    Text(
                        String.format(
                            Locale.US,
                            "框选 %.4f°~%.4f°, %.4f°~%.4f°",
                            min(shape.minLat, shape.maxLat),
                            max(shape.minLat, shape.maxLat),
                            min(shape.minLon, shape.maxLon),
                            max(shape.minLon, shape.maxLon),
                        ),
                        style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace, fontSize = 10.sp),
                        color = cs.onSurfaceVariant,
                    )
                }

                null -> {
                    Text(
                        if (tool == SpatialQueryTool.BBOX) {
                            "在地图上单指拖动画出矩形区域即可反查"
                        } else {
                            "长按地图任意位置即可精确反查经过轨迹"
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = cs.onSurfaceVariant,
                    )
                }
            }
            if (shape != null) {
                Spacer(Modifier.height(5.dp))
                when {
                    querying -> {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            CircularProgressIndicator(Modifier.size(13.dp), strokeWidth = 1.8.dp, color = extra.indigo)
                            Spacer(Modifier.width(6.dp))
                            Text(
                                "正在精确校验经过此处的历史轨迹…",
                                style = MaterialTheme.typography.bodySmall,
                                color = cs.onSurfaceVariant,
                            )
                        }
                    }

                    interrupted -> {
                        Text(
                            "查询在离开页面时中断，正在重试或可重新查询。",
                            style = MaterialTheme.typography.bodySmall,
                            color = cs.onSurfaceVariant,
                        )
                    }

                    error != null -> {
                        Text(error, style = MaterialTheme.typography.bodySmall, color = extra.rose)
                    }

                    matches.isEmpty() -> {
                        Text("范围内暂无已入库的历史轨迹记录", style = MaterialTheme.typography.bodySmall, color = cs.onSurfaceVariant)
                    }

                    else -> {
                        Text(
                            "精确命中 ${matches.size} 条轨迹：",
                            style = MaterialTheme.typography.bodySmall,
                            color = cs.onSurfaceVariant,
                        )
                        Column(
                            Modifier
                                .heightIn(max = 180.dp)
                                .verticalScroll(rememberScrollState()),
                        ) {
                            matches.take(12).forEach { m ->
                                val tr = tracks.firstOrNull { it.id == m.trackId }
                                val visitTs = m.closestTs ?: m.firstTs
                                val timeText =
                                    if (visitTs > 0L) {
                                        Instant.ofEpochSecond(visitTs).atZone(ZoneId.systemDefault()).format(SPATIAL_TIME_FMT)
                                    } else {
                                        ""
                                    }
                                val distText =
                                    m.minDistanceM?.let { d ->
                                        if (d >= 1000.0) {
                                            String.format(Locale.US, "%.2fkm", d / 1000.0)
                                        } else {
                                            String.format(Locale.US, "%.0fm", d)
                                        }
                                    }
                                Row(
                                    Modifier
                                        .fillMaxWidth()
                                        .padding(vertical = 3.dp)
                                        .clip(RoundedCornerShape(8.dp))
                                        .clickable { if (tr != null) onSelectMatch(m) }
                                        .padding(horizontal = 4.dp, vertical = 3.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Column(Modifier.weight(1f)) {
                                        Row(verticalAlignment = Alignment.CenterVertically) {
                                            Text(
                                                tr?.date ?: m.trackId,
                                                style =
                                                    MaterialTheme.typography.labelSmall.copy(
                                                        fontWeight = FontWeight.SemiBold,
                                                        fontFamily = FontFamily.Monospace,
                                                    ),
                                                color = cs.onSurface,
                                            )
                                            if (timeText.isNotEmpty()) {
                                                Spacer(Modifier.width(4.dp))
                                                Text(
                                                    timeText,
                                                    style =
                                                        MaterialTheme.typography.labelSmall
                                                            .copy(fontFamily = FontFamily.Monospace, fontSize = 10.sp),
                                                    color = cs.onSurfaceVariant,
                                                )
                                            }
                                        }
                                        val title = tr?.title.orEmpty()
                                        if (title.isNotEmpty()) {
                                            Text(
                                                title,
                                                style = MaterialTheme.typography.labelSmall,
                                                color = cs.onSurfaceVariant,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                        }
                                    }
                                    Spacer(Modifier.width(6.dp))
                                    Column(horizontalAlignment = Alignment.End) {
                                        if (distText != null) {
                                            Text(
                                                distText,
                                                style =
                                                    MaterialTheme.typography.labelSmall
                                                        .copy(fontWeight = FontWeight.SemiBold, fontFamily = FontFamily.Monospace),
                                                color = extra.indigo,
                                            )
                                        }
                                        Text(
                                            "${m.matchedPoints} 点",
                                            style =
                                                MaterialTheme.typography.labelSmall
                                                    .copy(fontFamily = FontFamily.Monospace, fontSize = 10.sp),
                                            color = extra.sky,
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun FogSettingsSheet(
    fogLod: FogLodPreference,
    fogStyle: FogRenderStyle,
    fogOpacity: Int,
    showRailway: Boolean,
    showTerrain: Boolean,
    isSignedIn: Boolean,
    rebuildStage: String?,
    rebuildMessage: String?,
    rebuildIsError: Boolean,
    onFogLodChange: (FogLodPreference) -> Unit,
    onFogStyleChange: (FogRenderStyle) -> Unit,
    onFogOpacityChange: (Int) -> Unit,
    onShowRailwayChange: (Boolean) -> Unit,
    onShowTerrainChange: (Boolean) -> Unit,
    onRequestRebuildFog: () -> Unit,
    onDismiss: () -> Unit,
) {
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val extra = traceColors()
    val cs = MaterialTheme.colorScheme
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = cs.surface,
        tonalElevation = 0.dp,
        dragHandle = {
            Box(
                Modifier
                    .padding(top = 10.dp, bottom = 6.dp)
                    .size(width = 38.dp, height = 4.dp)
                    .clip(CircleShape)
                    .background(cs.outlineVariant),
            )
        },
    ) {
        Column(
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 20.dp)
                .padding(bottom = 26.dp)
                .verticalScroll(rememberScrollState()),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(
                    Modifier.size(38.dp).clip(RoundedCornerShape(12.dp)).background(extra.sky.copy(alpha = 0.14f)),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(Icons.Rounded.Tune, contentDescription = null, tint = extra.sky, modifier = Modifier.size(20.dp))
                }
                Spacer(Modifier.width(10.dp))
                Column(Modifier.weight(1f)) {
                    Text("地图与迷雾设置", style = MaterialTheme.typography.titleLarge.copy(fontWeight = FontWeight.Bold))
                    Text("迷雾分级、主题与浓度", style = MaterialTheme.typography.bodySmall, color = cs.onSurfaceVariant)
                }
            }
            Spacer(Modifier.height(18.dp))
            SettingLabel("迷雾分级模式")
            TraceSegmentedControl(
                options = FogLodPreference.entries.map { it.label },
                selectedIndex = FogLodPreference.entries.indexOf(fogLod),
                onSelect = { onFogLodChange(FogLodPreference.entries[it]) },
            )
            Spacer(Modifier.height(6.dp))
            Text(
                if (fogLod == FogLodPreference.HYBRID) "远看行政区划点亮，拉近自动切精细街道迷雾" else "全缩放级别仅显示 Z15/Z21 精细街道迷雾",
                style = MaterialTheme.typography.bodySmall,
                color = cs.onSurfaceVariant,
            )
            Spacer(Modifier.height(16.dp))
            SettingLabel("精细迷雾主题")
            TraceSegmentedControl(
                options = FogRenderStyle.entries.map { it.label },
                selectedIndex = FogRenderStyle.entries.indexOf(fogStyle),
                onSelect = { onFogStyleChange(FogRenderStyle.entries[it]) },
            )
            Spacer(Modifier.height(16.dp))
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    "迷雾 / 暗幕浓度",
                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold),
                    modifier = Modifier.weight(1f),
                )
                StatusPill("${(fogOpacity / 255f * 100).toInt()}%", extra.sky, container = extra.sky.copy(alpha = 0.12f))
            }
            Slider(
                value = fogOpacity.toFloat(),
                onValueChange = { onFogOpacityChange(it.toInt().coerceIn(80, 245)) },
                valueRange = 80f..245f,
                steps = 32,
                colors = SliderDefaults.colors(thumbColor = extra.sky, activeTrackColor = extra.sky),
            )
            Text("浓度范围 80–245（默认 215）。已走过区域会从迷雾中擦亮，未探索区域保持暗幕。", style = MaterialTheme.typography.bodySmall, color = cs.onSurfaceVariant)
            if (isSignedIn) {
                Spacer(Modifier.height(12.dp))
                OutlineActionButton(
                    text = rebuildStage ?: "从云端轨迹全量重刷迷雾",
                    icon = Icons.Rounded.Refresh,
                    enabled = rebuildStage == null,
                    onClick = onRequestRebuildFog,
                    modifier = Modifier.fillMaxWidth(),
                )
                if (rebuildMessage != null) {
                    Spacer(Modifier.height(6.dp))
                    Text(
                        rebuildMessage,
                        style = MaterialTheme.typography.labelSmall,
                        color = if (rebuildIsError) extra.rose else extra.emerald,
                    )
                }
            }
            Spacer(Modifier.height(16.dp))
            SoftDivider()
            Spacer(Modifier.height(14.dp))
            SettingLabel("底图叠加图层")
            Row(
                Modifier.fillMaxWidth().padding(vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f)) {
                    Text("铁路图层 (OpenRailwayMap)", style = MaterialTheme.typography.bodyMedium.copy(fontWeight = FontWeight.SemiBold))
                    Text("叠加全球铁路干线、地铁与站场矢量", style = MaterialTheme.typography.bodySmall, color = cs.onSurfaceVariant)
                }
                Spacer(Modifier.width(12.dp))
                Switch(checked = showRailway, onCheckedChange = onShowRailwayChange)
            }
            Spacer(Modifier.height(6.dp))
            Row(
                Modifier.fillMaxWidth().padding(vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f)) {
                    Text("地形阴影 (Mapterhorn)", style = MaterialTheme.typography.bodyMedium.copy(fontWeight = FontWeight.SemiBold))
                    Text("基于高程 DEM 渲染山体阴影起伏", style = MaterialTheme.typography.bodySmall, color = cs.onSurfaceVariant)
                }
                Spacer(Modifier.width(12.dp))
                Switch(checked = showTerrain, onCheckedChange = onShowTerrainChange)
            }
            Spacer(Modifier.height(14.dp))
            SoftDivider()
            Spacer(Modifier.height(14.dp))
            Row(
                Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .background(extra.sky.copy(alpha = 0.08f))
                    .padding(10.dp),
                verticalAlignment = Alignment.Top,
            ) {
                Icon(Icons.Rounded.Info, contentDescription = null, tint = extra.sky, modifier = Modifier.size(16.dp))
                Spacer(Modifier.width(7.dp))
                Text(
                    "底图 © OpenFreeMap · 数据 © OpenMapTiles / OSM；卫星影像 © Esri；铁路 © OpenRailwayMap；地形 © Mapterhorn。",
                    style = MaterialTheme.typography.labelSmall,
                    color = cs.onSurfaceVariant,
                )
            }
        }
    }
}

@Composable
private fun SettingLabel(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold),
        modifier = Modifier.padding(bottom = 7.dp),
    )
}
