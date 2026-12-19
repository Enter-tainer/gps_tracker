package moe.mgt.traceveil.ui.device

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Bluetooth
import androidx.compose.material.icons.rounded.BluetoothSearching
import androidx.compose.material.icons.rounded.Bolt
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.LinkOff
import androidx.compose.material.icons.rounded.Radar
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.SettingsBluetooth
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import moe.mgt.traceveil.core.ble.BleManager
import moe.mgt.traceveil.core.ble.ConnectionPhase
import moe.mgt.traceveil.core.ble.DiscoveredTracker
import moe.mgt.traceveil.ui.components.BannerMessage
import moe.mgt.traceveil.ui.components.DotPill
import moe.mgt.traceveil.ui.components.OutlineActionButton
import moe.mgt.traceveil.ui.components.PrimaryActionButton
import moe.mgt.traceveil.ui.components.SectionCard
import moe.mgt.traceveil.ui.components.StatusPill
import moe.mgt.traceveil.ui.components.traceColors

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun DevicePickerSheet(
    ble: BleManager,
    onDismiss: () -> Unit,
    onShowLogs: (() -> Unit)? = null,
) {
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = false)
    val scope = rememberCoroutineScope()
    val phase by ble.phase.collectAsStateWithLifecycle()
    val isScanning by ble.isScanning.collectAsStateWithLifecycle()
    val devices by ble.discoveredDevices.collectAsStateWithLifecycle()
    val autoReconnect by ble.autoReconnect.collectAsStateWithLifecycle()
    val logs by ble.logs.collectAsStateWithLifecycle()
    var waited by remember { mutableStateOf(false) }

    LaunchedEffect(Unit) {
        ble.startScanning()
        delay(1800)
        waited = true
    }
    DisposableEffect(Unit) { onDispose { ble.stopScanning() } }
    // A sheet opened while the tracker is ALREADY connected must stay open (the user may want to
    // inspect the connection, read logs or disconnect). Only an actual edge into Connected while
    // the sheet is open — e.g. the user just picked a nearby tracker or tapped reconnect — closes it.
    var previousPhase by remember { mutableStateOf<ConnectionPhase?>(null) }
    LaunchedEffect(phase) {
        val previous = previousPhase
        previousPhase = phase
        if (shouldDismissPickerOnConnect(previous, phase)) {
            delay(350)
            onDismiss()
        }
    }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = MaterialTheme.colorScheme.surface,
        tonalElevation = 0.dp,
        dragHandle = {
            Box(Modifier.padding(top = 10.dp, bottom = 6.dp).size(width = 38.dp, height = 4.dp).clip(CircleShape).background(MaterialTheme.colorScheme.outlineVariant))
        },
    ) {
        val extra = traceColors()
        val cs = MaterialTheme.colorScheme
        Column(Modifier.fillMaxWidth().navigationBarsPadding().padding(horizontal = 18.dp).padding(bottom = 14.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(
                    Modifier.size(44.dp).clip(RoundedCornerShape(15.dp)).background(Brush.linearGradient(listOf(extra.emerald, extra.sky))),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(Icons.Rounded.BluetoothSearching, contentDescription = null, tint = Color.White, modifier = Modifier.size(24.dp))
                }
                Spacer(Modifier.width(12.dp))
                Column(Modifier.weight(1f)) {
                    Text("连接追踪器", style = MaterialTheme.typography.titleLarge.copy(fontWeight = FontWeight.Bold))
                    Text(
                        when (val p = phase) {
                            is ConnectionPhase.Connected -> "已连接 ${p.name}"
                            is ConnectionPhase.Connecting -> "正在连接 ${p.name}…"
                            is ConnectionPhase.Handshaking -> "正在握手 ${p.name}…"
                            ConnectionPhase.Scanning -> "正在搜索附近的低功耗蓝牙设备"
                            ConnectionPhase.Disconnected -> "附近设备 · BLE 直连"
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = cs.onSurfaceVariant,
                    )
                }
                IconButton(onClick = onDismiss) { Icon(Icons.Rounded.Close, contentDescription = "关闭") }
            }

            Spacer(Modifier.height(12.dp))

            if (phase is ConnectionPhase.Connected) {
                SectionCard(
                    contentPadding = PaddingValues(16.dp),
                    containerColor = extra.emeraldSoft.copy(alpha = 0.55f),
                    borderColor = extra.emerald.copy(alpha = 0.28f),
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Box(Modifier.size(40.dp).clip(CircleShape).background(extra.emerald.copy(alpha = 0.16f)), contentAlignment = Alignment.Center) {
                            Icon(Icons.Rounded.Bluetooth, contentDescription = null, tint = extra.emerald)
                        }
                        Spacer(Modifier.width(10.dp))
                        Column(Modifier.weight(1f)) {
                            Text((phase as ConnectionPhase.Connected).name, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                            Text("Mux v2 · 安全直连 · 无需网络", style = MaterialTheme.typography.bodySmall, color = cs.onSurfaceVariant)
                        }
                        OutlineActionButton("断开", onClick = { ble.disconnect() }, icon = Icons.Rounded.LinkOff, contentColor = extra.rose, height = 40)
                    }
                }
                Spacer(Modifier.height(10.dp))
            }

            // Remembered device quick reconnect
            val remembered = ble.lastDeviceName
            if (ble.hasRememberedDevice && !phase.isConnected) {
                SectionCard(
                    contentPadding = PaddingValues(14.dp),
                    onClick = {
                        if (phase !is ConnectionPhase.Connecting && phase !is ConnectionPhase.Handshaking) ble.reconnectLastDevice()
                    },
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Box(Modifier.size(40.dp).clip(CircleShape).background(extra.sky.copy(alpha = 0.12f)), contentAlignment = Alignment.Center) {
                            Icon(Icons.Rounded.Bolt, contentDescription = null, tint = extra.sky)
                        }
                        Spacer(Modifier.width(10.dp))
                        Column(Modifier.weight(1f)) {
                            Text(remembered ?: "上次连接的追踪器", style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
                            Text("已记住 · 点按立即重连", style = MaterialTheme.typography.bodySmall, color = cs.onSurfaceVariant)
                        }
                        Icon(Icons.Rounded.Refresh, contentDescription = null, tint = extra.sky, modifier = Modifier.size(20.dp))
                    }
                }
                Spacer(Modifier.height(10.dp))
            }

            SectionCard(contentPadding = PaddingValues(horizontal = 14.dp, vertical = 10.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Icon(Icons.Rounded.SettingsBluetooth, contentDescription = null, tint = extra.indigo, modifier = Modifier.size(20.dp))
                    Spacer(Modifier.width(9.dp))
                    Column(Modifier.weight(1f)) {
                        Text("自动重连", style = MaterialTheme.typography.titleSmall)
                        Text("蓝牙恢复后自动连接上次设备", style = MaterialTheme.typography.bodySmall, color = cs.onSurfaceVariant)
                    }
                    Switch(
                        checked = autoReconnect,
                        onCheckedChange = { ble.setAutoReconnect(it) },
                        colors = SwitchDefaults.colors(checkedTrackColor = extra.emerald, checkedThumbColor = Color.White),
                    )
                }
            }

            Spacer(Modifier.height(14.dp))
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("附近设备", style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.Bold, modifier = Modifier.weight(1f))
                if (devices.isNotEmpty()) {
                    Text("${devices.size} 台", style = MaterialTheme.typography.labelMedium, color = cs.onSurfaceVariant)
                }
                Spacer(Modifier.width(8.dp))
                Surface(
                    onClick = { ble.startScanning() },
                    shape = CircleShape,
                    color = extra.sky.copy(alpha = 0.12f),
                ) {
                    Row(Modifier.padding(horizontal = 10.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                        Icon(Icons.Rounded.Radar, contentDescription = null, tint = extra.sky, modifier = Modifier.size(15.dp))
                        Spacer(Modifier.width(4.dp))
                        Text(if (isScanning) "扫描中" else "重新扫描", style = MaterialTheme.typography.labelMedium, color = extra.sky)
                    }
                }
            }
            Spacer(Modifier.height(8.dp))

        val connecting = phase is ConnectionPhase.Connecting || phase is ConnectionPhase.Handshaking
        if (connecting) {
            val name = when (phase) {
                is ConnectionPhase.Connecting -> (phase as ConnectionPhase.Connecting).name
                is ConnectionPhase.Handshaking -> (phase as ConnectionPhase.Handshaking).name
                else -> ""
            }
            BannerMessage("正在建立安全连接：$name…", isSuccess = false)
            Spacer(Modifier.height(10.dp))
        }

        if (devices.isEmpty()) {
            Box(
                Modifier
                    .fillMaxWidth()
                    .heightIn(min = 190.dp)
                    .padding(vertical = 12.dp),
                contentAlignment = Alignment.Center,
            ) {
                val transition = rememberInfiniteTransition(label = "radar")
                val pulse by transition.animateFloat(
                    initialValue = 0.86f, targetValue = 1.12f,
                    animationSpec = infiniteRepeatable(tween(1300), RepeatMode.Reverse), label = "pulse",
                )
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Box(contentAlignment = Alignment.Center) {
                        Box(
                            Modifier
                                .size(96.dp)
                                .border(1.dp, extra.sky.copy(alpha = 0.22f), CircleShape)
                                .clip(CircleShape)
                                .background(extra.sky.copy(alpha = 0.06f)),
                        )
                        Box(
                            Modifier
                                .size((76 * pulse).dp)
                                .clip(CircleShape)
                                .background(extra.sky.copy(alpha = 0.15f)),
                        )
                        Icon(Icons.Rounded.Radar, contentDescription = null, tint = extra.sky, modifier = Modifier.size(36.dp))
                    }
                    Spacer(Modifier.height(14.dp))
                    Text(if (waited) "没有发现 MGT 追踪器" else "正在搜索附近的追踪器…", style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
                    Spacer(Modifier.height(4.dp))
                    Text(
                        "请确认追踪器已开机并靠近手机。\n设备名称通常以 MGT 或 Traceveil 开头。",
                        style = MaterialTheme.typography.bodySmall,
                        color = cs.onSurfaceVariant,
                        textAlign = androidx.compose.ui.text.style.TextAlign.Center,
                    )
                }
            }
        } else {
            LazyColumn(
                modifier = Modifier.fillMaxWidth().heightIn(max = 360.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
                contentPadding = PaddingValues(bottom = 6.dp),
            ) {
                items(devices, key = { it.id }) { tracker ->
                    DeviceRow(
                        tracker = tracker,
                        enabled = !connecting,
                        onConnect = {
                            scope.launch {
                                ble.connect(tracker)
                            }
                        },
                    )
                }
            }
        }

        val lastLog = logs.lastOrNull()?.message
        if (lastLog != null) {
            Spacer(Modifier.height(4.dp))
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Text(
                    lastLog,
                    style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace, fontSize = 10.sp),
                    color = cs.onSurfaceVariant.copy(alpha = 0.8f),
                    maxLines = 1,
                    modifier = Modifier.weight(1f),
                )
                if (onShowLogs != null) {
                    Text(
                        "查看日志",
                        style = MaterialTheme.typography.labelSmall,
                        color = extra.sky,
                        modifier = Modifier.clickable { onDismiss(); onShowLogs() }.padding(4.dp),
                    )
                }
            }
        }
        }
    }
}

/**
 * True only when [current] is the first Connected observation after a non-connected phase.
 * A null [previous] is the sheet's initial observation, so opening the picker while already
 * connected returns false and keeps the sheet on screen.
 */
internal fun shouldDismissPickerOnConnect(previous: ConnectionPhase?, current: ConnectionPhase): Boolean =
    current is ConnectionPhase.Connected && previous != null && previous !is ConnectionPhase.Connected

@Composable
private fun DeviceRow(
    tracker: DiscoveredTracker,
    enabled: Boolean,
    onConnect: () -> Unit,
) {
    val extra = traceColors()
    val cs = MaterialTheme.colorScheme
    val hardwareTag = when {
        tracker.name.contains("V2-") || tracker.name.contains("V2 ") -> "V2"
        tracker.name.contains("V1-") || tracker.name.contains("V1 ") -> "V1"
        else -> null
    }
    SectionCard(
        contentPadding = PaddingValues(horizontal = 13.dp, vertical = 11.dp),
        onClick = if (enabled) onConnect else null,
        containerColor = cs.surfaceContainerLow,
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Box(
                Modifier.size(42.dp).clip(RoundedCornerShape(14.dp)).background(extra.sky.copy(alpha = 0.12f)),
                contentAlignment = Alignment.Center,
            ) {
                Icon(Icons.Rounded.Bluetooth, contentDescription = null, tint = extra.sky, modifier = Modifier.size(21.dp))
            }
            Spacer(Modifier.width(10.dp))
            Column(Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                    Text(
                        tracker.name,
                        style = MaterialTheme.typography.titleSmall.copy(fontFamily = FontFamily.Monospace),
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    if (hardwareTag != null) StatusPill(hardwareTag, extra.sky, container = extra.sky.copy(alpha = 0.12f))
                }
                Spacer(Modifier.height(3.dp))
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    if (tracker.isMgtTracker) DotPill("MGT Tracker", extra.emerald, container = extra.emerald.copy(alpha = 0.11f))
                    Text(
                        if (tracker.hasRealName) tracker.id else "未广播名称",
                        style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace, fontSize = 10.sp),
                        color = cs.onSurfaceVariant.copy(alpha = 0.8f),
                        maxLines = 1,
                    )
                }
            }
            Spacer(Modifier.width(8.dp))
            Column(horizontalAlignment = Alignment.End) {
                RssiBars(rssi = tracker.rssi)
                Text("${tracker.rssi} dBm", style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace), color = cs.onSurfaceVariant)
                Spacer(Modifier.height(4.dp))
                Surface(shape = CircleShape, color = if (enabled) extra.emerald else cs.outlineVariant) {
                    Text(
                        "连接",
                        style = MaterialTheme.typography.labelSmall,
                        color = if (enabled) Color(0xFF052D22) else cs.onSurfaceVariant,
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 5.dp),
                    )
                }
            }
        }
    }
}

@Composable
private fun RssiBars(rssi: Int) {
    val extra = traceColors()
    val cs = MaterialTheme.colorScheme
    val level = when {
        rssi >= -60 -> 4
        rssi >= -72 -> 3
        rssi >= -84 -> 2
        else -> 1
    }
    val color = when (level) { 4 -> extra.emerald; 3 -> extra.sky; else -> extra.amber }
    Row(verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(2.dp)) {
        for (i in 1..4) {
            Box(
                Modifier
                    .width(4.dp)
                    .height((4 + i * 3).dp)
                    .clip(RoundedCornerShape(2.dp))
                    .background(if (i <= level) color else cs.outlineVariant.copy(alpha = 0.5f)),
            )
        }
    }
}
