package moe.mgt.traceveil.core.ble

import java.nio.charset.StandardCharsets
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.roundToLong

class BleMuxException(
    message: String,
) : Exception(message)

class RpcException(
    val op: Int,
    val code: Int,
) : Exception("RPC 0x${"%02X".format(op)} 失败: ${MuxErrorCode.describe(code)}")

/** Pure mux-v2 wire codec. Byte-for-byte compatible with ios/Traceveil/Core/BleMux.swift. */
object BleMuxCodec {
    fun encodeFrame(
        channel: MuxChannel,
        flags: Int = 0,
        op: Int,
        seq: Int,
        payload: ByteArray = ByteArray(0),
    ): ByteArray {
        val out = ByteArray(3 + payload.size)
        out[0] = (((channel.wire and 0x0F) shl 4) or (flags and 0x0F)).toByte()
        out[1] = (op and 0xFF).toByte()
        out[2] = (seq and 0xFF).toByte()
        payload.copyInto(out, 3)
        return out
    }

    fun decodeFrame(data: ByteArray): DecodedMuxFrame? {
        if (data.size < BleConstants.MUX_HEADER_LEN) return null
        val b0 = data[0].toInt() and 0xFF
        val ch = MuxChannel.fromWire((b0 ushr 4) and 0x0F) ?: return null
        return DecodedMuxFrame(
            channel = ch,
            flags = b0 and 0x0F,
            op = data[1].toInt() and 0xFF,
            seq = data[2].toInt() and 0xFF,
            payload = if (data.size > 3) data.copyOfRange(3, data.size) else ByteArray(0),
        )
    }

    fun encodeRpcFrames(
        op: RpcOp,
        seq: Int,
        payload: ByteArray,
        maxPayload: Int,
    ): List<ByteArray> {
        val chunkCap = max(1, min(maxPayload, BleConstants.MAX_GATT_PAYLOAD) - BleConstants.MUX_HEADER_LEN)
        if (payload.size <= chunkCap) return listOf(encodeFrame(MuxChannel.RPC, op = op.wire, seq = seq, payload = payload))
        val frames = ArrayList<ByteArray>()
        var offset = 0
        while (offset < payload.size) {
            val end = min(offset + chunkCap, payload.size)
            val flags = if (end < payload.size) MuxFlags.MORE else 0
            frames += encodeFrame(MuxChannel.RPC, flags, op.wire, seq, payload.copyOfRange(offset, end))
            offset = end
        }
        return frames
    }

    fun encodeTelemetryPayload(cfg: TelemetryConfig): ByteArray =
        LeWriter(4)
            .u8(cfg.sysinfoIntervalDs)
            .u8(cfg.nmeaMask)
            .u16(cfg.nmeaWakeS)
            .toByteArray()

    fun parseTelemetryStatus(payload: ByteArray): TelemetryStatus {
        if (payload.size < 3) throw BleMuxException("SET_TELEMETRY length ${payload.size}")
        return TelemetryStatus(payload[0].toInt() and 0xFF, payload[1].toInt() and 0xFF, payload[2].toInt() != 0)
    }

    fun encodeDisplayBrightnessPayload(mode: DisplayBrightnessMode): ByteArray = byteArrayOf(mode.code.toByte())

    /** GET_BRIGHTNESS response: exactly one mode byte 0..3; anything else is malformed. */
    fun parseDisplayBrightnessPayload(payload: ByteArray): DisplayBrightnessMode {
        val raw = if (payload.isNotEmpty()) payload[0].toInt() and 0xFF else -1
        return DisplayBrightnessMode.fromCode(raw)
            ?: throw BleMuxException("GET_BRIGHTNESS payload ${payload.size}B")
    }

    /** SET_BRIGHTNESS response: the applied mode byte when valid, else the requested mode (iOS `?? mode`). */
    fun parseDisplayBrightnessApplied(
        payload: ByteArray,
        requested: DisplayBrightnessMode,
    ): DisplayBrightnessMode {
        val raw = payload.firstOrNull()?.toInt()?.and(0xFF) ?: return requested
        return DisplayBrightnessMode.fromCode(raw) ?: requested
    }

    fun parseHelloPayload(payload: ByteArray): HelloInfo {
        if (payload.size < 9) throw BleMuxException("HELLO length ${payload.size}")
        return HelloInfo(
            protoVersion = payload[0].toInt() and 0xFF,
            attMtu = payload.readU16LE(1),
            maxPayload = payload.readU16LE(3),
            capabilities = payload.readI32LE(5),
        )
    }

    fun parseSysInfoPayload(payload: ByteArray): SysInfo {
        if (payload.size < BleConstants.SYS_INFO_PAYLOAD_LEN) throw BleMuxException("SysInfo length ${payload.size}")
        return SysInfo(
            version = payload[0].toInt() and 0xFF,
            latitude = payload.readF64LE(1),
            longitude = payload.readF64LE(9),
            altitude = payload.readF32LE(17),
            satellites = payload.readI32LE(21),
            hdop = payload.readF32LE(25),
            speed = payload.readF32LE(29),
            course = payload.readF32LE(33),
            year = payload.readU16LE(37),
            month = payload[39].toInt() and 0xFF,
            day = payload[40].toInt() and 0xFF,
            hour = payload[41].toInt() and 0xFF,
            minute = payload[42].toInt() and 0xFF,
            second = payload[43].toInt() and 0xFF,
            locationValid = payload[44].toInt() != 0,
            dateTimeValid = payload[45].toInt() != 0,
            batteryVoltage = payload.readF32LE(46),
            gpsState = GpsStateKind.fromCode(payload[50].toInt() and 0xFF),
            keepAliveRemainingS = payload.readU16LE(51),
            batteryPercent = payload[53].toInt() and 0xFF,
            isStationary = payload[54].toInt() != 0,
            temperatureC = payload.readF32LE(55),
            pressurePa = payload.readF32LE(59),
        )
    }

    fun parseAgnssInfoPayload(payload: ByteArray): AgnssInfo {
        if (payload.size < 16) throw BleMuxException("AGNSS info length ${payload.size}")
        return AgnssInfo(
            version = payload[0].toInt() and 0xFF,
            protocolId = payload[1].toInt() and 0xFF,
            state = AgnssStateKind.fromCode(payload[2].toInt() and 0xFF),
            lastError = payload[3].toInt() and 0xFF,
            totalRecords = payload.readU16LE(4),
            sentRecords = payload.readU16LE(6),
            verifiedGps = payload.readU16LE(8),
            verifiedGlonass = payload.readU16LE(10),
            verifiedGalileo = payload.readU16LE(12),
            verifiedBds = payload.readU16LE(14),
            startUtc = if (payload.size >= 24) payload.readU32LE(16) else 0,
            expiresUtc = if (payload.size >= 24) payload.readU32LE(20) else 0,
        )
    }

    fun parseDirEntries(
        payload: ByteArray,
        dirPath: String,
    ): List<DeviceFileEntry> {
        val entries = ArrayList<DeviceFileEntry>()
        var offset = 0
        while (offset + 2 <= payload.size) {
            val isDir = payload[offset].toInt() != 0
            val nameLen = payload[offset + 1].toInt() and 0xFF
            offset += 2
            if (offset + nameLen > payload.size) break
            val name = String(payload, offset, nameLen, StandardCharsets.UTF_8)
            offset += nameLen
            var size: Int? = null
            if (!isDir) {
                if (offset + 4 > payload.size) break
                size = (payload.readU32LE(offset) and 0xFFFF_FFFFL).toInt()
                offset += 4
            }
            val prefix =
                if (dirPath == "/") {
                    "/"
                } else if (dirPath.endsWith("/")) {
                    dirPath
                } else {
                    "$dirPath/"
                }
            val fullPath = (prefix + name).replace("//", "/")
            entries += DeviceFileEntry(name, isDir, size, fullPath)
        }
        return entries.sortedWith(compareBy<DeviceFileEntry> { if (it.isDirectory) 0 else 1 }.thenByDescending { it.name })
    }

    fun encodeDownOpenPayload(
        path: String,
        preferCompressed: Boolean,
        startOffset: Long,
        initialCredit: Long,
    ): ByteArray =
        LeWriter(9 + path.length)
            .u8(if (preferCompressed) 0x01 else 0x00)
            .u32(startOffset)
            .u32(initialCredit)
            .ascii(path)
            .toByteArray()

    fun encodeDownCreditPayload(addBytes: Long): ByteArray = LeWriter(4).u32(addBytes).toByteArray()

    fun parseDownOpenResp(payload: ByteArray): Pair<Long, Int> {
        if (payload.size < 5) throw BleMuxException("DOWN_OPEN resp length ${payload.size}")
        return payload.readU32LE(0) to (payload[4].toInt() and 0xFF)
    }

    fun parseDownDataPayload(payload: ByteArray): Pair<Long, ByteArray>? {
        if (payload.size < 4) return null
        return payload.readU32LE(0) to payload.copyOfRange(4, payload.size)
    }

    fun encodeUpStartPayload(
        profileCode: Int,
        totalBytes: Long,
        compressed: Boolean,
        refUtcSec: Long?,
        refLat: Double?,
        refLon: Double?,
        refAltM: Double?,
    ): ByteArray {
        val hasUtc = (refUtcSec ?: 0) > 0
        val hasPos = refLat != null && refLon != null
        var flags = 0
        if (hasUtc) flags = flags or 0x01
        if (hasPos) flags = flags or 0x02
        if (compressed) flags = flags or 0x04
        return LeWriter(26)
            .u8(profileCode)
            .u8(flags)
            .u32(totalBytes)
            .u64(if (hasUtc) refUtcSec ?: 0 else 0)
            .i32(if (hasPos) (refLat!! * 1e7).roundToLong().toInt() else 0)
            .i32(if (hasPos) (refLon!! * 1e7).roundToLong().toInt() else 0)
            .i32(if (hasPos && refAltM != null) (refAltM * 10.0).roundToLong().toInt() else 0)
            .toByteArray()
    }

    data class UpStartResp(
        val initialCredit: Long,
        val maxChunkBytes: Int,
        val compressed: Boolean,
    )

    fun parseUpStartResp(payload: ByteArray): UpStartResp {
        if (payload.size < 7) throw BleMuxException("UP_START resp length ${payload.size}")
        return UpStartResp(payload.readU32LE(0), payload.readU16LE(4), payload[6].toInt() != 0)
    }

    fun encodeUpDataPayload(
        offset: Long,
        chunk: ByteArray,
    ): ByteArray = LeWriter(4 + chunk.size).u32(offset).bytes(chunk).toByteArray()

    fun parseUpCreditPayload(payload: ByteArray): Pair<Long, Long>? {
        if (payload.size < 8) return null
        return payload.readU32LE(0) to payload.readU32LE(4)
    }
}
