package moe.mgt.traceveil.ui.explore

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.Explore
import androidx.compose.material.icons.rounded.MyLocation
import androidx.compose.material.icons.rounded.Speed
import androidx.compose.material.icons.rounded.Terrain
import androidx.compose.material.icons.rounded.Timer
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import moe.mgt.traceveil.AppContainer
import moe.mgt.traceveil.core.ble.GpsStateKind
import moe.mgt.traceveil.core.track.PreviewCoord
import moe.mgt.traceveil.ui.components.DotPill
import moe.mgt.traceveil.ui.components.Formatters
import moe.mgt.traceveil.ui.components.traceColors
import java.util.Locale

/**
 * Live tracker map sheet (iOS `LiveTrackerMapSheet` + dashboard mini-map tap):
 * real MapLibre map centred on the BLE device position, showing the live segmented trail and EPE ring.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun LiveTrackerMapSheet(
    container: AppContainer,
    onDismiss: () -> Unit,
) {
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val sysInfo by container.ble.sysInfo.collectAsStateWithLifecycle()
    val liveTrail by container.ble.liveTrailSegments.collectAsStateWithLifecycle()
    val lastAt by container.ble.lastSysInfoAt.collectAsStateWithLifecycle()
    val sky by container.ble.skyModel.state
        .collectAsStateWithLifecycle()
    val mapStyle by container.settings.mapStyle.collectAsStateWithLifecycle()
    val blePhase by container.ble.phase.collectAsStateWithLifecycle()
    val liveCoord =
        sysInfo
            ?.takeIf { it.locationValid && it.latitude != 0.0 && it.longitude != 0.0 }
            ?.let { PreviewCoord(it.latitude, it.longitude) } ?: container.ble.lastLiveTrailCoord

    var cameraRequest by remember { mutableStateOf<MapCameraRequest?>(null) }
    LaunchedEffect(liveCoord != null) {
        if (liveCoord != null && cameraRequest == null) {
            cameraRequest = MapCameraRequest.Centered(liveCoord.lat, liveCoord.lon, 15.6)
        }
    }

    val snapshot =
        MapDataSnapshot(
            strategy = MapOverlayStrategy.NONE,
            liveCoord = liveCoord,
            liveEpeMeters = sky.lastEpe?.epe2dM,
            liveTrailSegments = liveTrail,
        )

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = MaterialTheme.colorScheme.surface,
        tonalElevation = 0.dp,
        dragHandle = null,
    ) {
        val extra = traceColors()
        val cs = MaterialTheme.colorScheme
        Box(
            Modifier
                .fillMaxWidth()
                .height(580.dp)
                .clip(RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp))
                .background(cs.surfaceContainer),
        ) {
            if (liveCoord != null) {
                TraceveilMapView(
                    snapshot = snapshot,
                    styleChoice = mapStyle,
                    cameraRequest = cameraRequest,
                    mvtFetcher = { z, x, y ->
                        container.cloudSync.cachedRegionMvtTileSync(z, x, y)
                            ?: runCatching { container.cloudSync.fetchRegionMvtTile(z, x, y) }.getOrDefault(ByteArray(0))
                    },
                    onZoomChanged = {},
                    onLongPressWgs = { _, _ -> },
                    onStyleLoaded = {},
                    modifier = Modifier.fillMaxSize(),
                )
            } else {
                Column(
                    Modifier.fillMaxSize().padding(24.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.Center,
                ) {
                    Box(
                        Modifier.size(82.dp).clip(CircleShape).background(extra.sky.copy(alpha = 0.12f)),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(Icons.Rounded.Explore, contentDescription = null, tint = extra.sky, modifier = Modifier.size(36.dp))
                    }
                    Spacer(Modifier.height(16.dp))
                    Text("等待追踪器定位", style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.Bold)
                    Spacer(Modifier.height(6.dp))
                    Text(
                        if (blePhase.isConnected) {
                            "正在等待设备回传有效定位。可在「GNSS 信号」查看搜星状态，或唤醒 GPS。"
                        } else {
                            "尚未连接追踪器。请返回首页连接设备。"
                        },
                        style = MaterialTheme.typography.bodyMedium,
                        color = cs.onSurfaceVariant,
                        textAlign = androidx.compose.ui.text.style.TextAlign.Center,
                    )
                }
            }

            // Top HUD overlay
            Row(
                Modifier.align(Alignment.TopCenter).fillMaxWidth().padding(14.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Surface(shape = CircleShape, color = extra.glass, border = BorderStroke(1.dp, extra.glassBorder), shadowElevation = 6.dp) {
                    Row(Modifier.padding(horizontal = 12.dp, vertical = 9.dp), verticalAlignment = Alignment.CenterVertically) {
                        Box(Modifier.size(8.dp).clip(CircleShape).background(if (liveCoord != null) extra.emerald else extra.amber))
                        Spacer(Modifier.width(7.dp))
                        Column {
                            Text("实时追踪", style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold))
                            Text(
                                if (blePhase.isConnected) sysInfo?.gpsState?.label ?: "等待遥测" else "未连接设备",
                                style = MaterialTheme.typography.labelSmall,
                                color = cs.onSurfaceVariant,
                            )
                        }
                    }
                }
                Spacer(Modifier.weight(1f))
                val epe = sky.lastEpe?.epe2dM
                if (epe != null) {
                    Surface(
                        shape = CircleShape,
                        color = extra.glass,
                        border = BorderStroke(1.dp, extra.glassBorder),
                        shadowElevation = 6.dp,
                    ) {
                        Text(
                            String.format(Locale.US, "±%.1f m", epe),
                            style =
                                MaterialTheme.typography.labelMedium
                                    .copy(fontFamily = FontFamily.Monospace, fontWeight = FontWeight.Bold),
                            color = extra.emerald,
                            modifier = Modifier.padding(horizontal = 10.dp, vertical = 8.dp),
                        )
                    }
                }
                Surface(
                    onClick = onDismiss,
                    shape = CircleShape,
                    color = extra.glass,
                    border = BorderStroke(1.dp, extra.glassBorder),
                    shadowElevation = 6.dp,
                ) {
                    Box(Modifier.size(38.dp), contentAlignment = Alignment.Center) {
                        Icon(Icons.Rounded.Close, contentDescription = "关闭实时地图", tint = cs.onSurface, modifier = Modifier.size(20.dp))
                    }
                }
            }

            // Right-side recenter button
            if (liveCoord != null) {
                Surface(
                    onClick = {
                        cameraRequest = MapCameraRequest.Centered(liveCoord.lat, liveCoord.lon, 15.6)
                    },
                    modifier = Modifier.align(Alignment.CenterEnd).padding(end = 14.dp),
                    shape = CircleShape,
                    color = extra.glass,
                    border = BorderStroke(1.dp, extra.glassBorder),
                    shadowElevation = 6.dp,
                ) {
                    Box(Modifier.size(42.dp), contentAlignment = Alignment.Center) {
                        Icon(Icons.Rounded.MyLocation, contentDescription = "回到追踪器位置", tint = extra.sky, modifier = Modifier.size(21.dp))
                    }
                }
            }

            // Bottom telemetry glass card
            Surface(
                modifier = Modifier.align(Alignment.BottomCenter).fillMaxWidth().padding(12.dp),
                shape = RoundedCornerShape(24.dp),
                color = extra.glass,
                border = BorderStroke(1.dp, extra.glassBorder),
                shadowElevation = 12.dp,
            ) {
                Column(Modifier.padding(14.dp)) {
                    val info = sysInfo
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f)) {
                            Text(
                                when {
                                    info?.locationValid == true -> String.format(Locale.US, "%.6f°, %.6f°", info.latitude, info.longitude)
                                    else -> "尚无有效坐标"
                                },
                                style =
                                    MaterialTheme.typography.titleMedium
                                        .copy(fontFamily = FontFamily.Monospace, fontWeight = FontWeight.Bold),
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                if (lastAt != null) {
                                    "更新于 ${Formatters.timeOnly(lastAt!!)} · ${info?.satellites ?: 0} 颗卫星 · ${if (info?.isStationary == true) "静止" else "运动中"}"
                                } else {
                                    "等待设备发送 SysInfo"
                                },
                                style = MaterialTheme.typography.bodySmall,
                                color = cs.onSurfaceVariant,
                            )
                        }
                        if (info?.keepAliveRemainingS ?: 0 > 0) {
                            DotPill(
                                Formatters.countdown(info!!.keepAliveRemainingS),
                                extra.amber,
                                container = extra.amber.copy(alpha = 0.14f),
                            )
                        }
                    }
                    Spacer(Modifier.height(10.dp))
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        LiveStat(
                            Icons.Rounded.Speed,
                            "速度",
                            if (info?.locationValid == true) String.format(Locale.US, "%.1f km/h", maxOf(0f, info.speed)) else "--",
                            extra.sky,
                            Modifier.weight(1f),
                        )
                        LiveStat(
                            Icons.Rounded.Explore,
                            "航向",
                            if (info?.locationValid ==
                                true
                            ) {
                                "${Formatters.compassDirection(info.course)} ${info.course.toInt()}°"
                            } else {
                                "--"
                            },
                            extra.emerald,
                            Modifier.weight(1f),
                        )
                        LiveStat(
                            Icons.Rounded.Terrain,
                            "海拔",
                            if (info?.locationValid == true) String.format(Locale.US, "%.0f m", info.altitude) else "--",
                            extra.indigo,
                            Modifier.weight(1f),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun LiveStat(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    label: String,
    value: String,
    color: Color,
    modifier: Modifier = Modifier,
) {
    Surface(modifier = modifier, shape = RoundedCornerShape(14.dp), color = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.05f)) {
        Column(Modifier.padding(horizontal = 10.dp, vertical = 8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(icon, contentDescription = null, tint = color, modifier = Modifier.size(14.dp))
                Spacer(Modifier.width(4.dp))
                Text(label, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            Spacer(Modifier.height(3.dp))
            Text(
                value,
                style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold, fontFamily = FontFamily.Monospace),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}
