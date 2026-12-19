package moe.mgt.traceveil.ui

import android.content.Context
import android.content.ContextWrapper
import androidx.activity.compose.BackHandler
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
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
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Explore
import androidx.compose.material.icons.outlined.Sensors
import androidx.compose.material.icons.outlined.Sync
import androidx.compose.material.icons.rounded.Build
import androidx.compose.material.icons.rounded.Explore
import androidx.compose.material.icons.rounded.Sensors
import androidx.compose.material.icons.rounded.Sync
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.view.WindowCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.launch
import moe.mgt.traceveil.AppContainer
import moe.mgt.traceveil.core.track.StoredTrackRecord
import moe.mgt.traceveil.ui.components.AppBackdrop
import moe.mgt.traceveil.ui.components.ConnectionPill
import moe.mgt.traceveil.ui.components.ScreenHeader
import moe.mgt.traceveil.ui.components.traceColors
import moe.mgt.traceveil.ui.dashboard.DeviceHubScreen
import moe.mgt.traceveil.ui.device.DevicePickerSheet
import moe.mgt.traceveil.ui.explore.ExploreScreen
import moe.mgt.traceveil.ui.explore.LiveTrackerMapSheet
import moe.mgt.traceveil.ui.files.FilesScreen
import moe.mgt.traceveil.ui.tools.ToolsContent

private data class RootTab(
    val label: String,
    val selectedIcon: ImageVector,
    val icon: ImageVector,
)

private val RootTabs =
    listOf(
        RootTab("设备", Icons.Rounded.Sensors, Icons.Outlined.Sensors),
        RootTab("探索", Icons.Rounded.Explore, Icons.Outlined.Explore),
        RootTab("同步", Icons.Rounded.Sync, Icons.Outlined.Sync),
        RootTab("工具", Icons.Rounded.Build, Icons.Rounded.Build),
    )

@Composable
fun TraceveilRoot(container: AppContainer) {
    val lifecycleOwner = LocalLifecycleOwner.current
    val scope = rememberCoroutineScope()
    // Keeps each tab's rememberSaveable state (sub-page, directory, filters...) across switches.
    val tabStateHolder = rememberSaveableStateHolder()
    var selectedTab by rememberSaveable { mutableIntStateOf(0) }
    var showDevicePicker by remember { mutableStateOf(false) }
    var showLiveMap by remember { mutableStateOf(false) }
    var pendingReplay by remember { mutableStateOf<StoredTrackRecord?>(null) }
    var didInitialCloudRefresh by remember { mutableStateOf(false) }

    // Never present the device picker and the live map sheet at the same time.
    val openDevicePicker: () -> Unit = { if (!showLiveMap) showDevicePicker = true }
    val openLiveMap: () -> Unit = { if (!showDevicePicker) showLiveMap = true }

    val blePhase by container.ble.phase.collectAsStateWithLifecycle()
    val authState by container.cloudAuth.state.collectAsStateWithLifecycle()
    val view = LocalView.current
    val isDarkTheme = traceColors().isDark

    // Explore draws edge-to-edge over a map (which can be light even in dark mode): its top
    // scrim is always dark, so force light status icons there. Other tabs follow the app theme.
    SideEffect {
        val window = view.context.findActivity()?.window ?: return@SideEffect
        val controller = WindowCompat.getInsetsController(window, view)
        controller.isAppearanceLightStatusBars = selectedTab != 1 && !isDarkTheme
        controller.isAppearanceLightNavigationBars = !isDarkTheme
    }

    // Foreground/background telemetry demand and EPO housekeeping (RootTabView.swift + BleManager.swift).
    // Only the single foreground edge (ON_RESUME) and background edge (ON_STOP) run, so a
    // start/stop sequence never doubles resume side effects or background demand updates.
    DisposableEffect(lifecycleOwner) {
        val observer =
            LifecycleEventObserver { _, event ->
                when (rootLifecycleEffect(event)) {
                    RootLifecycleEffect.FOREGROUND -> {
                        val liveTab = selectedTab == 0 || selectedTab == 1
                        container.ble.updateTelemetryDemand(appInForeground = true, liveTabVisible = liveTab, force = true)
                        container.handleForegroundResumeAgnssCheck()
                        scope.launch { container.refreshEpoCache(forceCheck = false) }
                    }

                    RootLifecycleEffect.BACKGROUND -> {
                        container.ble.updateTelemetryDemand(appInForeground = false)
                    }

                    RootLifecycleEffect.NONE -> {
                        Unit
                    }
                }
            }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    LaunchedEffect(selectedTab, blePhase) {
        container.ble.updateTelemetryDemand(liveTabVisible = selectedTab == 0 || selectedTab == 1)
    }

    LaunchedEffect(Unit) {
        container.epoCache.loadCached()
        container.refreshEpoCache(forceCheck = false)
        if (!didInitialCloudRefresh && container.cloudAuth.isSignedIn) {
            didInitialCloudRefresh = true
            container.cloudSync.refreshFromCloud(container.trackStore.asCloudTrackStore())
        }
    }
    LaunchedEffect(authState.isSignedIn) {
        if (authState.isSignedIn && !didInitialCloudRefresh) {
            didInitialCloudRefresh = true
            container.cloudSync.refreshFromCloud(container.trackStore.asCloudTrackStore())
        }
    }

    BackHandler(enabled = selectedTab != 0) {
        selectedTab = 0
    }

    AppBackdrop(Modifier.fillMaxSize()) {
        Scaffold(
            modifier = Modifier.fillMaxSize(),
            containerColor = Color.Transparent,
            contentWindowInsets =
                androidx.compose.foundation.layout
                    .WindowInsets(0, 0, 0, 0),
            bottomBar = {
                TraceveilBottomBar(
                    selectedTab = selectedTab,
                    onSelect = { selectedTab = it },
                )
            },
        ) { innerPadding ->
            val bottom = innerPadding.calculateBottomPadding()
            Box(Modifier.fillMaxSize().padding(bottom = bottom)) {
                tabStateHolder.SaveableStateProvider(key = "tab_$selectedTab") {
                    when (selectedTab) {
                        0 -> {
                            Box(Modifier.fillMaxSize().statusBarsPadding()) {
                                DeviceHubScreen(
                                    container = container,
                                    onOpenDevicePicker = openDevicePicker,
                                    onOpenLiveMap = openLiveMap,
                                    modifier = Modifier.fillMaxSize(),
                                )
                            }
                        }

                        1 -> {
                            ExploreScreen(
                                container = container,
                                pendingReplay = pendingReplay,
                                onConsumedReplay = { pendingReplay = null },
                                onOpenDevicePicker = openDevicePicker,
                                onNavigateToCloudLogin = { selectedTab = 3 },
                                modifier = Modifier.fillMaxSize(),
                            )
                        }

                        2 -> {
                            Box(Modifier.fillMaxSize().statusBarsPadding()) {
                                FilesScreen(
                                    container = container,
                                    onOpenDevicePicker = openDevicePicker,
                                    onPreviewInExplore = { rec ->
                                        pendingReplay = rec
                                        selectedTab = 1
                                    },
                                    modifier = Modifier.fillMaxSize(),
                                )
                            }
                        }

                        else -> {
                            Box(Modifier.fillMaxSize().statusBarsPadding()) {
                                androidx.compose.foundation.layout.Column(Modifier.fillMaxSize()) {
                                    ScreenHeader(
                                        title = "工具与云端",
                                        subtitle = "Cloudflare Access · Find My · 通信日志",
                                        trailing = {
                                            ConnectionPill(
                                                phase = blePhase,
                                                onClick = openDevicePicker,
                                            )
                                        },
                                    )
                                    ToolsContent(
                                        ble = container.ble,
                                        trackStore = container.trackStore,
                                        cloudAuth = container.cloudAuth,
                                        cloudSync = container.cloudSync,
                                        modifier = Modifier.fillMaxWidth().weight(1f),
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if (showDevicePicker) {
        DevicePickerSheet(
            ble = container.ble,
            onDismiss = { showDevicePicker = false },
            settings = container.settings,
        )
    }
    if (showLiveMap) {
        LiveTrackerMapSheet(
            container = container,
            onDismiss = { showLiveMap = false },
        )
    }
}

/** Which single lifecycle edge (if any) should run the root's foreground / background work. */
internal enum class RootLifecycleEffect { FOREGROUND, BACKGROUND, NONE }

/**
 * ON_START and ON_RESUME both fire on launch/resume, and ON_PAUSE/ON_STOP both fire when leaving;
 * only ON_RESUME drives foreground work and only ON_STOP drives background work.
 */
internal fun rootLifecycleEffect(event: Lifecycle.Event): RootLifecycleEffect =
    when (event) {
        Lifecycle.Event.ON_RESUME -> RootLifecycleEffect.FOREGROUND
        Lifecycle.Event.ON_STOP -> RootLifecycleEffect.BACKGROUND
        else -> RootLifecycleEffect.NONE
    }

@Composable
private fun TraceveilBottomBar(
    selectedTab: Int,
    onSelect: (Int) -> Unit,
) {
    val extra = traceColors()
    val cs = MaterialTheme.colorScheme
    val haptic = LocalHapticFeedback.current
    Surface(
        modifier =
            Modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .padding(horizontal = 18.dp)
                .padding(top = 6.dp, bottom = 8.dp),
        shape = RoundedCornerShape(28.dp),
        color = if (extra.isDark) cs.surfaceContainerHigh.copy(alpha = 0.97f) else cs.surfaceBright.copy(alpha = 0.98f),
        border = BorderStroke(1.dp, extra.glassBorder),
        shadowElevation = 12.dp,
        tonalElevation = 0.dp,
    ) {
        Row(
            Modifier.fillMaxWidth().height(64.dp).padding(horizontal = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            RootTabs.forEachIndexed { idx, tab ->
                val selected = idx == selectedTab
                val scale by animateFloatAsState(if (selected) 1f else 0.94f, tween(180), label = "tabScale")
                val container by animateColorAsState(
                    if (selected) extra.emerald.copy(alpha = if (extra.isDark) 0.16f else 0.15f) else Color.Transparent,
                    tween(200),
                    label = "tabContainer",
                )
                val content by animateColorAsState(
                    if (selected) extra.emerald else cs.onSurfaceVariant,
                    tween(200),
                    label = "tabContent",
                )
                Surface(
                    onClick = {
                        if (!selected) {
                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            onSelect(idx)
                        }
                    },
                    modifier = Modifier.weight(1f).height(50.dp).padding(horizontal = 3.dp),
                    shape = RoundedCornerShape(21.dp),
                    color = container,
                ) {
                    Column(
                        Modifier.fillMaxSize().scale(scale),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.Center,
                    ) {
                        Icon(
                            if (selected) tab.selectedIcon else tab.icon,
                            contentDescription = tab.label,
                            tint = content,
                            modifier = Modifier.size(23.dp),
                        )
                        Spacer(Modifier.height(2.dp))
                        Text(
                            tab.label,
                            style =
                                MaterialTheme.typography.labelSmall
                                    .copy(fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium),
                            color = content,
                        )
                    }
                }
            }
        }
    }
}

/** Finds the hosting Activity for Custom Tabs / system choosers from a possibly wrapped Compose context. */
tailrec fun Context.findActivity(): android.app.Activity? =
    when (this) {
        is android.app.Activity -> this
        is ContextWrapper -> baseContext.findActivity()
        else -> null
    }
