package moe.mgt.traceveil.core.epo

import kotlinx.coroutines.CancellationException
import moe.mgt.traceveil.core.location.PhoneLocationFix
import okhttp3.OkHttpClient
import okhttp3.Request
import java.io.IOException
import java.util.concurrent.TimeUnit

/**
 * CASIC A-GNSS 错误。文案与 iOS `CasicAgnssError.errorDescription` 逐字一致。
 */
sealed class CasicAgnssError(
    message: String,
) : Exception(message) {
    class HttpError(
        val statusCode: Int,
    ) : CasicAgnssError("CASIC 星历服务器返回 HTTP $statusCode")

    data object EmptyPayload : CasicAgnssError("未获取到 CASIC 星历数据")

    data object NoValidPackets : CasicAgnssError("星历数据包校验失败，未解析到有效 CASIC 报文")

    /** Android 新增：OkHttp 传输层失败（iOS 对应 URLSession 的 URLError）。 */
    class NetworkError(
        val detail: String,
    ) : CasicAgnssError("CASIC 星历下载失败: $detail")
}

/**
 * L76K CASIC A-GNSS 编解码与拉取。逐行移植自 `ios/Traceveil/Core/EpoCodec.swift:716-876`
 * （并与 `frontend/src/modules/agnss/CasicAgnssProcessor.ts` 镜像）。
 */
object CasicAgnssCodec {
    const val ENDPOINT_URL = "https://agnss.mgt.moe/api/cached"
    const val MAX_PACKETS = 70
    const val MAX_PACKET_BYTES = 568
    const val MIN_PACKET_BYTES = 10

    /**
     * 与 iOS 保持一致的请求 UA。若服务端不需要区分平台，可维持此值以严格对等；
     * 若产品要求改为 `Traceveil-Android/1.0`，只需改这一处。
     */
    const val USER_AGENT = "Traceveil-iOS/1.0"

    private val defaultClient: OkHttpClient by lazy { OkHttpClient() }

    /**
     * CASIC 32 位模加校验和（与 `CasicAgnssProcessor.ts` 完全镜像）：
     * `(messageId << 24) + (classId << 16) + length + Σ readU32LE(payload[4i..])`，
     * payload 末尾不足 4 字节的余数被忽略。
     */
    fun calculateChecksum(
        classId: Int,
        messageId: Int,
        length: Int,
        payload: ByteArray,
    ): UInt = calculateChecksum(classId, messageId, length, payload, 0, payload.size)

    private fun calculateChecksum(
        classId: Int,
        messageId: Int,
        length: Int,
        bytes: ByteArray,
        payloadOffset: Int,
        payloadLength: Int,
    ): UInt {
        var checksum = 0
        checksum += (messageId and 0xFF) shl 24
        checksum += (classId and 0xFF) shl 16
        checksum += length and 0xFFFF
        val wordCount = payloadLength / 4
        for (i in 0 until wordCount) {
            checksum += EpoCodec.readU32LE(bytes, payloadOffset + i * 4)
        }
        return checksum.toUInt()
    }

    /** 组装一个 CASIC 二进制帧：`BA CE | len u16 LE | classId | messageId | payload | checksum u32 LE`。 */
    fun buildPacket(
        classId: Int,
        messageId: Int,
        payload: ByteArray,
    ): ByteArray {
        val len = payload.size and 0xFFFF
        val checksum = calculateChecksum(classId, messageId, len, payload)
        val out = ByteArray(10 + payload.size)
        out[0] = 0xBA.toByte()
        out[1] = 0xCE.toByte()
        EpoCodec.writeU16LE(out, 2, len)
        out[4] = (classId and 0xFF).toByte()
        out[5] = (messageId and 0xFF).toByte()
        payload.copyInto(out, 6)
        EpoCodec.writeU32LE(out, 6 + payload.size, checksum.toInt())
        return out
    }

    /**
     * 构造 CASIC `AID-INI`（class=0x0B, messageId=0x01，56 字节 payload，总长 66 字节）。
     *
     * 时间基准为 CASIC/BDS 2006-01-01T00:00:00Z = 1_136_073_600 Unix 秒；
     * `gpsWeek = min(65535, floor(totalSec / 604800))`，`timeOfWeek = totalSec mod 604800`
     * 以 Double 位模式写入 payload。`latitude`/`longitude` 任一为 null 时 `hasPos=false`
     * （flags=0x62，posAcc=10000.0），位置字段回退默认上海坐标与 10.0m 海拔；
     * 仅缺 `altitude` 时仍 `hasPos=true`（flags=0x63，posAcc=50.0，alt=10.0）。
     *
     * @param nowEpochSec Unix 秒（含小数），默认当前时间；Swift `Date()` 的等价物。
     */
    fun createAidIniPacket(
        latitude: Double? = null,
        longitude: Double? = null,
        altitude: Double? = null,
        nowEpochSec: Double = System.currentTimeMillis() / 1000.0,
    ): ByteArray {
        val hasPos = latitude != null && longitude != null
        val lat = latitude ?: 31.2304
        val lon = longitude ?: 121.4737
        val alt = altitude ?: 10.0

        val casicEpochSec = 1_136_073_600.0 // 2006-01-01T00:00:00Z
        val totalSec = maxOf(0.0, nowEpochSec - casicEpochSec)
        val secPerWeek = 7.0 * 24.0 * 3600.0
        val gpsWeek = minOf(65535L, kotlin.math.floor(totalSec / secPerWeek).toLong()).toInt()
        val timeOfWeek = totalSec % secPerWeek

        val freqBias = 0.0f
        val posAcc = if (hasPos) 50.0f else 10_000.0f
        val timeAcc = 1.0f
        val freqAcc = 1.0f
        val reserved = 0
        val timerSource = 1
        var flags = 0b0110_0010
        if (hasPos) flags = flags or 0b0000_0001

        val payload = ByteArray(56)
        var o = 0
        EpoCodec.writeU64LE(payload, o, lat.toRawBits())
        o += 8
        EpoCodec.writeU64LE(payload, o, lon.toRawBits())
        o += 8
        EpoCodec.writeU64LE(payload, o, alt.toRawBits())
        o += 8
        EpoCodec.writeU64LE(payload, o, timeOfWeek.toRawBits())
        o += 8
        EpoCodec.writeU32LE(payload, o, freqBias.toRawBits())
        o += 4
        EpoCodec.writeU32LE(payload, o, posAcc.toRawBits())
        o += 4
        EpoCodec.writeU32LE(payload, o, timeAcc.toRawBits())
        o += 4
        EpoCodec.writeU32LE(payload, o, freqAcc.toRawBits())
        o += 4
        EpoCodec.writeU32LE(payload, o, reserved)
        o += 4
        EpoCodec.writeU16LE(payload, o, gpsWeek)
        o += 2
        payload[o++] = timerSource.toByte()
        payload[o] = flags.toByte()

        return buildPacket(0x0B, 0x01, payload)
    }

    /**
     * 扫描并校验 `0xBA 0xCE` CASIC 二进制帧。
     * 噪声逐字节跳过；长度越界直接终止扫描；校验失败或总长 >568 时从同步头后 2 字节继续。
     */
    fun parsePackets(data: ByteArray): List<ByteArray> {
        val result = ArrayList<ByteArray>()
        val bytes = data
        var offset = 0

        while (offset + MIN_PACKET_BYTES <= bytes.size) {
            if ((bytes[offset].toInt() and 0xFF) != 0xBA || (bytes[offset + 1].toInt() and 0xFF) != 0xCE) {
                offset += 1
                continue
            }
            val payloadLen = (bytes[offset + 2].toInt() and 0xFF) or ((bytes[offset + 3].toInt() and 0xFF) shl 8)
            val totalLen = 6 + payloadLen + 4
            if (offset + totalLen > bytes.size) break
            val classId = bytes[offset + 4].toInt() and 0xFF
            val msgId = bytes[offset + 5].toInt() and 0xFF
            val chkOff = offset + 6 + payloadLen
            val expectedChk = EpoCodec.readU32LE(bytes, chkOff).toUInt()
            val actualChk = calculateChecksum(classId, msgId, payloadLen, bytes, offset + 6, payloadLen)
            if (actualChk == expectedChk && totalLen <= MAX_PACKET_BYTES) {
                result.add(bytes.copyOfRange(offset, offset + totalLen))
                offset += totalLen
            } else {
                offset += 2
            }
        }
        return result
    }

    /**
     * 拉取 `https://agnss.mgt.moe/api/cached` 并组包：返回 `[AID-INI] + 最多 69 个服务器有效 CASIC 报文`
     * （总长最多 70）。
     *
     * @param location 参考位置；null 时 AID-INI 使用默认上海坐标且 `hasPos=false`
     * @param nowEpochSec AID-INI 使用的当前 Unix 秒（测试可注入）
     * @param endpointUrl 拉取地址（测试可指向本地 HTTP 服务）
     */
    suspend fun fetchAndPrepare(
        location: PhoneLocationFix? = null,
        nowEpochSec: Double = System.currentTimeMillis() / 1000.0,
        endpointUrl: String = ENDPOINT_URL,
        httpClient: OkHttpClient = defaultClient,
    ): List<ByteArray> {
        val request =
            Request
                .Builder()
                .url(endpointUrl)
                .header("Cache-Control", "no-cache")
                .header("User-Agent", USER_AGENT)
                .build()
        val client = httpClient.newBuilder().callTimeout(20, TimeUnit.SECONDS).build()

        val rawData: ByteArray =
            try {
                awaitHttpResponse(client, request).use { resp ->
                    if (resp.code !in 200..299) throw CasicAgnssError.HttpError(resp.code)
                    resp.body?.bytes() ?: ByteArray(0)
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: CasicAgnssError) {
                throw e
            } catch (e: IOException) {
                throw CasicAgnssError.NetworkError(e.message ?: e.javaClass.simpleName)
            }
        if (rawData.isEmpty()) throw CasicAgnssError.EmptyPayload

        val parsed = parsePackets(rawData)
        if (parsed.isEmpty()) throw CasicAgnssError.NoValidPackets

        val aidIni =
            createAidIniPacket(
                latitude = location?.latitude,
                longitude = location?.longitude,
                altitude = location?.altitude,
                nowEpochSec = nowEpochSec,
            )
        val all = ArrayList<ByteArray>(1 + minOf(parsed.size, MAX_PACKETS - 1))
        all.add(aidIni)
        all.addAll(parsed.take(MAX_PACKETS - 1))
        return all
    }
}
