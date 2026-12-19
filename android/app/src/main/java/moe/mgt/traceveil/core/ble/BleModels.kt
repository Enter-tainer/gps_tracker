package moe.mgt.traceveil.core.ble

import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone
import kotlin.math.max
import kotlin.math.min

/** Nordic UART Service and mux-v2 protocol constants. Mirrors ios/Traceveil/Core/BleMux.swift. */
object BleConstants {
    const val UART_SERVICE_UUID = "6e400001-b5a3-f393-e0a9-e50e24dcca9e"
    const val UART_TX_CHAR_UUID = "6e400002-b5a3-f393-e0a9-e50e24dcca9e"
    const val UART_RX_CHAR_UUID = "6e400003-b5a3-f393-e0a9-e50e24dcca9e"

    const val PROTO_VERSION = 2
    const val MUX_HEADER_LEN = 3
    const val MAX_GATT_PAYLOAD = 244
    const val SYS_INFO_PAYLOAD_LEN = 63
    const val FIND_MY_KEY_SIZE = 68

    const val DEFAULT_DOWN_CREDIT_BYTES = 16_384
    const val DOWN_CREDIT_REFILL_THRESHOLD = 8_192

    object NmeaMask {
        const val GSV = 0x01
        const val GGA = 0x02
        const val RMC = 0x04
        const val GSA = 0x08
        const val PQTMEPE = 0x10
        const val DEFAULT = 0x1F
    }
}

enum class MuxChannel(
    val wire: Int,
) {
    RPC(0),
    BULK_DOWN(1),
    BULK_UP(2),
    TELEM(3),
    ;

    companion object {
        fun fromWire(v: Int): MuxChannel? = entries.firstOrNull { it.wire == v }
    }
}

object MuxFlags {
    const val FIN = 0x01
    const val ERR = 0x02
    const val MORE = 0x04
    const val RESP = 0x08
}

object DeviceCapabilities {
    const val BOARD_V2 = 1 shl 0
    const val LC76G_EPO = 1 shl 1
    const val EPOC_V1 = 1 shl 2
    const val FIND_MY = 1 shl 3
    const val NMEA_TAP = 1 shl 4
    const val GPSL0_DL = 1 shl 5
    const val TRACK_PROFILE = 1 shl 6
    const val DISPLAY_BRIGHTNESS = 1 shl 7

    fun labels(caps: Int): List<String> =
        buildList {
            add(if (caps and BOARD_V2 != 0) "Board v2" else "Board v1")
            add(if (caps and LC76G_EPO != 0) "LC76G EPO" else "L76K CASIC")
            if (caps and EPOC_V1 != 0) add("EPOC v1")
            if (caps and FIND_MY != 0) add("Find My")
            if (caps and NMEA_TAP != 0) add("NMEA Tap")
            if (caps and GPSL0_DL != 0) add("GPSL0")
            if (caps and TRACK_PROFILE != 0) add("Profile")
            if (caps and DISPLAY_BRIGHTNESS != 0) add("OLED 调光")
        }
}

enum class TrackProfile(
    val code: Int,
    val title: String,
    val shortTitle: String,
    val hint: String,
) {
    AUTO(
        0,
        "驾车 / 高铁",
        "驾车·高铁",
        "通用/高铁模式 · 支持最高 400 km/h，静止 60s 休眠",
    ),
    WALK(
        1,
        "步行",
        "步行",
        "步行/徒步模式 · 严格精度门限，适合慢速移动",
    ),
    FLIGHT(
        2,
        "飞行",
        "飞行",
        "航空高动态模式 · 支持 1200 km/h，放宽窗边精度且禁 ALP",
    ),
    ;

    companion object {
        fun fromCode(code: Int): TrackProfile? = entries.firstOrNull { it.code == code }
    }
}

enum class DisplayBrightnessMode(
    val code: Int,
    val title: String,
    val shortTitle: String,
    val hint: String,
) {
    AUTO(
        0,
        "自动调光",
        "自动",
        "依日出日落自动切换夜间低亮/白天标准 · 息屏前 10 秒渐暗",
    ),
    DIM(
        1,
        "低亮 (Dim)",
        "低",
        "固定低亮（夜间不刺眼） · 息屏前 10 秒渐暗",
    ),
    NORMAL(
        2,
        "标准 (Normal)",
        "中",
        "固定标准亮度（室内省电均衡） · 息屏前 10 秒渐暗",
    ),
    BRIGHT(
        3,
        "高亮 (Bright)",
        "高",
        "固定最高亮度（户外强光可视） · 息屏前 10 秒渐暗",
    ),
    ;

    companion object {
        fun fromCode(code: Int): DisplayBrightnessMode? = entries.firstOrNull { it.code == code }
    }
}

enum class RpcOp(
    val wire: Int,
) {
    HELLO(0x01),
    SET_TELEMETRY(0x02),
    GET_SYS_INFO(0x03),
    LIST_DIR(0x04),
    DELETE_FILE(0x05),
    GPS_WAKEUP(0x06),
    GPS_KEEP_ALIVE(0x07),
    GET_AGNSS_INFO(0x08),
    WRITE_FIND_MY_KEYS(0x09),
    READ_FIND_MY_KEYS(0x0A),
    GET_FIND_MY_STATUS(0x0B),
    GET_PROFILE(0x0C),
    SET_PROFILE(0x0D),
    GET_BRIGHTNESS(0x0E),
    SET_BRIGHTNESS(0x0F),
}

enum class BulkDownOp(
    val wire: Int,
) {
    OPEN(0x01),
    CREDIT(0x02),
    DATA(0x03),
    ABORT(0x04),
}

enum class BulkUpOp(
    val wire: Int,
) {
    START(0x01),
    DATA(0x02),
    CREDIT(0x03),
    FINISH(0x04),
    ABORT(0x05),
}

object TelemOp {
    const val SYS_INFO = 0x01
    const val NMEA = 0x02
}

object MuxErrorCode {
    fun describe(raw: Int): String =
        when (raw) {
            1 -> "INVALID_ARG"
            2 -> "NOT_FOUND"
            3 -> "BUSY"
            4 -> "STORAGE"
            5 -> "LOW_BATTERY"
            6 -> "OFFSET_MISMATCH"
            7 -> "ABORTED"
            8 -> "UNSUPPORTED"
            9 -> "INTERNAL"
            else -> "ERR_$raw"
        }
}

data class DiscoveredTracker(
    val id: String,
    val name: String,
    val hasRealName: Boolean,
    val isMgtTracker: Boolean,
    val rssi: Int,
    val lastSeen: Long,
)

enum class BleLogLevel { INFO, OK, WARN, ERROR }

data class BleLogEntry(
    val id: String =
        java.util.UUID
            .randomUUID()
            .toString(),
    val time: Long = System.currentTimeMillis(),
    val level: BleLogLevel = BleLogLevel.INFO,
    val message: String,
)

data class TransferProgress(
    val label: String,
    val bytesDone: Int,
    val bytesTotal: Int,
    val bytesPerSec: Double,
) {
    val fraction: Double get() = if (bytesTotal > 0) min(1.0, bytesDone.toDouble() / bytesTotal) else 0.0
}

sealed interface AgnssTransferPhase {
    val isActive: Boolean get() = this != Idle

    data object Idle : AgnssTransferPhase

    data class Preparing(
        val note: String,
    ) : AgnssTransferPhase

    data class UploadingBle(
        val bytesDone: Int,
        val bytesTotal: Int,
        val bytesPerSec: Double,
    ) : AgnssTransferPhase

    data class WritingFlash(
        val sentRecords: Int,
        val totalRecords: Int,
    ) : AgnssTransferPhase

    data class InjectingCasic(
        val sentRecords: Int,
        val totalRecords: Int,
    ) : AgnssTransferPhase
}

sealed interface ConnectionPhase {
    data object Disconnected : ConnectionPhase

    data object Scanning : ConnectionPhase

    data class Connecting(
        val name: String,
    ) : ConnectionPhase

    data class Handshaking(
        val name: String,
    ) : ConnectionPhase

    data class Connected(
        val name: String,
    ) : ConnectionPhase

    val isConnected: Boolean get() = this is Connected
    val displayText: String
        get() =
            when (this) {
                Disconnected -> "未连接"
                Scanning -> "扫描设备中…"
                is Connecting -> "正在连接 $name…"
                is Handshaking -> "握手初始化 $name…"
                is Connected -> name
            }
}

data class DecodedMuxFrame(
    val channel: MuxChannel,
    val flags: Int,
    val op: Int,
    val seq: Int,
    val payload: ByteArray,
) {
    val isFin: Boolean get() = flags and MuxFlags.FIN != 0
    val isErr: Boolean get() = flags and MuxFlags.ERR != 0
    val isMore: Boolean get() = flags and MuxFlags.MORE != 0
    val isResp: Boolean get() = flags and MuxFlags.RESP != 0
}

data class HelloInfo(
    val protoVersion: Int,
    val attMtu: Int,
    val maxPayload: Int,
    val capabilities: Int,
) {
    val isBoardV2 get() = capabilities and DeviceCapabilities.BOARD_V2 != 0
    val isLc76gEpoSupported get() = capabilities and DeviceCapabilities.LC76G_EPO != 0
    val isEpocV1 get() = capabilities and DeviceCapabilities.EPOC_V1 != 0
    val isFindMy get() = capabilities and DeviceCapabilities.FIND_MY != 0
    val isNmeaTap get() = capabilities and DeviceCapabilities.NMEA_TAP != 0
    val isGpsl0Dl get() = capabilities and DeviceCapabilities.GPSL0_DL != 0
    val isTrackProfile get() = capabilities and DeviceCapabilities.TRACK_PROFILE != 0
    val isDisplayBrightness get() = capabilities and DeviceCapabilities.DISPLAY_BRIGHTNESS != 0
}

data class TelemetryConfig(
    val sysinfoIntervalDs: Int,
    val nmeaMask: Int,
    val nmeaWakeS: Int,
)

data class TelemetryStatus(
    val sysinfoIntervalDs: Int,
    val nmeaMask: Int,
    val wakeActive: Boolean,
)

enum class GpsStateKind(
    val code: Int,
    val label: String,
    val shortBadge: String,
) {
    INITIALIZING(0, "初始化", "INIT"),
    SEARCHING(1, "搜星中", "SRCH"),
    IDLE_OFF(2, "休眠待机", "SLEEP"),
    TRACKING_FIXED(3, "定位追踪", "FIX"),
    ANALYZING_STILLNESS(4, "静止检测", "STILL"),
    AGNSS_PROCESSING(5, "星历注入", "AGNSS"),
    ;

    companion object {
        fun fromCode(code: Int): GpsStateKind = entries.firstOrNull { it.code == code } ?: INITIALIZING
    }
}

/**
 * Satellite plots/NMEA are live telemetry only. Entering sleep (or boot initialization) must
 * invalidate retained GNSS data instead of leaving stale satellites on screen.
 */
internal fun gpsStateClearsGnssData(state: GpsStateKind): Boolean = state == GpsStateKind.IDLE_OFF || state == GpsStateKind.INITIALIZING

data class SysInfo(
    val version: Int,
    val latitude: Double,
    val longitude: Double,
    val altitude: Float,
    val satellites: Int,
    val hdop: Float,
    val speed: Float,
    val course: Float,
    val year: Int,
    val month: Int,
    val day: Int,
    val hour: Int,
    val minute: Int,
    val second: Int,
    val locationValid: Boolean,
    val dateTimeValid: Boolean,
    val batteryVoltage: Float,
    val gpsState: GpsStateKind,
    val keepAliveRemainingS: Int,
    val batteryPercent: Int,
    val isStationary: Boolean,
    val temperatureC: Float,
    val pressurePa: Float,
) {
    /** UTC epoch millis, or null when the device clock is not valid. */
    val utcMillis: Long?
        get() {
            if (!dateTimeValid || year < 2020) return null
            return try {
                val cal = java.util.Calendar.getInstance(TimeZone.getTimeZone("UTC"), Locale.US)
                cal.clear()
                cal.set(year, month - 1, day, hour, minute, second)
                cal.timeInMillis
            } catch (_: Exception) {
                null
            }
        }

    private fun formatLocal(
        pattern: String,
        fallback: String,
    ): String {
        val ms = utcMillis ?: return fallback
        return SimpleDateFormat(pattern, Locale.US)
            .apply {
                timeZone = TimeZone.getDefault()
            }.format(Date(ms))
    }

    val formattedLocalTime: String get() = formatLocal("HH:mm:ss", "--:--:--")
    val formattedLocalDate: String get() = formatLocal("yyyy-MM-dd", "----/--/--")
}

enum class AgnssStateKind(
    val code: Int,
    val label: String,
) {
    IDLE(0, "空闲"),
    UPLOADING(1, "上传中"),
    INJECTING(2, "写入模块中"),
    VERIFIED_OK(3, "已验证生效"),
    FAILED(4, "注入失败"),
    ;

    companion object {
        fun fromCode(code: Int): AgnssStateKind = entries.firstOrNull { it.code == code } ?: IDLE
    }
}

data class ConstellationValidity(
    val id: String,
    val label: String,
    val sets: Int,
    val expiresEpochMs: Long?,
    val remainingSeconds: Double?,
) {
    val isExpired: Boolean get() = remainingSeconds?.let { it <= 0 } ?: false
    val isExpiringSoon: Boolean get() = remainingSeconds?.let { it > 0 && it < 86_400 } ?: false
    val displayText: String
        get() {
            if (sets <= 0) return "无"
            remainingSeconds?.let { return AgnssInfo.formatCompactRemaining(it) }
            return if (sets % 4 == 0) "${sets / 4} 天" else String.format(Locale.US, "%.1f 天", sets / 4.0)
        }
}

sealed interface AgnssValidityStatus {
    data object Injecting : AgnssValidityStatus

    data object Failed : AgnssValidityStatus

    data object Empty : AgnssValidityStatus

    data object Expired : AgnssValidityStatus

    data class PartialExpired(
        val maxRemaining: Double,
    ) : AgnssValidityStatus

    data class ExpiringSoon(
        val minRemaining: Double,
        val maxRemaining: Double,
    ) : AgnssValidityStatus

    data class Valid(
        val minRemaining: Double,
        val maxRemaining: Double,
    ) : AgnssValidityStatus

    data object VerifiedNoTimestamp : AgnssValidityStatus
}

data class AgnssInfo(
    val version: Int,
    val protocolId: Int,
    val state: AgnssStateKind,
    val lastError: Int,
    val totalRecords: Int,
    val sentRecords: Int,
    val verifiedGps: Int,
    val verifiedGlonass: Int,
    val verifiedGalileo: Int,
    val verifiedBds: Int,
    val startUtc: Long,
    val expiresUtc: Long,
) {
    val isCasic: Boolean get() = protocolId == 0
    val isLc76gEpo: Boolean get() = protocolId == 1
    val protocolName: String get() = if (protocolId == 1) "LC76G Flash EPO" else "L76K CASIC"
    val totalVerifiedSets: Int get() = verifiedGps + verifiedGlonass + verifiedGalileo + verifiedBds
    val hasVerifiedSets: Boolean get() = totalVerifiedSets > 0
    val startEpochMs: Long? get() = if (startUtc > 0) startUtc * 1000 else null
    val expiresEpochMs: Long? get() = if (expiresUtc > 0) expiresUtc * 1000 else null

    fun remainingSeconds(nowMs: Long = System.currentTimeMillis()): Double? = expiresEpochMs?.let { (it - nowMs) / 1000.0 }

    fun constellationValidities(nowMs: Long = System.currentTimeMillis()): List<ConstellationValidity> {
        val items = listOf("GPS" to verifiedGps, "BDS" to verifiedBds, "GAL" to verifiedGalileo, "GLO" to verifiedGlonass)
        return items.map { (label, sets) ->
            if (sets <= 0) return@map ConstellationValidity(label, label, 0, null, null)
            val expUtc =
                when {
                    label == "GPS" && expiresUtc > 0 -> expiresUtc
                    sets == verifiedGps && expiresUtc > 0 -> expiresUtc
                    startUtc > 0 -> (startUtc + sets.toLong() * 21_600L) and 0xFFFF_FFFFL
                    else -> 0L
                }
            val expMs = if (expUtc > 0) expUtc * 1000 else null
            ConstellationValidity(label, label, sets, expMs, expMs?.let { (it - nowMs) / 1000.0 })
        }
    }

    fun validityStatus(
        nowMs: Long = System.currentTimeMillis(),
        soonThresholdSeconds: Double = 86_400.0,
    ): AgnssValidityStatus {
        if (state == AgnssStateKind.UPLOADING || state == AgnssStateKind.INJECTING) return AgnssValidityStatus.Injecting
        if (state == AgnssStateKind.FAILED && !hasVerifiedSets) return AgnssValidityStatus.Failed
        if (!hasVerifiedSets) return AgnssValidityStatus.Empty
        val activeRems = constellationValidities(nowMs).mapNotNull { it.remainingSeconds }
        if (activeRems.isEmpty()) return AgnssValidityStatus.VerifiedNoTimestamp
        val minRem = activeRems.min()
        val maxRem = activeRems.max()
        return when {
            maxRem <= 0 -> AgnssValidityStatus.Expired
            minRem <= 0 -> AgnssValidityStatus.PartialExpired(maxRem)
            minRem < soonThresholdSeconds -> AgnssValidityStatus.ExpiringSoon(minRem, maxRem)
            else -> AgnssValidityStatus.Valid(minRem, maxRem)
        }
    }

    fun needsAutoRenew(
        nowMs: Long = System.currentTimeMillis(),
        thresholdSeconds: Double = 86_400.0,
    ): Boolean =
        when (validityStatus(nowMs, thresholdSeconds)) {
            AgnssValidityStatus.Empty, AgnssValidityStatus.Expired, is AgnssValidityStatus.PartialExpired,
            is AgnssValidityStatus.ExpiringSoon,
            -> true

            else -> false
        }

    fun headlineSummary(nowMs: Long = System.currentTimeMillis()): String =
        when (val v = validityStatus(nowMs)) {
            AgnssValidityStatus.Injecting -> {
                if (totalRecords > 0) "正在写入模块 ($sentRecords/$totalRecords)" else "正在写入星历…"
            }

            AgnssValidityStatus.Failed -> {
                "星历写入失败 (错误码 $lastError)"
            }

            AgnssValidityStatus.Empty -> {
                "未注入星历"
            }

            AgnssValidityStatus.Expired -> {
                "星历已全部过期"
            }

            is AgnssValidityStatus.PartialExpired -> {
                "部分星座已过期 · 最长剩 ${formatRemainingDuration(v.maxRemaining)}"
            }

            is AgnssValidityStatus.ExpiringSoon -> {
                if (v.maxRemaining < 86400) {
                    "即将过期 · 剩余 ${formatRemainingDuration(v.maxRemaining)}"
                } else {
                    "部分星座即将过期 · 最短剩 ${formatRemainingDuration(v.minRemaining)}"
                }
            }

            is AgnssValidityStatus.Valid -> {
                if (v.maxRemaining - v.minRemaining > 12 * 3600) {
                    "全星座有效 · 最长剩 ${formatRemainingDuration(v.maxRemaining)}"
                } else {
                    "全星座有效 · 剩余 ${formatRemainingDuration(v.maxRemaining)}"
                }
            }

            AgnssValidityStatus.VerifiedNoTimestamp -> {
                "星历已生效（旧版固件无到期时间）"
            }
        }

    fun sublineSummary(nowMs: Long = System.currentTimeMillis()): String? =
        when (val v = validityStatus(nowMs)) {
            AgnssValidityStatus.Empty -> {
                "推送 EPO 星历后，冷启动定位可从 30+ 秒缩短至数秒"
            }

            is AgnssValidityStatus.Valid -> {
                val exp = expiresEpochMs
                if (exp != null) {
                    if (v.maxRemaining - v.minRemaining > 12 * 3600) {
                        val shortest =
                            constellationValidities(nowMs)
                                .filter { it.remainingSeconds != null }
                                .minByOrNull { it.remainingSeconds ?: Double.POSITIVE_INFINITY }
                        if (shortest != null) {
                            "最短(${shortest.label})剩 ${formatRemainingDuration(v.minRemaining)} · 最长至 ${formatExpiryDate(exp)}"
                        } else {
                            null
                        }
                    } else {
                        "有效期至 ${formatExpiryDate(exp)} · 芯片 Flash 已校验"
                    }
                } else {
                    null
                }
            }

            is AgnssValidityStatus.ExpiringSoon -> {
                expiresEpochMs
                    ?.takeIf { v.maxRemaining > 0 }
                    ?.let { "GPS/GLO 最长有效至 ${formatExpiryDate(it)} · 建议及时续期" }
            }

            is AgnssValidityStatus.PartialExpired -> {
                expiresEpochMs
                    ?.takeIf { v.maxRemaining > 0 }
                    ?.let { "GPS/GLO 最长有效至 ${formatExpiryDate(it)} · 建议及时续期" }
            }

            AgnssValidityStatus.Expired -> {
                expiresEpochMs?.let { "已于 ${formatExpiryDate(it)} 到期 · 请重新推送" }
            }

            else -> {
                expiresEpochMs?.let { "有效期至 ${formatExpiryDate(it)}" }
            }
        }

    companion object {
        fun formatCompactRemaining(seconds: Double): String {
            if (seconds <= 0) return "已过期"
            if (seconds >= 86400) return String.format(Locale.US, "剩 %.1f 天", seconds / 86400.0)
            val hours = (seconds / 3600).toInt()
            if (hours > 0) return "剩 $hours 小时"
            return "剩 ${max(1, (seconds / 60).toInt())} 分"
        }

        fun formatRemainingDuration(seconds: Double): String {
            val totalMinutes = max(0, (seconds / 60).toInt())
            val days = totalMinutes / (24 * 60)
            val hours = (totalMinutes % (24 * 60)) / 60
            val minutes = totalMinutes % 60
            return when {
                days > 0 -> if (hours > 0) "$days 天 $hours 小时" else "$days 天"
                hours > 0 -> if (minutes > 0) "$hours 小时 $minutes 分" else "$hours 小时"
                minutes > 0 -> "$minutes 分钟"
                else -> "< 1 分钟"
            }
        }

        fun formatExpiryDate(epochMs: Long): String =
            SimpleDateFormat("MM/dd HH:mm", Locale.US).apply { timeZone = TimeZone.getDefault() }.format(Date(epochMs))
    }
}

data class DeviceFileEntry(
    val name: String,
    val isDirectory: Boolean,
    val size: Int?,
    val path: String,
) {
    val id: String get() = path
}
