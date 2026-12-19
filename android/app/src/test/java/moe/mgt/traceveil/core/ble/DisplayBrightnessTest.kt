package moe.mgt.traceveil.core.ble

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/** Pure-JVM tests for the OLED display brightness protocol added in master commit 6704085. */
class DisplayBrightnessTest {
    private fun helloPayload(caps: Int): ByteArray {
        val out = ByteArray(9)
        out[0] = BleConstants.PROTO_VERSION.toByte()
        out[1] = 0xF7.toByte()
        out[2] = 0x00
        out[3] = 0xF4.toByte()
        out[4] = 0x00
        for (i in 0 until 4) out[5 + i] = ((caps ushr (8 * i)) and 0xFF).toByte()
        return out
    }

    @Test
    fun brightnessModesMatchIosTitlesShortTitlesAndHints() {
        assertEquals(
            listOf(
                DisplayBrightnessMode.AUTO,
                DisplayBrightnessMode.DIM,
                DisplayBrightnessMode.NORMAL,
                DisplayBrightnessMode.BRIGHT,
            ),
            DisplayBrightnessMode.entries,
        )
        assertEquals(listOf(0, 1, 2, 3), DisplayBrightnessMode.entries.map { it.code })
        assertEquals(
            listOf("自动调光", "低亮 (Dim)", "标准 (Normal)", "高亮 (Bright)"),
            DisplayBrightnessMode.entries.map { it.title },
        )
        assertEquals(listOf("自动", "低", "中", "高"), DisplayBrightnessMode.entries.map { it.shortTitle })
        assertEquals(
            listOf(
                "依日出日落自动切换夜间低亮/白天标准 · 息屏前 10 秒渐暗",
                "固定低亮（夜间不刺眼） · 息屏前 10 秒渐暗",
                "固定标准亮度（室内省电均衡） · 息屏前 10 秒渐暗",
                "固定最高亮度（户外强光可视） · 息屏前 10 秒渐暗",
            ),
            DisplayBrightnessMode.entries.map { it.hint },
        )
    }

    @Test
    fun brightnessModeParsesWireCodesAndRejectsUnknown() {
        assertEquals(DisplayBrightnessMode.AUTO, DisplayBrightnessMode.fromCode(0))
        assertEquals(DisplayBrightnessMode.DIM, DisplayBrightnessMode.fromCode(1))
        assertEquals(DisplayBrightnessMode.NORMAL, DisplayBrightnessMode.fromCode(2))
        assertEquals(DisplayBrightnessMode.BRIGHT, DisplayBrightnessMode.fromCode(3))
        assertNull(DisplayBrightnessMode.fromCode(-1))
        assertNull(DisplayBrightnessMode.fromCode(4))
        assertNull(DisplayBrightnessMode.fromCode(0xFF))
    }

    @Test
    fun rpcOpcodesAppendBrightnessWithoutChangingExistingValues() {
        assertEquals(0x01, RpcOp.HELLO.wire)
        assertEquals(0x0C, RpcOp.GET_PROFILE.wire)
        assertEquals(0x0D, RpcOp.SET_PROFILE.wire)
        assertEquals(0x0E, RpcOp.GET_BRIGHTNESS.wire)
        assertEquals(0x0F, RpcOp.SET_BRIGHTNESS.wire)
    }

    @Test
    fun capabilityBit7AddsOledLabelAndPreservesOldLabels() {
        assertEquals(1 shl 7, DeviceCapabilities.DISPLAY_BRIGHTNESS)
        assertEquals(
            listOf("Board v2", "LC76G EPO", "EPOC v1", "Find My", "NMEA Tap", "GPSL0", "Profile"),
            DeviceCapabilities.labels(0x7F),
        )
        assertEquals(
            listOf("Board v1", "L76K CASIC", "OLED 调光"),
            DeviceCapabilities.labels(DeviceCapabilities.DISPLAY_BRIGHTNESS),
        )
        assertEquals("OLED 调光", DeviceCapabilities.labels(0xFF).last())
    }

    @Test
    fun helloPayloadDecodesDisplayBrightnessCapabilityBit7() {
        val onlyBrightness = BleMuxCodec.parseHelloPayload(helloPayload(0x80))
        assertTrue(onlyBrightness.isDisplayBrightness)
        assertFalse(onlyBrightness.isTrackProfile)
        assertFalse(onlyBrightness.isGpsl0Dl)

        val oldOnly = BleMuxCodec.parseHelloPayload(helloPayload(0x7F))
        assertFalse(oldOnly.isDisplayBrightness)
        assertTrue(oldOnly.isTrackProfile)

        val all = BleMuxCodec.parseHelloPayload(helloPayload(0xFF))
        assertTrue(all.isDisplayBrightness)
        assertTrue(all.isBoardV2)
        assertTrue(all.isLc76gEpoSupported)
        assertTrue(all.isTrackProfile)
    }

    @Test
    fun getBrightnessPayloadRequiresValidModeByte() {
        DisplayBrightnessMode.entries.forEach { mode ->
            assertEquals(mode, BleMuxCodec.parseDisplayBrightnessPayload(byteArrayOf(mode.code.toByte())))
        }
        // iOS reads only the first byte.
        assertEquals(
            DisplayBrightnessMode.NORMAL,
            BleMuxCodec.parseDisplayBrightnessPayload(byteArrayOf(2, 99)),
        )
        assertThrows(BleMuxException::class.java) { BleMuxCodec.parseDisplayBrightnessPayload(ByteArray(0)) }
        assertThrows(BleMuxException::class.java) { BleMuxCodec.parseDisplayBrightnessPayload(byteArrayOf(4)) }
        assertThrows(BleMuxException::class.java) {
            BleMuxCodec.parseDisplayBrightnessPayload(byteArrayOf(0xFF.toByte()))
        }
    }

    @Test
    fun setBrightnessPayloadAndAppliedFallbackMatchIos() {
        assertArrayEquals(byteArrayOf(3), BleMuxCodec.encodeDisplayBrightnessPayload(DisplayBrightnessMode.BRIGHT))
        assertArrayEquals(byteArrayOf(0), BleMuxCodec.encodeDisplayBrightnessPayload(DisplayBrightnessMode.AUTO))

        assertEquals(
            DisplayBrightnessMode.BRIGHT,
            BleMuxCodec.parseDisplayBrightnessApplied(
                byteArrayOf(3),
                requested = DisplayBrightnessMode.AUTO,
            ),
        )
        assertEquals(
            DisplayBrightnessMode.NORMAL,
            BleMuxCodec.parseDisplayBrightnessApplied(byteArrayOf(2, 9), DisplayBrightnessMode.AUTO),
        )
        // Empty or out-of-range response falls back to the requested mode.
        assertEquals(
            DisplayBrightnessMode.DIM,
            BleMuxCodec.parseDisplayBrightnessApplied(ByteArray(0), DisplayBrightnessMode.DIM),
        )
        assertEquals(
            DisplayBrightnessMode.DIM,
            BleMuxCodec.parseDisplayBrightnessApplied(byteArrayOf(9), DisplayBrightnessMode.DIM),
        )
    }

    @Test
    fun brightnessRpcFramesUseChannelZeroAndNewOpcodes() {
        val getFrames =
            BleMuxCodec.encodeRpcFrames(
                RpcOp.GET_BRIGHTNESS,
                seq = 7,
                payload = ByteArray(0),
                maxPayload = BleConstants.MAX_GATT_PAYLOAD,
            )
        assertEquals(1, getFrames.size)
        assertArrayEquals(byteArrayOf(0x00, 0x0E, 0x07), getFrames.single())

        val setFrames =
            BleMuxCodec.encodeRpcFrames(
                RpcOp.SET_BRIGHTNESS,
                seq = 8,
                payload = BleMuxCodec.encodeDisplayBrightnessPayload(DisplayBrightnessMode.BRIGHT),
                maxPayload = BleConstants.MAX_GATT_PAYLOAD,
            )
        assertEquals(1, setFrames.size)
        assertArrayEquals(byteArrayOf(0x00, 0x0F, 0x08, 0x03), setFrames.single())
        val decoded = BleMuxCodec.decodeFrame(setFrames.single())!!
        assertEquals(MuxChannel.RPC, decoded.channel)
        assertEquals(0x0F, decoded.op)
        assertEquals(8, decoded.seq)
        assertArrayEquals(byteArrayOf(3), decoded.payload)
    }
}
