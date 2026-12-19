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
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.roundToInt
import kotlinx.coroutines.CancellationException
import moe.mgt.traceveil.core.GcjCorrectionMode
import moe.mgt.traceveil.core.track.PreviewCoord
import moe.mgt.traceveil.ui.files.MiniMapTileLoader
import moe.mgt.traceveil.ui.theme.LocalTraceExtra

/**
 * Live dashboard mini map: REAL OpenStreetMap raster tiles (same loader/cache as the local
 * track thumbnails) with ONLY real live data drawn over them — actual trail segments, the
 * current fix marker, its course arrow and an EPE accuracy circle derived from real metres.
 *
 * There is deliberately no synthetic trail, abstract road grid or invented range rings. When
 * tiles cannot be loaded the card falls back to a neutral gradient (never a fake basemap) with
 * the same real trail/marker/EPE and an explicit offline label.
 */

private const val LIVE_MAP_CACHE_ID = "dashboard-live-map"
private const val LIVE_MAP_ATTRIBUTION = "© OpenStreetMap contributors"
private const val LIVE_MAP_STYLE_ATTRIBUTION = "openstreetmap.de"

private data class LiveMapLoadKey(
    val coords: List<PreviewCoord>,
    val gcjMode: GcjCorrectionMode,
    val dark: Boolean,
    val width: Int,
    val height: Int,
)

/** A successfully loaded real basemap, kept briefly while tiles for a moved location load. */
private data class LoadedLiveMap(
    val key: LiveMapLoadKey,
    val image: ImageBitmap,
    val geometry: LiveMapGeometry,
    val course: Float,
    val epeText: String?,
)

private enum class LiveMapDisplayState { LOADING, READY, OFFLINE }

@Composable
internal fun LiveMiniMapPreview(
    latitude: Double,
    longitude: Double,
    course: Float,
    epeMeters: Double?,
    trailSegments: List<List<PreviewCoord>>,
    gcjMode: GcjCorrectionMode,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val dark = extra.isDark
    val density = LocalDensity.current
    // Keep a sub-pixel real EPE visible outside the marker ring instead of hiding it underneath.
    val minEpePx = with(density) { 14.dp.toPx() }
    val shape = RoundedCornerShape(18.dp)

    var viewSize by remember { mutableStateOf(IntSize.Zero) }
    val path = remember(latitude, longitude, trailSegments) {
        buildLiveMapPath(
            currentFix = PreviewCoord(latitude, longitude),
            trailSegments = trailSegments,
        )
    }
    val width = viewSize.width
    val height = viewSize.height
    val loadKey = remember(path, gcjMode, dark, width, height) {
        LiveMapLoadKey(
            coords = path?.fitCoords ?: emptyList(),
            gcjMode = gcjMode,
            dark = dark,
            width = width,
            height = height,
        )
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
    val liveEpeText = if (
        geometry?.epeRadiusPx != null && epeMeters != null && epeMeters.isFinite() && epeMeters > 0.0
    ) {
        epeLabel(epeMeters)
    } else {
        null
    }

    var loadedMap by remember { mutableStateOf<LoadedLiveMap?>(null) }
    var offline by remember { mutableStateOf(false) }

    LaunchedEffect(loadKey) {
        if (loadKey.coords.size < 2 || loadKey.width <= 0 || loadKey.height <= 0 || path == null) {
            return@LaunchedEffect
        }
        val image = try {
            MiniMapTileLoader.loadThumbnail(
                context = context.applicationContext,
                cacheId = LIVE_MAP_CACHE_ID,
                coords = loadKey.coords,
                gcjMode = loadKey.gcjMode,
                dark = loadKey.dark,
                width = loadKey.width,
                height = loadKey.height,
            )
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            null
        }
        val geom = geometry
        if (image != null && geom != null) {
            loadedMap = LoadedLiveMap(
                key = loadKey,
                image = image,
                geometry = geom,
                course = course,
                epeText = liveEpeText,
            )
            offline = false
        } else if (image == null) {
            offline = true
        }
    }

    val cached = loadedMap
    val currentReady = cached?.takeIf { it.key == loadKey && geometry != null }
    val displayState: LiveMapDisplayState
    val displayImage: ImageBitmap?
    val displayGeometry: LiveMapGeometry?
    val displayCourse: Float
    val displayEpeText: String?
    when {
        currentReady != null && geometry != null -> {
            displayState = LiveMapDisplayState.READY
            displayImage = currentReady.image
            displayGeometry = geometry
            displayCourse = course
            displayEpeText = liveEpeText
        }
        offline -> {
            displayState = LiveMapDisplayState.OFFLINE
            displayImage = null
            displayGeometry = geometry
            displayCourse = course
            displayEpeText = liveEpeText
        }
        cached != null -> {
            // A previous REAL basemap stays visible while tiles for the moved location load.
            displayState = LiveMapDisplayState.READY
            displayImage = cached.image
            displayGeometry = cached.geometry
            displayCourse = cached.course
            displayEpeText = cached.epeText
        }
        else -> {
            displayState = LiveMapDisplayState.LOADING
            displayImage = null
            displayGeometry = null
            displayCourse = 0f
            displayEpeText = null
        }
    }

    val description = when (displayState) {
        LiveMapDisplayState.READY ->
            "实时地图预览，底图 © OpenStreetMap contributors，点击打开实时地图"
        LiveMapDisplayState.OFFLINE ->
            "离线，地图不可用，仅显示实时轨迹与定位，点击打开实时地图"
        LiveMapDisplayState.LOADING ->
            "实时地图正在加载，点击打开实时地图"
    }
    val backgroundBrush = when (displayState) {
        LiveMapDisplayState.READY ->
            Brush.linearGradient(listOf(cs.surfaceContainerHigh, cs.surfaceContainerLow))
        LiveMapDisplayState.OFFLINE ->
            if (dark) {
                Brush.linearGradient(listOf(Color(0xFF0E1D1F), Color(0xFF13282B), Color(0xFF102126)))
            } else {
                Brush.linearGradient(listOf(Color(0xFFE8EFEC), Color(0xFFF1F5F2)))
            }
        LiveMapDisplayState.LOADING ->
            if (dark) {
                Brush.linearGradient(listOf(Color(0xFF0D1A1B), Color(0xFF142829), Color(0xFF0F2022)))
            } else {
                Brush.linearGradient(listOf(Color(0xFFE7EEEB), Color(0xFFF0F5F2), Color(0xFFE9F0ED)))
            }
    }

    Box(
        modifier = modifier
            .onSizeChanged { viewSize = it }
            .clip(shape)
            .background(backgroundBrush)
            .border(1.dp, cs.outlineVariant.copy(alpha = if (dark) 0.5f else 0.6f), shape)
            .clickable(role = Role.Button, onClickLabel = "打开实时地图", onClick = onClick)
            .semantics { contentDescription = description },
    ) {
        when {
            displayState == LiveMapDisplayState.READY && displayImage != null -> {
                Canvas(Modifier.matchParentSize()) {
                    drawImage(
                        image = displayImage,
                        dstOffset = IntOffset.Zero,
                        dstSize = IntSize(size.width.roundToInt(), size.height.roundToInt()),
                    )
                    displayGeometry?.let { geometry ->
                        drawRealLiveOverlay(geometry = geometry, course = displayCourse, dark = dark)
                    }
                }
            }
            displayState == LiveMapDisplayState.OFFLINE -> {
                Canvas(Modifier.matchParentSize()) {
                    displayGeometry?.let { geometry ->
                        drawRealLiveOverlay(geometry = geometry, course = displayCourse, dark = dark)
                    }
                }
            }
            else -> {
                LiveMapLoadingLayer(Modifier.matchParentSize())
            }
        }

        LiveMapTitleBadge(Modifier.align(Alignment.TopStart))
        LiveMapOpenAffordance(Modifier.align(Alignment.TopEnd))

        when (displayState) {
            LiveMapDisplayState.READY -> {
                if (displayEpeText != null) {
                    LiveMapEpeChip(displayEpeText, Modifier.align(Alignment.BottomStart))
                }
                LiveMapAttribution(dark = dark, modifier = Modifier.align(Alignment.BottomEnd))
            }
            LiveMapDisplayState.OFFLINE -> {
                LiveMapOfflineChip(Modifier.align(Alignment.BottomStart))
                if (displayEpeText != null) {
                    LiveMapEpeChip(displayEpeText, Modifier.align(Alignment.BottomEnd))
                }
            }
            LiveMapDisplayState.LOADING -> Unit
        }
    }
}

// ---------------------------------------------------------------------------
// Real-data overlay drawing
// ---------------------------------------------------------------------------

private fun DrawScope.drawRealLiveOverlay(
    geometry: LiveMapGeometry,
    course: Float,
    dark: Boolean,
) {
    val trailStart = if (dark) HeroPalette.Sky else Color(0xFF087FA8)
    val trailEnd = if (dark) HeroPalette.Emerald else Color(0xFF0A8F6A)
    val ringColor = if (dark) HeroPalette.Sky else Color(0xFF0A789E)
    val markerColor = if (dark) HeroPalette.Emerald else Color(0xFF0B9C72)
    val keyline = Color(0xFF021114)
    val markerPx = geometry.marker?.let { Offset(it.x, it.y) }

    // 1. Accuracy ring (EPE in real metres projected through the tile viewport).
    if (markerPx != null && geometry.epeRadiusPx != null) {
        val radius = geometry.epeRadiusPx
        drawCircle(color = ringColor.copy(alpha = 0.14f), radius = radius, center = markerPx)
        drawCircle(
            color = Color.White.copy(alpha = if (dark) 0.52f else 0.82f),
            radius = radius,
            center = markerPx,
            style = Stroke(width = 2.6.dp.toPx()),
        )
        drawCircle(
            color = ringColor.copy(alpha = 0.95f),
            radius = radius,
            center = markerPx,
            style = Stroke(
                width = 1.5.dp.toPx(),
                pathEffect = PathEffect.dashPathEffect(floatArrayOf(6.dp.toPx(), 4.dp.toPx())),
            ),
        )
    }

    // 2. Real trail polylines only. Each sampled real segment is drawn separately (no joins
    //    across gaps, no synthetic winding when the trail is empty).
    geometry.trail.forEach { segment ->
        if (segment.size >= 2) {
            val first = segment.first()
            val last = segment.last()
            val path = Path().apply {
                moveTo(first.x, first.y)
                for (index in 1 until segment.size) {
                    lineTo(segment[index].x, segment[index].y)
                }
            }
            val sameEnds = first.x == last.x && first.y == last.y
            val core = Brush.linearGradient(
                colors = listOf(trailStart, trailEnd),
                start = Offset(first.x, first.y),
                end = if (sameEnds) Offset(last.x + 1f, last.y) else Offset(last.x, last.y),
            )
            drawPath(
                path = path,
                color = keyline.copy(alpha = if (dark) 0.44f else 0.30f),
                style = Stroke(width = 7.4.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
            drawPath(
                path = path,
                color = Color.White.copy(alpha = if (dark) 0.74f else 0.88f),
                style = Stroke(width = 4.8.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
            drawPath(
                path = path,
                brush = core,
                style = Stroke(width = 2.8.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
            // Start of this real segment (distinct from the current-fix marker).
            val start = Offset(first.x, first.y)
            drawCircle(color = Color.White.copy(alpha = 0.95f), radius = 4.4.dp.toPx(), center = start)
            drawCircle(color = trailStart, radius = 3.0.dp.toPx(), center = start)
        }
    }

    // 3. Current fix marker with real course heading.
    if (markerPx != null) {
        val heading = if (course.isFinite()) course else 0f
        rotate(degrees = heading, pivot = markerPx) {
            val arrowTipY = markerPx.y - 25.dp.toPx()
            val wingY = markerPx.y - 10.dp.toPx()
            val notchY = markerPx.y - 13.dp.toPx()
            val halfWidth = 6.5.dp.toPx()
            val arrow = Path().apply {
                moveTo(markerPx.x, arrowTipY)
                lineTo(markerPx.x + halfWidth, wingY)
                lineTo(markerPx.x, notchY)
                lineTo(markerPx.x - halfWidth, wingY)
                close()
            }
            drawPath(
                path = arrow,
                color = keyline.copy(alpha = 0.55f),
                style = Stroke(width = 3.2.dp.toPx(), join = StrokeJoin.Round),
            )
            drawPath(path = arrow, color = Color.White.copy(alpha = 0.98f))
        }
        drawCircle(color = markerColor.copy(alpha = 0.22f), radius = 15.dp.toPx(), center = markerPx)
        drawCircle(color = keyline.copy(alpha = 0.35f), radius = 9.6.dp.toPx(), center = markerPx)
        drawCircle(color = Color.White, radius = 8.dp.toPx(), center = markerPx)
        drawCircle(color = markerColor, radius = 5.dp.toPx(), center = markerPx)
        drawCircle(color = Color.White.copy(alpha = 0.85f), radius = 1.7.dp.toPx(), center = markerPx)
    }
}

// ---------------------------------------------------------------------------
// Overlays / loading / offline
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
                .background(HeroPalette.Emerald),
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
            .border(1.dp, HeroPalette.Amber.copy(alpha = 0.55f), CircleShape)
            .padding(horizontal = 8.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            imageVector = Icons.Rounded.WifiOff,
            contentDescription = null,
            tint = HeroPalette.Amber,
            modifier = Modifier.size(12.dp),
        )
        Spacer(Modifier.width(4.dp))
        Text(
            text = "离线 · 地图不可用",
            style = MaterialTheme.typography.labelSmall.copy(fontSize = 10.sp, lineHeight = 12.sp),
            color = HeroPalette.Amber,
            maxLines = 1,
        )
    }
}

/** Compact two-line OSM attribution like the local track thumbnails. */
@Composable
private fun LiveMapAttribution(dark: Boolean, modifier: Modifier = Modifier) {
    val textColor = if (dark) Color.White.copy(alpha = 0.92f) else Color(0xFF173034)
    Column(
        modifier = modifier
            .padding(8.dp)
            .clip(RoundedCornerShape(5.dp))
            .background(if (dark) Color(0xCC07161C) else Color(0xE6FFFFFF))
            .padding(horizontal = 5.dp, vertical = 2.dp),
    ) {
        Text(
            text = LIVE_MAP_ATTRIBUTION,
            fontSize = 8.sp,
            lineHeight = 10.sp,
            color = textColor,
            maxLines = 1,
            softWrap = false,
        )
        Text(
            text = LIVE_MAP_STYLE_ATTRIBUTION,
            fontSize = 7.sp,
            lineHeight = 8.5.sp,
            color = textColor.copy(alpha = 0.78f),
            maxLines = 1,
            softWrap = false,
        )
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
                color = if (dark) HeroPalette.Sky else Color(0xFF0A7FA8),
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
