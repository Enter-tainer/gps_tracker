package moe.mgt.traceveil.ui.dashboard

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import moe.mgt.traceveil.AppContainer
import moe.mgt.traceveil.ui.components.ConnectionPill
import moe.mgt.traceveil.ui.components.ScreenHeader
import moe.mgt.traceveil.ui.components.TraceSegmentedControl
import moe.mgt.traceveil.ui.gnss.GnssSignalContent

private const val HUB_TAB_OVERVIEW = 0
private const val HUB_TAB_SIGNAL = 1

/**
 * 「设备」Tab 外壳：顶部标题 + 连接状态胶囊，下方「概览 / GNSS 信号」分段切换。
 * Mirrors ios/Traceveil/Views/DeviceHubView.swift:3-44. The root supplies the backdrop.
 */
@Composable
fun DeviceHubScreen(
    container: AppContainer,
    onOpenDevicePicker: () -> Unit,
    onOpenLiveMap: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val ble = container.ble
    val phase by ble.phase.collectAsStateWithLifecycle()
    val haptics = LocalHapticFeedback.current
    var selectedTab by rememberSaveable { mutableIntStateOf(HUB_TAB_OVERVIEW) }

    Column(modifier = modifier.fillMaxSize()) {
        ScreenHeader(
            title = if (selectedTab == HUB_TAB_OVERVIEW) "追踪器" else "GNSS 信号",
            trailing = {
                ConnectionPill(
                    phase = phase,
                    onClick = {
                        haptics.hapticLight()
                        onOpenDevicePicker()
                    },
                )
            },
        )

        TraceSegmentedControl(
            options = listOf("概览", "GNSS 信号"),
            selectedIndex = selectedTab,
            onSelect = { index ->
                if (index != selectedTab) {
                    haptics.hapticLight()
                    selectedTab = index
                }
            },
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp)
                    .padding(bottom = 6.dp),
        )

        Box(
            modifier =
                Modifier
                    .weight(1f)
                    .fillMaxWidth(),
        ) {
            when (selectedTab) {
                HUB_TAB_SIGNAL -> {
                    GnssSignalContent(
                        ble = ble,
                        modifier = Modifier.fillMaxSize(),
                    )
                }

                else -> {
                    DashboardContent(
                        container = container,
                        onOpenDevicePicker = onOpenDevicePicker,
                        onOpenLiveMap = onOpenLiveMap,
                        modifier = Modifier.fillMaxSize(),
                    )
                }
            }
        }
    }
}
