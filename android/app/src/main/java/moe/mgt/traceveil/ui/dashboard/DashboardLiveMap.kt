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
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import moe.mgt.traceveil.core.track.PreviewCoord
import moe.mgt.traceveil.ui.explore.MapStyleChoice
import moe.mgt.traceveil.ui.preview.MapPreviewRequest
import moe.mgt.traceveil.ui.preview.MapPreviewSnapshotter
import moe.mgt.traceveil.ui.preview.livePreviewCamera
import moe.mgt.traceveil.ui.preview.previewRequestIsValid
import moe.mgt.traceveil.ui.preview.updatedLivePreviewCamera
import moe.mgt.traceveil.ui.theme.LocalTraceExtra
import kotlin.math.roundToInt

/**
 * Dashboard live mini-map: a shared cached OpenFreeMap vector snapshot
 * ([MapPreviewSnapshotter], same headless MapSnapshotter camera/zoom as the full sheet) with
 * real-time Compose overlays drawn through [moe.mgt.traceveil.ui.preview.MapPreviewProjection].
 * No live MapView is mounted here; the basemap stays stable while the fix moves inside the
 * central safe area and is only re-requested when the camera recentres or style/size/density
 * changes. Only the real live fix/trail/EPE are drawn on top: blue trail, EPE fill/outline,
 * blue/white fix dot and the iOS-style sky heading arrow while moving (>= 1.5 km/h).
 *
 * The card is non-interactive: a transparent accessible overlay captures taps and opens the full
 * LiveTrackerMapSheet. Loading shows an opaque neutral skeleton; timeout/failure shows a neutral
 * gradient with the same real-data overlay and retries periodically while composed.
 */

private const val LIVE_MAP_ZOOM = 15.6
private const val LIVE_MAP_SNAPSHOT_TIMEOUT_MS = 6_000L
private const val LIVE_MAP_SNAPSHOT_RETRY_MS = 8_000L

// Shared live visual language: TraceveilMapView live layers + iOS TVTheme.sky heading arrow.
private val LiveMapDotBlue = Color(0xFF2563EB)
private val LiveMapBlue = Color(0xFF3B82F6)
private val LiveMapHeadingSky = Color(0xFF0DA6E8)
private val LiveMapKeyline = Color(0xFF021114)

private sealed interface LiveMapSnapshotState {
    data object Loading : LiveMapSnapshotState

    data class Ready(
        val image: ImageBitmap,
    ) : LiveMapSnapshotState

    data object Unavailable : LiveMapSnapshotState
}

@Composable
internal fun LiveMiniMapPreview(
    latitude: Double,
    longitude: Double,
    course: Float,
    speedKmh: Float,
    epeMeters: Double?,
    trailSegments: List<List<PreviewCoord>>,
    styleChoice: MapStyleChoice,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val dark = extra.isDark
    val density = LocalDensity.current.density
    val context = LocalContext.current
    val appContext = remember(context) { context.applicationContext }
    val shape = RoundedCornerShape(18.dp)

    var viewSize by remember { mutableStateOf(IntSize.Zero) }
    val width = viewSize.width
    val height = viewSize.height

    val path =
        remember(latitude, longitude, trailSegments) {
            buildLiveMapPath(PreviewCoord(latitude, longitude), trailSegments)
        }

    // Stable snapshot camera: it follows the fix only after the fix leaves the central safe area
    // (or when zoom/viewport/density invalidates it), so moving within that area reuses the same
    // cached basemap while the Compose overlay moves on top of it.
    var camera by remember { mutableStateOf(livePreviewCamera(latitude, longitude, LIVE_MAP_ZOOM)) }
    LaunchedEffect(latitude, longitude, width, height, density) {
        val updated =
            updatedLivePreviewCamera(
                current = camera,
                latitude = latitude,
                longitude = longitude,
                zoom = LIVE_MAP_ZOOM,
                widthPx = width,
                heightPx = height,
                density = density,
            )
        if (updated != camera) camera = updated
    }

    val request =
        remember(styleChoice, camera, width, height, density) {
            camera?.let { cam ->
                MapPreviewRequest(
                    style = styleChoice,
                    camera = cam,
                    widthPx = width,
                    heightPx = height,
                    density = density,
                ).takeIf(::previewRequestIsValid)
            }
        }

    val geometry =
        remember(path, epeMeters, camera, width, height, density) {
            path?.let { buildLiveMapGeometry(it, epeMeters, camera, width, height, density) }
        }
    val liveEpeText = if (geometry?.epeRadiusPx != null) epeMeters?.let(::epeLabel) else null
    val moving = showLiveHeadingArrow(speedKmh = speedKmh, courseDegrees = course)
    val headingDegrees = if (course.isFinite()) course else 0f

    var snapshotState by remember(request) {
        mutableStateOf<LiveMapSnapshotState>(LiveMapSnapshotState.Loading)
    }
    LaunchedEffect(request) {
        val req = request ?: return@LaunchedEffect
        while (isActive) {
            val loaded =
                try {
                    MapPreviewSnapshotter.load(
                        context = appContext,
                        request = req,
                        timeoutMs = LIVE_MAP_SNAPSHOT_TIMEOUT_MS,
                    )
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (_: Exception) {
                    null
                }
            if (loaded != null) {
                snapshotState = LiveMapSnapshotState.Ready(loaded)
                break
            }
            snapshotState = LiveMapSnapshotState.Unavailable
            // Keep the neutral fallback visible and retry periodically while the card is composed.
            delay(LIVE_MAP_SNAPSHOT_RETRY_MS)
        }
    }

    val visibleState =
        when {
            request != null -> snapshotState
            width > 0 && height > 0 -> LiveMapSnapshotState.Unavailable
            else -> LiveMapSnapshotState.Loading
        }
    val description =
        when (visibleState) {
            is LiveMapSnapshotState.Ready -> {
                "实时地图预览，OpenFreeMap 底图 © OpenMapTiles / OpenStreetMap contributors，点击打开实时地图"
            }

            is LiveMapSnapshotState.Unavailable -> {
                "离线，地图不可用，仅显示实时轨迹与定位，点击打开实时地图"
            }

            LiveMapSnapshotState.Loading -> {
                "实时地图正在加载，点击打开实时地图"
            }
        }

    Box(
        modifier =
            modifier
                .onSizeChanged { viewSize = it }
                .clip(shape)
                .background(
                    if (dark) {
                        Brush.linearGradient(listOf(Color(0xFF0E1D1F), Color(0xFF13282B), Color(0xFF102126)))
                    } else {
                        Brush.linearGradient(listOf(Color(0xFFE8EFEC), Color(0xFFF1F5F2)))
                    },
                ).border(1.dp, cs.outlineVariant.copy(alpha = if (dark) 0.5f else 0.6f), shape),
    ) {
        when (val state = visibleState) {
            LiveMapSnapshotState.Loading -> {
                LiveMapLoadingLayer(Modifier.matchParentSize())
            }

            is LiveMapSnapshotState.Ready -> {
                Canvas(Modifier.matchParentSize()) {
                    drawImage(
                        image = state.image,
                        dstOffset = IntOffset.Zero,
                        dstSize =
                            IntSize(
                                size.width.roundToInt().coerceAtLeast(1),
                                size.height.roundToInt().coerceAtLeast(1),
                            ),
                    )
                    geometry?.let {
                        drawLiveOverlay(
                            geometry = it,
                            courseDegrees = headingDegrees,
                            moving = moving,
                            dark = dark,
                            fallback = false,
                        )
                    }
                }
            }

            LiveMapSnapshotState.Unavailable -> {
                Canvas(Modifier.matchParentSize()) {
                    val gradient =
                        if (dark) {
                            listOf(Color(0xFF0E1D1F), Color(0xFF13282B), Color(0xFF102126))
                        } else {
                            listOf(Color(0xFFE8EFEC), Color(0xFFF1F5F2))
                        }
                    drawRect(
                        brush =
                            Brush.linearGradient(
                                colors = gradient,
                                start = Offset.Zero,
                                end = Offset(size.width, size.height),
                            ),
                    )
                    geometry?.let {
                        drawLiveOverlay(
                            geometry = it,
                            courseDegrees = headingDegrees,
                            moving = moving,
                            dark = dark,
                            fallback = true,
                        )
                    }
                }
            }
        }

        LiveMapTitleBadge(Modifier.align(Alignment.TopStart))
        LiveMapOpenAffordance(Modifier.align(Alignment.TopEnd))

        when (visibleState) {
            is LiveMapSnapshotState.Ready -> {
                if (liveEpeText != null) {
                    LiveMapEpeChip(liveEpeText, Modifier.align(Alignment.BottomStart))
                }
                LiveMapAttribution(styleChoice = styleChoice, dark = dark, modifier = Modifier.align(Alignment.BottomEnd))
            }

            is LiveMapSnapshotState.Unavailable -> {
                LiveMapOfflineChip(Modifier.align(Alignment.BottomStart))
                if (liveEpeText != null) {
                    LiveMapEpeChip(liveEpeText, Modifier.align(Alignment.BottomEnd))
                }
            }

            LiveMapSnapshotState.Loading -> {
                Unit
            }
        }

        // Transparent non-interactive hit layer above the snapshot: taps open the full sheet.
        Box(
            modifier =
                Modifier
                    .matchParentSize()
                    .clickable(role = Role.Button, onClickLabel = "打开实时地图", onClick = onClick)
                    .semantics { contentDescription = description },
        )
    }
}

// ---------------------------------------------------------------------------
// Overlay drawing (shared by Ready snapshot and neutral fallback)
// ---------------------------------------------------------------------------

/** iOS `TrackerPinView`: sky triangle above the pin, rotated by course, only while moving. */
private fun DrawScope.drawHeadingArrow(
    center: Offset,
    courseDegrees: Float,
) {
    val tipY = center.y - 19.dp.toPx()
    val baseY = center.y - 10.dp.toPx()
    val halfWidth = 4.6.dp.toPx()
    val shadowOffset = 1.dp.toPx()
    rotate(degrees = courseDegrees, pivot = center) {
        val shadow =
            Path().apply {
                moveTo(center.x, tipY + shadowOffset)
                lineTo(center.x + halfWidth, baseY + shadowOffset)
                lineTo(center.x - halfWidth, baseY + shadowOffset)
                close()
            }
        drawPath(path = shadow, color = Color.Black.copy(alpha = 0.28f))
        val arrow =
            Path().apply {
                moveTo(center.x, tipY)
                lineTo(center.x + halfWidth, baseY)
                lineTo(center.x - halfWidth, baseY)
                close()
            }
        drawPath(path = arrow, color = LiveMapHeadingSky)
    }
}

/**
 * Draws the real WGS-84 geometry in the snapshot's physical-pixel frame. Both the Ready map and
 * the neutral fallback use the same blue trail, real-metre EPE ring, blue/white fix dot and
 * moving-only sky arrow as TraceveilMapView/LiveTrackerMapSheet. Only the neutral fallback adds
 * a contrast halo behind the trail; over the cached basemap the blue line is drawn alone.
 */
private fun DrawScope.drawLiveOverlay(
    geometry: LiveMapGeometry,
    courseDegrees: Float,
    moving: Boolean,
    dark: Boolean,
    fallback: Boolean,
) {
    val markerPx = geometry.marker?.let { Offset(it.x, it.y) }

    // Real EPE accuracy radius (1 m < EPE < 1000 m), never clamped to an artificial minimum.
    if (markerPx != null && geometry.epeRadiusPx != null) {
        val radius = geometry.epeRadiusPx
        drawCircle(color = LiveMapBlue.copy(alpha = 0.14f), radius = radius, center = markerPx)
        drawCircle(
            color = LiveMapBlue.copy(alpha = 0.55f),
            radius = radius,
            center = markerPx,
            style = Stroke(width = 1.2.dp.toPx()),
        )
    }

    geometry.trail.forEach { segment ->
        if (segment.size >= 2) {
            val first = segment.first()
            val path =
                Path().apply {
                    moveTo(first.x, first.y)
                    for (index in 1 until segment.size) {
                        lineTo(segment[index].x, segment[index].y)
                    }
                }
            if (fallback) {
                // Neutral fallback only: subtle contrast halo so blue stays legible without a map.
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
            }
            drawPath(
                path = path,
                color = LiveMapBlue,
                style = Stroke(width = 3.5.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
        }
    }

    if (markerPx != null) {
        // tv-live-dot: circleRadius 8dp, #2563EB fill, white 3dp stroke (outer radius ~9.5dp).
        drawCircle(color = LiveMapDotBlue, radius = 8.dp.toPx(), center = markerPx)
        drawCircle(
            color = Color.White,
            radius = 8.dp.toPx(),
            center = markerPx,
            style = Stroke(width = 3.dp.toPx()),
        )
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
        modifier =
            modifier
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
        modifier =
            modifier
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
private fun LiveMapEpeChip(
    text: String,
    modifier: Modifier = Modifier,
) {
    Text(
        text = text,
        style =
            MaterialTheme.typography.labelSmall.copy(
                fontFamily = FontFamily.Monospace,
                fontSize = 10.sp,
                lineHeight = 12.sp,
                fontWeight = FontWeight.SemiBold,
            ),
        color = Color.White.copy(alpha = 0.96f),
        maxLines = 1,
        modifier =
            modifier
                .padding(8.dp)
                .clip(CircleShape)
                .background(Color(0xB3041514))
                .padding(horizontal = 8.dp, vertical = 4.dp),
    )
}

@Composable
private fun LiveMapOfflineChip(modifier: Modifier = Modifier) {
    Row(
        modifier =
            modifier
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
        modifier =
            modifier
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
        animationSpec =
            infiniteRepeatable(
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
                brush =
                    Brush.linearGradient(
                        colors = listOf(baseA, baseB),
                        start = Offset.Zero,
                        end = Offset(size.width, size.height),
                    ),
            )
            val bandWidth = size.width * 0.38f
            val x = -bandWidth + (size.width + bandWidth * 2f) * sweep
            val sheen =
                Brush.linearGradient(
                    colors =
                        listOf(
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
            modifier =
                Modifier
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
