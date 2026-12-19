package moe.mgt.traceveil.ui.dashboard

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.ChevronRight
import androidx.compose.material.icons.rounded.WifiOff
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import moe.mgt.traceveil.core.CoordTransform
import moe.mgt.traceveil.core.GcjCorrectionMode
import moe.mgt.traceveil.core.track.PreviewCoord
import moe.mgt.traceveil.ui.explore.MapCameraRequest
import moe.mgt.traceveil.ui.explore.MapDataSnapshot
import moe.mgt.traceveil.ui.explore.MapOverlayStrategy
import moe.mgt.traceveil.ui.explore.MapStyleChoice
import moe.mgt.traceveil.ui.explore.TraceveilMapView
import moe.mgt.traceveil.ui.theme.LocalTraceExtra

/**
 * Dashboard live mini-map: the SAME real MapLibre / OpenFreeMap renderer, live style setting
 * ([MapStyleChoice]) and live layers as Explore and [moe.mgt.traceveil.ui.explore.LiveTrackerMapSheet]
 * (blue live trail + EPE polygon + blue-white fix dot). No raster OSM thumbnail, grid or synthetic
 * trail is used here anymore.
 *
 * The card is non-interactive: a transparent accessible overlay captures taps and opens the full
 * LiveTrackerMapSheet. When the tracker is genuinely moving (>= 1.5 km/h, iOS `TrackerPinView`),
 * the iOS-style sky course arrow is overlaid above the fix dot. While the style/tiles load, an
 * opaque neutral skeleton covers MapLibre (no fake map flash); after a timeout the card shows a
 * neutral offline fallback with only the real trail/fix/EPE.
 */

private const val LIVE_MAP_ZOOM = 15.6
private const val LIVE_STYLE_TIMEOUT_MS = 6_000L

// Shared live visual language: TraceveilMapView live layers + iOS TVTheme.sky heading arrow.
private val LiveMapDotBlue = Color(0xFF2563EB)
private val LiveMapBlue = Color(0xFF3B82F6)
private val LiveMapHeadingSky = Color(0xFF0DA6E8)
private val LiveMapKeyline = Color(0xFF021114)

@Composable
internal fun LiveMiniMapPreview(
    latitude: Double,
    longitude: Double,
    course: Float,
    speedKmh: Float,
    epeMeters: Double?,
    trailSegments: List<List<PreviewCoord>>,
    gcjMode: GcjCorrectionMode,
    styleChoice: MapStyleChoice,
    mvtFetcher: suspend (z: Int, x: Int, y: Int) -> ByteArray,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val dark = extra.isDark
    val density = LocalDensity.current
    val minEpePx = with(density) { 14.dp.toPx() }
    val shape = RoundedCornerShape(18.dp)

    var viewSize by remember { mutableStateOf(IntSize.Zero) }
    val width = viewSize.width
    val height = viewSize.height
    val path = remember(latitude, longitude, trailSegments) {
        buildLiveMapPath(PreviewCoord(latitude, longitude), trailSegments)
    }
    val geometry = remember(path, gcjMode, epeMeters, width, height, minEpePx) {
        path?.let {
            buildLiveMapGeometry(
                path = it,
                gcjMode = gcjMode,
                epeMeters = epeMeters,
                widthPx = width,
                heightPx = height,
                minEpePx = minEpePx,
            )
        }
    }
    val liveEpeText = if (geometry?.epeRadiusPx != null) epeMeters?.let(::epeLabel) else null
    val moving = showLiveHeadingArrow(speedKmh = speedKmh, courseDegrees = course)
    val headingDegrees = if (course.isFinite()) course else 0f

    val displayFix = remember(latitude, longitude, gcjMode) {
        val d = CoordTransform.displayCoordinate(latitude, longitude, gcjMode)
        PreviewCoord(d.lat, d.lon)
    }
    val cameraRequest = remember(displayFix.lat, displayFix.lon) {
        MapCameraRequest.Centered(displayFix.lat, displayFix.lon, LIVE_MAP_ZOOM)
    }
    val snapshot = remember(latitude, longitude, epeMeters, trailSegments, gcjMode) {
        MapDataSnapshot(
            strategy = MapOverlayStrategy.NONE,
            gcjMode = gcjMode,
            liveCoord = PreviewCoord(latitude, longitude),
            liveEpeMeters = epeMeters,
            liveTrailSegments = trailSegments,
        )
    }

    var readyStyle by remember { mutableStateOf<MapStyleChoice?>(null) }
    var timedOutStyle by remember { mutableStateOf<MapStyleChoice?>(null) }
    LaunchedEffect(styleChoice) {
        timedOutStyle = null
        delay(LIVE_STYLE_TIMEOUT_MS)
        if (readyStyle != styleChoice) timedOutStyle = styleChoice
    }
    val mapReady = readyStyle == styleChoice
    val timedOut = !mapReady && timedOutStyle == styleChoice

    val description = when {
        mapReady -> "实时地图预览，OpenFreeMap 底图 © OpenMapTiles / OpenStreetMap contributors，点击打开实时地图"
        timedOut -> "离线，地图不可用，仅显示实时轨迹与定位，点击打开实时地图"
        else -> "实时地图正在加载，点击打开实时地图"
    }

    Box(
        modifier = modifier
            .onSizeChanged { viewSize = it }
            .clip(shape)
            .background(
                if (dark) {
                    Brush.linearGradient(listOf(Color(0xFF0E1D1F), Color(0xFF13282B), Color(0xFF102126)))
                } else {
                    Brush.linearGradient(listOf(Color(0xFFE8EFEC), Color(0xFFF1F5F2)))
                },
            )
            .border(1.dp, cs.outlineVariant.copy(alpha = if (dark) 0.5f else 0.6f), shape),
    ) {
        // Real MapLibre / OpenFreeMap map. Stays mounted under the opaque loading/offline
        // overlays so it can finish loading and recover without recreating the card.
        TraceveilMapView(
            snapshot = snapshot,
            styleChoice = styleChoice,
            cameraRequest = cameraRequest,
            mvtFetcher = mvtFetcher,
            onZoomChanged = {},
            onLongPressWgs = { _, _ -> },
            onStyleLoaded = { readyStyle = styleChoice },
            modifier = Modifier.matchParentSize(),
        )

        when {
            mapReady -> {
                // MapLibre draws the real trail, EPE polygon and blue/white live dot. Only the
                // iOS-style course arrow (moving fix only) is overlaid above the centered fix.
                if (moving) {
                    Canvas(Modifier.matchParentSize()) {
                        drawHeadingArrow(center = Offset(size.width / 2f, size.height / 2f), courseDegrees = headingDegrees)
                    }
                }
            }
            timedOut -> {
                Canvas(Modifier.matchParentSize()) {
                    val gradient = if (dark) {
                        listOf(Color(0xFF0E1D1F), Color(0xFF13282B), Color(0xFF102126))
                    } else {
                        listOf(Color(0xFFE8EFEC), Color(0xFFF1F5F2))
                    }
                    drawRect(
                        brush = Brush.linearGradient(
                            colors = gradient,
                            start = Offset.Zero,
                            end = Offset(size.width, size.height),
                        ),
                    )
                    geometry?.let { drawOfflineRealOverlay(geometry = it, courseDegrees = headingDegrees, moving = moving, dark = dark) }
                }
            }
            else -> LiveMapLoadingLayer(Modifier.matchParentSize())
        }

        LiveMapTitleBadge(Modifier.align(Alignment.TopStart))
        LiveMapOpenAffordance(Modifier.align(Alignment.TopEnd))

        when {
            mapReady -> {
                if (liveEpeText != null) {
                    LiveMapEpeChip(liveEpeText, Modifier.align(Alignment.BottomStart))
                }
                LiveMapAttribution(styleChoice = styleChoice, dark = dark, modifier = Modifier.align(Alignment.BottomEnd))
            }
            timedOut -> {
                LiveMapOfflineChip(Modifier.align(Alignment.BottomStart))
                if (liveEpeText != null) {
                    LiveMapEpeChip(liveEpeText, Modifier.align(Alignment.BottomEnd))
                }
            }
            else -> Unit
        }

        // Transparent non-interactive hit layer above the MapView: taps open the full sheet and
        // parent scrolling/other controls are not panned/zoomed inside the card.
        Box(
            modifier = Modifier
                .matchParentSize()
                .clickable(role = Role.Button, onClickLabel = "打开实时地图", onClick = onClick)
                .semantics { contentDescription = description },
        )
    }
}

// ---------------------------------------------------------------------------
// Overlay drawing (heading arrow + offline real-data fallback)
// ---------------------------------------------------------------------------

/** iOS `TrackerPinView`: sky triangle above the pin, rotated by course, only while moving. */
private fun DrawScope.drawHeadingArrow(center: Offset, courseDegrees: Float) {
    val tipY = center.y - 19.dp.toPx()
    val baseY = center.y - 10.dp.toPx()
    val halfWidth = 4.6.dp.toPx()
    val shadowOffset = 1.dp.toPx()
    rotate(degrees = courseDegrees, pivot = center) {
        val shadow = Path().apply {
            moveTo(center.x, tipY + shadowOffset)
            lineTo(center.x + halfWidth, baseY + shadowOffset)
            lineTo(center.x - halfWidth, baseY + shadowOffset)
            close()
        }
        drawPath(path = shadow, color = Color.Black.copy(alpha = 0.28f))
        val arrow = Path().apply {
            moveTo(center.x, tipY)
            lineTo(center.x + halfWidth, baseY)
            lineTo(center.x - halfWidth, baseY)
            close()
        }
        drawPath(path = arrow, color = LiveMapHeadingSky)
    }
}

/**
 * Offline / style-unavailable fallback: real-only trail, fix dot, moving course arrow and EPE
 * ring on a neutral gradient. Mirrors the shared TraceveilMapView live layer colours and the
 * iOS pin semantics (blue halo, blue dot with white border, EPE only for 1 m < EPE < 1000 m).
 */
private fun DrawScope.drawOfflineRealOverlay(
    geometry: LiveMapGeometry,
    courseDegrees: Float,
    moving: Boolean,
    dark: Boolean,
) {
    val markerPx = geometry.marker?.let { Offset(it.x, it.y) }

    // EPE accuracy area (same range/colours as TraceveilMapView's tv-epe-fill).
    if (markerPx != null && geometry.epeRadiusPx != null) {
        val radius = geometry.epeRadiusPx
        drawCircle(color = LiveMapBlue.copy(alpha = 0.14f), radius = radius, center = markerPx)
        drawCircle(
            color = LiveMapHeadingSky.copy(alpha = 0.62f),
            radius = radius,
            center = markerPx,
            style = Stroke(width = 1.2.dp.toPx()),
        )
    }

    // Real trail polylines only, in TraceveilMapView's live trail colour (#3B82F6).
    geometry.trail.forEach { segment ->
        if (segment.size >= 2) {
            val first = segment.first()
            val path = Path().apply {
                moveTo(first.x, first.y)
                for (index in 1 until segment.size) {
                    lineTo(segment[index].x, segment[index].y)
                }
            }
            // Contrast halo so the blue line stays legible on the neutral light/dark fallback.
            drawPath(
                path = path,
                color = if (dark) Color.White.copy(alpha = 0.20f) else Color.White.copy(alpha = 0.72f),
                style = Stroke(width = 6.4.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
            if (!dark) {
                drawPath(
                    path = path,
                    color = LiveMapKeyline.copy(alpha = 0.20f),
                    style = Stroke(width = 5.2.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
                )
            }
            drawPath(
                path = path,
                color = LiveMapBlue,
                style = Stroke(width = 3.5.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
        }
    }

    if (markerPx != null) {
        // iOS TrackerPinView: 28pt sky halo (24%), shadowed blue dot with white stroke.
        drawCircle(color = LiveMapHeadingSky.copy(alpha = 0.24f), radius = 14.dp.toPx(), center = markerPx)
        drawCircle(
            color = Color.Black.copy(alpha = 0.25f),
            radius = 8.4.dp.toPx(),
            center = Offset(markerPx.x, markerPx.y + 1.dp.toPx()),
        )
        drawCircle(color = Color.White, radius = 8.2.dp.toPx(), center = markerPx)
        drawCircle(color = LiveMapDotBlue, radius = 5.8.dp.toPx(), center = markerPx)
        if (moving) {
            drawHeadingArrow(center = markerPx, courseDegrees = courseDegrees)
        }
    }
}

// ---------------------------------------------------------------------------
// Overlays / loading / offline chips
// ---------------------------------------------------------------------------

@Composable
private fun LiveMapTitleBadge(modifier: Modifier = Modifier) {
    Row(
        modifier = modifier
            .padding(8.dp)
            .clip(CircleShape)
            .background(Color(0x99041514))
            .padding(horizontal = 8.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier
                .size(6.dp)
                .clip(CircleShape)
                .background(LiveMapHeadingSky),
        )
        Spacer(Modifier.width(5.dp))
        Text(
            text = "实时轨迹",
            style = MaterialTheme.typography.labelSmall.copy(fontSize = 10.sp, lineHeight = 12.sp),
            color = Color.White.copy(alpha = 0.96f),
            maxLines = 1,
        )
    }
}

@Composable
private fun LiveMapOpenAffordance(modifier: Modifier = Modifier) {
    Row(
        modifier = modifier
            .padding(8.dp)
            .clip(CircleShape)
            .background(Color(0x99041514))
            .padding(start = 8.dp, end = 5.dp, top = 4.dp, bottom = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = "实时地图",
            style = MaterialTheme.typography.labelSmall.copy(fontSize = 10.sp, lineHeight = 12.sp),
            color = Color.White.copy(alpha = 0.96f),
            maxLines = 1,
        )
        Spacer(Modifier.width(1.dp))
        Icon(
            imageVector = Icons.Rounded.ChevronRight,
            contentDescription = null,
            tint = Color.White.copy(alpha = 0.9f),
            modifier = Modifier.size(13.dp),
        )
    }
}

@Composable
private fun LiveMapEpeChip(text: String, modifier: Modifier = Modifier) {
    Text(
        text = text,
        style = MaterialTheme.typography.labelSmall.copy(
            fontFamily = FontFamily.Monospace,
            fontSize = 10.sp,
            lineHeight = 12.sp,
            fontWeight = FontWeight.SemiBold,
        ),
        color = Color.White.copy(alpha = 0.96f),
        maxLines = 1,
        modifier = modifier
            .padding(8.dp)
            .clip(CircleShape)
            .background(Color(0xB3041514))
            .padding(horizontal = 8.dp, vertical = 4.dp),
    )
}

@Composable
private fun LiveMapOfflineChip(modifier: Modifier = Modifier) {
    Row(
        modifier = modifier
            .padding(8.dp)
            .clip(CircleShape)
            .background(Color(0xE61A1410))
            .border(1.dp, LiveMapHeadingSky.copy(alpha = 0.55f), CircleShape)
            .padding(horizontal = 8.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            imageVector = Icons.Rounded.WifiOff,
            contentDescription = null,
            tint = LiveMapHeadingSky,
            modifier = Modifier.size(12.dp),
        )
        Spacer(Modifier.width(4.dp))
        Text(
            text = "离线 · 地图不可用",
            style = MaterialTheme.typography.labelSmall.copy(fontSize = 10.sp, lineHeight = 12.sp),
            color = Color.White.copy(alpha = 0.96f),
            maxLines = 1,
        )
    }
}

/** Compact two-line OpenFreeMap / OpenMapTiles / OpenStreetMap attribution (same credit as Explore). */
@Composable
private fun LiveMapAttribution(
    styleChoice: MapStyleChoice,
    dark: Boolean,
    modifier: Modifier = Modifier,
) {
    val textColor = if (dark) Color.White.copy(alpha = 0.92f) else Color(0xFF173034)
    val lines = liveMapAttributionLines(styleChoice)
    Column(
        modifier = modifier
            .padding(8.dp)
            .clip(RoundedCornerShape(5.dp))
            .background(if (dark) Color(0xCC07161C) else Color(0xE6FFFFFF))
            .padding(horizontal = 5.dp, vertical = 2.dp),
    ) {
        lines.forEachIndexed { index, line ->
            Text(
                text = line,
                fontSize = if (index == 0) 8.sp else 7.5.sp,
                lineHeight = if (index == 0) 10.sp else 9.sp,
                color = if (index == 0) textColor else textColor.copy(alpha = 0.80f),
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

/** Neutral placeholder + gentle sheen; deliberately contains no map-like geometry. */
@Composable
private fun LiveMapLoadingLayer(modifier: Modifier = Modifier) {
    val extra = LocalTraceExtra.current
    val dark = extra.isDark
    val transition = rememberInfiniteTransition(label = "live_map_loading")
    val sweep by transition.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 1500, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "live_map_sheen",
    )
    Box(modifier = modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        Canvas(Modifier.matchParentSize()) {
            val baseA = if (dark) Color(0xFF102223) else Color(0xFFE6EEEB)
            val baseB = if (dark) Color(0xFF172E30) else Color(0xFFF2F7F5)
            drawRect(
                brush = Brush.linearGradient(
                    colors = listOf(baseA, baseB),
                    start = Offset.Zero,
                    end = Offset(size.width, size.height),
                ),
            )
            val bandWidth = size.width * 0.38f
            val x = -bandWidth + (size.width + bandWidth * 2f) * sweep
            val sheen = Brush.linearGradient(
                colors = listOf(
                    Color.Transparent,
                    Color.White.copy(alpha = if (dark) 0.055f else 0.42f),
                    Color.Transparent,
                ),
                start = Offset(x, 0f),
                end = Offset(x + bandWidth, size.height),
            )
            drawRect(brush = sheen)
        }
        Row(
            modifier = Modifier
                .clip(CircleShape)
                .background(if (dark) Color(0xCC0B1719) else Color(0xD9FFFFFF))
                .padding(horizontal = 11.dp, vertical = 7.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            CircularProgressIndicator(
                modifier = Modifier.size(14.dp),
                color = if (dark) LiveMapHeadingSky else Color(0xFF0A7FA8),
                strokeWidth = 2.dp,
            )
            Spacer(Modifier.width(7.dp))
            Text(
                text = "正在加载地图…",
                style = MaterialTheme.typography.labelSmall.copy(fontSize = 11.sp, lineHeight = 14.sp),
                color = if (dark) Color.White.copy(alpha = 0.92f) else Color(0xFF1A3337),
                maxLines = 1,
            )
        }
    }
}
