package moe.mgt.traceveil.ui.dashboard

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.ArrowCircleUp
import androidx.compose.material.icons.rounded.AutoAwesome
import androidx.compose.material.icons.rounded.Bedtime
import androidx.compose.material.icons.rounded.Bolt
import androidx.compose.material.icons.rounded.CloudDone
import androidx.compose.material.icons.rounded.CloudOff
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.Sensors
import androidx.compose.material.icons.rounded.Verified
import androidx.compose.material.icons.rounded.Warning
import androidx.compose.material.icons.rounded.WarningAmber
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import moe.mgt.traceveil.AppContainer
import moe.mgt.traceveil.core.ble.AgnssInfo
import moe.mgt.traceveil.core.ble.AgnssStateKind
import moe.mgt.traceveil.core.ble.AgnssTransferPhase
import moe.mgt.traceveil.core.ble.AgnssValidityStatus
import moe.mgt.traceveil.core.ble.ConstellationValidity
import moe.mgt.traceveil.core.epo.EpoProfile
import moe.mgt.traceveil.ui.components.Formatters
import moe.mgt.traceveil.ui.components.SectionCard
import moe.mgt.traceveil.ui.components.StatusPill
import moe.mgt.traceveil.ui.components.TraceSegmentedControl
import moe.mgt.traceveil.ui.theme.LocalTraceExtra

/**
 * Embedded A-GNSS card (bottom of the overview). Mirrors DeviceAgnssCard in
 * ios/Traceveil/Views/DeviceHubView.swift:48-686:
 *
 *  - CASIC / L76K layout only while connected to a board without LC76G EPO;
 *  - LC76G Flash EPO layout for connected LC76G boards and every disconnected state;
 *  - one unified transfer progress panel (preparing / BLE upload / flash write / CASIC inject).
 */
@Composable
fun AgnssCard(
    container: AppContainer,
    modifier: Modifier = Modifier,
) {
    val ble = container.ble
    val haptics = LocalHapticFeedback.current
    val scope = rememberCoroutineScope()

    val phase by ble.phase.collectAsStateWithLifecycle()
    val hello by ble.helloInfo.collectAsStateWithLifecycle()
    val info by ble.agnssInfo.collectAsStateWithLifecycle()
    val transferPhase by ble.agnssTransferPhase.collectAsStateWithLifecycle()
    val bleAutoRenewing by ble.agnssAutoRenewing.collectAsStateWithLifecycle()
    val containerAutoRenewing by container.epoAutoRenewing.collectAsStateWithLifecycle()
    val statusNote by ble.agnssStatusNote.collectAsStateWithLifecycle()
    val autoRenew by ble.autoRenewAgnss.collectAsStateWithLifecycle()
    val cached by container.epoCache.cached.collectAsStateWithLifecycle()
    val profile by container.settings.epoProfile.collectAsStateWithLifecycle()

    var fetchingCache by remember { mutableStateOf(false) }
    var pushingEpo by remember { mutableStateOf(false) }
    var refreshingStatus by remember { mutableStateOf(false) }
    var message by remember { mutableStateOf<DashboardMessage?>(null) }

    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme

    val connected = phase.isConnected
    // `hello` keeps this reactive to capability updates (LC76G EPO vs L76K CASIC).
    val lc76gSupported = hello?.isLc76gEpoSupported == true
    val isConnectedCasicV1 = connected && !lc76gSupported
    val autoRenewing = bleAutoRenewing || containerAutoRenewing
    val isPushing = pushingEpo || autoRenewing || transferPhase.isActive
    val isBusy = fetchingCache || isPushing
    val currentInfo = info
    val cachedBundle = cached

    fun refreshStatus(userInitiated: Boolean) {
        if (refreshingStatus) return
        if (userInitiated) haptics.hapticLight()
        refreshingStatus = true
        scope.launch {
            try {
                val fresh = ble.getAgnssInfo()
                if (userInitiated) {
                    haptics.hapticSuccess()
                    message = agnssRefreshMessage(fresh)
                }
            } catch (ce: CancellationException) {
                throw ce
            } catch (e: Exception) {
                if (userInitiated) {
                    haptics.hapticError()
                    message =
                        DashboardMessage(
                            "查询设备星历状态失败: ${e.message?.takeIf { it.isNotBlank() } ?: "未知错误"}",
                            isError = true,
                        )
                }
            } finally {
                refreshingStatus = false
            }
        }
    }

    fun updateEpoCache() {
        if (fetchingCache || isBusy) return
        haptics.hapticLight()
        fetchingCache = true
        message = DashboardMessage("正在从 agnss.mgt.moe 下载星历包…")
        scope.launch {
            try {
                val outcome = container.refreshEpoCache(forceCheck = true)
                val result = epoCacheUpdateOutcome(outcome)
                when {
                    result.isError -> haptics.hapticError()
                    result.isSuccess -> haptics.hapticSuccess()
                }
                message = result
            } catch (ce: CancellationException) {
                throw ce
            } catch (e: Exception) {
                haptics.hapticError()
                message =
                    DashboardMessage(
                        "下载失败: ${e.message?.takeIf { it.isNotBlank() } ?: "未知错误"}",
                        isError = true,
                    )
            } finally {
                fetchingCache = false
            }
        }
    }

    fun pushEpoToDevice() {
        if (!connected || isBusy || cachedBundle == null) return
        val selected = profile
        haptics.hapticLight()
        pushingEpo = true
        message = null
        ble.setAgnssPreparing("正在准备 ${selected.title} 星历与参考时间/位置…")
        scope.launch {
            try {
                // Once the push starts it must not be torn down by leaving the overview sub-tab.
                val (_, settled) =
                    withContext(NonCancellable) {
                        container.prepareAndPushEpo(selected)
                    }
                val outcome = epoPushOutcome(settled)
                if (outcome.isError) haptics.hapticError() else haptics.hapticSuccess()
                message = outcome
            } catch (ce: CancellationException) {
                ble.clearAgnssTransferPhase()
                throw ce
            } catch (e: Exception) {
                ble.clearAgnssTransferPhase()
                haptics.hapticError()
                message =
                    DashboardMessage(
                        "推送失败: ${e.message?.takeIf { it.isNotBlank() } ?: "未知错误"}",
                        isError = true,
                    )
            } finally {
                pushingEpo = false
            }
        }
    }

    fun fetchAndPushCasic() {
        if (!connected || isBusy) return
        haptics.hapticLight()
        pushingEpo = true
        message = null
        ble.setAgnssPreparing("正在拉取 CASIC 实时星历与手机定位…")
        scope.launch {
            try {
                val (count, hadLocation) =
                    withContext(NonCancellable) {
                        container.fetchAndPushCasic()
                    }
                haptics.hapticSuccess()
                message = DashboardMessage(casicPushSuccessMessage(count, hadLocation))
            } catch (ce: CancellationException) {
                ble.clearAgnssTransferPhase()
                throw ce
            } catch (e: Exception) {
                ble.clearAgnssTransferPhase()
                haptics.hapticError()
                message =
                    DashboardMessage(
                        "CASIC 注入失败: ${e.message?.takeIf { it.isNotBlank() } ?: "未知错误"}",
                        isError = true,
                    )
            } finally {
                pushingEpo = false
            }
        }
    }

    // First connected render with no cached A-GNSS state: quietly ask the device (iOS onAppear / onChange(phase)).
    LaunchedEffect(connected, currentInfo == null) {
        if (connected && currentInfo == null) {
            refreshStatus(userInitiated = false)
        }
    }

    // Kick a stale offline EPO cache check when the card first appears (iOS onAppear refreshEpoCacheIfNeeded).
    LaunchedEffect(Unit) {
        ble.refreshEpoCacheIfNeeded()
    }

    // A connection phase change clears old feedback (iOS onChange(of: ble.phase)).
    LaunchedEffect(phase) {
        message = null
    }

    val cardPill: Pair<String, Color>? =
        when {
            transferPhase.isActive || autoRenewing -> {
                (if (autoRenewing) "自动续期中" else "推送中") to extra.indigo
            }

            isConnectedCasicV1 -> {
                val injecting =
                    currentInfo?.state == AgnssStateKind.INJECTING ||
                        currentInfo?.state == AgnssStateKind.UPLOADING
                (if (injecting) "注入中" else "实时按需") to (if (injecting) extra.indigo else extra.sky)
            }

            currentInfo != null -> {
                val status = currentInfo.validityStatus()
                agnssStatusPillText(currentInfo) to
                    when (status) {
                        AgnssValidityStatus.Injecting -> extra.indigo
                        AgnssValidityStatus.Failed, AgnssValidityStatus.Expired -> extra.rose
                        AgnssValidityStatus.Empty -> cs.onSurfaceVariant
                        is AgnssValidityStatus.PartialExpired, is AgnssValidityStatus.ExpiringSoon -> extra.amber
                        is AgnssValidityStatus.Valid, AgnssValidityStatus.VerifiedNoTimestamp -> extra.emerald
                    }
            }

            else -> {
                null
            }
        }

    SectionCard(
        modifier = modifier,
        contentPadding = PaddingValues(16.dp),
        containerColor = cs.surfaceContainerLow,
        borderColor = extra.indigo.copy(alpha = 0.24f),
    ) {
        Column(
            modifier = Modifier.fillMaxWidth(),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            // Header: glyph badge + title/subtitle + status pill
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    modifier =
                        Modifier
                            .size(36.dp)
                            .clip(RoundedCornerShape(12.dp))
                            .background(extra.indigo.copy(alpha = 0.14f)),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        Icons.Rounded.AutoAwesome,
                        contentDescription = null,
                        tint = extra.indigo,
                        modifier = Modifier.size(19.dp),
                    )
                }
                Spacer(Modifier.width(9.dp))
                Column(Modifier.weight(1f)) {
                    Text(
                        text = "A-GNSS 星历加速",
                        style =
                            MaterialTheme.typography.titleMedium.copy(
                                fontSize = 16.sp,
                                fontWeight = FontWeight.Bold,
                            ),
                        color = extra.indigo,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (connected) {
                        Spacer(Modifier.height(1.dp))
                        Text(
                            text = if (isConnectedCasicV1) "L76K · CASIC 实时星历" else "LC76G · Flash EPO 星历",
                            style = MaterialTheme.typography.labelSmall.copy(fontSize = 11.5.sp),
                            color = cs.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
                if (cardPill != null) {
                    Spacer(Modifier.width(8.dp))
                    StatusPill(
                        text = cardPill.first,
                        color = cardPill.second,
                        container = cardPill.second.copy(alpha = 0.14f),
                        maxLines = 1,
                    )
                }
            }

            // Single unified status area: progress panel while transferring, otherwise banner.
            when {
                transferPhase.isActive -> AgnssTransferProgressPanel(transferPhase)
                isConnectedCasicV1 -> CasicStatusBanner(info = currentInfo)
                connected && currentInfo != null -> AgnssValidityBanner(info = currentInfo)
            }

            if (isConnectedCasicV1) {
                // ----- CASIC / L76K (board v1) -----
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    FilledActionButton(
                        text = if (isPushing) "CASIC 星历注入中…" else "拉取并注入 CASIC 星历",
                        onClick = { fetchAndPushCasic() },
                        containerColor = extra.indigo,
                        contentColor = contentOnIndigo(),
                        icon = Icons.Rounded.Bolt,
                        enabled = connected && !isBusy,
                        loading = isPushing,
                        height = 48.dp,
                        modifier = Modifier.weight(1f),
                    )
                    SquareIconButton(
                        icon = Icons.Rounded.Refresh,
                        contentDescription = "查询设备星历状态",
                        onClick = { refreshStatus(userInitiated = true) },
                        enabled = connected && !isBusy && !refreshingStatus,
                        loading = refreshingStatus,
                        tint = cs.onSurface,
                        size = 48.dp,
                    )
                }
            } else {
                // ----- EPO / LC76G (or disconnected: controls disabled) -----
                // Auto-renew toggle
                Row(
                    modifier =
                        Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(14.dp))
                            .background(cs.onSurface.copy(alpha = 0.04f))
                            .padding(horizontal = 12.dp, vertical = 9.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(Modifier.weight(1f)) {
                        Text(
                            text = "自动续期星历",
                            style =
                                MaterialTheme.typography.titleSmall.copy(
                                    fontSize = 14.sp,
                                    fontWeight = FontWeight.Medium,
                                ),
                            color = cs.onSurface,
                            maxLines = 1,
                        )
                        Spacer(Modifier.height(2.dp))
                        Text(
                            text = "连上设备且任一星座剩余不足 24 小时、电量 ≥ 20% 时静默推送",
                            style =
                                MaterialTheme.typography.bodySmall.copy(
                                    fontSize = 11.5.sp,
                                    lineHeight = 15.5.sp,
                                ),
                            color = cs.onSurfaceVariant,
                        )
                    }
                    Spacer(Modifier.width(8.dp))
                    Switch(
                        checked = autoRenew,
                        onCheckedChange = { ble.setAutoRenewAgnss(it) },
                        colors =
                            SwitchDefaults.colors(
                                checkedThumbColor = contentOnIndigo(),
                                checkedTrackColor = extra.indigo,
                                checkedBorderColor = extra.indigo,
                                checkedIconColor = extra.indigo,
                            ),
                    )
                }

                // Local offline EPO cache row
                Row(
                    modifier =
                        Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(14.dp))
                            .background(cs.onSurface.copy(alpha = 0.04f))
                            .padding(11.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Box(
                        modifier =
                            Modifier
                                .size(34.dp)
                                .clip(RoundedCornerShape(11.dp))
                                .background((if (cachedBundle != null) extra.emerald else cs.onSurfaceVariant).copy(alpha = 0.12f)),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(
                            imageVector = if (cachedBundle != null) Icons.Rounded.CloudDone else Icons.Rounded.CloudOff,
                            contentDescription = null,
                            tint = if (cachedBundle != null) extra.emerald else cs.onSurfaceVariant,
                            modifier = Modifier.size(18.dp),
                        )
                    }
                    Spacer(Modifier.width(9.dp))
                    Column(Modifier.weight(1f)) {
                        if (cachedBundle != null) {
                            Text(
                                text = "离线星历已缓存 · ${Formatters.bytes(cachedBundle.data.size.toLong())}",
                                style = MaterialTheme.typography.labelMedium.copy(fontSize = 12.sp),
                                color = cs.onSurface,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Spacer(Modifier.height(2.dp))
                            Text(
                                text = epoCacheTimestampLine(cachedBundle),
                                style =
                                    MaterialTheme.typography.labelSmall.copy(
                                        fontSize = 10.5.sp,
                                        fontFeatureSettings = "tnum",
                                    ),
                                color = cs.onSurfaceVariant,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        } else {
                            Text(
                                text = "本机暂无离线星历缓存",
                                style = MaterialTheme.typography.labelMedium.copy(fontSize = 12.sp),
                                color = cs.onSurface,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Spacer(Modifier.height(2.dp))
                            Text(
                                text = "有网时自动或手动更新到本地，断网也能推给设备",
                                style =
                                    MaterialTheme.typography.labelSmall.copy(
                                        fontSize = 10.5.sp,
                                        lineHeight = 14.sp,
                                    ),
                                color = cs.onSurfaceVariant,
                            )
                        }
                    }
                    Spacer(Modifier.width(8.dp))
                    TintedOutlineButton(
                        text = if (fetchingCache) "更新中" else "更新星历",
                        onClick = { updateEpoCache() },
                        tint = cs.onSurface,
                        loading = fetchingCache,
                        enabled = !isBusy,
                        height = 34.dp,
                        fontSize = 11.sp,
                        shape = RoundedCornerShape(11.dp),
                        horizontalPadding = 9.dp,
                        containerAlpha = 0.05f,
                        borderAlpha = 0.22f,
                    )
                }

                // Push profile picker
                Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                    Text(
                        text = "推送周期",
                        style = MaterialTheme.typography.labelSmall.copy(fontSize = 11.sp),
                        color = cs.onSurfaceVariant,
                        modifier = Modifier.padding(horizontal = 2.dp),
                    )
                    TraceSegmentedControl(
                        options = EpoProfile.entries.map { it.title },
                        selectedIndex = profile.ordinal,
                        onSelect = { index ->
                            val next = EpoProfile.entries.getOrNull(index)
                            if (next != null && next != profile) {
                                haptics.hapticLight()
                                container.settings.setEpoProfile(next)
                            }
                        },
                        enabled = !isBusy,
                    )
                    Text(
                        text = profile.subtitle,
                        style =
                            MaterialTheme.typography.labelSmall.copy(
                                fontSize = 10.5.sp,
                                lineHeight = 15.sp,
                            ),
                        color = cs.onSurfaceVariant,
                        modifier = Modifier.padding(horizontal = 2.dp),
                    )
                }

                // Push + refresh row
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    FilledActionButton(
                        text =
                            when {
                                isPushing -> if (autoRenewing) "自动续期中…" else "星历推送中…"
                                else -> "推送星历到设备"
                            },
                        onClick = { pushEpoToDevice() },
                        containerColor = extra.indigo,
                        contentColor = contentOnIndigo(),
                        icon = Icons.Rounded.ArrowCircleUp,
                        enabled = connected && !isBusy && cachedBundle != null,
                        loading = isPushing,
                        height = 48.dp,
                        modifier = Modifier.weight(1f),
                    )
                    SquareIconButton(
                        icon = Icons.Rounded.Refresh,
                        contentDescription = "查询设备星历状态",
                        onClick = { refreshStatus(userInitiated = true) },
                        enabled = connected && !isBusy && !refreshingStatus,
                        loading = refreshingStatus,
                        tint = cs.onSurface,
                        size = 48.dp,
                    )
                }
            }

            // Footer feedback, hidden while the unified progress panel is active.
            val footerNote = message ?: statusNote?.takeIf { it.isNotBlank() }?.let { DashboardMessage(it) }
            if (!transferPhase.isActive && footerNote != null) {
                Text(
                    text = footerNote.text,
                    style = MaterialTheme.typography.bodySmall.copy(fontSize = 12.sp, lineHeight = 17.sp),
                    color =
                        when {
                            footerNote.isError -> extra.rose
                            footerNote.isSuccess -> extra.emerald
                            else -> cs.onSurfaceVariant
                        },
                )
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Unified transfer progress panel
// ---------------------------------------------------------------------------

@Composable
private fun AgnssTransferProgressPanel(phase: AgnssTransferPhase) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val indigo = extra.indigo
    val shape = RoundedCornerShape(14.dp)

    Column(
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(indigo.copy(alpha = 0.08f))
                .border(1.dp, indigo.copy(alpha = 0.24f), shape)
                .padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        when (phase) {
            AgnssTransferPhase.Idle -> {
                Unit
            }

            is AgnssTransferPhase.Preparing -> {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    CircularProgressIndicator(Modifier.size(16.dp), color = indigo, strokeWidth = 2.dp)
                    Text(
                        text = phase.note,
                        style =
                            MaterialTheme.typography.titleSmall.copy(
                                fontSize = 13.5.sp,
                                fontWeight = FontWeight.SemiBold,
                                lineHeight = 18.sp,
                            ),
                        color = cs.onSurface,
                        modifier = Modifier.weight(1f),
                    )
                }
                IndeterminateProgressBar(color = indigo)
            }

            is AgnssTransferPhase.UploadingBle -> {
                val frac =
                    if (phase.bytesTotal > 0) {
                        (phase.bytesDone.toDouble() / phase.bytesTotal.toDouble()).coerceIn(0.0, 1.0)
                    } else {
                        0.0
                    }
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        text = "阶段 1/2 · 蓝牙传输",
                        style =
                            MaterialTheme.typography.titleSmall.copy(
                                fontSize = 13.5.sp,
                                fontWeight = FontWeight.SemiBold,
                            ),
                        color = indigo,
                        modifier = Modifier.weight(1f),
                    )
                    Text(
                        text = Formatters.percent(frac),
                        style =
                            MaterialTheme.typography.labelMedium.copy(
                                fontWeight = FontWeight.Bold,
                                fontFeatureSettings = "tnum",
                            ),
                        color = indigo,
                    )
                }
                DeterminateProgressBar(fraction = frac.toFloat(), color = indigo)
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        text = "${Formatters.bytes(phase.bytesDone.toLong())} / ${Formatters.bytes(phase.bytesTotal.toLong())}",
                        style =
                            MaterialTheme.typography.labelSmall.copy(
                                fontSize = 10.5.sp,
                                fontFeatureSettings = "tnum",
                            ),
                        color = cs.onSurfaceVariant,
                        modifier = Modifier.weight(1f),
                    )
                    if (phase.bytesPerSec > 0) {
                        Text(
                            text = Formatters.speedRate(phase.bytesPerSec),
                            style =
                                MaterialTheme.typography.labelSmall.copy(
                                    fontSize = 10.5.sp,
                                    fontFeatureSettings = "tnum",
                                ),
                            color = cs.onSurfaceVariant,
                        )
                    }
                }
            }

            is AgnssTransferPhase.WritingFlash -> {
                val hasProgress = phase.totalRecords > 0 && phase.sentRecords > 0
                val frac =
                    if (hasProgress) {
                        (phase.sentRecords.toDouble() / phase.totalRecords.toDouble()).coerceIn(0.0, 1.0)
                    } else {
                        0.0
                    }
                StageHeaderRow(
                    title = "阶段 2/2 · 写入芯片 Flash",
                    hasProgress = hasProgress,
                    percentText = Formatters.percent(frac),
                    color = indigo,
                )
                if (hasProgress) {
                    DeterminateProgressBar(fraction = frac.toFloat(), color = indigo)
                } else {
                    IndeterminateProgressBar(color = indigo)
                }
                Text(
                    text =
                        if (hasProgress) {
                            "已写入 ${phase.sentRecords} / ${phase.totalRecords} 条星历记录"
                        } else {
                            "正在擦除旧星历并准备写入…"
                        },
                    style =
                        MaterialTheme.typography.labelSmall.copy(
                            fontSize = 10.5.sp,
                            fontFeatureSettings = "tnum",
                        ),
                    color = cs.onSurfaceVariant,
                )
            }

            is AgnssTransferPhase.InjectingCasic -> {
                val hasProgress = phase.totalRecords > 0 && phase.sentRecords > 0
                val frac =
                    if (hasProgress) {
                        (phase.sentRecords.toDouble() / phase.totalRecords.toDouble()).coerceIn(0.0, 1.0)
                    } else {
                        0.0
                    }
                StageHeaderRow(
                    title = "阶段 2/2 · 注入 L76K 模块",
                    hasProgress = hasProgress,
                    percentText = Formatters.percent(frac),
                    color = indigo,
                )
                if (hasProgress) {
                    DeterminateProgressBar(fraction = frac.toFloat(), color = indigo)
                } else {
                    IndeterminateProgressBar(color = indigo)
                }
                Text(
                    text =
                        if (hasProgress) {
                            "已发送 ${phase.sentRecords} / ${phase.totalRecords} 条 CASIC 报文"
                        } else {
                            "正在唤醒 L76K 并注入星历…"
                        },
                    style =
                        MaterialTheme.typography.labelSmall.copy(
                            fontSize = 10.5.sp,
                            fontFeatureSettings = "tnum",
                        ),
                    color = cs.onSurfaceVariant,
                )
            }
        }
    }
}

@Composable
private fun StageHeaderRow(
    title: String,
    hasProgress: Boolean,
    percentText: String,
    color: Color,
) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = title,
            style =
                MaterialTheme.typography.titleSmall.copy(
                    fontSize = 13.5.sp,
                    fontWeight = FontWeight.SemiBold,
                ),
            color = color,
            modifier = Modifier.weight(1f),
        )
        if (hasProgress) {
            Text(
                text = percentText,
                style =
                    MaterialTheme.typography.labelMedium.copy(
                        fontWeight = FontWeight.Bold,
                        fontFeatureSettings = "tnum",
                    ),
                color = color,
            )
        } else {
            CircularProgressIndicator(Modifier.size(14.dp), color = color, strokeWidth = 2.dp)
        }
    }
}

@Composable
private fun IndeterminateProgressBar(color: Color) {
    LinearProgressIndicator(
        modifier =
            Modifier
                .fillMaxWidth()
                .height(6.dp)
                .clip(CircleShape),
        color = color,
        trackColor = color.copy(alpha = 0.16f),
        strokeCap = StrokeCap.Round,
    )
}

@Composable
private fun DeterminateProgressBar(
    fraction: Float,
    color: Color,
) {
    LinearProgressIndicator(
        progress = { fraction.coerceIn(0f, 1f) },
        modifier =
            Modifier
                .fillMaxWidth()
                .height(6.dp)
                .clip(CircleShape),
        color = color,
        trackColor = color.copy(alpha = 0.16f),
        strokeCap = StrokeCap.Round,
    )
}

// ---------------------------------------------------------------------------
// CASIC status banner
// ---------------------------------------------------------------------------

@Composable
private fun CasicStatusBanner(info: AgnssInfo?) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val injecting = info?.state == AgnssStateKind.INJECTING || info?.state == AgnssStateKind.UPLOADING
    val accent = if (injecting) extra.indigo else extra.sky
    val shape = RoundedCornerShape(14.dp)

    Row(
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(accent.copy(alpha = 0.08f))
                .border(1.dp, accent.copy(alpha = 0.20f), shape)
                .padding(12.dp),
        verticalAlignment = Alignment.Top,
    ) {
        Box(Modifier.size(20.dp), contentAlignment = Alignment.Center) {
            if (injecting) {
                CircularProgressIndicator(Modifier.size(15.dp), color = accent, strokeWidth = 2.dp)
            } else {
                Icon(
                    Icons.Rounded.Sensors,
                    contentDescription = null,
                    tint = accent,
                    modifier = Modifier.size(18.dp),
                )
            }
        }
        Spacer(Modifier.width(7.dp))
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(
                text =
                    if (injecting && info.totalRecords > 0) {
                        "正在注入 L76K (${info.sentRecords}/${info.totalRecords})"
                    } else {
                        "V1 (L76K) 使用实时 CASIC 广播星历"
                    },
                style =
                    MaterialTheme.typography.titleSmall.copy(
                        fontSize = 13.5.sp,
                        fontWeight = FontWeight.SemiBold,
                    ),
                color = cs.onSurface,
            )
            Text(
                text = "写入模块 RAM（有效约 2–4 小时，不支持 Flash 持久存储或余量查询），出发前联网一键注入即可加速冷启动",
                style =
                    MaterialTheme.typography.bodySmall.copy(
                        fontSize = 11.5.sp,
                        lineHeight = 16.sp,
                    ),
                color = cs.onSurfaceVariant,
            )
        }
    }
}

// ---------------------------------------------------------------------------
// EPO validity banner + constellation badges
// ---------------------------------------------------------------------------

@Composable
private fun AgnssValidityBanner(info: AgnssInfo) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val status = info.validityStatus()
    val isEmpty = status == AgnssValidityStatus.Empty
    val accent =
        when (status) {
            is AgnssValidityStatus.Valid, AgnssValidityStatus.VerifiedNoTimestamp -> extra.emerald
            is AgnssValidityStatus.ExpiringSoon, is AgnssValidityStatus.PartialExpired -> extra.amber
            AgnssValidityStatus.Expired, AgnssValidityStatus.Failed -> extra.rose
            AgnssValidityStatus.Injecting -> extra.indigo
            AgnssValidityStatus.Empty -> cs.onSurfaceVariant
        }
    val shape = RoundedCornerShape(14.dp)

    Column(
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(accent.copy(alpha = if (isEmpty) 0.05f else 0.09f))
                .border(1.dp, accent.copy(alpha = if (isEmpty) 0.12f else 0.22f), shape)
                .padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Box(Modifier.size(22.dp), contentAlignment = Alignment.Center) {
                when (status) {
                    AgnssValidityStatus.Injecting -> {
                        CircularProgressIndicator(
                            Modifier.size(15.dp),
                            color = accent,
                            strokeWidth = 2.dp,
                        )
                    }

                    is AgnssValidityStatus.Valid, AgnssValidityStatus.VerifiedNoTimestamp -> {
                        Icon(
                            Icons.Rounded.Verified,
                            contentDescription = null,
                            tint = accent,
                            modifier = Modifier.size(19.dp),
                        )
                    }

                    is AgnssValidityStatus.ExpiringSoon, is AgnssValidityStatus.PartialExpired -> {
                        Icon(
                            Icons.Rounded.WarningAmber,
                            contentDescription = null,
                            tint = accent,
                            modifier = Modifier.size(19.dp),
                        )
                    }

                    AgnssValidityStatus.Expired, AgnssValidityStatus.Failed -> {
                        Icon(
                            Icons.Rounded.Warning,
                            contentDescription = null,
                            tint = accent,
                            modifier = Modifier.size(19.dp),
                        )
                    }

                    AgnssValidityStatus.Empty -> {
                        Icon(
                            Icons.Rounded.Bedtime,
                            contentDescription = null,
                            tint = accent,
                            modifier = Modifier.size(18.dp),
                        )
                    }
                }
            }
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(
                    text = info.headlineSummary(),
                    style =
                        MaterialTheme.typography.titleSmall.copy(
                            fontSize = 13.5.sp,
                            fontWeight = FontWeight.SemiBold,
                            lineHeight = 18.sp,
                        ),
                    color = if (isEmpty) cs.onSurfaceVariant else cs.onSurface,
                )
                info.sublineSummary()?.let { subline ->
                    Text(
                        text = subline,
                        style =
                            MaterialTheme.typography.bodySmall.copy(
                                fontSize = 11.5.sp,
                                lineHeight = 16.sp,
                            ),
                        color = cs.onSurfaceVariant,
                    )
                }
            }
        }

        if (info.hasVerifiedSets) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                info.constellationValidities().forEach { item ->
                    ConstellationBadge(item = item, modifier = Modifier.weight(1f))
                }
            }
        }
    }
}

@Composable
private fun ConstellationBadge(
    item: ConstellationValidity,
    modifier: Modifier = Modifier,
) {
    val extra = LocalTraceExtra.current
    val cs = MaterialTheme.colorScheme
    val baseColor =
        when (item.label) {
            "GPS" -> if (extra.isDark) Color(0xFF7FAEFF) else Color(0xFF2F6FE0)
            "BDS" -> if (extra.isDark) Color(0xFFFF7E93) else Color(0xFFD92D4D)
            "GAL" -> if (extra.isDark) Color(0xFFFFC14D) else Color(0xFFB86E00)
            else -> if (extra.isDark) Color(0xFF4FE0B0) else Color(0xFF0A8F6A)
        }
    val tint =
        when {
            item.isExpired -> extra.rose
            item.isExpiringSoon -> extra.amber
            item.sets <= 0 -> cs.onSurfaceVariant
            else -> baseColor
        }
    val valueColor =
        when {
            item.isExpired -> extra.rose
            item.sets <= 0 -> cs.onSurfaceVariant
            else -> cs.onSurface
        }
    val shape = RoundedCornerShape(10.dp)
    Column(
        modifier =
            modifier
                .clip(shape)
                .background(tint.copy(alpha = if (item.sets <= 0) 0.07f else 0.12f))
                .padding(horizontal = 2.dp, vertical = 6.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Text(
            text = item.label,
            style =
                MaterialTheme.typography.labelSmall.copy(
                    fontSize = 10.sp,
                    fontWeight = FontWeight.Bold,
                    letterSpacing = 0.3.sp,
                ),
            color = tint,
            maxLines = 1,
        )
        Text(
            text = item.displayText,
            style =
                MaterialTheme.typography.labelSmall.copy(
                    fontSize = 10.sp,
                    fontWeight = FontWeight.Medium,
                    fontFeatureSettings = "tnum",
                ),
            color = valueColor,
            maxLines = 1,
            softWrap = false,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
