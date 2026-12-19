package moe.mgt.traceveil.ui.device

import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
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
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Bluetooth
import androidx.compose.material.icons.rounded.BluetoothDisabled
import androidx.compose.material.icons.rounded.BluetoothSearching
import androidx.compose.material.icons.rounded.Bolt
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.LinkOff
import androidx.compose.material.icons.rounded.Radar
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.SettingsBluetooth
import androidx.compose.material.icons.rounded.Visibility
import androidx.compose.material.icons.rounded.VisibilityOff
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
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import moe.mgt.traceveil.core.ble.BleManager
import moe.mgt.traceveil.core.ble.ConnectionPhase
import moe.mgt.traceveil.core.ble.DiscoveredTracker
import moe.mgt.traceveil.ui.AppSettings
import moe.mgt.traceveil.ui.components.BannerMessage
import moe.mgt.traceveil.ui.components.DotPill
import moe.mgt.traceveil.ui.components.OutlineActionButton
import moe.mgt.traceveil.ui.components.SectionCard
import moe.mgt.traceveil.ui.components.StatusPill
import moe.mgt.traceveil.ui.components.traceColors

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun DevicePickerSheet(
    ble: BleManager,
    onDismiss: () -> Unit,
    onShowLogs: (() -> Unit)? = null,
    settings: AppSettings? = null,
) {
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = false)
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val haptics = LocalHapticFeedback.current
    val resolvedSettings = settings ?: remember(context) { AppSettings(context.applicationContext) }
    val phase by ble.phase.collectAsStateWithLifecycle()
    val isScanning by ble.isScanning.collectAsStateWithLifecycle()
    val devices by ble.discoveredDevices.collectAsStateWithLifecycle()
    val autoReconnect by ble.autoReconnect.collectAsStateWithLifecycle()
    val showAllNus by resolvedSettings.showAllNusDevices.collectAsStateWithLifecycle()
    val logs by ble.logs.collectAsStateWithLifecycle()

    var waited by remember { mutableStateOf(false) }
    var scanRequest by remember { mutableIntStateOf(0) }
    var bluetoothEnabled by remember { mutableStateOf(readBluetoothEnabled(context)) }

    val visibleDevices = remember(devices, showAllNus) { visiblePickerDevices(devices, showAllNus) }
    val hiddenOtherCount = remember(devices) { hiddenNonMgtCount(devices) }

    // Lifecycle-aware Bluetooth on/off gate: listen to adapter state broadcasts while STARTED
    // (re-reading the adapter on ON_START so changes made while backgrounded are picked up).
    DisposableEffect(lifecycleOwner, context) {
        val receiver =
            object : BroadcastReceiver() {
                override fun onReceive(
                    ctx: Context?,
                    intent: Intent?,
                ) {
                    if (intent?.action == BluetoothAdapter.ACTION_STATE_CHANGED) {
                        val state = intent.getIntExtra(BluetoothAdapter.EXTRA_STATE, BluetoothAdapter.ERROR)
                        bluetoothEnabled = bluetoothEnabledFromState(state)
                    }
                }
            }
        val filter = IntentFilter(BluetoothAdapter.ACTION_STATE_CHANGED)
        var registered = false

        fun register() {
            if (registered) return
            try {
                ContextCompat.registerReceiver(context, receiver, filter, ContextCompat.RECEIVER_EXPORTED)
                registered = true
            } catch (_: Exception) {
                registered = false
            }
        }

        fun unregister() {
            if (!registered) return
            try {
                context.unregisterReceiver(receiver)
            } catch (_: Exception) {
                // Already unregistered.
            }
            registered = false
        }
        val observer =
            LifecycleEventObserver { _, event ->
                when (event) {
                    Lifecycle.Event.ON_START -> {
                        bluetoothEnabled = readBluetoothEnabled(context)
                        register()
                    }

                    Lifecycle.Event.ON_STOP -> {
                        unregister()
                    }

                    else -> {
                        Unit
                    }
                }
            }
        lifecycleOwner.lifecycle.addObserver(observer)
        if (lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)) {
            bluetoothEnabled = readBluetoothEnabled(context)
            register()
        }
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(observer)
            unregister()
        }
    }

    // Start / restart scanning whenever Bluetooth is usable and on every manual rescan. Turning
    // Bluetooth off stops the scan and hides the "not found" state; turning it back on restarts
    // the scan and the 1.8 s "not found" timer automatically.
    LaunchedEffect(bluetoothEnabled, scanRequest) {
        if (!bluetoothEnabled) {
            waited = false
            ble.stopScanning()
            return@LaunchedEffect
        }
        waited = false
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
            Box(
                Modifier
                    .padding(top = 10.dp, bottom = 6.dp)
                    .size(width = 38.dp, height = 4.dp)
                    .clip(CircleShape)
                    .background(MaterialTheme.colorScheme.outlineVariant),
            )
        },
    ) {
        val extra = traceColors()
        val cs = MaterialTheme.colorScheme
        Column(
            Modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 18.dp)
                .padding(bottom = 14.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(
                    Modifier
                        .size(44.dp)
                        .clip(RoundedCornerShape(15.dp))
                        .background(
                            if (bluetoothEnabled) {
                                Brush.linearGradient(listOf(extra.emerald, extra.sky))
                            } else {
                                Brush.linearGradient(
                                    listOf(
                                        cs.onSurfaceVariant.copy(alpha = 0.55f),
                                        cs.outline.copy(alpha = 0.55f),
                                    ),
                                )
                            },
                        ),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        imageVector = if (bluetoothEnabled) Icons.Rounded.BluetoothSearching else Icons.Rounded.BluetoothDisabled,
                        contentDescription = null,
                        tint = if (bluetoothEnabled) Color.White else cs.surface,
                        modifier = Modifier.size(24.dp),
                    )
                }
                Spacer(Modifier.width(12.dp))
                Column(Modifier.weight(1f)) {
                    Text("连接追踪器", style = MaterialTheme.typography.titleLarge.copy(fontWeight = FontWeight.Bold))
                    Text(
                        when {
                            !bluetoothEnabled -> {
                                "系统蓝牙已关闭，请先打开蓝牙"
                            }

                            else -> {
                                when (val p = phase) {
                                    is ConnectionPhase.Connected -> "已连接 ${p.name}"
                                    is ConnectionPhase.Connecting -> "正在连接 ${p.name}…"
                                    is ConnectionPhase.Handshaking -> "正在握手 ${p.name}…"
                                    ConnectionPhase.Scanning -> "正在搜索附近的低功耗蓝牙设备"
                                    ConnectionPhase.Disconnected -> "附近设备 · BLE 直连"
                                }
                            }
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = if (bluetoothEnabled) cs.onSurfaceVariant else extra.amber,
                    )
                }
                IconButton(onClick = onDismiss) { Icon(Icons.Rounded.Close, contentDescription = "关闭") }
            }

            Spacer(Modifier.height(12.dp))

            if (bluetoothEnabled && phase is ConnectionPhase.Connected) {
                SectionCard(
                    contentPadding = PaddingValues(16.dp),
                    containerColor = extra.emeraldSoft.copy(alpha = 0.55f),
                    borderColor = extra.emerald.copy(alpha = 0.28f),
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Box(
                            Modifier.size(40.dp).clip(CircleShape).background(extra.emerald.copy(alpha = 0.16f)),
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(Icons.Rounded.Bluetooth, contentDescription = null, tint = extra.emerald)
                        }
                        Spacer(Modifier.width(10.dp))
                        Column(Modifier.weight(1f)) {
                            Text(
                                (phase as ConnectionPhase.Connected).name,
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Text("Mux v2 · 安全直连 · 无需网络", style = MaterialTheme.typography.bodySmall, color = cs.onSurfaceVariant)
                        }
                        OutlineActionButton(
                            "断开",
                            onClick = { ble.disconnect() },
                            icon = Icons.Rounded.LinkOff,
                            contentColor = extra.rose,
                            height = 40,
                        )
                    }
                }
                Spacer(Modifier.height(10.dp))
            }

            // Remembered device quick reconnect
            val remembered = ble.lastDeviceName
            if (ble.hasRememberedDevice && phase !is ConnectionPhase.Connected) {
                SectionCard(
                    contentPadding = PaddingValues(14.dp),
                    onClick = {
                        if (bluetoothEnabled && phase !is ConnectionPhase.Connecting && phase !is ConnectionPhase.Handshaking) {
                            ble.reconnectLastDevice()
                        }
                    },
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Box(
                            Modifier.size(40.dp).clip(CircleShape).background(extra.sky.copy(alpha = 0.12f)),
                            contentAlignment = Alignment.Center,
                        ) {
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

            Spacer(Modifier.height(8.dp))
            // Device filter: MGT trackers first (default), opt-in to every other NUS peripheral.
            SectionCard(contentPadding = PaddingValues(horizontal = 14.dp, vertical = 10.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Icon(
                        imageVector = if (showAllNus) Icons.Rounded.Visibility else Icons.Rounded.VisibilityOff,
                        contentDescription = null,
                        tint = extra.indigo,
                        modifier = Modifier.size(20.dp),
                    )
                    Spacer(Modifier.width(9.dp))
                    Column(Modifier.weight(1f)) {
                        Text("显示其他 NUS 设备", style = MaterialTheme.typography.titleSmall)
                        Text(
                            pickerNusFilterSubtitle(showAllNus = showAllNus, hiddenCount = hiddenOtherCount),
                            style = MaterialTheme.typography.bodySmall,
                            color = cs.onSurfaceVariant,
                        )
                    }
                    Switch(
                        checked = showAllNus,
                        onCheckedChange = { checked ->
                            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            resolvedSettings.setShowAllNusDevices(checked)
                        },
                        colors = SwitchDefaults.colors(checkedTrackColor = extra.indigo, checkedThumbColor = Color.White),
                    )
                }
            }

            Spacer(Modifier.height(14.dp))
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    text = if (showAllNus) "附近设备 (全部 NUS)" else "附近 MGT 设备",
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.Bold,
                    modifier = Modifier.weight(1f),
                )
                if (bluetoothEnabled && visibleDevices.isNotEmpty()) {
                    Text("${visibleDevices.size} 台", style = MaterialTheme.typography.labelMedium, color = cs.onSurfaceVariant)
                }
                Spacer(Modifier.width(8.dp))
                Surface(
                    onClick = {
                        if (bluetoothEnabled) {
                            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            scanRequest++
                        }
                    },
                    enabled = bluetoothEnabled,
                    shape = CircleShape,
                    color = if (bluetoothEnabled) extra.sky.copy(alpha = 0.12f) else cs.onSurface.copy(alpha = 0.05f),
                ) {
                    Row(Modifier.padding(horizontal = 10.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                        Icon(
                            Icons.Rounded.Radar,
                            contentDescription = null,
                            tint = if (bluetoothEnabled) extra.sky else cs.onSurfaceVariant.copy(alpha = 0.45f),
                            modifier = Modifier.size(15.dp),
                        )
                        Spacer(Modifier.width(4.dp))
                        Text(
                            if (isScanning && bluetoothEnabled) "扫描中" else "重新扫描",
                            style = MaterialTheme.typography.labelMedium,
                            color = if (bluetoothEnabled) extra.sky else cs.onSurfaceVariant.copy(alpha = 0.45f),
                        )
                    }
                }
            }
            Spacer(Modifier.height(8.dp))

            val connecting = bluetoothEnabled && (phase is ConnectionPhase.Connecting || phase is ConnectionPhase.Handshaking)
            if (connecting) {
                val name =
                    when (phase) {
                        is ConnectionPhase.Connecting -> (phase as ConnectionPhase.Connecting).name
                        is ConnectionPhase.Handshaking -> (phase as ConnectionPhase.Handshaking).name
                        else -> ""
                    }
                BannerMessage("正在建立安全连接：$name…", isSuccess = false)
                Spacer(Modifier.height(10.dp))
            }

            when {
                !bluetoothEnabled -> {
                    BluetoothOffNotice(Modifier.fillMaxWidth())
                }

                visibleDevices.isEmpty() -> {
                    val emptyTitle =
                        when {
                            !waited -> "正在搜索附近的追踪器…"
                            showAllNus -> "未发现附近的 NUS 设备"
                            else -> "没有发现 MGT 追踪器"
                        }
                    val emptyHint =
                        when {
                            waited && showAllNus -> "请确认追踪器已开机并靠近手机。\n也可以关闭「显示其他 NUS 设备」只看 MGT 追踪器。"
                            waited && hiddenOtherCount > 0 -> "已发现 $hiddenOtherCount 台其他 NUS 蓝牙设备。\n可打开上方「显示其他 NUS 设备」查看并连接。"
                            else -> "请确认追踪器已开机并靠近手机。\n设备名称通常以 MGT 或 Traceveil 开头。"
                        }
                    Box(
                        Modifier
                            .fillMaxWidth()
                            .heightIn(min = 190.dp)
                            .padding(vertical = 12.dp),
                        contentAlignment = Alignment.Center,
                    ) {
                        val transition = rememberInfiniteTransition(label = "radar")
                        val pulse by transition.animateFloat(
                            initialValue = 0.86f,
                            targetValue = 1.12f,
                            animationSpec = infiniteRepeatable(tween(1300), RepeatMode.Reverse),
                            label = "pulse",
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
                            Text(
                                emptyTitle,
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.SemiBold,
                                textAlign = TextAlign.Center,
                            )
                            Spacer(Modifier.height(4.dp))
                            Text(
                                emptyHint,
                                style = MaterialTheme.typography.bodySmall,
                                color = cs.onSurfaceVariant,
                                textAlign = TextAlign.Center,
                            )
                        }
                    }
                }

                else -> {
                    Column(
                        modifier = Modifier.fillMaxWidth(),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        visibleDevices.forEach { tracker ->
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
                            modifier =
                                Modifier
                                    .clickable {
                                        onDismiss()
                                        onShowLogs()
                                    }.padding(4.dp),
                        )
                    }
                }
            }
        }
    }
}

/** Only MGT trackers by default; the persisted "show all NUS" preference reveals the rest. */
internal fun visiblePickerDevices(
    devices: List<DiscoveredTracker>,
    showAllNus: Boolean,
): List<DiscoveredTracker> = if (showAllNus) devices else devices.filter { it.isMgtTracker }

internal fun hiddenNonMgtCount(devices: List<DiscoveredTracker>): Int = devices.count { !it.isMgtTracker }

/** Subtitle for the "显示其他 NUS 设备" switch: makes the hidden count explicit. */
internal fun pickerNusFilterSubtitle(
    showAllNus: Boolean,
    hiddenCount: Int,
): String =
    when {
        showAllNus && hiddenCount > 0 -> "正在显示全部 NUS 设备（含 $hiddenCount 台非 MGT）"
        showAllNus -> "正在显示全部 NUS 设备"
        hiddenCount > 0 -> "已隐藏 $hiddenCount 台非 MGT / 未命名设备"
        else -> "未发现其他 NUS 设备"
    }

/**
 * Current adapter on/off state without throwing when the BLE permission is missing
 * (API 31+ `BluetoothAdapter.isEnabled` needs BLUETOOTH_CONNECT) or there is no adapter.
 */
internal fun readBluetoothEnabled(context: Context): Boolean =
    try {
        val manager = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
        manager?.adapter?.isEnabled == true
    } catch (_: SecurityException) {
        false
    } catch (_: Exception) {
        false
    }

/** Maps a BluetoothAdapter ACTION_STATE_CHANGED `EXTRA_STATE` value to "usable for scanning". */
internal fun bluetoothEnabledFromState(state: Int): Boolean = state == BluetoothAdapter.STATE_ON

/**
 * True only when [current] is the first Connected observation after a non-connected phase.
 * A null [previous] is the sheet's initial observation, so opening the picker while already
 * connected returns false and keeps the sheet on screen.
 */
internal fun shouldDismissPickerOnConnect(
    previous: ConnectionPhase?,
    current: ConnectionPhase,
): Boolean = current is ConnectionPhase.Connected && previous != null && previous !is ConnectionPhase.Connected

@Composable
private fun BluetoothOffNotice(modifier: Modifier = Modifier) {
    val extra = traceColors()
    val cs = MaterialTheme.colorScheme
    Box(
        modifier = modifier.heightIn(min = 190.dp).padding(vertical = 12.dp),
        contentAlignment = Alignment.Center,
    ) {
        Column(horizontalAlignment = Alignment.CenterHorizontally, modifier = Modifier.padding(horizontal = 8.dp)) {
            Box(contentAlignment = Alignment.Center) {
                Box(
                    Modifier
                        .size(88.dp)
                        .clip(CircleShape)
                        .background(extra.amber.copy(alpha = 0.10f))
                        .border(1.dp, extra.amber.copy(alpha = 0.24f), CircleShape),
                )
                Icon(
                    Icons.Rounded.BluetoothDisabled,
                    contentDescription = null,
                    tint = extra.amber,
                    modifier = Modifier.size(38.dp),
                )
            }
            Spacer(Modifier.height(14.dp))
            Text(
                "系统蓝牙已关闭，请先打开蓝牙",
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                textAlign = TextAlign.Center,
            )
            Spacer(Modifier.height(4.dp))
            Text(
                "请从系统快捷设置或「设置 › 蓝牙」开启蓝牙。\n开启后会自动开始搜索附近的追踪器。",
                style = MaterialTheme.typography.bodySmall,
                color = cs.onSurfaceVariant,
                textAlign = TextAlign.Center,
            )
        }
    }
}

@Composable
private fun DeviceRow(
    tracker: DiscoveredTracker,
    enabled: Boolean,
    onConnect: () -> Unit,
) {
    val extra = traceColors()
    val cs = MaterialTheme.colorScheme
    val hardwareTag =
        when {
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
                Modifier.size(42.dp).clip(RoundedCornerShape(14.dp)).background(
                    if (tracker.isMgtTracker) extra.sky.copy(alpha = 0.12f) else cs.onSurfaceVariant.copy(alpha = 0.12f),
                ),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    if (tracker.isMgtTracker) Icons.Rounded.Bluetooth else Icons.Rounded.Radar,
                    contentDescription = null,
                    tint = if (tracker.isMgtTracker) extra.sky else cs.onSurfaceVariant,
                    modifier = Modifier.size(21.dp),
                )
            }
            Spacer(Modifier.width(10.dp))
            Column(Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                    Text(
                        tracker.name,
                        style = MaterialTheme.typography.titleSmall.copy(fontFamily = FontFamily.Monospace),
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        softWrap = false,
                        overflow = TextOverflow.MiddleEllipsis,
                        modifier = Modifier.weight(1f),
                    )
                    if (hardwareTag != null) StatusPill(hardwareTag, extra.sky, container = extra.sky.copy(alpha = 0.12f))
                }
                Spacer(Modifier.height(3.dp))
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    if (tracker.isMgtTracker) DotPill("MGT", extra.emerald, container = extra.emerald.copy(alpha = 0.11f))
                    Text(
                        if (tracker.hasRealName) tracker.id else "未广播名称",
                        style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace, fontSize = 10.sp),
                        color = cs.onSurfaceVariant.copy(alpha = 0.8f),
                        maxLines = 1,
                        softWrap = false,
                        overflow = TextOverflow.MiddleEllipsis,
                        modifier = Modifier.weight(1f),
                    )
                }
            }
            Spacer(Modifier.width(8.dp))
            Column(horizontalAlignment = Alignment.End) {
                RssiBars(rssi = tracker.rssi)
                Text(
                    "${tracker.rssi} dBm",
                    style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                    color = cs.onSurfaceVariant,
                )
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
    val level =
        when {
            rssi >= -60 -> 4
            rssi >= -72 -> 3
            rssi >= -84 -> 2
            else -> 1
        }
    val color =
        when (level) {
            4 -> extra.emerald;
            3 -> extra.sky;
            else -> extra.amber
        }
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
