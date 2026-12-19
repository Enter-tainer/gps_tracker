@file:OptIn(ExperimentalLayoutApi::class)

package moe.mgt.traceveil.ui.dashboard

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Add
import androidx.compose.material.icons.rounded.Bedtime
import androidx.compose.material.icons.rounded.BatteryAlert
import androidx.compose.material.icons.rounded.Battery4Bar
import androidx.compose.material.icons.rounded.BatteryFull
import androidx.compose.material.icons.rounded.Bluetooth
import androidx.compose.material.icons.rounded.Bolt
import androidx.compose.material.icons.rounded.BrightnessAuto
import androidx.compose.material.icons.rounded.BrightnessHigh
import androidx.compose.material.icons.rounded.BrightnessMedium
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.ChevronRight
import androidx.compose.material.icons.rounded.ContentCopy
import androidx.compose.material.icons.rounded.DirectionsCar
import androidx.compose.material.icons.rounded.DirectionsWalk
import androidx.compose.material.icons.rounded.ErrorOutline
import androidx.compose.material.icons.rounded.Flight
import androidx.compose.material.icons.rounded.Landscape
import androidx.compose.material.icons.rounded.LocationOn
import androidx.compose.material.icons.rounded.NightsStay
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.Remove
import androidx.compose.material.icons.rounded.SatelliteAlt
import androidx.compose.material.icons.rounded.Search
import androidx.compose.material.icons.rounded.Sensors
import androidx.compose.material.icons.rounded.StopCircle
import androidx.compose.material.icons.rounded.Thermostat
import androidx.compose.material.icons.rounded.Timer
import androidx.compose.material.icons.rounded.Tune
import androidx.compose.material.icons.rounded.WbSunny
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlin.math.min
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import moe.mgt.traceveil.AppContainer
import moe.mgt.traceveil.core.ble.BleManager
import moe.mgt.traceveil.core.ble.ConnectionPhase
import moe.mgt.traceveil.core.ble.DeviceCapabilities
import moe.mgt.traceveil.core.ble.DisplayBrightnessMode
import moe.mgt.traceveil.core.ble.HelloInfo
import moe.mgt.traceveil.core.ble.SysInfo
import moe.mgt.traceveil.core.ble.TrackProfile
import moe.mgt.traceveil.core.track.PreviewCoord
import moe.mgt.traceveil.ui.components.Formatters
import moe.mgt.traceveil.ui.components.MetricTile
import moe.mgt.traceveil.ui.components.SectionCard
import moe.mgt.traceveil.ui.components.SoftDivider
import moe.mgt.traceveil.ui.components.TransferProgressBanner
import moe.mgt.traceveil.ui.theme.LocalTraceExtra

/**
 * Overview page of the 「设备」 tab. Mirrors ios/Traceveil/Views/DashboardView.swift:
 * download banner → disconnected hero + A-GNSS card, or connected hero → telemetry grid →
 * live coordinates → quick controls → A-GNSS card → capability footer.
 */
@Composable
fun DashboardContent(
    container: AppContainer,
    onOpenDevicePicker: () -> Unit,
    onOpenLiveMap: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val ble = container.ble
    val haptics = LocalHapticFeedback.current
    val clipboard = LocalClipboardManager.current
    val scope = rememberCoroutineScope()

    val phase by ble.phase.collectAsStateWithLifecycle()
    val sysInfo by ble.sysInfo.collectAsStateWithLifecycle()
    val lastSysInfoAt by ble.lastSysInfoAt.collectAsStateWithLifecycle()
    val hello by ble.helloInfo.collectAsStateWithLifecycle()
    val downloadProgress by ble.activeDownloadProgress.collectAsStateWithLifecycle()
    val trackProfile by ble.trackProfile.collectAsStateWithLifecycle()
    val displayBrightness by ble.displayBrightness.collectAsStateWithLifecycle()
    val sky by ble.skyModel.state.collectAsStateWithLifecycle()
    val trailSegments by ble.liveTrailSegments.collectAsStateWithLifecycle()
    val customKeepAliveMinutes by container.settings.keepAliveCustomMinutes.collectAsStateWithLifecycle()

    var busyAction by remember { mutableStateOf<String?>(null) }
    var actionFeedback by remember { mutableStateOf<String?>(null) }
    var actionFeedbackIsError by remember { mutableStateOf(false) }
    var feedbackNonce by remember { mutableIntStateOf(0) }

    // Control feedback dismisses itself after a few seconds.
    LaunchedEffect(actionFeedback, feedbackNonce) {
        val shown = actionFeedback ?: return@LaunchedEffect
        delay(3_600L)
        if (actionFeedback == shown) actionFeedback = null
    }

    // Connection phase changes invalidate stale transient feedback.
    LaunchedEffect(phase) {
        actionFeedback = null
        actionFeedbackIsError = false
        if (!phase.isConnected) busyAction = null
    }

    fun runControl(label: String, work: suspend () -> String) {
        if (busyAction != null) return
        haptics.hapticLight()
        busyAction = label
        actionFeedback = null
        actionFeedbackIsError = false
        scope.launch {
            try {
                val result = work()
                haptics.hapticSuccess()
                actionFeedbackIsError = false
                actionFeedback = result
                feedbackNonce++
            } catch (ce: CancellationException) {
                throw ce
            } catch (e: Exception) {
                haptics.hapticError()
                actionFeedbackIsError = true
                actionFeedback = e.message?.takeIf { it.isNotBlank() } ?: "操作失败"
                feedbackNonce++
            } finally {
                busyAction = null
            }
        }
    }

    val connected = phase.isConnected
    val lastEpe = sky.lastEpe?.epe2dM

    LazyColumn(
        modifier = modifier.fillMaxSize(),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 6.dp, bottom = 32.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        downloadProgress?.let { progress ->
            item(key = "download_banner") {
                TransferProgressBanner(
                    progress = progress,
                    onAbort = {
                        haptics.hapticLight()
                        ble.abortDownload()
                    },
                    modifier = Modifier.animateItem(),
                )
            }
        }

        if (!connected) {
            item(key = "disconnected_hero") {
                DisconnectedHeroCard(
                    phase = phase,
                    hasRememberedDevice = ble.hasRememberedDevice,
                    lastDeviceName = ble.lastDeviceName,
                    onReconnect = {
                        haptics.hapticLight()
                        ble.reconnectLastDevice()
                    },
                    onScan = {
                        haptics.hapticLight()
                        onOpenDevicePicker()
                    },
                    modifier = Modifier.animateItem(),
                )
            }
            item(key = "agnss_card") {
                AgnssCard(container = container, modifier = Modifier.animateItem())
            }
        } else {
            item(key = "connected_hero") {
                ConnectedHeroCard(
                    info = sysInfo,
                    lastSysInfoAt = lastSysInfoAt,
                    hardwareBadge = ble.hardwareRevisionBadge,
                    isBoardV2 = ble.isBoardV2,
                    modifier = Modifier.animateItem(),
                )
            }
            item(key = "telemetry_grid") {
                TelemetryGrid(
                    info = sysInfo,
                    epeMeters = lastEpe,
                    modifier = Modifier.animateItem(),
                )
            }
            item(key = "coordinates_card") {
                CoordinatesCard(
                    info = sysInfo,
                    trailSegments = trailSegments,
                    epeMeters = lastEpe,
                    onOpenLiveMap = {
                        haptics.hapticLight()
                        onOpenLiveMap()
                    },
                    onCopyCoordinates = { lat, lon ->
                        clipboard.setText(AnnotatedString(coordinatePairText(lat, lon)))
                        haptics.hapticSuccess()
                        actionFeedbackIsError = false
                        actionFeedback = copyCoordinateFeedback(lat, lon)
                        feedbackNonce++
                    },
                    modifier = Modifier.animateItem(),
                )
            }
            item(key = "quick_controls") {
                QuickControlsCard(
                    info = sysInfo,
                    hello = hello,
                    trackProfile = trackProfile,
                    displayBrightness = displayBrightness,
                    customMinutes = customKeepAliveMinutes,
                    busyAction = busyAction,
                    actionFeedback = actionFeedback,
                    actionFeedbackIsError = actionFeedbackIsError,
                    onWakeGps = {
                        runControl("唤醒中…") {
                            ble.triggerGpsWakeup()
                            runCatching { ble.fetchSysInfo() }
                            "已唤醒 GPS"
                        }
                    },
                    onRefresh = {
                        runControl("刷新中…") {
                            ble.fetchSysInfo()
                            "状态已刷新"
                        }
                    },
                    onSelectProfile = { profile ->
                        if (profile != trackProfile) {
                            runControl("切换模式…") {
                                val applied = ble.setTrackProfile(profile)
                                "已切换为${applied.title}"
                            }
                        }
                    },
                    onSelectBrightness = { mode ->
                        if (mode != displayBrightness) {
                            runControl("切换亮度…") {
                                val applied = ble.setDisplayBrightness(mode)
                                displayBrightnessSuccessMessage(applied)
                            }
                        }
                    },
                    onCustomMinutesChange = { value ->
                        haptics.hapticLight()
                        container.settings.setKeepAliveCustomMinutes(clampCustomKeepAlive(value))
                    },
                    onApplyKeepAlive = { minutes ->
                        runControl("设置保活…") {
                            applyKeepAliveMinutes(ble, minutes)
                        }
                    },
                    modifier = Modifier.animateItem(),
                )
            }
            item(key = "agnss_card") {
                AgnssCard(container = container, modifier = Modifier.animateItem())
            }
            hello?.let { info ->
                item(key = "capabilities_footer") {
                    CapabilitiesFooter(hello = info, modifier = Modifier.animateItem())
                }
            }
        }
    }
}

/** Shared with the Keep-Alive chips / stepper: run the RPC and enforce the device-responsive guard. */
private suspend fun applyKeepAliveMinutes(ble: BleManager, minutes: Int): String {
    val info = ble.setGpsKeepAlive(minutes)
    if (minutes == 0) return "已关闭 Keep-Alive"
    keepAliveGuardMessage(minutes, info)?.let { throw IllegalStateException(it) }
    return keepAliveSuccessMessage(minutes)
}

// ---------------------------------------------------------------------------
// Disconnected hero
// ---------------------------------------------------------------------------

@Composable
private fun DisconnectedHeroCard(
    phase: ConnectionPhase,
    hasRememberedDevice: Boolean,
    lastDeviceName: String?,
    onReconnect: () -> Unit,
    onScan: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val shape = RoundedCornerShape(28.dp)

    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = shape,
        color = Color.Transparent,
        border = BorderStroke(1.dp, extra.sky.copy(alpha = 0.22f)),
        shadowElevation = 0.dp,
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(
                    Brush.linearGradient(
                        colors = listOf(
                            extra.sky.copy(alpha = if (extra.isDark) 0.16f else 0.11f),
                            cs.surfaceContainerLow,
                            cs.surfaceContainerLow,
                        ),
                        start = Offset.Zero,
                        end = Offset(Float.POSITIVE_INFINITY, Float.POSITIVE_INFINITY),
                    ),
                )
                .padding(horizontal = 20.dp, vertical = 22.dp),
        ) {
            Column(
                modifier = Modifier.fillMaxWidth(),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                RadarPulseIcon()
                Spacer(Modifier.height(16.dp))
                Text(
                    text = disconnectedHeroTitle(phase),
                    style = MaterialTheme.typography.titleLarge.copy(fontWeight = FontWeight.Bold, fontSize = 22.sp),
                    color = cs.onSurface,
                    textAlign = TextAlign.Center,
                )
                Spacer(Modifier.height(8.dp))
                Text(
                    text = "纯本地离线控制台 · 直接通过 BLE 连接设备，无需网络即可查看状态、诊断信号与导出 GPX",
                    style = MaterialTheme.typography.bodyMedium,
                    color = cs.onSurfaceVariant,
                    textAlign = TextAlign.Center,
                    lineHeight = 21.sp,
                    modifier = Modifier.widthIn(max = 320.dp),
                )
                Spacer(Modifier.height(20.dp))
                if (hasRememberedDevice) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        FilledActionButton(
                            text = "重连",
                            onClick = onReconnect,
                            containerColor = extra.sky,
                            contentColor = contentOnSky(),
                            icon = Icons.Rounded.Bolt,
                            height = 50.dp,
                            shape = RoundedCornerShape(16.dp),
                            modifier = Modifier.weight(1f),
                        )
                        TintedOutlineButton(
                            text = "扫描附近设备",
                            onClick = onScan,
                            tint = extra.sky,
                            icon = Icons.Rounded.Search,
                            height = 50.dp,
                            fontSize = 14.sp,
                            shape = RoundedCornerShape(16.dp),
                            iconSize = 17.dp,
                            modifier = Modifier.weight(1f),
                        )
                    }
                    if (!lastDeviceName.isNullOrBlank()) {
                        Spacer(Modifier.height(13.dp))
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(5.dp),
                        ) {
                            Icon(
                                Icons.Rounded.Bluetooth,
                                contentDescription = null,
                                tint = cs.onSurfaceVariant,
                                modifier = Modifier.size(13.dp),
                            )
                            Text(
                                text = "上次连接 · $lastDeviceName",
                                style = MaterialTheme.typography.labelSmall,
                                color = cs.onSurfaceVariant,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                } else {
                    FilledActionButton(
                        text = "扫描附近设备",
                        onClick = onScan,
                        containerColor = extra.sky,
                        contentColor = contentOnSky(),
                        icon = Icons.Rounded.Search,
                        height = 52.dp,
                        fontSize = 15.sp,
                        shape = RoundedCornerShape(17.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }
        }
    }
}

/** Pulsing radar illustration for the disconnected hero. */
@Composable
private fun RadarPulseIcon() {
    val extra = LocalTraceExtra.current
    val transition = rememberInfiniteTransition(label = "radar-pulse")
    val pulse1 by transition.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 2400, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "pulse1",
    )
    val pulse2 by transition.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 2400, easing = LinearEasing, delayMillis = 1200),
            repeatMode = RepeatMode.Restart,
        ),
        label = "pulse2",
    )

    Box(Modifier.size(112.dp), contentAlignment = Alignment.Center) {
        Canvas(Modifier.matchParentSize()) {
            val center = Offset(size.width / 2f, size.height / 2f)
            val base = 38.dp.toPx()
            val spread = 14.dp.toPx()
            listOf(pulse1, pulse2).forEach { p ->
                drawCircle(
                    color = extra.sky.copy(alpha = (1f - p) * 0.34f),
                    radius = base + p * spread,
                    center = center,
                    style = Stroke(width = 1.5.dp.toPx()),
                )
            }
            drawCircle(color = extra.sky.copy(alpha = 0.13f), radius = base, center = center)
            drawCircle(
                color = extra.sky.copy(alpha = 0.30f),
                radius = base,
                center = center,
                style = Stroke(width = 1.5.dp.toPx()),
            )
            drawArc(
                color = extra.sky.copy(alpha = 0.55f),
                startAngle = -90f + pulse1 * 360f,
                sweepAngle = 68f,
                useCenter = false,
                topLeft = Offset(center.x - base, center.y - base),
                size = Size(base * 2f, base * 2f),
                style = Stroke(width = 2.dp.toPx(), cap = StrokeCap.Round),
            )
        }
        Icon(
            Icons.Rounded.Sensors,
            contentDescription = null,
            tint = extra.sky,
            modifier = Modifier.size(36.dp),
        )
    }
}

// ---------------------------------------------------------------------------
// Connected hero
// ---------------------------------------------------------------------------

@Composable
private fun ConnectedHeroCard(
    info: SysInfo?,
    lastSysInfoAt: Long?,
    hardwareBadge: String?,
    isBoardV2: Boolean,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val shape = RoundedCornerShape(28.dp)
    val state = heroGpsState(info)
    val accent = gpsStateHeroColor(state, extra)
    val keepAliveS = info?.keepAliveRemainingS ?: 0
    val onHero = extra.heroOn
    val muted = extra.heroMuted

    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = shape,
        color = Color.Transparent,
        border = BorderStroke(1.dp, Color.White.copy(alpha = 0.12f)),
        shadowElevation = 0.dp,
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(
                    Brush.linearGradient(
                        colors = listOf(extra.heroGradientStart, extra.heroGradientMid, extra.heroGradientEnd),
                        start = Offset.Zero,
                        end = Offset(Float.POSITIVE_INFINITY, Float.POSITIVE_INFINITY),
                    ),
                ),
        ) {
            HeroDecorations(Modifier.matchParentSize())
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(18.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                Row(verticalAlignment = Alignment.Top) {
                    FlowRow(
                        modifier = Modifier.weight(1f),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        HeroPill(
                            container = accent.copy(alpha = 0.20f),
                            border = accent.copy(alpha = 0.34f),
                        ) {
                            Box(
                                Modifier
                                    .size(8.dp)
                                    .clip(CircleShape)
                                    .background(accent),
                            )
                            Spacer(Modifier.width(6.dp))
                            Text(
                                text = heroGpsStateLabel(info),
                                style = MaterialTheme.typography.labelLarge,
                                color = accent,
                                maxLines = 1,
                            )
                        }
                        if (info != null) {
                            HeroPill(
                                container = Color.White.copy(alpha = 0.10f),
                                border = Color.White.copy(alpha = 0.12f),
                            ) {
                                Icon(
                                    imageVector = if (info.isStationary) Icons.Rounded.Bedtime else Icons.Rounded.DirectionsWalk,
                                    contentDescription = null,
                                    tint = onHero.copy(alpha = 0.92f),
                                    modifier = Modifier.size(13.dp),
                                )
                                Spacer(Modifier.width(4.dp))
                                Text(
                                    text = heroStationaryLabel(info),
                                    style = MaterialTheme.typography.labelMedium,
                                    color = onHero.copy(alpha = 0.92f),
                                    maxLines = 1,
                                )
                            }
                        }
                        if (!hardwareBadge.isNullOrBlank()) {
                            val badgeColor = if (isBoardV2) HeroPalette.Sky else HeroPalette.Indigo
                            HeroPill(
                                container = badgeColor.copy(alpha = 0.16f),
                                border = badgeColor.copy(alpha = 0.24f),
                            ) {
                                Text(
                                    text = hardwareBadge,
                                    style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold, fontSize = 11.sp),
                                    color = badgeColor,
                                    maxLines = 1,
                                )
                            }
                        }
                    }
                    if (keepAliveS > 0) {
                        Spacer(Modifier.width(8.dp))
                        HeroPill(
                            container = HeroPalette.Amber.copy(alpha = 0.18f),
                            border = HeroPalette.Amber.copy(alpha = 0.30f),
                        ) {
                            Icon(
                                Icons.Rounded.Timer,
                                contentDescription = null,
                                tint = HeroPalette.Amber,
                                modifier = Modifier.size(13.dp),
                            )
                            Spacer(Modifier.width(4.dp))
                            Text(
                                text = Formatters.countdown(keepAliveS),
                                style = MaterialTheme.typography.labelMedium.copy(
                                    fontWeight = FontWeight.SemiBold,
                                    fontFeatureSettings = "tnum",
                                ),
                                color = HeroPalette.Amber,
                                maxLines = 1,
                            )
                        }
                    }
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.Bottom,
                ) {
                    val speed = heroSpeedText(info)
                    if (speed != null) {
                        Row(
                            modifier = Modifier.weight(1f),
                            verticalAlignment = Alignment.Bottom,
                        ) {
                            Text(
                                text = speed,
                                style = MaterialTheme.typography.displaySmall.copy(
                                    fontSize = 52.sp,
                                    lineHeight = 54.sp,
                                    fontWeight = FontWeight.Bold,
                                    letterSpacing = (-1.8).sp,
                                    fontFeatureSettings = "tnum",
                                ),
                                color = onHero,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Spacer(Modifier.width(7.dp))
                            Text(
                                text = "km/h",
                                style = MaterialTheme.typography.titleMedium,
                                color = muted,
                                modifier = Modifier.padding(bottom = 7.dp),
                                maxLines = 1,
                            )
                        }
                    } else {
                        Text(
                            text = heroClockText(info),
                            style = MaterialTheme.typography.displaySmall.copy(
                                fontSize = 42.sp,
                                lineHeight = 46.sp,
                                fontWeight = FontWeight.Bold,
                                letterSpacing = (-1.2).sp,
                                fontFeatureSettings = "tnum",
                            ),
                            color = onHero,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                    }
                    Spacer(Modifier.width(8.dp))
                    Column(
                        horizontalAlignment = Alignment.End,
                        verticalArrangement = Arrangement.spacedBy(3.dp),
                    ) {
                        val courseText = heroCourseText(info)
                        if (courseText != null) {
                            Text(
                                text = courseText,
                                style = MaterialTheme.typography.titleSmall.copy(
                                    fontWeight = FontWeight.SemiBold,
                                    fontFeatureSettings = "tnum",
                                ),
                                color = onHero,
                                maxLines = 1,
                            )
                            Text(
                                text = heroSecondaryText(info),
                                style = MaterialTheme.typography.labelSmall.copy(fontFeatureSettings = "tnum"),
                                color = muted,
                                maxLines = 1,
                            )
                        } else {
                            Text(
                                text = heroSecondaryText(info),
                                style = MaterialTheme.typography.labelSmall.copy(fontFeatureSettings = "tnum"),
                                color = muted,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        if (lastSysInfoAt != null) {
                            Text(
                                text = "实时 · ${Formatters.timeOnly(lastSysInfoAt)}",
                                style = MaterialTheme.typography.labelSmall.copy(
                                    fontSize = 10.sp,
                                    fontFeatureSettings = "tnum",
                                ),
                                color = muted.copy(alpha = 0.72f),
                                maxLines = 1,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun HeroPill(
    container: Color,
    border: Color,
    content: @Composable RowScope.() -> Unit,
) {
    Row(
        modifier = Modifier
            .clip(CircleShape)
            .background(container)
            .border(1.dp, border, CircleShape)
            .padding(horizontal = 9.dp, vertical = 5.dp),
        verticalAlignment = Alignment.CenterVertically,
        content = content,
    )
}

/** Soft glows, faint radar orbits and satellite dots painted behind the hero content. */
@Composable
private fun HeroDecorations(modifier: Modifier = Modifier) {
    Canvas(modifier) {
        val w = size.width
        val h = size.height
        drawCircle(
            brush = Brush.radialGradient(
                colors = listOf(HeroPalette.Sky.copy(alpha = 0.26f), Color.Transparent),
                center = Offset(w * 0.92f, h * 0.04f),
                radius = w * 0.55f,
            ),
            radius = w * 0.55f,
            center = Offset(w * 0.92f, h * 0.04f),
        )
        drawCircle(
            brush = Brush.radialGradient(
                colors = listOf(HeroPalette.Emerald.copy(alpha = 0.18f), Color.Transparent),
                center = Offset(w * 0.04f, h * 1.04f),
                radius = w * 0.50f,
            ),
            radius = w * 0.50f,
            center = Offset(w * 0.04f, h * 1.04f),
        )
        val anchor = Offset(w * 0.92f, h * 0.16f)
        listOf(0.20f, 0.34f, 0.50f).forEachIndexed { index, fraction ->
            drawCircle(
                color = Color.White.copy(alpha = 0.06f - index * 0.014f),
                radius = w * fraction,
                center = anchor,
                style = Stroke(width = 1.dp.toPx()),
            )
        }
        drawCircle(
            color = HeroPalette.Sky.copy(alpha = 0.60f),
            radius = 3.dp.toPx(),
            center = Offset(w * 0.73f, h * 0.11f),
        )
        drawCircle(
            color = HeroPalette.Emerald.copy(alpha = 0.48f),
            radius = 2.2.dp.toPx(),
            center = Offset(w * 0.94f, h * 0.32f),
        )
    }
}

// ---------------------------------------------------------------------------
// Telemetry grid
// ---------------------------------------------------------------------------

@Composable
private fun TelemetryGrid(
    info: SysInfo?,
    epeMeters: Double?,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val percent = info?.batteryPercent ?: 0
    val batteryColor = when (batteryTier(percent)) {
        BatteryTier.LOW -> extra.rose
        BatteryTier.MEDIUM -> extra.amber
        BatteryTier.NORMAL -> extra.emerald
    }
    val batteryIcon = when (batteryIconKind(percent)) {
        BatteryIconKind.LOW -> Icons.Rounded.BatteryAlert
        BatteryIconKind.MEDIUM -> Icons.Rounded.Battery4Bar
        BatteryIconKind.FULL -> Icons.Rounded.BatteryFull
    }

    Column(
        modifier = modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            MetricTile(
                icon = batteryIcon,
                iconColor = batteryColor,
                title = "电池电量",
                value = batteryPercentText(info),
                detail = batteryVoltageText(info) ?: " ",
                modifier = Modifier.weight(1f),
            )
            MetricTile(
                icon = Icons.Rounded.SatelliteAlt,
                iconColor = extra.sky,
                title = "卫星 / 精度",
                value = satelliteCountText(info),
                detail = accuracyDetailText(epeMeters, info) ?: " ",
                modifier = Modifier.weight(1f),
            )
        }
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            MetricTile(
                icon = Icons.Rounded.Landscape,
                iconColor = extra.indigo,
                title = "海拔高度",
                value = altitudeValueText(info),
                detail = altitudeDetailText(info),
                modifier = Modifier.weight(1f),
            )
            MetricTile(
                icon = Icons.Rounded.Thermostat,
                iconColor = extra.amber,
                title = "板载温度",
                value = temperatureValueText(info),
                detail = temperatureDetailText(info),
                modifier = Modifier.weight(1f),
            )
        }
    }
}

// ---------------------------------------------------------------------------
// Live coordinates
// ---------------------------------------------------------------------------

@Composable
private fun CoordinatesCard(
    info: SysInfo?,
    trailSegments: List<List<PreviewCoord>>,
    epeMeters: Double?,
    onOpenLiveMap: () -> Unit,
    onCopyCoordinates: (Double, Double) -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val valid = info?.locationValid == true

    SectionCard(
        modifier = modifier,
        contentPadding = PaddingValues(16.dp),
        containerColor = cs.surfaceContainerLow,
        borderColor = cs.outlineVariant.copy(alpha = 0.42f),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                Icons.Rounded.LocationOn,
                contentDescription = null,
                tint = extra.emerald,
                modifier = Modifier.size(19.dp),
            )
            Spacer(Modifier.width(6.dp))
            Text(
                text = "实时坐标",
                style = MaterialTheme.typography.titleMedium.copy(fontSize = 15.sp),
                color = extra.emerald,
                modifier = Modifier.weight(1f),
            )
            if (valid && info != null) {
                TintedOutlineButton(
                    text = "复制",
                    onClick = { onCopyCoordinates(info.latitude, info.longitude) },
                    tint = extra.emerald,
                    icon = Icons.Rounded.ContentCopy,
                    height = 32.dp,
                    fontSize = 11.sp,
                    shape = RoundedCornerShape(10.dp),
                    horizontalPadding = 9.dp,
                    iconSize = 14.dp,
                    containerAlpha = 0.06f,
                    borderAlpha = 0.30f,
                )
            }
        }
        Spacer(Modifier.height(12.dp))

        if (valid && info != null) {
            LiveMiniMapPreview(
                latitude = info.latitude,
                longitude = info.longitude,
                course = info.course,
                epeMeters = epeMeters,
                trailSegments = trailSegments,
                onClick = onOpenLiveMap,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(172.dp),
            )
            Spacer(Modifier.height(12.dp))
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.Top,
            ) {
                Column(Modifier.weight(1f)) {
                    Text(
                        text = "纬度 LAT (WGS-84)",
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant,
                    )
                    Spacer(Modifier.height(3.dp))
                    Text(
                        text = latitudeText(info.latitude),
                        style = MaterialTheme.typography.bodyLarge.copy(
                            fontWeight = FontWeight.SemiBold,
                            fontFamily = FontFamily.Monospace,
                            fontSize = 15.sp,
                        ),
                        color = cs.onSurface,
                        maxLines = 1,
                    )
                }
                Column(horizontalAlignment = Alignment.End) {
                    Text(
                        text = "经度 LON",
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant,
                    )
                    Spacer(Modifier.height(3.dp))
                    Text(
                        text = longitudeText(info.longitude),
                        style = MaterialTheme.typography.bodyLarge.copy(
                            fontWeight = FontWeight.SemiBold,
                            fontFamily = FontFamily.Monospace,
                            fontSize = 15.sp,
                        ),
                        color = cs.onSurface,
                        maxLines = 1,
                    )
                }
            }
        } else {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    modifier = Modifier
                        .size(34.dp)
                        .clip(RoundedCornerShape(11.dp))
                        .background(cs.onSurface.copy(alpha = 0.05f)),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        Icons.Rounded.LocationOn,
                        contentDescription = null,
                        tint = cs.onSurfaceVariant.copy(alpha = 0.7f),
                        modifier = Modifier.size(18.dp),
                    )
                }
                Spacer(Modifier.width(10.dp))
                Text(
                    text = "尚未获取有效定位（可在「GNSS 信号」页查看实时卫星信噪比与天空图）",
                    style = MaterialTheme.typography.bodySmall.copy(lineHeight = 18.sp),
                    color = cs.onSurfaceVariant,
                    modifier = Modifier.weight(1f),
                )
            }
        }
    }
}

/** Stylised Canvas mini-map: abstract road grid, trail, heading arrow, pulsing fix and EPE ring. */
@Composable
private fun LiveMiniMapPreview(
    latitude: Double,
    longitude: Double,
    course: Float,
    epeMeters: Double?,
    trailSegments: List<List<PreviewCoord>>,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val shape = RoundedCornerShape(18.dp)
    val pulse = rememberInfiniteTransition(label = "fix-pulse")
    val pulsePhase by pulse.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 1800, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "pulse",
    )
    val epeText = epeMeters?.takeIf { it.isFinite() && it > 0.0 }?.let(::epeLabel)

    Box(
        modifier = modifier
            .clip(shape)
            .background(
                Brush.linearGradient(
                    colors = listOf(Color(0xFF052A27), Color(0xFF073C46), Color(0xFF0A5663)),
                    start = Offset.Zero,
                    end = Offset(Float.POSITIVE_INFINITY, Float.POSITIVE_INFINITY),
                ),
            )
            .border(1.dp, Color.White.copy(alpha = 0.10f), shape)
            .clickable(role = Role.Button, onClick = onClick)
            .semantics { contentDescription = "实时地图预览，点击打开实时地图" },
    ) {
        Canvas(Modifier.matchParentSize()) {
            val w = size.width
            val h = size.height
            val preview = buildTrailPreview(latitude, longitude, trailSegments, w, h, epeMeters)
            val marker = Offset(preview.marker.x, preview.marker.y)
            val shortSide = min(w, h)

            // Ambient glow around the current fix.
            drawCircle(
                brush = Brush.radialGradient(
                    colors = listOf(HeroPalette.Emerald.copy(alpha = 0.16f), Color.Transparent),
                    center = marker,
                    radius = shortSide * 0.46f,
                ),
                radius = shortSide * 0.46f,
                center = marker,
            )

            // Map grid.
            val gridStep = 28.dp.toPx()
            var gx = gridStep * 0.6f
            while (gx < w) {
                drawLine(Color.White.copy(alpha = 0.035f), Offset(gx, 0f), Offset(gx, h), strokeWidth = 1f)
                gx += gridStep
            }
            var gy = gridStep * 0.6f
            while (gy < h) {
                drawLine(Color.White.copy(alpha = 0.035f), Offset(0f, gy), Offset(w, gy), strokeWidth = 1f)
                gy += gridStep
            }

            // Abstract curved roads for a subtle cartographic texture.
            val road = Path().apply {
                moveTo(-w * 0.05f, h * 0.72f)
                cubicTo(w * 0.25f, h * 0.55f, w * 0.48f, h * 0.92f, w * 0.72f, h * 0.62f)
                cubicTo(w * 0.86f, h * 0.44f, w * 0.94f, h * 0.30f, w * 1.05f, h * 0.22f)
            }
            drawPath(
                path = road,
                color = Color.White.copy(alpha = 0.07f),
                style = Stroke(width = 5.dp.toPx(), cap = StrokeCap.Round),
            )
            drawPath(
                path = road,
                color = Color.White.copy(alpha = 0.06f),
                style = Stroke(width = 1.2.dp.toPx(), cap = StrokeCap.Round),
            )
            val road2 = Path().apply {
                moveTo(w * 0.08f, -h * 0.08f)
                cubicTo(w * 0.22f, h * 0.28f, w * 0.34f, h * 0.58f, w * 0.46f, h * 1.08f)
            }
            drawPath(
                path = road2,
                color = Color.White.copy(alpha = 0.045f),
                style = Stroke(width = 3.dp.toPx(), cap = StrokeCap.Round),
            )

            // Range rings.
            listOf(0.16f, 0.28f, 0.42f).forEach { f ->
                drawCircle(
                    color = Color.White.copy(alpha = 0.06f),
                    radius = shortSide * f,
                    center = marker,
                    style = Stroke(width = 1.dp.toPx()),
                )
            }

            // EPE accuracy ring.
            drawCircle(
                color = HeroPalette.Sky.copy(alpha = 0.12f),
                radius = preview.epeRadiusPx,
                center = marker,
            )
            drawCircle(
                color = HeroPalette.Sky.copy(alpha = 0.55f),
                radius = preview.epeRadiusPx,
                center = marker,
                style = Stroke(
                    width = 1.4.dp.toPx(),
                    pathEffect = PathEffect.dashPathEffect(floatArrayOf(7.dp.toPx(), 5.dp.toPx())),
                ),
            )

            // Trail glow + gradient stroke.
            val trailBrush = Brush.linearGradient(
                colors = listOf(HeroPalette.Sky, HeroPalette.Emerald),
                start = Offset(0f, h),
                end = Offset(w, 0f),
            )
            preview.segments.forEach { segment ->
                if (segment.size >= 2) {
                    val path = buildSmoothPath(segment)
                    drawPath(
                        path = path,
                        brush = trailBrush,
                        alpha = 0.16f,
                        style = Stroke(width = 9.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
                    )
                    drawPath(
                        path = path,
                        brush = trailBrush,
                        style = Stroke(width = 3.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
                    )
                    val start = segment.first()
                    drawCircle(Color(0xFF052A27), radius = 5.dp.toPx(), center = Offset(start.x, start.y))
                    drawCircle(HeroPalette.Sky, radius = 3.2.dp.toPx(), center = Offset(start.x, start.y))
                }
            }

            // Heading beam + arrow (0° = north/up).
            val heading = if (course.isFinite()) course else 0f
            rotate(degrees = heading, pivot = marker) {
                drawCircle(
                    brush = Brush.radialGradient(
                        colors = listOf(HeroPalette.Sky.copy(alpha = 0.40f), Color.Transparent),
                        center = marker,
                        radius = 34.dp.toPx(),
                    ),
                    radius = 34.dp.toPx(),
                    center = marker,
                )
                val arrow = Path().apply {
                    moveTo(marker.x, marker.y - 26.dp.toPx())
                    lineTo(marker.x + 6.5.dp.toPx(), marker.y - 11.dp.toPx())
                    lineTo(marker.x, marker.y - 14.dp.toPx())
                    lineTo(marker.x - 6.5.dp.toPx(), marker.y - 11.dp.toPx())
                    close()
                }
                drawPath(arrow, color = Color.White.copy(alpha = 0.95f))
            }

            // Pulsing halo + fix dot.
            val haloRadius = 9.dp.toPx() + pulsePhase * 16.dp.toPx()
            drawCircle(
                color = HeroPalette.Emerald.copy(alpha = (1f - pulsePhase) * 0.45f),
                radius = haloRadius,
                center = marker,
                style = Stroke(width = 1.6.dp.toPx()),
            )
            drawCircle(Color.White, radius = 8.dp.toPx(), center = marker)
            drawCircle(HeroPalette.Emerald, radius = 5.dp.toPx(), center = marker)
            drawCircle(Color(0xFF052A27), radius = 1.8.dp.toPx(), center = marker)
        }

        // Top-left live badge.
        Row(
            modifier = Modifier
                .align(Alignment.TopStart)
                .padding(10.dp)
                .clip(CircleShape)
                .background(Color(0x66041514))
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
                style = MaterialTheme.typography.labelSmall,
                color = Color.White.copy(alpha = 0.95f),
            )
        }

        // Top-right open-map affordance.
        Row(
            modifier = Modifier
                .align(Alignment.TopEnd)
                .padding(10.dp)
                .clip(CircleShape)
                .background(Color(0x66041514))
                .padding(horizontal = 8.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = "实时地图",
                style = MaterialTheme.typography.labelSmall,
                color = Color.White.copy(alpha = 0.92f),
            )
            Spacer(Modifier.width(1.dp))
            Icon(
                Icons.Rounded.ChevronRight,
                contentDescription = null,
                tint = Color.White.copy(alpha = 0.9f),
                modifier = Modifier.size(13.dp),
            )
        }

        if (epeText != null) {
            Text(
                text = epeText,
                style = MaterialTheme.typography.labelSmall.copy(
                    fontSize = 10.sp,
                    fontFeatureSettings = "tnum",
                ),
                color = Color.White.copy(alpha = 0.92f),
                modifier = Modifier
                    .align(Alignment.BottomStart)
                    .padding(10.dp)
                    .clip(CircleShape)
                    .background(Color(0x66041514))
                    .padding(horizontal = 8.dp, vertical = 4.dp),
            )
        }
    }
}

/** Smooth path through screen-space points using quadratic midpoints. */
private fun buildSmoothPath(points: List<MapPoint>): Path {
    val path = Path()
    if (points.isEmpty()) return path
    path.moveTo(points.first().x, points.first().y)
    if (points.size == 2) {
        path.lineTo(points[1].x, points[1].y)
        return path
    }
    for (i in 1 until points.size - 1) {
        val current = points[i]
        val next = points[i + 1]
        val midX = (current.x + next.x) / 2f
        val midY = (current.y + next.y) / 2f
        path.quadraticBezierTo(current.x, current.y, midX, midY)
    }
    val last = points.last()
    path.lineTo(last.x, last.y)
    return path
}

// ---------------------------------------------------------------------------
// Quick controls card
// ---------------------------------------------------------------------------

@Composable
private fun QuickControlsCard(
    info: SysInfo?,
    hello: HelloInfo?,
    trackProfile: TrackProfile?,
    displayBrightness: DisplayBrightnessMode?,
    customMinutes: Int,
    busyAction: String?,
    actionFeedback: String?,
    actionFeedbackIsError: Boolean,
    onWakeGps: () -> Unit,
    onRefresh: () -> Unit,
    onSelectProfile: (TrackProfile) -> Unit,
    onSelectBrightness: (DisplayBrightnessMode) -> Unit,
    onCustomMinutesChange: (Int) -> Unit,
    onApplyKeepAlive: (Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val busy = busyAction != null

    SectionCard(
        modifier = modifier,
        contentPadding = PaddingValues(16.dp),
        containerColor = cs.surfaceContainerLow,
        borderColor = cs.outlineVariant.copy(alpha = 0.42f),
    ) {
        Column(
            modifier = Modifier.fillMaxWidth(),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(
                    Icons.Rounded.Bolt,
                    contentDescription = null,
                    tint = extra.sky,
                    modifier = Modifier.size(19.dp),
                )
                Spacer(Modifier.width(6.dp))
                Text(
                    text = "设备控制",
                    style = MaterialTheme.typography.titleMedium.copy(fontSize = 15.sp),
                    color = extra.sky,
                )
                Spacer(Modifier.width(8.dp))
                Box(Modifier.weight(1f), contentAlignment = Alignment.CenterEnd) {
                    when {
                        busyAction != null -> Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(5.dp),
                        ) {
                            CircularProgressIndicator(
                                modifier = Modifier.size(13.dp),
                                color = cs.onSurfaceVariant,
                                strokeWidth = 1.8.dp,
                            )
                            Text(
                                text = busyAction,
                                style = MaterialTheme.typography.labelSmall.copy(fontSize = 11.sp),
                                color = cs.onSurfaceVariant,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }

                        actionFeedback != null -> Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            Icon(
                                imageVector = if (actionFeedbackIsError) Icons.Rounded.ErrorOutline else Icons.Rounded.CheckCircle,
                                contentDescription = null,
                                tint = if (actionFeedbackIsError) extra.rose else extra.emerald,
                                modifier = Modifier.size(13.dp),
                            )
                            Text(
                                text = actionFeedback,
                                style = MaterialTheme.typography.labelSmall.copy(
                                    fontSize = 11.sp,
                                    fontWeight = FontWeight.Medium,
                                ),
                                color = if (actionFeedbackIsError) extra.rose else extra.emerald,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                }
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                FilledActionButton(
                    text = "立即唤醒 GPS",
                    onClick = onWakeGps,
                    containerColor = extra.emerald,
                    contentColor = contentOnEmerald(),
                    icon = Icons.Rounded.WbSunny,
                    enabled = !busy,
                    loading = busyAction == "唤醒中…",
                    height = 48.dp,
                    modifier = Modifier.weight(1f),
                )
                SquareIconButton(
                    icon = Icons.Rounded.Refresh,
                    contentDescription = "刷新设备状态",
                    onClick = onRefresh,
                    enabled = !busy,
                    loading = busyAction == "刷新中…",
                    tint = cs.onSurface,
                    size = 48.dp,
                )
            }

            if (hello?.isTrackProfile == true) {
                SoftDivider()
                ProfileSection(
                    trackProfile = trackProfile,
                    busy = busy,
                    onSelectProfile = onSelectProfile,
                )
            }

            if (hello?.isDisplayBrightness == true) {
                SoftDivider()
                BrightnessSection(
                    displayBrightness = displayBrightness,
                    busy = busy,
                    onSelectBrightness = onSelectBrightness,
                )
            }

            SoftDivider()
            KeepAliveSection(
                remainingS = info?.keepAliveRemainingS ?: 0,
                customMinutes = customMinutes,
                busy = busy,
                onCustomMinutesChange = onCustomMinutesChange,
                onApplyKeepAlive = onApplyKeepAlive,
            )
        }
    }
}

@Composable
private fun ProfileSection(
    trackProfile: TrackProfile?,
    busy: Boolean,
    onSelectProfile: (TrackProfile) -> Unit,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val headerIcon = when (trackProfile) {
        TrackProfile.WALK -> Icons.Rounded.DirectionsWalk
        TrackProfile.AUTO -> Icons.Rounded.DirectionsCar
        TrackProfile.FLIGHT -> Icons.Rounded.Flight
        null -> Icons.Rounded.Tune
    }

    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                headerIcon,
                contentDescription = null,
                tint = extra.indigo,
                modifier = Modifier.size(15.dp),
            )
            Spacer(Modifier.width(5.dp))
            Text(
                text = "导航模式 (Profile)",
                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                color = extra.indigo,
                modifier = Modifier.weight(1f),
            )
            if (trackProfile != null) {
                Text(
                    text = trackProfile.title,
                    style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold),
                    color = extra.indigo,
                    maxLines = 1,
                )
            }
        }

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            PROFILE_BUTTON_ORDER.forEach { profile ->
                val selected = trackProfile == profile
                val shape = RoundedCornerShape(13.dp)
                val bg = when {
                    selected -> extra.indigo
                    busy -> cs.onSurface.copy(alpha = 0.04f)
                    else -> cs.onSurface.copy(alpha = 0.07f)
                }
                val fg = when {
                    selected -> contentOnIndigo()
                    busy -> cs.onSurfaceVariant.copy(alpha = 0.5f)
                    else -> cs.onSurface
                }
                val icon: ImageVector = when (profile) {
                    TrackProfile.WALK -> Icons.Rounded.DirectionsWalk
                    TrackProfile.AUTO -> Icons.Rounded.DirectionsCar
                    TrackProfile.FLIGHT -> Icons.Rounded.Flight
                }
                Row(
                    modifier = Modifier
                        .weight(1f)
                        .height(40.dp)
                        .clip(shape)
                        .background(bg)
                        .clickable(enabled = !busy, role = Role.Button) { onSelectProfile(profile) }
                        .padding(horizontal = 4.dp),
                    horizontalArrangement = Arrangement.Center,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(icon, contentDescription = null, tint = fg, modifier = Modifier.size(15.dp))
                    Spacer(Modifier.width(4.dp))
                    Text(
                        text = profile.shortTitle,
                        style = MaterialTheme.typography.labelMedium.copy(
                            fontWeight = FontWeight.SemiBold,
                            fontSize = 12.sp,
                        ),
                        color = fg,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }

        trackProfile?.let { profile ->
            Text(
                text = profile.hint,
                style = MaterialTheme.typography.bodySmall.copy(fontSize = 11.5.sp, lineHeight = 16.sp),
                color = cs.onSurfaceVariant,
            )
        }
    }
}

@Composable
private fun BrightnessSection(
    displayBrightness: DisplayBrightnessMode?,
    busy: Boolean,
    onSelectBrightness: (DisplayBrightnessMode) -> Unit,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val headerIcon = when (displayBrightness) {
        DisplayBrightnessMode.AUTO -> Icons.Rounded.BrightnessAuto
        DisplayBrightnessMode.DIM -> Icons.Rounded.NightsStay
        DisplayBrightnessMode.NORMAL -> Icons.Rounded.BrightnessMedium
        DisplayBrightnessMode.BRIGHT -> Icons.Rounded.BrightnessHigh
        null -> Icons.Rounded.BrightnessAuto
    }

    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                headerIcon,
                contentDescription = null,
                tint = extra.amber,
                modifier = Modifier.size(15.dp),
            )
            Spacer(Modifier.width(5.dp))
            Text(
                text = "屏幕亮度 (OLED)",
                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                color = extra.amber,
                modifier = Modifier.weight(1f),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            displayBrightness?.let { mode ->
                Spacer(Modifier.width(6.dp))
                Text(
                    text = mode.title,
                    style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold),
                    color = extra.amber,
                    maxLines = 1,
                    modifier = Modifier
                        .clip(CircleShape)
                        .background(extra.amber.copy(alpha = 0.15f))
                        .padding(horizontal = 8.dp, vertical = 4.dp),
                )
            }
        }

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            BRIGHTNESS_BUTTON_ORDER.forEach { mode ->
                val selected = displayBrightness == mode
                val shape = RoundedCornerShape(13.dp)
                val bg = when {
                    selected -> extra.amber
                    busy -> cs.onSurface.copy(alpha = 0.04f)
                    else -> cs.onSurface.copy(alpha = 0.07f)
                }
                val fg = when {
                    selected -> contentOnAmber()
                    busy -> cs.onSurfaceVariant.copy(alpha = 0.5f)
                    else -> cs.onSurface
                }
                val icon: ImageVector = when (mode) {
                    DisplayBrightnessMode.AUTO -> Icons.Rounded.BrightnessAuto
                    DisplayBrightnessMode.DIM -> Icons.Rounded.NightsStay
                    DisplayBrightnessMode.NORMAL -> Icons.Rounded.BrightnessMedium
                    DisplayBrightnessMode.BRIGHT -> Icons.Rounded.BrightnessHigh
                }
                Row(
                    modifier = Modifier
                        .weight(1f)
                        .height(40.dp)
                        .clip(shape)
                        .background(bg)
                        .clickable(enabled = !busy, role = Role.Button) { onSelectBrightness(mode) }
                        .semantics { contentDescription = "屏幕亮度：${mode.title}" }
                        .padding(horizontal = 4.dp),
                    horizontalArrangement = Arrangement.Center,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(icon, contentDescription = null, tint = fg, modifier = Modifier.size(15.dp))
                    Spacer(Modifier.width(4.dp))
                    Text(
                        text = mode.shortTitle,
                        style = MaterialTheme.typography.labelMedium.copy(
                            fontWeight = FontWeight.SemiBold,
                            fontSize = 12.sp,
                        ),
                        color = fg,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }

        displayBrightness?.let { mode ->
            Text(
                text = mode.hint,
                style = MaterialTheme.typography.bodySmall.copy(fontSize = 11.5.sp, lineHeight = 16.sp),
                color = cs.onSurfaceVariant,
            )
        }
    }
}

@Composable
private fun KeepAliveSection(
    remainingS: Int,
    customMinutes: Int,
    busy: Boolean,
    onCustomMinutesChange: (Int) -> Unit,
    onApplyKeepAlive: (Int) -> Unit,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val active = remainingS > 0

    Column(verticalArrangement = Arrangement.spacedBy(9.dp)) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                Icons.Rounded.Timer,
                contentDescription = null,
                tint = if (active) extra.amber else cs.onSurfaceVariant,
                modifier = Modifier.size(16.dp),
            )
            Spacer(Modifier.width(5.dp))
            Text(
                text = "Keep-Alive 强制保活",
                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                color = if (active) extra.amber else cs.onSurfaceVariant,
                modifier = Modifier.weight(1f),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Spacer(Modifier.width(6.dp))
            if (active) {
                Text(
                    text = "剩余 ${Formatters.countdown(remainingS)}",
                    style = MaterialTheme.typography.labelSmall.copy(
                        fontWeight = FontWeight.Bold,
                        fontFeatureSettings = "tnum",
                    ),
                    color = extra.amber,
                    maxLines = 1,
                    modifier = Modifier
                        .clip(CircleShape)
                        .background(extra.amber.copy(alpha = 0.15f))
                        .padding(horizontal = 8.dp, vertical = 4.dp),
                )
            } else {
                Text(
                    text = "未开启",
                    style = MaterialTheme.typography.labelSmall,
                    color = cs.onSurfaceVariant,
                    maxLines = 1,
                )
            }
        }

        if (active) {
            TintedOutlineButton(
                text = "关闭 Keep-Alive",
                onClick = { onApplyKeepAlive(0) },
                tint = extra.rose,
                icon = Icons.Rounded.StopCircle,
                enabled = !busy,
                height = 42.dp,
                fontSize = 13.sp,
                shape = RoundedCornerShape(13.dp),
                modifier = Modifier.fillMaxWidth(),
                containerAlpha = 0.06f,
                borderAlpha = 0.34f,
            )
        }

        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            KEEP_ALIVE_PRESETS.chunked(3).forEach { row ->
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    row.forEach { (title, minutes) ->
                        TintedOutlineButton(
                            text = title,
                            onClick = { onApplyKeepAlive(minutes) },
                            tint = extra.amber,
                            enabled = !busy,
                            height = 38.dp,
                            fontSize = 12.sp,
                            shape = RoundedCornerShape(12.dp),
                            modifier = Modifier.weight(1f),
                            containerAlpha = 0.07f,
                            borderAlpha = 0.36f,
                        )
                    }
                }
            }
        }

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(14.dp))
                .background(cs.onSurface.copy(alpha = 0.04f))
                .padding(horizontal = 10.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(Modifier.weight(1f)) {
                Text(
                    text = "自定义 ${formatMinutesLabel(customMinutes)}",
                    style = MaterialTheme.typography.labelMedium.copy(fontSize = 12.sp),
                    color = cs.onSurface,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = "$customMinutes 分钟 · 步进 15",
                    style = MaterialTheme.typography.labelSmall.copy(
                        fontSize = 10.sp,
                        fontFeatureSettings = "tnum",
                    ),
                    color = cs.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Spacer(Modifier.width(4.dp))
            StepperButton(
                icon = Icons.Rounded.Remove,
                contentDescription = "减少 15 分钟",
                enabled = !busy && customMinutes > KEEP_ALIVE_CUSTOM_MIN,
                onClick = { onCustomMinutesChange(stepCustomKeepAlive(customMinutes, -KEEP_ALIVE_CUSTOM_STEP)) },
            )
            Text(
                text = customMinutes.toString(),
                style = MaterialTheme.typography.labelMedium.copy(
                    fontWeight = FontWeight.Bold,
                    fontFeatureSettings = "tnum",
                ),
                color = cs.onSurface,
                textAlign = TextAlign.Center,
                maxLines = 1,
                modifier = Modifier.widthIn(min = 28.dp, max = 36.dp),
            )
            StepperButton(
                icon = Icons.Rounded.Add,
                contentDescription = "增加 15 分钟",
                enabled = !busy && customMinutes < KEEP_ALIVE_CUSTOM_MAX,
                onClick = { onCustomMinutesChange(stepCustomKeepAlive(customMinutes, KEEP_ALIVE_CUSTOM_STEP)) },
            )
            Spacer(Modifier.width(6.dp))
            FilledActionButton(
                text = "启用",
                onClick = { onApplyKeepAlive(clampCustomKeepAlive(customMinutes)) },
                containerColor = extra.amber,
                contentColor = contentOnAmber(),
                enabled = !busy,
                height = 34.dp,
                fontSize = 12.sp,
                shape = RoundedCornerShape(11.dp),
                modifier = Modifier.width(50.dp),
            )
        }
    }
}

@Composable
private fun StepperButton(
    icon: ImageVector,
    contentDescription: String,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    val cs = MaterialTheme.colorScheme
    Box(
        modifier = Modifier
            .size(30.dp)
            .clip(CircleShape)
            .background(cs.onSurface.copy(alpha = if (enabled) 0.08f else 0.03f))
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .semantics { this.contentDescription = contentDescription },
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            imageVector = icon,
            contentDescription = null,
            tint = if (enabled) cs.onSurface else cs.onSurfaceVariant.copy(alpha = 0.35f),
            modifier = Modifier.size(16.dp),
        )
    }
}

// ---------------------------------------------------------------------------
// Capability footer
// ---------------------------------------------------------------------------

@Composable
private fun CapabilitiesFooter(hello: HelloInfo, modifier: Modifier = Modifier) {
    val cs = MaterialTheme.colorScheme
    Column(
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = 6.dp, vertical = 2.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Text(
            text = "Mux v${hello.protoVersion} · MTU ${hello.attMtu}",
            style = MaterialTheme.typography.labelSmall.copy(
                fontFamily = FontFamily.Monospace,
                fontFeatureSettings = "tnum",
            ),
            color = cs.onSurfaceVariant,
        )
        Text(
            text = DeviceCapabilities.labels(hello.capabilities).joinToString(" · "),
            style = MaterialTheme.typography.labelSmall.copy(fontSize = 10.5.sp),
            color = cs.onSurfaceVariant.copy(alpha = 0.9f),
        )
    }
}
