package moe.mgt.traceveil.ui.dashboard

import moe.mgt.traceveil.core.ble.DisplayBrightnessMode
import org.junit.Assert.assertEquals
import org.junit.Test

class DashboardBrightnessTest {

    @Test
    fun brightnessButtonsUseIOSCaseOrderAndShortLabels() {
        assertEquals(
            listOf(
                DisplayBrightnessMode.AUTO,
                DisplayBrightnessMode.DIM,
                DisplayBrightnessMode.NORMAL,
                DisplayBrightnessMode.BRIGHT,
            ),
            BRIGHTNESS_BUTTON_ORDER,
        )
        assertEquals(listOf("自动", "低", "中", "高"), BRIGHTNESS_BUTTON_ORDER.map { it.shortTitle })
    }

    @Test
    fun brightnessSuccessMessageUsesAppliedModeTitle() {
        DisplayBrightnessMode.entries.forEach { mode ->
            assertEquals("屏幕亮度已切换为${mode.title}", displayBrightnessSuccessMessage(mode))
        }
        assertEquals("屏幕亮度已切换为高亮 (Bright)", displayBrightnessSuccessMessage(DisplayBrightnessMode.BRIGHT))
    }
}
