package moe.mgt.traceveil.ui.files

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.BorderStroke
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
import androidx.compose.material.icons.rounded.PlayCircle
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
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
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathMeasure
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.roundToInt
import kotlinx.coroutines.CancellationException
import moe.mgt.traceveil.core.GcjCorrectionMode
import moe.mgt.traceveil.core.track.PreviewCoord
import moe.mgt.traceveil.ui.theme.LocalTraceExtra
import moe.mgt.traceveil.ui.theme.TraceExtraColors

/** Keys that decide which raster thumbnail should be shown (also the memory-cache identity). */
private data class MiniMapLoadKey(
    val cacheId: String,
    val coords: List<PreviewCoord>,
    val gcjMode: GcjCorrectionMode,
    val dark: Boolean,
    val width: Int,
    val height: Int,
)

private sealed interface MiniMapThumbState {
    val layerKey: String

    data object Loading : MiniMapThumbState {
        override val layerKey: String get() = "loading"
    }

    data class Ready(val image: ImageBitmap) : MiniMapThumbState {
        override val layerKey: String get() = "ready"
    }

    data object Unavailable : MiniMapThumbState {
        override val layerKey: String get() = "offline"
    }
}

/**
 * Real map thumbnail for a local track card (iOS `TrackMiniMapPreview`, `MapViews.swift:401-530`).
 *
 * - **Ready**: a real OpenStreetMap raster basemap around the track's padded bounding box
 *   (1.48x, minimum 0.004°, GCJ-adjusted when the user enabled coordinate correction), fetched
 *   and composited by [MiniMapTileLoader]. The real raw preview coordinates are then drawn on
 *   top in Web-Mercator space: iOS-style sky stroke with a white halo, soft keyline for busy
 *   maps, emerald start dot and rose end dot, with a short draw-in animation. A small
 *   "© OpenStreetMap contributors" attribution chip sits bottom-left.
 * - **Loading**: shimmering skeleton map blocks (no invented route or fake terrain), with a
 *   compact "正在加载地图…" chip.
 * - **Offline / tiles unavailable**: graceful stylised fallback on a plain gradient plate that
 *   still plots the real preview coordinates, clearly tagged 「离线示意 · 无地图底图」.
 *
 * The 「▶ 在探索地图回放」 pill stays top-right in every state; tapping anywhere replays the
 * track in Explore via [onClick]. Dark/light styling follows `LocalTraceExtra`.
 */
@Composable
internal fun TrackMiniMapPreview(
    cacheId: String,
    coords: List<PreviewCoord>,
    gcjMode: GcjCorrectionMode,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val dark = extra.isDark
    val shape = RoundedCornerShape(16.dp)
    val context = LocalContext.current
    var viewSize by remember { mutableStateOf(IntSize.Zero) }
    val loadKey = MiniMapLoadKey(
        cacheId = cacheId,
        coords = coords,
        gcjMode = gcjMode,
        dark = dark,
        width = viewSize.width,
        height = viewSize.height,
    )

    var thumbState by remember(loadKey) { mutableStateOf<MiniMapThumbState>(MiniMapThumbState.Loading) }
    LaunchedEffect(loadKey) {
        if (loadKey.coords.size < 2 || loadKey.width <= 0 || loadKey.height <= 0) return@LaunchedEffect
        val loaded = try {
            MiniMapTileLoader.loadThumbnail(
                context = context,
                cacheId = loadKey.cacheId,
                coords = loadKey.coords,
                gcjMode = loadKey.gcjMode,
                dark = loadKey.dark,
                width = loadKey.width,
                height = loadKey.height,
            )
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            null
        }
        thumbState = if (loaded != null) MiniMapThumbState.Ready(loaded) else MiniMapThumbState.Unavailable
    }
    val displayCoords = remember(coords, gcjMode) { miniMapDisplayCoords(coords, gcjMode) }

    val fallbackPlate = if (dark) {
        Brush.linearGradient(listOf(Color(0xFF0B1C22), Color(0xFF0F2A2E), Color(0xFF10272D)))
    } else {
        Brush.linearGradient(listOf(Color(0xFFE7F3F0), Color(0xFFE3F0F4), Color(0xFFEDF5EF)))
    }
    val borderColor = if (dark) Color.White.copy(alpha = 0.10f) else Color(0xFF0B3B4A).copy(alpha = 0.08f)
    Box(
        modifier = modifier
            .onSizeChanged { viewSize = it }
            .clip(shape)
            .background(fallbackPlate)
            .border(1.dp, borderColor, shape)
            .clickable(
                onClickLabel = "在探索地图回放",
                role = Role.Button,
                onClick = onClick,
            ),
    ) {
        AnimatedContent(
            targetState = thumbState,
            modifier = Modifier.fillMaxSize(),
            transitionSpec = {
                fadeIn(tween(durationMillis = 260)) togetherWith fadeOut(tween(durationMillis = 180))
            },
            contentKey = { state -> state.layerKey },
            label = "miniMapThumbnail",
        ) { state ->
            when (state) {
                MiniMapThumbState.Loading -> MiniMapLoadingLayer(
                    dark = dark,
                    modifier = Modifier.fillMaxSize(),
                )
                is MiniMapThumbState.Ready -> MiniMapTilesLayer(
                    image = state.image,
                    displayCoords = displayCoords,
                    width = loadKey.width,
                    height = loadKey.height,
                    dark = dark,
                    extra = extra,
                    modifier = Modifier.fillMaxSize(),
                )
                MiniMapThumbState.Unavailable -> MiniMapOfflineLayer(
                    displayCoords = displayCoords,
                    dark = dark,
                    extra = extra,
                    modifier = Modifier.fillMaxSize(),
                )
            }
        }
        MiniMapReplayPill(
            extra = extra,
            dark = dark,
            modifier = Modifier
                .align(Alignment.TopEnd)
                .padding(8.dp),
        )
    }
}

// ---------------------------------------------------------------------------------------------
// Real basemap layer (tiles + real track)
// ---------------------------------------------------------------------------------------------

@Composable
private fun MiniMapTilesLayer(
    image: ImageBitmap,
    displayCoords: List<PreviewCoord>,
    width: Int,
    height: Int,
    dark: Boolean,
    extra: TraceExtraColors,
    modifier: Modifier = Modifier,
) {
    val viewport = remember(displayCoords, width, height) {
        miniMapRegionForDisplay(displayCoords)?.let { miniMapViewport(it, width, height) }
    }
    val pathPoints = remember(viewport, displayCoords) {
        if (viewport == null) emptyList() else displayCoords.map { viewport.project(it.lat, it.lon) }
    }
    val reveal = remember(image, displayCoords) { Animatable(0f) }
    LaunchedEffect(image, displayCoords) {
        reveal.snapTo(0f)
        reveal.animateTo(
            targetValue = 1f,
            animationSpec = tween(durationMillis = 720, easing = FastOutSlowInEasing),
        )
    }
    Box(modifier = modifier) {
        Canvas(
            modifier = Modifier
                .fillMaxSize()
                .semantics { contentDescription = "轨迹地图缩略图，底图 $MINI_MAP_ATTRIBUTION" },
        ) {
            val dstWidth = size.width.roundToInt().coerceAtLeast(1)
            val dstHeight = size.height.roundToInt().coerceAtLeast(1)
            drawImage(
                image = image,
                dstOffset = IntOffset.Zero,
                dstSize = IntSize(dstWidth, dstHeight),
            )
            if (pathPoints.size >= 2) {
                drawMapRoute(
                    points = pathPoints,
                    progress = reveal.value,
                    dark = dark,
                    extra = extra,
                )
            }
        }
        AttributionChip(
            dark = dark,
            modifier = Modifier
                .align(Alignment.BottomStart)
                .padding(start = 7.dp, bottom = 7.dp),
        )
    }
}

/**
 * Draws the actual track on top of the real basemap. Mirrors iOS `TrackMiniMapPreview`'s
 * snapshot overlay: white halo (~5 pt) + sky stroke (~3 pt), emerald start / rose end dots with
 * white rings. A faint dark keyline underneath keeps the halo legible on bright map labels.
 */
private fun DrawScope.drawMapRoute(
    points: List<MiniMapPoint>,
    progress: Float,
    dark: Boolean,
    extra: TraceExtraColors,
) {
    if (points.size < 2) return
    val reveal = progress.coerceIn(0f, 1f)
    val fullPath = Path().apply {
        moveTo(points.first().x, points.first().y)
        for (i in 1 until points.size) lineTo(points[i].x, points[i].y)
    }
    val measure = PathMeasure()
    measure.setPath(fullPath, false)
    val length = measure.length
    val segment = Path()
    if (length > 0f && reveal > 0f) {
        measure.getSegment(0f, length * reveal, segment, true)
    }
    if (length > 0f && reveal > 0f) {
        // Subtle dark keyline gives the light halo edge on pale roads and labels.
        drawPath(
            path = segment,
            color = Color(0xFF03151B).copy(alpha = if (dark) 0.34f else 0.24f),
            style = Stroke(width = 9.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
        )
        // iOS white halo, then the saturated sky stroke.
        drawPath(
            path = segment,
            color = Color.White.copy(alpha = if (dark) 0.82f else 0.86f),
            style = Stroke(width = 5.2.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
        )
        drawPath(
            path = segment,
            color = extra.sky,
            style = Stroke(width = 2.9.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
        )
    }
    val startAlpha = (reveal * 8f).coerceIn(0f, 1f)
    val endAlpha = ((reveal - 0.86f) / 0.14f).coerceIn(0f, 1f)
    if (startAlpha > 0f) {
        drawMapEndpoint(
            center = Offset(points.first().x, points.first().y),
            color = extra.emerald,
            ringColor = Color.White,
            alpha = startAlpha,
            isEnd = false,
        )
    }
    if (endAlpha > 0f) {
        drawMapEndpoint(
            center = Offset(points.last().x, points.last().y),
            color = extra.rose,
            ringColor = Color.White,
            alpha = endAlpha,
            isEnd = true,
        )
    }
}

private fun DrawScope.drawMapEndpoint(
    center: Offset,
    color: Color,
    ringColor: Color,
    alpha: Float,
    isEnd: Boolean,
) {
    val outer = (if (isEnd) 5.6.dp else 5.0.dp).toPx()
    val inner = (if (isEnd) 4.0.dp else 3.4.dp).toPx()
    // Soft coloured glow, then a thin dark keyline around the white ring for bright basemaps.
    drawCircle(color = color.copy(alpha = 0.24f * alpha), radius = outer * 2.4f, center = center)
    drawCircle(
        color = Color(0xFF03151B).copy(alpha = 0.30f * alpha),
        radius = outer + 1.3.dp.toPx(),
        center = center,
    )
    drawCircle(color = ringColor.copy(alpha = 0.96f * alpha), radius = outer, center = center)
    drawCircle(color = color.copy(alpha = alpha), radius = inner, center = center)
}

@Composable
private fun AttributionChip(dark: Boolean, modifier: Modifier = Modifier) {
    Box(
        modifier = modifier
            .clip(RoundedCornerShape(5.dp))
            .background(if (dark) Color(0xCC07161C) else Color(0xDBFFFFFF))
            .padding(horizontal = 5.dp, vertical = 2.dp),
    ) {
        // Kept to two short stacked lines so the chip stays narrow at the bottom-left and does
        // not cover route end markers near the horizontal centre of the thumbnail.
        Column {
            Text(
                text = "© OpenStreetMap contributors",
                style = MaterialTheme.typography.labelSmall.copy(
                    fontSize = 8.sp,
                    lineHeight = 10.sp,
                    fontWeight = FontWeight.Medium,
                    letterSpacing = 0.1.sp,
                ),
                color = if (dark) Color.White.copy(alpha = 0.88f) else Color(0xFF1F3438),
                maxLines = 1,
                softWrap = false,
            )
            Text(
                text = "openstreetmap.de",
                style = MaterialTheme.typography.labelSmall.copy(
                    fontSize = 7.sp,
                    lineHeight = 8.sp,
                    fontWeight = FontWeight.Medium,
                    letterSpacing = 0.1.sp,
                ),
                color = if (dark) Color.White.copy(alpha = 0.66f) else Color(0xFF1F3438).copy(alpha = 0.72f),
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Loading layer: shimmering skeleton blocks, no fake route
// ---------------------------------------------------------------------------------------------

@Composable
private fun MiniMapLoadingLayer(
    dark: Boolean,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val transition = rememberInfiniteTransition(label = "miniMapLoading")
    val sweep by transition.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 1250, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "miniMapSweep",
    )
    Box(modifier = modifier, contentAlignment = Alignment.Center) {
        Canvas(
            modifier = Modifier
                .fillMaxSize()
                .semantics { contentDescription = "地图缩略图加载中" },
        ) {
            drawRect(
                brush = if (dark) {
                    Brush.linearGradient(listOf(Color(0xFF0B1D23), Color(0xFF0F2A2E), Color(0xFF10232A)))
                } else {
                    Brush.linearGradient(listOf(Color(0xFFE7F2EC), Color(0xFFE3EFF4), Color(0xFFEEF5EF)))
                },
                size = size,
            )
            val block = if (dark) Color.White.copy(alpha = 0.055f) else Color(0xFF17434A).copy(alpha = 0.07f)
            val road = if (dark) Color.White.copy(alpha = 0.085f) else Color.White.copy(alpha = 0.72f)
            drawSkeletonBlock(0.04f, 0.12f, 0.22f, 0.34f, block)
            drawSkeletonBlock(0.31f, 0.06f, 0.27f, 0.40f, block)
            drawSkeletonBlock(0.64f, 0.14f, 0.27f, 0.28f, block)
            drawSkeletonBlock(0.07f, 0.62f, 0.29f, 0.26f, block)
            drawSkeletonBlock(0.64f, 0.62f, 0.28f, 0.26f, block)
            // Skeleton streets between the blocks.
            drawLine(
                color = road,
                start = Offset(0f, size.height * 0.56f),
                end = Offset(size.width, size.height * 0.49f),
                strokeWidth = 7.dp.toPx(),
                cap = StrokeCap.Round,
            )
            drawLine(
                color = road,
                start = Offset(size.width * 0.29f, 0f),
                end = Offset(size.width * 0.35f, size.height),
                strokeWidth = 4.dp.toPx(),
                cap = StrokeCap.Round,
            )
            drawLine(
                color = road,
                start = Offset(size.width * 0.62f, 0f),
                end = Offset(size.width * 0.60f, size.height),
                strokeWidth = 3.dp.toPx(),
                cap = StrokeCap.Round,
            )
            // Moving diagonal sheen.
            val band = size.width * 0.36f
            val startX = -band * 1.4f + (size.width + band * 2.4f) * sweep
            drawRect(
                brush = Brush.linearGradient(
                    colors = listOf(
                        Color.Transparent,
                        Color.White.copy(alpha = if (dark) 0.10f else 0.45f),
                        Color.Transparent,
                    ),
                    start = Offset(startX, 0f),
                    end = Offset(startX + band, size.height),
                ),
                size = size,
            )
        }
        Surface(
            shape = CircleShape,
            color = if (dark) Color(0xFF0A1D23).copy(alpha = 0.86f) else Color.White.copy(alpha = 0.88f),
            border = BorderStroke(
                1.dp,
                if (dark) Color.White.copy(alpha = 0.12f) else extra.sky.copy(alpha = 0.16f),
            ),
        ) {
            Row(
                modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                CircularProgressIndicator(
                    modifier = Modifier.size(12.dp),
                    strokeWidth = 1.8.dp,
                    color = extra.sky,
                    strokeCap = StrokeCap.Round,
                )
                Spacer(Modifier.width(5.dp))
                Text(
                    text = "正在加载地图…",
                    style = MaterialTheme.typography.labelSmall.copy(
                        fontSize = 10.sp,
                        lineHeight = 12.sp,
                        fontWeight = FontWeight.SemiBold,
                    ),
                    color = if (dark) extra.sky else Color(0xFF075E78),
                    maxLines = 1,
                    softWrap = false,
                )
            }
        }
    }
}

private fun DrawScope.drawSkeletonBlock(
    left: Float,
    top: Float,
    width: Float,
    height: Float,
    color: Color,
) {
    drawRoundRect(
        color = color,
        topLeft = Offset(size.width * left, size.height * top),
        size = Size(size.width * width, size.height * height),
        cornerRadius = CornerRadius(10.dp.toPx()),
    )
}

// ---------------------------------------------------------------------------------------------
// Offline fallback layer: real route only, clearly labelled, no fake basemap
// ---------------------------------------------------------------------------------------------

@Composable
private fun MiniMapOfflineLayer(
    displayCoords: List<PreviewCoord>,
    dark: Boolean,
    extra: TraceExtraColors,
    modifier: Modifier = Modifier,
) {
    val reveal = remember(displayCoords) { Animatable(0f) }
    LaunchedEffect(displayCoords) {
        reveal.snapTo(0f)
        reveal.animateTo(
            targetValue = 1f,
            animationSpec = tween(durationMillis = 950, easing = FastOutSlowInEasing),
        )
    }
    Box(modifier = modifier) {
        Canvas(
            modifier = Modifier
                .fillMaxSize()
                .semantics { contentDescription = "离线轨迹示意缩略图" },
        ) {
            drawMiniBackdrop(dark, extra)
            if (displayCoords.size >= 2 && size.width > 0f && size.height > 0f) {
                drawMiniTrack(displayCoords, reveal.value, dark, extra)
            }
        }
        Box(
            modifier = Modifier
                .align(Alignment.BottomStart)
                .padding(start = 7.dp, bottom = 7.dp)
                .clip(RoundedCornerShape(5.dp))
                .background(if (dark) Color(0xCC081A22) else Color(0xD9FFFFFF))
                .padding(horizontal = 5.dp, vertical = 2.dp),
        ) {
            Text(
                text = "离线示意 · 无地图底图",
                style = MaterialTheme.typography.labelSmall.copy(
                    fontSize = 8.sp,
                    lineHeight = 10.sp,
                    fontWeight = FontWeight.Medium,
                    letterSpacing = 0.1.sp,
                ),
                color = if (dark) Color.White.copy(alpha = 0.80f) else Color(0xFF284347),
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Shared overlay pill
// ---------------------------------------------------------------------------------------------

@Composable
private fun MiniMapReplayPill(
    extra: TraceExtraColors,
    dark: Boolean,
    modifier: Modifier = Modifier,
) {
    Surface(
        modifier = modifier,
        shape = CircleShape,
        color = if (dark) Color(0xFF081A22).copy(alpha = 0.80f) else Color.White.copy(alpha = 0.88f),
        border = BorderStroke(
            1.dp,
            if (dark) Color.White.copy(alpha = 0.14f) else extra.sky.copy(alpha = 0.18f),
        ),
        shadowElevation = if (dark) 0.dp else 2.dp,
    ) {
        Row(
            modifier = Modifier.padding(start = 7.dp, end = 9.dp, top = 5.dp, bottom = 5.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                imageVector = Icons.Rounded.PlayCircle,
                contentDescription = null,
                tint = extra.sky,
                modifier = Modifier.size(13.dp),
            )
            Spacer(Modifier.width(4.dp))
            Text(
                text = "在探索地图回放",
                style = MaterialTheme.typography.labelSmall.copy(
                    fontSize = 10.sp,
                    lineHeight = 13.sp,
                    fontWeight = FontWeight.SemiBold,
                    letterSpacing = 0.1.sp,
                ),
                color = extra.sky,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Offline fallback drawing (real preview coordinates on a stylised plate)
// ---------------------------------------------------------------------------------------------

private fun DrawScope.drawMiniBackdrop(dark: Boolean, extra: TraceExtraColors) {
    // Soft coloured light leaks for depth (sky from the top-left, emerald from the bottom-right).
    drawRect(
        brush = Brush.radialGradient(
            colors = listOf(extra.sky.copy(alpha = if (dark) 0.17f else 0.13f), Color.Transparent),
            center = Offset(size.width * 0.14f, size.height * 0.02f),
            radius = size.width * 0.74f,
        ),
        size = size,
    )
    drawRect(
        brush = Brush.radialGradient(
            colors = listOf(extra.emerald.copy(alpha = if (dark) 0.14f else 0.12f), Color.Transparent),
            center = Offset(size.width * 0.92f, size.height * 1.08f),
            radius = size.width * 0.62f,
        ),
        size = size,
    )
    // Very faint grid; this is only the offline sketch, never a fake basemap.
    val grid = if (dark) Color.White.copy(alpha = 0.04f) else Color(0xFF0B3B4A).copy(alpha = 0.045f)
    val step = 26.dp.toPx()
    val stroke = 1.dp.toPx()
    var x = step * 0.55f
    while (x < size.width) {
        drawLine(grid, Offset(x, 0f), Offset(x, size.height), strokeWidth = stroke)
        x += step
    }
    var y = step * 0.45f
    while (y < size.height) {
        drawLine(grid, Offset(0f, y), Offset(size.width, y), strokeWidth = stroke)
        y += step
    }
}

private fun DrawScope.drawMiniTrack(
    coords: List<PreviewCoord>,
    progress: Float,
    dark: Boolean,
    extra: TraceExtraColors,
) {
    val padding = 14.dp.toPx()
    val projected = projectPreviewCoords(coords, size.width, size.height, padding)
    if (projected.size < 2) return

    val reveal = progress.coerceIn(0f, 1f)
    val fullPath = Path().apply {
        moveTo(projected.first().x, projected.first().y)
        for (i in 1 until projected.size) lineTo(projected[i].x, projected[i].y)
    }
    val measure = PathMeasure()
    measure.setPath(fullPath, false)
    val length = measure.length
    val segment = Path()
    if (length > 0f && reveal > 0f) {
        measure.getSegment(0f, length * reveal, segment, true)
    }

    var minX = Float.POSITIVE_INFINITY
    var maxX = Float.NEGATIVE_INFINITY
    var minY = Float.POSITIVE_INFINITY
    var maxY = Float.NEGATIVE_INFINITY
    for (p in projected) {
        if (p.x < minX) minX = p.x
        if (p.x > maxX) maxX = p.x
        if (p.y < minY) minY = p.y
        if (p.y > maxY) maxY = p.y
    }
    val gradientStart = Offset(minX, minY)
    val gradientEnd = Offset(maxOf(maxX, minX + 1f), maxOf(maxY, minY + 1f))
    val routeBrush = Brush.linearGradient(
        colors = listOf(extra.sky, lerp(extra.sky, extra.emerald, 0.5f), extra.emerald),
        start = gradientStart,
        end = gradientEnd,
    )

    if (length > 0f && reveal > 0f) {
        if (dark) {
            // Wide translucent halos read as light emitted by the route on the dark plate.
            drawPath(
                path = segment,
                color = extra.sky.copy(alpha = 0.15f),
                style = Stroke(width = 12.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
            drawPath(
                path = segment,
                color = extra.emerald.copy(alpha = 0.15f),
                style = Stroke(width = 7.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
            // Dark keyline separates the glowing core from the background.
            drawPath(
                path = segment,
                color = Color(0xFF04141C).copy(alpha = 0.55f),
                style = Stroke(width = 5.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
            drawPath(
                path = segment,
                brush = routeBrush,
                style = Stroke(width = 2.8.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
        } else {
            // Light plate: soft shadow, white halo, saturated gradient core.
            drawPath(
                path = segment,
                color = Color(0xFF0B3B4A).copy(alpha = 0.13f),
                style = Stroke(width = 7.5.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
            drawPath(
                path = segment,
                color = Color.White.copy(alpha = 0.94f),
                style = Stroke(width = 5.8.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
            drawPath(
                path = segment,
                brush = routeBrush,
                style = Stroke(width = 2.9.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
        }
    }

    val ringColor = if (dark) Color(0xFF0A1D25) else Color(0xFFF7FCF9)
    val startAlpha = (reveal * 8f).coerceIn(0f, 1f)
    val endAlpha = ((reveal - 0.84f) / 0.16f).coerceIn(0f, 1f)
    val first = projected.first()
    val last = projected.last()
    if (startAlpha > 0f) {
        drawEndpointDot(Offset(first.x, first.y), extra.emerald, ringColor, startAlpha, dark, isEnd = false)
    }
    if (endAlpha > 0f) {
        drawEndpointDot(Offset(last.x, last.y), extra.rose, ringColor, endAlpha, dark, isEnd = true)
    }
}

private fun DrawScope.drawEndpointDot(
    center: Offset,
    color: Color,
    ringColor: Color,
    alpha: Float,
    dark: Boolean,
    isEnd: Boolean,
) {
    val outer = (if (isEnd) 5.6.dp else 5.dp).toPx()
    val inner = (if (isEnd) 4.dp else 3.4.dp).toPx()
    drawCircle(
        color = color.copy(alpha = 0.28f * alpha),
        radius = outer * (if (dark) 2.5f else 2.1f),
        center = center,
    )
    drawCircle(color = ringColor.copy(alpha = alpha), radius = outer, center = center)
    drawCircle(color = color.copy(alpha = alpha), radius = inner, center = center)
}
