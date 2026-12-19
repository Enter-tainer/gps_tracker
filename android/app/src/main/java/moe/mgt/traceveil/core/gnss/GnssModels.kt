package moe.mgt.traceveil.core.gnss

import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

enum class ConstellationId(
    val raw: String,
    val shortName: String,
    val displayName: String,
    val colorHex: Long,
) {
    GP("GP", "GPS", "GPS", 0xFF3B82F6),
    GB("GB", "BDS", "北斗", 0xFFF5405E),
    GA("GA", "GAL", "Galileo", 0xFFF59E0B),
    GL("GL", "GLO", "GLONASS", 0xFF10BA82),
    GQ("GQ", "QZS", "QZSS", 0xFF8C5CF5),
    SB("SB", "SBAS", "SBAS", 0xFF05B5D4),
}

data class SatRecord(
    val key: String,
    val constellation: ConstellationId,
    val prn: Int,
    val elevation: Double?,
    val azimuth: Double?,
    val cn0: Int?,
    val signalId: String?,
    val signalLabel: String?,
    val inUse: Boolean,
    val seenAt: Long,
)

data class GgaFix(
    val utcTime: String,
    val latitude: Double?,
    val longitude: Double?,
    val fixQuality: Int,
    val usedSats: Int,
    val hdop: Double?,
    val altitudeM: Double?,
    val seenAt: Long,
) {
    val qualityLabel: String get() = NmeaParser.fixQualityLabel(fixQuality)
}

data class RmcFix(
    val utcTime: String,
    val utcDate: String,
    val active: Boolean,
    val latitude: Double?,
    val longitude: Double?,
    val speedKmh: Double?,
    val courseDeg: Double?,
    val mode: String?,
    val seenAt: Long,
)

data class GsaDop(
    val constellation: ConstellationId?,
    val fixType: Int,
    val activePrns: List<Int>,
    val pdop: Double?,
    val hdop: Double?,
    val vdop: Double?,
    val seenAt: Long,
)

data class PqtmEpe(
    val version: Int,
    val northM: Double,
    val eastM: Double,
    val downM: Double,
    val epe2dM: Double,
    val epe3dM: Double,
    val seenAt: Long,
)

data class Cn0TrendSample(
    val id: String =
        java.util.UUID
            .randomUUID()
            .toString(),
    val timestamp: Long,
    val maxCn0: Int,
    val top4MeanCn0: Double,
    val meanCn0: Double,
    val trackedCount: Int,
    val epe2dM: Double?,
)

data class PositionSample(
    val lat: Double,
    val lon: Double,
    val altM: Double?,
    val epe2dM: Double?,
    val time: Long,
)

data class DriftPoint(
    val eastM: Double,
    val northM: Double,
    val ageRatio: Double,
)

data class DriftStats(
    val originLat: Double,
    val originLon: Double,
    val points: List<DriftPoint>,
    val cep50M: Double,
    val cep95M: Double,
    val maxM: Double,
    val lastRadiusM: Double,
    val scaleM: Double,
)

data class SectorSignal(
    val sectorIdx: Int,
    val startDeg: Double,
    val endDeg: Double,
    val avgCn0: Double?,
    val trackedCount: Int,
    val visibleCount: Int,
)

data class BaselineSnapshot(
    val savedAt: Long,
    val highCn0: Double,
    val meanCn0: Double,
    val trackedCount: Int,
    val epe2dM: Double?,
)

data class GnssSkyState(
    val satellites: List<SatRecord> = emptyList(),
    val lastGga: GgaFix? = null,
    val lastRmc: RmcFix? = null,
    val lastEpe: PqtmEpe? = null,
    val pdop: Double? = null,
    val hdop: Double? = null,
    val vdop: Double? = null,
    val fixType: Int = 1,
    val trend: List<Cn0TrendSample> = emptyList(),
    val positionHistory: List<PositionSample> = emptyList(),
    val rawNmeaLines: List<String> = emptyList(),
    val baseline: BaselineSnapshot? = null,
    val lockedOrigin: Pair<Double, Double>? = null,
    val ttffStartAt: Long? = null,
    val ttffCompletedS: Double? = null,
    val isPaused: Boolean = false,
) {
    val fixDimensionAndQualityLabel: String
        get() {
            val q = lastGga?.fixQuality ?: 0
            val qText = NmeaParser.fixQualityLabel(q)
            if (q == 0) return qText
            return when (fixType) {
                3 -> "3D · $qText"
                2 -> "2D · $qText"
                else -> qText
            }
        }

    /** All satellites with a positive C/N0, including multi-frequency entries (iOS parity). */
    val trackedCount: Int get() = satellites.count { (it.cn0 ?: 0) > 0 }
    val maxCn0: Int? get() = satellites.mapNotNull { it.cn0 }.maxOrNull()
    val meanCn0: Double?
        get() {
            val vals = satellites.mapNotNull { it.cn0 }
            return if (vals.isEmpty()) null else vals.sum().toDouble() / vals.size
        }
    val top4MeanCn0: Double?
        get() {
            val vals = satellites.mapNotNull { it.cn0 }.sortedDescending().take(4)
            return if (vals.isEmpty()) null else vals.sum().toDouble() / vals.size
        }
}

sealed interface ParsedNmeaEvent {
    data class Gsv(
        val sats: List<SatRecord>,
    ) : ParsedNmeaEvent

    data class Gga(
        val fix: GgaFix,
    ) : ParsedNmeaEvent

    data class Rmc(
        val fix: RmcFix,
    ) : ParsedNmeaEvent

    data class Gsa(
        val dop: GsaDop,
    ) : ParsedNmeaEvent

    data class PqtmEpeEvent(
        val epe: PqtmEpe,
    ) : ParsedNmeaEvent
}

object NmeaParser {
    fun fixQualityLabel(quality: Int): String =
        when (quality) {
            0 -> "无定位"
            1 -> "SPS 定位"
            2 -> "DGPS / SBAS"
            4 -> "RTK 固定"
            5 -> "RTK 浮点"
            6 -> "航位推算"
            else -> "Fix($quality)"
        }

    fun constellationOf(
        talker: String,
        prn: Int,
    ): ConstellationId {
        val t = talker.uppercase()
        if (t == "BD" || t == "GB") return ConstellationId.GB
        if (t == "GA") return ConstellationId.GA
        if (t == "GL") return ConstellationId.GL
        if (t == "GQ") return ConstellationId.GQ
        if (prn in 193..200) return ConstellationId.GQ
        if (prn in 65..96) return ConstellationId.GL
        if ((t == "GP" || t == "GN") && (prn in 33..64 || prn in 120..158)) return ConstellationId.SB
        return ConstellationId.GP
    }

    fun decodeSignalName(
        constellation: ConstellationId,
        signalId: String?,
    ): String? {
        val raw = signalId?.trim()?.uppercase().orEmpty()
        if (raw.isEmpty() || raw == "0") return null
        return when (constellation) {
            ConstellationId.GP -> {
                when (raw) {
                    "1" -> "L1 C/A";
                    "6" -> "L2C";
                    "7", "8" -> "L5";
                    else -> "S$raw"
                }
            }

            ConstellationId.GB -> {
                when (raw) {
                    "1" -> "B1I";
                    "3" -> "B1C";
                    "5" -> "B2a";
                    "B" -> "B2I";
                    else -> "S$raw"
                }
            }

            ConstellationId.GA -> {
                when (raw) {
                    "7" -> "E1";
                    "1" -> "E5a";
                    "2" -> "E5b";
                    else -> "S$raw"
                }
            }

            ConstellationId.GL -> {
                when (raw) {
                    "1" -> "L1OF";
                    "3" -> "L2OF";
                    else -> "S$raw"
                }
            }

            ConstellationId.GQ -> {
                when (raw) {
                    "1" -> "L1 C/A";
                    "4" -> "L1S";
                    "7", "8" -> "L5";
                    else -> "S$raw"
                }
            }

            ConstellationId.SB -> {
                "L1"
            }
        }
    }

    fun parseLine(
        line: String,
        now: Long = System.currentTimeMillis(),
    ): ParsedNmeaEvent? {
        val trimmed = line.trim()
        if (!trimmed.startsWith("$")) return null
        val body = trimmed.drop(1).substringBefore("*")
        if (body.isEmpty()) return null
        val fields = body.split(",")
        if (fields.isEmpty()) return null
        val head = fields[0].uppercase()
        return when {
            head.endsWith("GSV") -> parseGsv(fields, now)
            head.endsWith("GGA") -> parseGga(fields, now)?.let { ParsedNmeaEvent.Gga(it) }
            head.endsWith("RMC") -> parseRmc(fields, now)?.let { ParsedNmeaEvent.Rmc(it) }
            head.endsWith("GSA") -> parseGsa(fields, now)?.let { ParsedNmeaEvent.Gsa(it) }
            head == "PQTMEPE" -> parsePqtmEpe(fields, now)?.let { ParsedNmeaEvent.PqtmEpeEvent(it) }
            else -> null
        }
    }

    fun computeDriftStats(
        samples: List<PositionSample>,
        lockedOrigin: Pair<Double, Double>? = null,
    ): DriftStats? {
        if (samples.isEmpty()) return null
        val n = samples.size
        val originLat = lockedOrigin?.first ?: (samples.sumOf { it.lat } / n)
        val originLon = lockedOrigin?.second ?: (samples.sumOf { it.lon } / n)
        val cosLat = max(0.01, cos(originLat * Math.PI / 180.0))
        val metersPerDegLat = 111_320.0
        val points = ArrayList<DriftPoint>(n)
        val radii = ArrayList<Double>(n)
        samples.forEachIndexed { i, s ->
            val northM = (s.lat - originLat) * metersPerDegLat
            val eastM = (s.lon - originLon) * metersPerDegLat * cosLat
            val r = hypot(eastM, northM)
            radii += r
            points += DriftPoint(eastM, northM, if (n == 1) 1.0 else i.toDouble() / (n - 1))
        }
        val sorted = radii.sorted()

        fun pct(p: Double): Double = sorted[min(sorted.count() - 1, (sorted.count() * p).toInt())]
        val cep50 = pct(0.5)
        val cep95 = pct(0.95)
        val maxM = sorted.lastOrNull() ?: 0.0
        val lastRadius = radii.lastOrNull() ?: 0.0
        val needed = max(maxM * 1.25, 0.5)
        val scales = listOf(0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 250.0)
        val scaleM = scales.firstOrNull { it >= needed } ?: (ceil(needed / 50.0) * 50.0)
        return DriftStats(originLat, originLon, points, cep50, cep95, maxM, lastRadius, scaleM)
    }

    fun computeSectorSignals(
        sats: List<SatRecord>,
        sectorCount: Int = 12,
    ): List<SectorSignal> {
        val step = 360.0 / sectorCount
        val sums = DoubleArray(sectorCount)
        val tracked = IntArray(sectorCount)
        val visible = IntArray(sectorCount)
        for (sat in sats) {
            val az = sat.azimuth ?: continue
            val norm = ((az % 360.0) + 360.0) % 360.0
            val idx = min(sectorCount - 1, (norm / step).toInt())
            visible[idx]++
            val cn0 = sat.cn0
            if (cn0 != null && cn0 > 0) {
                sums[idx] += cn0.toDouble()
                tracked[idx]++
            }
        }
        return (0 until sectorCount).map { idx ->
            SectorSignal(
                idx,
                idx * step,
                (idx + 1) * step,
                if (tracked[idx] > 0) sums[idx] / tracked[idx] else null,
                tracked[idx],
                visible[idx],
            )
        }
    }

    private fun parseDouble(raw: String?): Double? {
        val s = raw?.trim().orEmpty()
        if (s.isEmpty()) return null
        val v = s.toDoubleOrNull() ?: return null
        return if (v.isFinite()) v else null
    }

    private fun parseCoord(
        raw: String?,
        hemi: String?,
    ): Double? {
        val value = parseDouble(raw) ?: return null
        val h = hemi?.trim()?.uppercase() ?: return null
        val deg = kotlin.math.floor(value / 100.0)
        val min = value - deg * 100.0
        var dec = deg + min / 60.0
        if (h == "S" || h == "W") {
            dec = -dec
        } else if (h != "N" && h != "E") {
            return null
        }
        return if (dec.isFinite()) dec else null
    }

    private fun parseGsv(
        fields: List<String>,
        now: Long,
    ): ParsedNmeaEvent? {
        if (fields.size < 4) return null
        val talker = fields[0].take(2).uppercase()
        val satFieldCount = fields.size - 4
        val hasSignalId = satFieldCount > 0 && satFieldCount % 4 == 1
        val signalId = if (hasSignalId) fields.last().trim().takeIf { it.isNotEmpty() } else null
        val tupleEnd = if (hasSignalId) fields.size - 1 else fields.size
        val sats = ArrayList<SatRecord>()
        var i = 4
        while (i + 3 < tupleEnd) {
            val prnD = parseDouble(fields[i])
            if (prnD != null && prnD > 0) {
                val prn = prnD.toInt()
                val el = parseDouble(fields[i + 1])?.let { max(0.0, min(90.0, it)) }
                val az = parseDouble(fields[i + 2])?.let { ((it % 360.0) + 360.0) % 360.0 }
                val rawCn0 = parseDouble(fields[i + 3])
                val cn0 = if (rawCn0 != null && rawCn0 > 0) rawCn0.roundToInt() else null
                val const = constellationOf(talker, prn)
                val sigLabel = decodeSignalName(const, signalId)
                val key = if (signalId != null) "${const.raw}$prn#$signalId" else "${const.raw}$prn"
                sats += SatRecord(key, const, prn, el, az, cn0, signalId, sigLabel, false, now)
            }
            i += 4
        }
        return ParsedNmeaEvent.Gsv(sats)
    }

    private fun parseGga(
        fields: List<String>,
        now: Long,
    ): GgaFix? {
        if (fields.size < 13) return null
        return GgaFix(
            utcTime = fields[1],
            latitude = parseCoord(fields[2], fields[3]),
            longitude = parseCoord(fields[4], fields[5]),
            fixQuality = (parseDouble(fields[6]) ?: 0.0).toInt(),
            usedSats = (parseDouble(fields[7]) ?: 0.0).toInt(),
            hdop = parseDouble(fields[8]),
            altitudeM = parseDouble(fields[9]),
            seenAt = now,
        )
    }

    private fun parseRmc(
        fields: List<String>,
        now: Long,
    ): RmcFix? {
        if (fields.size < 10) return null
        return RmcFix(
            utcTime = fields[1],
            utcDate = fields[9],
            active = fields[2].trim().uppercase() == "A",
            latitude = parseCoord(fields[3], fields[4]),
            longitude = parseCoord(fields[5], fields[6]),
            speedKmh = parseDouble(fields[7])?.times(1.852),
            courseDeg = parseDouble(fields[8]),
            mode = if (fields.size > 12) fields[12].trim() else null,
            seenAt = now,
        )
    }

    private fun systemIdToConstellation(
        sysId: Int?,
        talker: String,
    ): ConstellationId? {
        when (sysId) {
            1 -> return ConstellationId.GP
            2 -> return ConstellationId.GL
            3 -> return ConstellationId.GA
            4 -> return ConstellationId.GB
            5 -> return ConstellationId.GQ
        }
        return when (talker.uppercase()) {
            "GP" -> ConstellationId.GP
            "GL" -> ConstellationId.GL
            "GA" -> ConstellationId.GA
            "GB", "BD" -> ConstellationId.GB
            "GQ" -> ConstellationId.GQ
            else -> null
        }
    }

    private fun parseGsa(
        fields: List<String>,
        now: Long,
    ): GsaDop? {
        if (fields.size < 18) return null
        val talker = fields[0].take(2).uppercase()
        val fixType = (parseDouble(fields[2]) ?: 1.0).toInt()
        val prns = ArrayList<Int>()
        for (idx in 3..14) {
            val p = parseDouble(fields[idx])
            if (p != null && p > 0) prns += p.toInt()
        }
        val sysId = if (fields.size >= 19) parseDouble(fields[18])?.toInt() else null
        return GsaDop(
            constellation = systemIdToConstellation(sysId, talker),
            fixType = fixType,
            activePrns = prns,
            pdop = parseDouble(fields[15]),
            hdop = parseDouble(fields[16]),
            vdop = parseDouble(fields[17]),
            seenAt = now,
        )
    }

    private fun parsePqtmEpe(
        fields: List<String>,
        now: Long,
    ): PqtmEpe? {
        if (fields.size < 7) return null
        val ver = parseDouble(fields[1]) ?: return null
        val n = parseDouble(fields[2]) ?: return null
        val e = parseDouble(fields[3]) ?: return null
        val d = parseDouble(fields[4]) ?: return null
        val e2d = parseDouble(fields[5]) ?: return null
        val e3d = parseDouble(fields[6]) ?: return null
        return PqtmEpe(ver.toInt(), n, e, d, e2d, e3d, now)
    }
}
