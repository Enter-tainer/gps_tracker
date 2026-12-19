@file:OptIn(ExperimentalLayoutApi::class)

package moe.mgt.traceveil.ui.gnss

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.AutoAwesome
import androidx.compose.material.icons.rounded.Bookmark
import androidx.compose.material.icons.rounded.BookmarkBorder
import androidx.compose.material.icons.rounded.CenterFocusStrong
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.Code
import androidx.compose.material.icons.rounded.GpsFixed
import androidx.compose.material.icons.rounded.KeyboardArrowDown
import androidx.compose.material.icons.rounded.Layers
import androidx.compose.material.icons.rounded.Lock
import androidx.compose.material.icons.rounded.LockOpen
import androidx.compose.material.icons.rounded.Pause
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.Public
import androidx.compose.material.icons.rounded.RadioButtonUnchecked
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.SatelliteAlt
import androidx.compose.material.icons.rounded.ShowChart
import androidx.compose.material.icons.rounded.SignalCellularAlt
import androidx.compose.material.icons.rounded.Timer
import androidx.compose.material.icons.rounded.WbSunny
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import moe.mgt.traceveil.core.ble.BleLogLevel
import moe.mgt.traceveil.core.ble.BleManager
import moe.mgt.traceveil.core.ble.ConnectionPhase
import moe.mgt.traceveil.core.ble.GpsStateKind
import moe.mgt.traceveil.core.ble.SysInfo
import moe.mgt.traceveil.core.gnss.ConstellationId
import moe.mgt.traceveil.core.gnss.DriftStats
import moe.mgt.traceveil.core.gnss.GnssSkyState
import moe.mgt.traceveil.core.gnss.NmeaParser
import moe.mgt.traceveil.core.gnss.SatRecord
import moe.mgt.traceveil.ui.components.BannerMessage
import moe.mgt.traceveil.ui.components.DotPill
import moe.mgt.traceveil.ui.components.Formatters
import moe.mgt.traceveil.ui.components.MetricTile
import moe.mgt.traceveil.ui.components.PrimaryActionButton
import moe.mgt.traceveil.ui.components.SectionCard
import moe.mgt.traceveil.ui.components.SectionTitle
import moe.mgt.traceveil.ui.components.StatusPill
import moe.mgt.traceveil.ui.components.TraceSegmentedControl
import moe.mgt.traceveil.ui.theme.LocalTraceExtra
import moe.mgt.traceveil.ui.theme.TraceExtraColors
import java.util.Locale

private val TerminalBackground = Color(0xFF0B1514)
private val TerminalRule = Color(0xFF1D332F)
private val TerminalLine = Color(0xFFA7C5BB)
private val TerminalFresh = Color(0xFF7CEBC0)
private val TerminalWarning = Color(0xFFFFC14D)

/**
 * GNSS signal dashboard, embedded in the Device tab.
 *
 * Collects BLE connection/sysinfo and the shared [NmeaParser]-backed sky model
 * with lifecycle awareness; all card state is derived from those snapshots.
 */
@Composable
fun GnssSignalContent(
    ble: BleManager,
    modifier: Modifier = Modifier,
) {
    val phase by ble.phase.collectAsStateWithLifecycle()
    val sysInfo by ble.sysInfo.collectAsStateWithLifecycle()
    val sky by ble.skyModel.state.collectAsStateWithLifecycle()
    val haptics = LocalHapticFeedback.current
    val scope = rememberCoroutineScope()

    var wakingGps by remember { mutableStateOf(false) }
    var wakeMessage by remember { mutableStateOf<String?>(null) }
    var wakeMessageIsError by remember { mutableStateOf(false) }

    // Inline feedback fades back to the compact dashboard after a few seconds.
    LaunchedEffect(wakeMessage) {
        val shown = wakeMessage ?: return@LaunchedEffect
        delay(3_600L)
        if (wakeMessage == shown) wakeMessage = null
    }

    val onWakeGps: () -> Unit = {
        if (!wakingGps) {
            wakingGps = true
            wakeMessage = null
            wakeMessageIsError = false
            scope.launch {
                try {
                    ble.triggerGpsWakeup()
                    ble.skyModel.startTtffIfUnfixed()
                    ble.fetchSysInfo()
                    wakeMessage = "已唤醒 GPS，正在等待定位"
                    wakeMessageIsError = false
                    haptics.performHapticFeedback(HapticFeedbackType.Confirm)
                } catch (error: Exception) {
                    val detail = error.message?.takeIf { it.isNotBlank() }
                    wakeMessage = if (detail != null) "唤醒 GPS 失败：$detail" else "唤醒 GPS 失败"
                    wakeMessageIsError = true
                    haptics.performHapticFeedback(HapticFeedbackType.Reject)
                    ble.log("唤醒 GPS 失败: ${error.message ?: "未知错误"}", BleLogLevel.ERROR)
                } finally {
                    wakingGps = false
                }
            }
        }
    }

    GnssSignalPane(
        phase = phase,
        sysInfo = sysInfo,
        sky = sky,
        wakingGps = wakingGps,
        wakeMessage = wakeMessage,
        wakeMessageIsError = wakeMessageIsError,
        onDismissWakeMessage = { wakeMessage = null },
        onToggleBaseline = {
            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
            ble.skyModel.toggleBaseline()
        },
        onToggleWake = {
            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
            onWakeGps()
        },
        onTogglePause = {
            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
            // Read the event-time value instead of the composition snapshot so
            // two quick taps always toggle rather than replaying a stale boolean.
            ble.skyModel.setPaused(!ble.skyModel.state.value.isPaused)
        },
        onToggleLockOrigin = {
            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
            ble.skyModel.toggleLockOrigin()
        },
        onResetDrift = {
            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
            ble.skyModel.resetDrift()
        },
        modifier = modifier,
    )
}

@Composable
private fun GnssSignalPane(
    phase: ConnectionPhase,
    sysInfo: SysInfo?,
    sky: GnssSkyState,
    wakingGps: Boolean,
    wakeMessage: String?,
    wakeMessageIsError: Boolean,
    onDismissWakeMessage: () -> Unit,
    onToggleBaseline: () -> Unit,
    onToggleWake: () -> Unit,
    onTogglePause: () -> Unit,
    onToggleLockOrigin: () -> Unit,
    onResetDrift: () -> Unit,
    modifier: Modifier = Modifier,
) {
    // Constellation filter is shared between the sky plot and the satellite list.
    var selectedConstellationRaw by rememberSaveable { mutableStateOf<String?>(null) }
    val availableConstellations =
        remember(sky.satellites) {
            ConstellationId.entries.filter { constellation ->
                sky.satellites.any { it.constellation == constellation }
            }
        }
    LaunchedEffect(selectedConstellationRaw, availableConstellations) {
        if (selectedConstellationRaw != null && availableConstellations.none { it.raw == selectedConstellationRaw }) {
            selectedConstellationRaw = null
        }
    }
    val activeConstellation =
        remember(selectedConstellationRaw, availableConstellations) {
            availableConstellations.firstOrNull { it.raw == selectedConstellationRaw }
        }
    val filteredSatellites =
        remember(sky.satellites, activeConstellation) {
            if (activeConstellation == null) {
                sky.satellites
            } else {
                sky.satellites.filter { it.constellation == activeConstellation }
            }
        }
    val driftStats =
        remember(sky.positionHistory, sky.lockedOrigin) {
            NmeaParser.computeDriftStats(sky.positionHistory, sky.lockedOrigin)
        }
    val connected = phase.isConnected
    val sleeping = connected && sysInfo?.gpsState == GpsStateKind.IDLE_OFF

    LazyColumn(
        modifier = modifier.fillMaxSize(),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 28.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        item(key = "gnss_fix_stream") {
            FixAndStreamCard(
                phase = phase,
                sysInfo = sysInfo,
                sky = sky,
                wakingGps = wakingGps,
                wakeMessage = wakeMessage,
                wakeMessageIsError = wakeMessageIsError,
                onDismissWakeMessage = onDismissWakeMessage,
                onToggleBaseline = onToggleBaseline,
                onToggleWake = onToggleWake,
                onTogglePause = onTogglePause,
            )
        }
        item(key = "gnss_summary") {
            SummaryStrip(sky = sky)
        }
        item(key = "gnss_sky_plot") {
            SkyPlotCard(
                sky = sky,
                filteredSatellites = filteredSatellites,
                availableConstellations = availableConstellations,
                activeConstellation = activeConstellation,
                connected = connected,
                sleeping = sleeping,
                onSelectConstellation = { selectedConstellationRaw = it?.raw },
            )
        }
        if (sky.lastEpe != null || sky.pdop != null) {
            item(key = "gnss_accuracy") {
                AccuracyDetailCard(sky = sky)
            }
        }
        if (driftStats != null) {
            item(key = "gnss_drift") {
                DriftScatterCard(
                    stats = driftStats,
                    originLocked = sky.lockedOrigin != null,
                    onToggleLockOrigin = onToggleLockOrigin,
                    onResetDrift = onResetDrift,
                )
            }
        }
        if (sky.trend.size >= 2) {
            item(key = "gnss_trend") {
                Cn0TrendCard(sky = sky)
            }
        }
        item(key = "gnss_satellites") {
            Cn0BarsCard(
                filteredSatellites = filteredSatellites,
                activeConstellation = activeConstellation,
                connected = connected,
                paused = sky.isPaused,
                sleeping = sleeping,
            )
        }
        item(key = "gnss_raw_nmea") {
            RawNmeaCard(sky = sky)
        }
    }
}

// ---------------------------------------------------------------------------
// 1. Fix quality, TTFF, baseline, GPS wake / pause, connection state
// ---------------------------------------------------------------------------

@Composable
private fun FixAndStreamCard(
    phase: ConnectionPhase,
    sysInfo: SysInfo?,
    sky: GnssSkyState,
    wakingGps: Boolean,
    wakeMessage: String?,
    wakeMessageIsError: Boolean,
    onDismissWakeMessage: () -> Unit,
    onToggleBaseline: () -> Unit,
    onToggleWake: () -> Unit,
    onTogglePause: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val fixQuality = sky.lastGga?.fixQuality ?: 0
    val fixTint =
        when {
            fixQuality >= 2 -> extra.emerald
            fixQuality == 1 -> extra.sky
            else -> cs.onSurfaceVariant
        }
    val baselineEnabled = sky.baseline != null || sky.trackedCount > 0
    val baselineTint = if (sky.baseline == null) cs.onSurfaceVariant else extra.indigo

    // The TTFF stopwatch ticks every 250 ms only while a fix is being acquired.
    // Completed and idle states produce no coroutine work.
    val ttffStart = sky.ttffStartAt
    val ttffCompleted = sky.ttffCompletedS
    val nowMs by produceState(
        initialValue = System.currentTimeMillis(),
        key1 = ttffStart,
        key2 = ttffCompleted,
    ) {
        if (ttffStart != null && ttffCompleted == null) {
            while (true) {
                value = System.currentTimeMillis()
                delay(250L)
            }
        }
    }
    val ttffText =
        when {
            ttffCompleted != null -> {
                String.format(Locale.US, "TTFF %.1fs ✓", ttffCompleted)
            }

            ttffStart != null -> {
                String.format(
                    Locale.US,
                    "TTFF %.0fs…",
                    (nowMs - ttffStart).coerceAtLeast(0L) / 1000.0,
                )
            }

            else -> {
                null
            }
        }

    val connected = phase.isConnected
    val gpsState = sysInfo?.gpsState
    val accent =
        when {
            !connected -> cs.onSurfaceVariant
            sky.isPaused -> extra.amber
            gpsState != null -> gpsStateColor(gpsState, extra, extra.sky)
            else -> extra.sky
        }
    val canWake =
        connected && sysInfo != null &&
            (gpsState == GpsStateKind.IDLE_OFF || gpsState == GpsStateKind.INITIALIZING)

    val statusTitle: String
    val statusCaption: String
    if (connected) {
        if (sysInfo != null) {
            statusTitle = "GPS ${sysInfo.gpsState.label}"
            statusCaption =
                when {
                    sky.isPaused -> "已连接 · NMEA 解析已暂停"
                    !sysInfo.locationValid -> "已连接 · 实时 NMEA · 等待有效定位"
                    else -> "已连接 · 实时 NMEA · 定位有效"
                }
        } else {
            statusTitle = "已连接 · 等待遥测"
            statusCaption =
                if (sky.isPaused) {
                    "已连接 · NMEA 解析已暂停"
                } else {
                    "正在等待设备上报 SysInfo 与 NMEA"
                }
        }
    } else {
        statusTitle = if (phase == ConnectionPhase.Disconnected) "未连接设备" else phase.displayText
        statusCaption = if (sky.isPaused) "NMEA 解析已暂停" else "连接设备后查看实时卫星与信号流"
    }

    val panelBrush =
        Brush.horizontalGradient(
            colors =
                listOf(
                    accent.copy(alpha = if (extra.isDark) 0.17f else 0.11f),
                    cs.surfaceContainerHigh.copy(alpha = if (extra.isDark) 0.58f else 0.38f),
                ),
        )

    SectionCard(
        modifier = modifier.animateContentSize(),
        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 12.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(
                modifier =
                    Modifier
                        .weight(1f)
                        .horizontalScroll(rememberScrollState()),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                DotPill(
                    text = sky.fixDimensionAndQualityLabel,
                    dotColor = fixTint,
                    color = fixTint,
                )
                if (ttffText != null) {
                    val ttffTint = if (ttffCompleted != null) extra.emerald else extra.amber
                    StatusPill(
                        text = ttffText,
                        color = ttffTint,
                        icon = Icons.Rounded.Timer,
                        container = ttffTint.copy(alpha = 0.14f),
                    )
                }
            }
            MiniActionChip(
                text = if (sky.baseline == null) "记基线" else "清基线",
                icon = if (sky.baseline == null) Icons.Rounded.BookmarkBorder else Icons.Rounded.Bookmark,
                onClick = onToggleBaseline,
                enabled = baselineEnabled,
                tint = baselineTint,
            )
        }

        Spacer(Modifier.height(10.dp))

        Box(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(18.dp))
                    .background(panelBrush)
                    .border(
                        width = 1.dp,
                        color = accent.copy(alpha = if (connected) 0.26f else 0.14f),
                        shape = RoundedCornerShape(18.dp),
                    ).padding(12.dp),
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(9.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Box(
                        Modifier
                            .size(9.dp)
                            .clip(CircleShape)
                            .background(accent),
                    )
                    Spacer(Modifier.width(8.dp))
                    Column(Modifier.weight(1f)) {
                        Text(
                            text = statusTitle,
                            style = MaterialTheme.typography.titleSmall,
                            color = cs.onSurface,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Spacer(Modifier.height(1.dp))
                        Text(
                            text = statusCaption,
                            style = MaterialTheme.typography.bodySmall,
                            color = cs.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    Spacer(Modifier.width(8.dp))
                    PauseToggleButton(
                        paused = sky.isPaused,
                        onClick = onTogglePause,
                        enabled = connected,
                    )
                }

                if (connected && sysInfo != null && sysInfo.keepAliveRemainingS > 0) {
                    StatusPill(
                        text = "保活剩余 ${Formatters.countdown(sysInfo.keepAliveRemainingS)}",
                        color = extra.amber,
                        icon = Icons.Rounded.Timer,
                        container = extra.amber.copy(alpha = 0.15f),
                    )
                }

                if (canWake) {
                    PrimaryActionButton(
                        text = if (wakingGps) "正在唤醒 GPS…" else "唤醒 GPS",
                        onClick = onToggleWake,
                        modifier = Modifier.fillMaxWidth(),
                        icon = Icons.Rounded.WbSunny,
                        enabled = !wakingGps,
                        loading = wakingGps,
                        containerColor = extra.emerald,
                        contentColor = cs.onPrimary,
                        height = 42,
                    )
                }
            }
        }

        AnimatedVisibility(
            visible = wakeMessage != null,
            enter = expandVertically() + fadeIn(),
            exit = shrinkVertically() + fadeOut(),
        ) {
            Column {
                Spacer(Modifier.height(8.dp))
                wakeMessage?.let { message ->
                    BannerMessage(
                        text = message,
                        isError = wakeMessageIsError,
                        isSuccess = !wakeMessageIsError,
                        onDismiss = onDismissWakeMessage,
                    )
                }
            }
        }
    }
}

@Composable
private fun PauseToggleButton(
    paused: Boolean,
    onClick: () -> Unit,
    enabled: Boolean = true,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val background by animateColorAsState(
        targetValue =
            when {
                !enabled -> cs.surfaceContainerHighest.copy(alpha = 0.35f)
                paused -> extra.amber.copy(alpha = 0.2f)
                else -> cs.surfaceContainerHighest.copy(alpha = 0.72f)
            },
        label = "pause_button_background",
    )
    val tint by animateColorAsState(
        targetValue =
            when {
                !enabled -> cs.onSurface.copy(alpha = 0.3f)
                paused -> extra.amber
                else -> cs.onSurface
            },
        label = "pause_button_tint",
    )
    Surface(
        onClick = onClick,
        enabled = enabled,
        modifier = Modifier.size(40.dp),
        shape = RoundedCornerShape(13.dp),
        color = background,
        contentColor = tint,
        border = BorderStroke(1.dp, tint.copy(alpha = 0.22f)),
    ) {
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Icon(
                imageVector = if (paused) Icons.Rounded.PlayArrow else Icons.Rounded.Pause,
                contentDescription = if (paused) "继续 NMEA 解析" else "暂停 NMEA 解析",
                modifier = Modifier.size(22.dp),
            )
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Summary strip: Top4 mean, tracked/visible, 2D error
// ---------------------------------------------------------------------------

@Composable
private fun SummaryStrip(
    sky: GnssSkyState,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val neutral = cs.onSurfaceVariant
    val top4 = sky.top4MeanCn0
    val epe = sky.lastEpe
    val top4Tint = cn0Color(sky.maxCn0, extra, neutral)
    val epeTint = epeColor(epe?.epe2dM, extra, neutral)
    val top4Value = top4?.let { String.format(Locale.US, "%.1f dB", it) } ?: "--"
    val top4Detail =
        baselineDelta(top4, sky.baseline?.highCn0, "dB")
            ?: sky.maxCn0?.let { "峰值 $it dB" }
            ?: "峰值 --"
    val trackedValue = "${sky.trackedCount}/${sky.satellites.size}"
    val trackedDetail = sky.lastGga?.let { "解算 ${it.usedSats} 颗" } ?: "等待 GGA"
    val epeValue = epe?.epe2dM?.let { formatEpe(it) } ?: "--"
    val epeDetail =
        baselineDelta(epe?.epe2dM, sky.baseline?.epe2dM, "m")
            ?: sky.hdop?.let { String.format(Locale.US, "HDOP %.1f", it) }
            ?: "HDOP --"

    BoxWithConstraints(modifier = modifier.fillMaxWidth()) {
        if (maxWidth >= 400.dp) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                MetricTile(
                    icon = Icons.Rounded.AutoAwesome,
                    iconColor = top4Tint,
                    title = "Top4 均值",
                    value = top4Value,
                    modifier = Modifier.weight(1f),
                    detail = top4Detail,
                )
                MetricTile(
                    icon = Icons.Rounded.SatelliteAlt,
                    iconColor = extra.sky,
                    title = "追踪/可见",
                    value = trackedValue,
                    modifier = Modifier.weight(1f),
                    detail = trackedDetail,
                )
                MetricTile(
                    icon = Icons.Rounded.GpsFixed,
                    iconColor = epeTint,
                    title = "2D 误差",
                    value = epeValue,
                    modifier = Modifier.weight(1f),
                    detail = epeDetail,
                )
            }
        } else {
            // iOS shows exactly these three metrics across; at 360dp use a denser
            // tile variant so all three fit without adding an extra colour-key card.
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                GnssCompactMetricTile(
                    icon = Icons.Rounded.AutoAwesome,
                    iconColor = top4Tint,
                    title = "Top4 均值",
                    value = top4Value,
                    detail = top4Detail,
                    modifier = Modifier.weight(1f),
                )
                GnssCompactMetricTile(
                    icon = Icons.Rounded.SatelliteAlt,
                    iconColor = extra.sky,
                    title = "追踪/可见",
                    value = trackedValue,
                    detail = trackedDetail,
                    modifier = Modifier.weight(1f),
                )
                GnssCompactMetricTile(
                    icon = Icons.Rounded.GpsFixed,
                    iconColor = epeTint,
                    title = "2D 误差",
                    value = epeValue,
                    detail = epeDetail,
                    modifier = Modifier.weight(1f),
                )
            }
        }
    }
}

@Composable
private fun GnssCompactMetricTile(
    icon: ImageVector,
    iconColor: Color,
    title: String,
    value: String,
    detail: String?,
    modifier: Modifier = Modifier,
) {
    val cs = MaterialTheme.colorScheme
    val shape = RoundedCornerShape(18.dp)
    Surface(
        modifier = modifier,
        shape = shape,
        color = cs.surfaceContainerLow,
        border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.42f)),
    ) {
        Column(Modifier.padding(horizontal = 9.dp, vertical = 9.dp)) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    modifier =
                        Modifier
                            .size(22.dp)
                            .clip(RoundedCornerShape(8.dp))
                            .background(iconColor.copy(alpha = 0.14f)),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        imageVector = icon,
                        contentDescription = null,
                        tint = iconColor,
                        modifier = Modifier.size(13.dp),
                    )
                }
                Spacer(Modifier.width(4.dp))
                Text(
                    text = title,
                    style =
                        MaterialTheme.typography.labelSmall.copy(
                            fontSize = 10.sp,
                            lineHeight = 13.sp,
                            fontWeight = FontWeight.Medium,
                        ),
                    color = cs.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Spacer(Modifier.height(6.dp))
            Text(
                text = value,
                style =
                    MaterialTheme.typography.titleMedium.copy(
                        fontWeight = FontWeight.Bold,
                        fontSize = 15.sp,
                        lineHeight = 20.sp,
                    ),
                color = cs.onSurface,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (detail != null) {
                Spacer(Modifier.height(1.dp))
                Text(
                    text = detail,
                    style =
                        MaterialTheme.typography.bodySmall.copy(
                            fontFamily = FontFamily.Monospace,
                            fontSize = 9.5.sp,
                            lineHeight = 13.sp,
                        ),
                    color = cs.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 3. Real-time sky plot + sector radar + legend + constellation filter chips
// ---------------------------------------------------------------------------

@Composable
private fun SkyPlotCard(
    sky: GnssSkyState,
    filteredSatellites: List<SatRecord>,
    availableConstellations: List<ConstellationId>,
    activeConstellation: ConstellationId?,
    connected: Boolean,
    sleeping: Boolean = false,
    onSelectConstellation: (ConstellationId?) -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val haptics = LocalHapticFeedback.current
    var showSectorRadar by rememberSaveable { mutableStateOf(true) }
    val plottedCount =
        remember(filteredSatellites) {
            filteredSatellites.count { it.elevation != null && it.azimuth != null }
        }
    val sectors =
        remember(filteredSatellites) {
            if (filteredSatellites.isEmpty()) {
                emptyList()
            } else {
                NmeaParser.computeSectorSignals(filteredSatellites, sectorCount = 12)
            }
        }
    val emptyTitle =
        when {
            !connected -> "尚未连接设备"
            sleeping -> "设备休眠中"
            sky.isPaused -> "NMEA 解析已暂停"
            filteredSatellites.isEmpty() -> "等待卫星信号"
            else -> "等待方位数据"
        }
    val emptyDescription =
        when {
            !connected -> "连接追踪器后查看实时卫星天空图"
            sleeping -> "GPS 已休眠，唤醒后会重新开始接收卫星数据"
            sky.isPaused -> "继续接收后将恢复天空图更新"
            filteredSatellites.isEmpty() -> "请在室外开阔处等待卫星星历与信号"
            else -> "已发现卫星，等待仰角与方位解析"
        }
    val countLabel = "全部 (${sky.satellites.size})"

    SectionCard(
        modifier = modifier.animateContentSize(),
        contentPadding = PaddingValues(16.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            SectionTitle(
                icon = Icons.Rounded.Public,
                title = "实时天空图",
                tint = extra.sky,
                modifier = Modifier.weight(1f),
            )
            SectorToggleChip(
                checked = showSectorRadar,
                onCheckedChange = {
                    haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                    showSectorRadar = it
                },
            )
        }

        Spacer(Modifier.height(8.dp))

        Box(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .height(300.dp),
            contentAlignment = Alignment.Center,
        ) {
            SkyPlotCanvas(
                satellites = filteredSatellites,
                sectors = sectors,
                showSectors = showSectorRadar,
                modifier = Modifier.fillMaxSize(),
            )
            androidx.compose.animation.AnimatedVisibility(
                visible = filteredSatellites.isEmpty() || plottedCount == 0,
                enter = fadeIn(),
                exit = fadeOut(),
            ) {
                Surface(
                    shape = RoundedCornerShape(16.dp),
                    color = cs.surfaceContainerLow.copy(alpha = 0.94f),
                    border = BorderStroke(1.dp, extra.sky.copy(alpha = 0.24f)),
                    shadowElevation = 2.dp,
                ) {
                    Column(
                        modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        Icon(
                            imageVector = if (sky.isPaused) Icons.Rounded.Pause else Icons.Rounded.SatelliteAlt,
                            contentDescription = null,
                            tint = extra.sky,
                            modifier = Modifier.size(24.dp),
                        )
                        Spacer(Modifier.height(4.dp))
                        Text(
                            text = emptyTitle,
                            style = MaterialTheme.typography.titleSmall,
                            color = cs.onSurface,
                            textAlign = TextAlign.Center,
                        )
                        Spacer(Modifier.height(2.dp))
                        Text(
                            text = emptyDescription,
                            style = MaterialTheme.typography.bodySmall,
                            color = cs.onSurfaceVariant,
                            textAlign = TextAlign.Center,
                        )
                    }
                }
            }
        }

        Spacer(Modifier.height(8.dp))
        SkyLegend(extra = extra, neutral = cs.onSurfaceVariant)
        Spacer(Modifier.height(10.dp))

        Row(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState())
                    .selectableGroup(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            ConstellationChip(
                label = countLabel,
                constellation = null,
                selected = activeConstellation == null,
                color = extra.sky,
                onClick = {
                    haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                    onSelectConstellation(null)
                },
            )
            for (constellation in availableConstellations) {
                val count = sky.satellites.count { it.constellation == constellation }
                val selected = activeConstellation == constellation
                ConstellationChip(
                    label = "${constellation.displayName} $count",
                    constellation = constellation,
                    selected = selected,
                    color = constellationColor(constellation),
                    onClick = {
                        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                        onSelectConstellation(if (selected) null else constellation)
                    },
                )
            }
        }
    }
}

@Composable
private fun SectorToggleChip(
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val background by animateColorAsState(
        targetValue = if (checked) extra.sky.copy(alpha = 0.16f) else cs.surfaceContainerHigh.copy(alpha = 0.36f),
        label = "sector_chip_background",
    )
    val foreground by animateColorAsState(
        targetValue = if (checked) extra.sky else cs.onSurfaceVariant,
        label = "sector_chip_foreground",
    )
    val border by animateColorAsState(
        targetValue = if (checked) extra.sky.copy(alpha = 0.42f) else cs.outlineVariant.copy(alpha = 0.62f),
        label = "sector_chip_border",
    )
    Surface(
        onClick = { onCheckedChange(!checked) },
        modifier =
            Modifier
                .height(34.dp)
                .semantics {
                    role = Role.Switch
                    stateDescription = if (checked) "已开启" else "已关闭"
                },
        shape = CircleShape,
        color = background,
        contentColor = foreground,
        border = BorderStroke(1.dp, border),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(5.dp),
        ) {
            Icon(
                imageVector = Icons.Rounded.Layers,
                contentDescription = null,
                modifier = Modifier.size(15.dp),
            )
            Text("方位扇区", style = MaterialTheme.typography.labelMedium, maxLines = 1)
        }
    }
}

@Composable
private fun SkyLegend(
    extra: TraceExtraColors,
    neutral: Color,
) {
    FlowRow(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(11.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        LegendDot(extra.emerald, "≥40", neutral)
        LegendDot(extra.amber, "30-39", neutral)
        LegendDot(extra.rose, "<30", neutral)
        LegendUnlocked(neutral)
        LegendSolving(extra, neutral)
    }
}

@Composable
private fun LegendDot(
    color: Color,
    label: String,
    neutral: Color,
) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        Box(
            Modifier
                .size(7.dp)
                .clip(CircleShape)
                .background(color),
        )
        Text(label, style = MaterialTheme.typography.bodySmall.copy(fontSize = 12.sp), color = neutral, maxLines = 1)
    }
}

@Composable
private fun LegendUnlocked(neutral: Color) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        Canvas(Modifier.size(11.dp)) {
            drawCircle(
                color = neutral.copy(alpha = 0.7f),
                radius = size.minDimension / 2f - 0.7.dp.toPx(),
                style =
                    Stroke(
                        width = 1.1.dp.toPx(),
                        pathEffect = PathEffect.dashPathEffect(floatArrayOf(2.dp.toPx(), 1.5.dp.toPx())),
                    ),
            )
        }
        Text("未锁定", style = MaterialTheme.typography.bodySmall.copy(fontSize = 12.sp), color = neutral, maxLines = 1)
    }
}

@Composable
private fun LegendSolving(
    extra: TraceExtraColors,
    neutral: Color,
) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        Box(Modifier.size(12.dp), contentAlignment = Alignment.Center) {
            Canvas(Modifier.size(12.dp)) {
                drawCircle(
                    color = extra.sky.copy(alpha = 0.85f),
                    radius = size.minDimension / 2f - 0.6.dp.toPx(),
                    style = Stroke(width = 1.2.dp.toPx()),
                )
            }
            Box(
                Modifier
                    .size(5.dp)
                    .clip(CircleShape)
                    .background(extra.emerald),
            )
        }
        Text("解算中", style = MaterialTheme.typography.bodySmall.copy(fontSize = 12.sp), color = neutral, maxLines = 1)
    }
}

@Composable
private fun ConstellationChip(
    label: String,
    constellation: ConstellationId?,
    selected: Boolean,
    color: Color,
    onClick: () -> Unit,
) {
    val cs = MaterialTheme.colorScheme
    val background by animateColorAsState(
        targetValue = if (selected) color.copy(alpha = 0.16f) else cs.surfaceContainerHigh.copy(alpha = 0.36f),
        label = "constellation_chip_background",
    )
    val border by animateColorAsState(
        targetValue = if (selected) color.copy(alpha = 0.58f) else cs.outlineVariant.copy(alpha = 0.50f),
        label = "constellation_chip_border",
    )
    Surface(
        onClick = onClick,
        modifier =
            Modifier
                .height(34.dp)
                .semantics {
                    this.selected = selected
                    role = Role.RadioButton
                },
        shape = CircleShape,
        color = background,
        contentColor = cs.onSurface,
        border = BorderStroke(1.dp, border),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(5.dp),
        ) {
            if (constellation != null) {
                ConstellationGlyph(constellation = constellation, size = 12.dp)
            } else {
                Box(
                    Modifier
                        .size(7.dp)
                        .clip(CircleShape)
                        .background(if (selected) color else cs.onSurfaceVariant.copy(alpha = 0.65f)),
                )
            }
            Text(label, style = MaterialTheme.typography.labelMedium, maxLines = 1)
        }
    }
}

// ---------------------------------------------------------------------------
// 4. EPE & DOP detail
// ---------------------------------------------------------------------------

@Composable
private fun AccuracyDetailCard(
    sky: GnssSkyState,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val neutral = cs.onSurfaceVariant
    val epe = sky.lastEpe
    val hasDop = sky.pdop != null || sky.hdop != null || sky.vdop != null

    SectionCard(
        modifier = modifier.animateContentSize(),
        contentPadding = PaddingValues(16.dp),
    ) {
        SectionTitle(
            icon = Icons.Rounded.GpsFixed,
            title = "定位精度 (EPE & DOP)",
            tint = extra.indigo,
            trailing = {
                if (epe != null) {
                    StatusPill(
                        text = epeQualityLabel(epe.epe2dM),
                        color = epeColor(epe.epe2dM, extra, neutral),
                        container = epeColor(epe.epe2dM, extra, neutral).copy(alpha = 0.15f),
                    )
                }
            },
        )
        Spacer(Modifier.height(12.dp))
        if (epe != null) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                AccuracyBox(
                    label = "2D 水平",
                    value = formatEpe(epe.epe2dM),
                    color = epeColor(epe.epe2dM, extra, neutral),
                    modifier = Modifier.weight(1f),
                )
                AccuracyBox(
                    label = "3D 空间",
                    value = formatEpe(epe.epe3dM),
                    color = epeColor(epe.epe3dM * 0.65, extra, neutral),
                    modifier = Modifier.weight(1f),
                )
                AccuracyBox(
                    label = "高程 D",
                    value = formatEpe(epe.downM),
                    color = cs.onSurface,
                    modifier = Modifier.weight(1f),
                )
            }
            Spacer(Modifier.height(9.dp))
            Text(
                text =
                    String.format(
                        Locale.US,
                        "N: %.2fm · E: %.2fm · D: %.2fm",
                        epe.northM,
                        epe.eastM,
                        epe.downM,
                    ),
                style =
                    MaterialTheme.typography.bodySmall.copy(
                        fontFamily = FontFamily.Monospace,
                        fontSize = 11.sp,
                    ),
                color = neutral,
            )
        }
        if (hasDop) {
            if (epe != null) Spacer(Modifier.height(10.dp))
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                DopCell("PDOP", formatDop(sky.pdop), Modifier.weight(1f))
                DopCell("HDOP", formatDop(sky.hdop), Modifier.weight(1f))
                DopCell("VDOP", formatDop(sky.vdop), Modifier.weight(1f))
            }
        }
    }
}

@Composable
private fun AccuracyBox(
    label: String,
    value: String,
    color: Color,
    modifier: Modifier = Modifier,
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(14.dp),
        color = cs.surfaceContainerHigh.copy(alpha = 0.55f),
        border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.32f)),
    ) {
        Column(Modifier.padding(horizontal = 10.dp, vertical = 9.dp)) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelSmall,
                color = cs.onSurfaceVariant,
                maxLines = 1,
            )
            Spacer(Modifier.height(3.dp))
            Text(
                text = value,
                style =
                    MaterialTheme.typography.titleSmall.copy(
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.Bold,
                        fontSize = 15.sp,
                    ),
                color = color,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun DopCell(
    label: String,
    value: String,
    modifier: Modifier = Modifier,
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(12.dp),
        color = cs.surfaceContainerHigh.copy(alpha = 0.34f),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 7.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelSmall.copy(fontSize = 10.sp),
                color = cs.onSurfaceVariant,
                maxLines = 1,
            )
            Spacer(Modifier.width(4.dp))
            Text(
                text = value,
                style =
                    MaterialTheme.typography.labelMedium.copy(
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.SemiBold,
                    ),
                color = cs.onSurface,
                maxLines = 1,
            )
        }
    }
}

// ---------------------------------------------------------------------------
// 5. Static drift scatter with CEP rings, origin lock and reset
// ---------------------------------------------------------------------------

@Composable
private fun DriftScatterCard(
    stats: DriftStats,
    originLocked: Boolean,
    onToggleLockOrigin: () -> Unit,
    onResetDrift: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val neutral = cs.onSurfaceVariant

    SectionCard(
        modifier = modifier.animateContentSize(),
        contentPadding = PaddingValues(16.dp),
    ) {
        SectionTitle(
            icon = Icons.Rounded.CenterFocusStrong,
            title = "静止漂移散点 (${stats.points.size})",
            tint = extra.rose,
        )
        Spacer(Modifier.height(8.dp))
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.End,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            MiniActionChip(
                text = if (originLocked) "解锁" else "锁原点",
                icon = if (originLocked) Icons.Rounded.LockOpen else Icons.Rounded.Lock,
                onClick = onToggleLockOrigin,
                tint = if (originLocked) extra.indigo else cs.onSurfaceVariant,
            )
            Spacer(Modifier.width(8.dp))
            MiniActionChip(
                text = "清零",
                icon = Icons.Rounded.Refresh,
                onClick = onResetDrift,
                tint = cs.onSurfaceVariant,
            )
        }
        Spacer(Modifier.height(10.dp))
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            DriftScatterCanvas(
                stats = stats,
                modifier = Modifier.size(138.dp),
            )
            Spacer(Modifier.width(12.dp))
            Surface(
                modifier =
                    Modifier
                        .weight(1f)
                        .height(138.dp),
                shape = RoundedCornerShape(16.dp),
                color = cs.surfaceContainerHigh.copy(alpha = 0.42f),
                border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.28f)),
            ) {
                Column(
                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 9.dp),
                    verticalArrangement = Arrangement.SpaceBetween,
                ) {
                    DriftStatRow("量程半径", String.format(Locale.US, "±%.1f m", stats.scaleM), neutral)
                    DriftStatRow("CEP50", String.format(Locale.US, "%.2f m", stats.cep50M), extra.emerald)
                    DriftStatRow("CEP95", String.format(Locale.US, "%.2f m", stats.cep95M), extra.amber)
                    DriftStatRow("最大偏移", String.format(Locale.US, "%.2f m", stats.maxM), cs.onSurface)
                    DriftStatRow("最新偏移", String.format(Locale.US, "%.2f m", stats.lastRadiusM), extra.sky)
                }
            }
        }
    }
}

@Composable
private fun DriftStatRow(
    label: String,
    value: String,
    valueColor: Color,
) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall.copy(fontSize = 11.sp),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
        )
        Text(
            text = value,
            style =
                MaterialTheme.typography.labelMedium.copy(
                    fontFamily = FontFamily.Monospace,
                    fontWeight = FontWeight.SemiBold,
                    fontSize = 12.sp,
                ),
            color = valueColor,
            maxLines = 1,
        )
    }
}

// ---------------------------------------------------------------------------
// 6. C/N0 trend (Top4, mean, peak, optional baseline)
// ---------------------------------------------------------------------------

@Composable
private fun Cn0TrendCard(
    sky: GnssSkyState,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val neutral = cs.onSurfaceVariant
    val baseline = sky.baseline?.highCn0

    SectionCard(
        modifier = modifier.animateContentSize(),
        contentPadding = PaddingValues(16.dp),
    ) {
        SectionTitle(
            icon = Icons.Rounded.ShowChart,
            title = "信噪比趋势",
            tint = extra.emerald,
            trailing = {
                Text(
                    text = "近 90 秒 · dB-Hz",
                    style =
                        MaterialTheme.typography.labelSmall.copy(
                            fontFamily = FontFamily.Monospace,
                            fontSize = 10.sp,
                        ),
                    color = neutral,
                    maxLines = 1,
                )
            },
        )
        Spacer(Modifier.height(8.dp))
        FlowRow(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            TrendLegendLine("Top4 均值", extra.emerald, dashed = false, neutral = neutral)
            TrendLegendLine("均值", extra.sky, dashed = false, neutral = neutral)
            TrendLegendLine("峰值", extra.amber, dashed = false, neutral = neutral)
            if (baseline != null) {
                TrendLegendLine("基线", extra.indigo, dashed = true, neutral = neutral)
            }
        }
        Spacer(Modifier.height(8.dp))
        Cn0TrendChart(
            samples = sky.trend,
            baselineCn0 = baseline,
            modifier = Modifier.fillMaxWidth().height(126.dp),
        )
    }
}

@Composable
private fun TrendLegendLine(
    label: String,
    color: Color,
    dashed: Boolean,
    neutral: Color,
) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
        Canvas(Modifier.size(width = 15.dp, height = 6.dp)) {
            drawLine(
                color = color,
                start = Offset(0f, size.height / 2f),
                end = Offset(size.width, size.height / 2f),
                strokeWidth = 2.2.dp.toPx(),
                cap = StrokeCap.Round,
                pathEffect =
                    if (dashed) {
                        PathEffect.dashPathEffect(floatArrayOf(3.dp.toPx(), 2.dp.toPx()))
                    } else {
                        null
                    },
            )
        }
        Text(
            text = label,
            style = MaterialTheme.typography.bodySmall.copy(fontSize = 12.sp),
            color = neutral,
            maxLines = 1,
        )
    }
}

// ---------------------------------------------------------------------------
// 7. Satellite list with sorting, constellation-tinted rows and C/N0 bars
// ---------------------------------------------------------------------------

@Composable
private fun Cn0BarsCard(
    filteredSatellites: List<SatRecord>,
    activeConstellation: ConstellationId?,
    connected: Boolean,
    paused: Boolean,
    sleeping: Boolean = false,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val haptics = LocalHapticFeedback.current
    var sortIndex by rememberSaveable { mutableIntStateOf(0) }
    val safeSortIndex = sortIndex.coerceIn(0, GnssSatSort.entries.lastIndex)
    val sortMode = GnssSatSort.entries[safeSortIndex]
    val sorted =
        remember(filteredSatellites, sortMode) {
            filterAndSortSatellites(filteredSatellites, constellation = null, sortMode = sortMode)
        }
    val shown = remember(sorted) { sorted.take(20) }
    val unitLabel = activeConstellation?.let { "${it.displayName} · dB-Hz" } ?: "C/N0 dB-Hz"

    SectionCard(
        modifier = modifier.animateContentSize(),
        contentPadding = PaddingValues(16.dp),
    ) {
        SectionTitle(
            icon = Icons.Rounded.SignalCellularAlt,
            title = "卫星列表",
            tint = extra.amber,
            trailing = {
                Text(
                    text = unitLabel,
                    style =
                        MaterialTheme.typography.labelSmall.copy(
                            fontFamily = FontFamily.Monospace,
                            fontSize = 10.sp,
                        ),
                    color = cs.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            },
        )
        Spacer(Modifier.height(8.dp))
        TraceSegmentedControl(
            options = GnssSatSort.entries.map { it.label },
            selectedIndex = safeSortIndex,
            onSelect = { index ->
                if (index != safeSortIndex) {
                    haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                    sortIndex = index
                }
            },
        )
        Spacer(Modifier.height(8.dp))
        if (shown.isEmpty()) {
            SatelliteEmptyState(
                connected = connected,
                paused = paused,
                filtered = activeConstellation != null,
                sleeping = sleeping,
            )
        } else {
            // Dense single-line rows mirror the iOS satellite list: one row shows identity,
            // signal band, C/N0 bar + value, elevation and lock state without three-line cards.
            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                shown.forEach { sat ->
                    key(sat.key) {
                        SatelliteRow(sat = sat)
                    }
                }
            }
            if (sorted.size > shown.size) {
                Spacer(Modifier.height(6.dp))
                Text(
                    text = "仅显示信号最强的 20 颗 · 共 ${sorted.size} 颗",
                    style = MaterialTheme.typography.bodySmall,
                    color = cs.onSurfaceVariant,
                    modifier = Modifier.fillMaxWidth(),
                    textAlign = TextAlign.Center,
                )
            }
        }
    }
}

@Composable
private fun SatelliteRow(sat: SatRecord) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val neutral = cs.onSurfaceVariant
    val strengthTint = cn0Color(sat.cn0, extra, neutral)
    val constellationTint = constellationColor(sat.constellation)
    val ratio by animateFloatAsState(
        targetValue = ((sat.cn0 ?: 0).coerceIn(0, 55) / 55f),
        label = "cn0_bar_${sat.key}",
    )
    val baseRowColor =
        lerp(
            cs.surfaceContainerHigh,
            constellationTint,
            if (extra.isDark) 0.10f else 0.055f,
        )
    val rowColor =
        (if (sat.inUse) lerp(baseRowColor, extra.emerald, 0.10f) else baseRowColor)
            .copy(alpha = if (extra.isDark) 0.62f else 0.72f)
    val elevationText = formatElevation(sat.elevation)
    val cn0Text = sat.cn0?.toString() ?: "--"

    Surface(
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 28.dp)
                .clearAndSetSemantics {
                    contentDescription =
                        buildString {
                            append(satellitePrnLabel(sat))
                            sat.signalLabel?.let { append("，").append(it) }
                            append("，信噪比 ").append(cn0Text).append(" dB-Hz")
                            append("，仰角 ").append(elevationText)
                            append(if (sat.inUse) "，参与解算" else "，未参与解算")
                        }
                },
        shape = RoundedCornerShape(8.dp),
        color = rowColor,
    ) {
        Row(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .heightIn(min = 28.dp)
                    .padding(horizontal = 8.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            ConstellationGlyph(constellation = sat.constellation, size = 12.dp)
            Spacer(Modifier.width(4.dp))
            Text(
                text = satellitePrnLabel(sat),
                style =
                    MaterialTheme.typography.labelMedium.copy(
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.Bold,
                        fontSize = 11.5.sp,
                        lineHeight = 14.sp,
                    ),
                color = cs.onSurface,
                maxLines = 1,
                modifier = Modifier.widthIn(min = 48.dp),
            )
            val signalLabel = sat.signalLabel
            if (signalLabel != null) {
                Spacer(Modifier.width(4.dp))
                Text(
                    text = signalLabel,
                    style =
                        MaterialTheme.typography.labelSmall.copy(
                            fontFamily = FontFamily.Monospace,
                            fontWeight = FontWeight.SemiBold,
                            fontSize = 9.sp,
                            lineHeight = 11.sp,
                        ),
                    color = neutral,
                    maxLines = 1,
                    modifier =
                        Modifier
                            .clip(RoundedCornerShape(4.dp))
                            .background(cs.onSurface.copy(alpha = 0.06f))
                            .padding(horizontal = 4.dp, vertical = 1.dp),
                )
            }
            Spacer(Modifier.width(6.dp))
            Box(
                modifier =
                    Modifier
                        .weight(1f)
                        .height(6.dp)
                        .clip(CircleShape)
                        .background(cs.onSurface.copy(alpha = 0.07f)),
            ) {
                if (ratio > 0.001f) {
                    Box(
                        modifier =
                            Modifier
                                .fillMaxHeight()
                                .fillMaxWidth(ratio.coerceIn(0f, 1f))
                                .clip(CircleShape)
                                .background(strengthTint),
                    )
                }
            }
            Spacer(Modifier.width(7.dp))
            Text(
                text = cn0Text,
                style =
                    MaterialTheme.typography.labelMedium.copy(
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.SemiBold,
                        fontSize = 11.5.sp,
                        lineHeight = 14.sp,
                    ),
                color = strengthTint,
                maxLines = 1,
                textAlign = TextAlign.End,
                modifier = Modifier.widthIn(min = 24.dp),
            )
            Spacer(Modifier.width(4.dp))
            Text(
                text = elevationText,
                style =
                    MaterialTheme.typography.labelSmall.copy(
                        fontFamily = FontFamily.Monospace,
                        fontSize = 10.5.sp,
                        lineHeight = 13.sp,
                    ),
                color = neutral,
                maxLines = 1,
                textAlign = TextAlign.End,
                modifier = Modifier.widthIn(min = 28.dp),
            )
            Spacer(Modifier.width(3.dp))
            Icon(
                imageVector = if (sat.inUse) Icons.Rounded.CheckCircle else Icons.Rounded.RadioButtonUnchecked,
                contentDescription = null,
                tint = if (sat.inUse) extra.emerald else neutral.copy(alpha = 0.78f),
                modifier = Modifier.size(14.dp),
            )
        }
    }
}

@Composable
private fun SatelliteEmptyState(
    connected: Boolean,
    paused: Boolean,
    filtered: Boolean,
    sleeping: Boolean = false,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val title =
        when {
            !connected -> "尚未连接设备"
            sleeping -> "设备休眠中"
            paused -> "NMEA 解析已暂停"
            filtered -> "该星座暂无卫星"
            else -> "暂无卫星数据"
        }
    val description =
        when {
            !connected -> "连接追踪器并接收 NMEA 后，将在这里显示卫星详情"
            sleeping -> "GPS 已休眠，唤醒后会重新开始接收卫星数据"
            paused -> "继续 NMEA 数据流后将重新显示卫星列表"
            filtered -> "切换上方星座筛选，或选择「全部」查看其他卫星"
            else -> "请确认设备在室外，或在上方「唤醒 GPS」后等待卫星信号"
        }
    Column(
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(vertical = 16.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(
            modifier =
                Modifier
                    .size(64.dp)
                    .clip(CircleShape)
                    .background(extra.sky.copy(alpha = 0.13f))
                    .border(1.dp, extra.sky.copy(alpha = 0.24f), CircleShape),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                imageVector = if (paused) Icons.Rounded.Pause else Icons.Rounded.SatelliteAlt,
                contentDescription = null,
                tint = extra.sky,
                modifier = Modifier.size(28.dp),
            )
        }
        Spacer(Modifier.height(10.dp))
        Text(
            text = title,
            style = MaterialTheme.typography.titleSmall,
            color = cs.onSurface,
            textAlign = TextAlign.Center,
        )
        Spacer(Modifier.height(4.dp))
        Text(
            text = description,
            style = MaterialTheme.typography.bodySmall,
            color = cs.onSurfaceVariant,
            textAlign = TextAlign.Center,
            modifier = Modifier.padding(horizontal = 12.dp),
        )
    }
}

// ---------------------------------------------------------------------------
// 8. Raw NMEA terminal disclosure, auto-scrolled to the newest line
// ---------------------------------------------------------------------------

@Composable
private fun RawNmeaCard(
    sky: GnssSkyState,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val haptics = LocalHapticFeedback.current
    var expanded by rememberSaveable { mutableStateOf(false) }
    val lines = remember(sky.rawNmeaLines) { sky.rawNmeaLines.takeLast(120) }
    val scrollState = rememberScrollState()
    val horizontalScrollState = rememberScrollState()

    LaunchedEffect(expanded, lines.size) {
        if (expanded && lines.isNotEmpty()) {
            // Let the terminal content measure before jumping to the newest line.
            delay(40L)
            scrollState.animateScrollTo(scrollState.maxValue)
        }
    }

    val chevronRotation by animateFloatAsState(
        targetValue = if (expanded) 180f else 0f,
        label = "nmea_chevron_rotation",
    )

    SectionCard(
        modifier = modifier.animateContentSize(),
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
    ) {
        Row(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .clickable(
                        role = Role.Button,
                        onClickLabel = if (expanded) "折叠原始 NMEA 报文" else "展开原始 NMEA 报文",
                        onClick = {
                            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            expanded = !expanded
                        },
                    ).padding(vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                imageVector = Icons.Rounded.Code,
                contentDescription = null,
                tint = extra.emerald,
                modifier = Modifier.size(20.dp),
            )
            Spacer(Modifier.width(7.dp))
            Text(
                text = "原始 NMEA 报文",
                style = MaterialTheme.typography.titleMedium,
                color = extra.emerald,
                modifier = Modifier.weight(1f),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            StatusPill(
                text = "${lines.size} 条",
                color = extra.emerald,
                container = extra.emerald.copy(alpha = 0.11f),
            )
            Spacer(Modifier.width(6.dp))
            Icon(
                imageVector = Icons.Rounded.KeyboardArrowDown,
                contentDescription = null,
                tint = cs.onSurfaceVariant,
                modifier =
                    Modifier
                        .size(22.dp)
                        .graphicsLayer { rotationZ = chevronRotation },
            )
        }

        AnimatedVisibility(
            visible = expanded,
            enter = expandVertically() + fadeIn(),
            exit = shrinkVertically() + fadeOut(),
        ) {
            Column(Modifier.padding(top = 10.dp)) {
                if (lines.isEmpty()) {
                    Column(
                        modifier =
                            Modifier
                                .fillMaxWidth()
                                .padding(vertical = 14.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        Box(
                            modifier =
                                Modifier
                                    .size(48.dp)
                                    .clip(CircleShape)
                                    .background(cs.onSurface.copy(alpha = 0.05f)),
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.Code,
                                contentDescription = null,
                                tint = cs.onSurfaceVariant,
                                modifier = Modifier.size(22.dp),
                            )
                        }
                        Spacer(Modifier.height(8.dp))
                        Text(
                            text = "尚无 NMEA 数据",
                            style = MaterialTheme.typography.titleSmall,
                            color = cs.onSurface,
                        )
                        Spacer(Modifier.height(3.dp))
                        Text(
                            text =
                                if (sky.isPaused) {
                                    "NMEA 解析已暂停，继续后将重新填充终端"
                                } else {
                                    "连接设备并收到 GSV / GGA / RMC 等报文后显示"
                                },
                            style = MaterialTheme.typography.bodySmall,
                            color = cs.onSurfaceVariant,
                            textAlign = TextAlign.Center,
                        )
                    }
                } else {
                    Surface(
                        shape = RoundedCornerShape(14.dp),
                        color = TerminalBackground,
                        border = BorderStroke(1.dp, extra.emerald.copy(alpha = 0.22f)),
                    ) {
                        Column(Modifier.fillMaxWidth()) {
                            Row(
                                modifier =
                                    Modifier
                                        .fillMaxWidth()
                                        .padding(start = 12.dp, end = 12.dp, top = 8.dp, bottom = 6.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Box(
                                    Modifier
                                        .size(6.dp)
                                        .clip(CircleShape)
                                        .background(if (sky.isPaused) TerminalWarning else TerminalFresh),
                                )
                                Text(
                                    text = "NMEA 0183 · 实时数据流",
                                    style =
                                        MaterialTheme.typography.labelSmall.copy(
                                            fontFamily = FontFamily.Monospace,
                                            fontSize = 10.sp,
                                        ),
                                    color = TerminalLine.copy(alpha = 0.62f),
                                    maxLines = 1,
                                )
                                Spacer(Modifier.weight(1f))
                                Text(
                                    text = if (sky.isPaused) "PAUSED" else "LIVE",
                                    style =
                                        MaterialTheme.typography.labelSmall.copy(
                                            fontFamily = FontFamily.Monospace,
                                            fontSize = 9.sp,
                                            fontWeight = FontWeight.Bold,
                                        ),
                                    color = if (sky.isPaused) TerminalWarning else TerminalFresh.copy(alpha = 0.85f),
                                    maxLines = 1,
                                )
                            }
                            Box(
                                Modifier
                                    .fillMaxWidth()
                                    .height(1.dp)
                                    .background(TerminalRule),
                            )
                            // Raw sentences are kept on one line and can be read in full by
                            // scrolling horizontally (and selecting/copying via long-press).
                            SelectionContainer {
                                Column(
                                    modifier =
                                        Modifier
                                            .fillMaxWidth()
                                            .heightIn(max = 196.dp)
                                            .verticalScroll(scrollState)
                                            .horizontalScroll(horizontalScrollState)
                                            .padding(horizontal = 12.dp, vertical = 9.dp),
                                    verticalArrangement = Arrangement.spacedBy(3.dp),
                                ) {
                                    lines.forEachIndexed { index, line ->
                                        Text(
                                            text = line,
                                            style =
                                                MaterialTheme.typography.bodySmall.copy(
                                                    fontFamily = FontFamily.Monospace,
                                                    fontSize = 10.5.sp,
                                                    lineHeight = 16.sp,
                                                ),
                                            color = if (index == lines.lastIndex) TerminalFresh else TerminalLine,
                                            maxLines = 1,
                                            softWrap = false,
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

// ---------------------------------------------------------------------------
// Shared compact controls
// ---------------------------------------------------------------------------

@Composable
private fun MiniActionChip(
    text: String,
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    tint: Color = MaterialTheme.colorScheme.onSurfaceVariant,
) {
    val cs = MaterialTheme.colorScheme
    val content = if (enabled) tint else cs.onSurfaceVariant.copy(alpha = 0.38f)
    val background by animateColorAsState(
        targetValue = if (enabled) tint.copy(alpha = 0.10f) else cs.onSurface.copy(alpha = 0.025f),
        label = "mini_chip_background",
    )
    val border by animateColorAsState(
        targetValue = if (enabled) tint.copy(alpha = 0.25f) else cs.outlineVariant.copy(alpha = 0.32f),
        label = "mini_chip_border",
    )
    Surface(
        onClick = onClick,
        enabled = enabled,
        modifier = modifier.height(34.dp),
        shape = CircleShape,
        color = background,
        contentColor = content,
        border = BorderStroke(1.dp, border),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 11.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(5.dp),
        ) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                modifier = Modifier.size(15.dp),
            )
            Text(
                text = text,
                style = MaterialTheme.typography.labelMedium,
                maxLines = 1,
            )
        }
    }
}
