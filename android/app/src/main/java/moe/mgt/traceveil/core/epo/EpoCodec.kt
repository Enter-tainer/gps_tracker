package moe.mgt.traceveil.core.epo

import java.io.ByteArrayOutputStream
import kotlin.math.min

/**
 * EPO 错误。文案与 iOS `EpoError.errorDescription` 逐字一致。
 */
sealed class EpoError(
    message: String,
) : Exception(message) {
    class InvalidLength(
        val length: Int,
    ) : EpoError("EPO 数据长度无效 ($length B)")

    class ChecksumMismatch(
        val offset: Int,
    ) : EpoError("EPO 记录校验失败 (offset $offset)")

    class UnknownSvid(
        val svid: Int,
    ) : EpoError("未知 EPO SVID: $svid")

    data object EmptySelection : EpoError("没有筛选出有效的 EPO 星历记录")

    class NetworkError(
        val detail: String,
    ) : EpoError("星历下载失败: $detail")

    data object NoCachedBundle : EpoError("本机尚无离线星历缓存，请先在有网时更新")
}

/** EPOC v1 解码错误类别（与固件 `epo_codec.rs::EpocError` 对齐，仅用于测试/自检解码器）。 */
enum class EpocDecodeError {
    BAD_MAGIC,
    UNSUPPORTED_VERSION,
    INVALID_HEADER,
    INVALID_BLOCK_HEADER,
    INVALID_BLOCK_BODY,
    INVALID_SVID,
    SIZE_MISMATCH,
    LZ4_CORRUPT,
    CRC_MISMATCH,
    TRAILING_DATA,
    INCOMPLETE_STREAM,
}

class EpocDecodeException(
    val error: EpocDecodeError,
    message: String,
) : Exception(message)

/** 一条已通过校验的 72 字节 EPO 记录头信息。 */
data class EpoRecordInfo(
    val svid: Int,
    val hour: Int,
    val constellation: String?,
)

/**
 * EPO 校验 / 选星 / EPOC v1 压缩（含 raw LZ4 block 压缩器与仅供测试的 EPOC 解码器）。
 *
 * 逐行移植自 `ios/Traceveil/Core/EpoCodec.swift`（EpoCodec 部分，1-481 行）；
 * EPOC 线格式与固件 `firmware/src/gnss/epo_codec.rs` 的解码器一致。
 */
object EpoCodec {
    const val RECORD_BYTES = 72
    val EPOC_MAGIC: ByteArray = byteArrayOf(0x45, 0x50, 0x43, 0x31) // "EPC1"
    const val EPOC_VERSION = 1
    const val EPOC_MAX_BLOCK_RECORDS = 64
    const val EPOC_BUF_BYTES = 4608
    const val BLOCK_FLAG_LZ4 = 0x01
    const val BLOCK_FLAG_RESET_PREV = 0x02

    const val DEFAULT_DATA_URL = "https://agnss.mgt.moe/api/epo"
    const val DEFAULT_MANIFEST_URL = "https://agnss.mgt.moe/api/epo/manifest"

    /** 固件 `MAX_EPO_BUNDLE_BYTES`（5120 条记录）。仅解码器用于头校验。 */
    private const val MAX_EPO_BUNDLE_BYTES = 368_640

    private val CRC32_TABLE: IntArray =
        IntArray(256) { i ->
            var c = i
            repeat(8) {
                c = if ((c and 1) != 0) 0xEDB88320.toInt() xor (c ushr 1) else c ushr 1
            }
            c
        }

    // ---------------------------------------------------------------- CRC32

    /**
     * 与 Swift `crc32Update(_:data:)` 逐位一致：进入时取反、离开时取反，
     * 因此 `crc32Update(0u, bytes)` 即标准 IEEE 802.3 CRC-32，
     * `crc32Update(crc32Update(0u, a), b)` 等价于对 `a + b` 一次计算。
     */
    fun crc32Update(
        crc: UInt,
        data: ByteArray,
    ): UInt {
        var c = crc.toInt() xor -1
        for (b in data) {
            c = CRC32_TABLE[(c xor b.toInt()) and 0xFF] xor (c ushr 8)
        }
        return (c xor -1).toUInt()
    }

    fun crc32Update(
        crc: Int,
        data: ByteArray,
    ): Int = crc32Update(crc.toUInt(), data).toInt()

    fun crc32(data: ByteArray): UInt = crc32Update(0u, data)

    private fun crc32UpdateRange(
        crc: UInt,
        data: ByteArray,
        offset: Int,
        length: Int,
    ): UInt {
        var c = crc.toInt() xor -1
        val end = offset + length
        var i = offset
        while (i < end) {
            c = CRC32_TABLE[(c xor data[i].toInt()) and 0xFF] xor (c ushr 8)
            i++
        }
        return (c xor -1).toUInt()
    }

    // ------------------------------------------------------------ SVID 映射

    /**
     * SVID → 星座代码（"G"/"R"/"E"/"C"）；0/254/255 返回 null；其余未定义 SVID 抛 [EpoError.UnknownSvid]。
     */
    fun constellationOf(svid: Int): String? {
        if (svid == 0 || svid == 254 || svid == 255) return null
        if (svid in 1..32) return "G"
        if (svid in 65..88) return "R"
        if (svid in 101..136) return "E"
        if (svid in 190..253) return "C"
        throw EpoError.UnknownSvid(svid and 0xFF)
    }

    fun sysId(code: String): Int =
        when (code) {
            "G" -> 0
            "R" -> 1
            "E" -> 2
            else -> 3
        }

    /** `(sysId, svid)` → 0..63 预测器槽位；不合法抛 [EpoError.UnknownSvid]。 */
    fun slotOf(
        sysId: Int,
        svid: Int,
    ): Int =
        when (sysId) {
            0 -> if (svid in 1..32) svid - 1 else throw EpoError.UnknownSvid(svid)
            1 -> if (svid in 65..88) svid - 65 else throw EpoError.UnknownSvid(svid)
            2 -> if (svid in 101..136) svid - 101 else throw EpoError.UnknownSvid(svid)
            3 -> if (svid in 190..253) svid - 190 else throw EpoError.UnknownSvid(svid)
            else -> throw EpoError.UnknownSvid(svid)
        }

    // ---------------------------------------------------------- 记录校验/选星

    /**
     * 校验 `offset` 处 72 字节记录：W0..W16 异或 == W17（LE u32）。返回 SVID / gps_hour / 星座。
     */
    fun validateRecord(
        data: ByteArray,
        offset: Int,
    ): EpoRecordInfo {
        var xor = 0
        for (w in 0 until 17) {
            xor = xor xor readU32LE(data, offset + w * 4)
        }
        val stored = readU32LE(data, offset + 68)
        if (xor != stored) throw EpoError.ChecksumMismatch(offset)
        val w0 = readU32LE(data, offset)
        val svid = (w0 ushr 24) and 0xFF
        val hour = w0 and 0x00FF_FFFF
        val sys = constellationOf(svid)
        return EpoRecordInfo(svid, hour, sys)
    }

    private fun collectValidSlices(
        rawData: ByteArray,
        startOffset: Int,
        byteLength: Int,
        hourLimit: Int?,
    ): List<ByteArray> {
        val slices = ArrayList<ByteArray>()
        // Swift 对负偏移未做保护（会越界崩溃）；Android 视为空区间。
        if (startOffset < 0 || byteLength <= 0 || startOffset >= rawData.size) return slices
        val end = min(rawData.size, startOffset + byteLength)
        val seenHours = HashMap<String, MutableSet<Int>>()

        var off = startOffset
        while (off + RECORD_BYTES <= end) {
            val rec = validateRecord(rawData, off)
            val sys = rec.constellation
            if (sys == null) {
                off += RECORD_BYTES
                continue
            }
            if (hourLimit != null) {
                val set = seenHours.getOrPut(sys) { HashSet() }
                if (!set.contains(rec.hour)) {
                    if (set.size >= hourLimit) {
                        off += RECORD_BYTES
                        continue
                    }
                    set.add(rec.hour)
                }
            }
            slices.add(rawData.copyOfRange(off, off + RECORD_BYTES))
            off += RECORD_BYTES
        }
        return slices
    }

    /**
     * 按档位筛选可上传记录。
     *
     * - 14d：全量合法记录（不限制 hour），保留原始顺序；SVID 0/254/255 的记录跳过（但仍先校验 XOR）。
     * - 3d：manifest 同时存在 `EPO_GR_3_1.DAT` / `EPO_GAL_7.DAT` / `EPO_BDS_3.DAT` 时按
     *   GR(不限 hour) → GAL(12 个不同 hour) → BDS(不限 hour) 顺序取各自区间；
     *   否则回退为全量、每个星座最多 12 个不同 hour。
     */
    fun selectProfile(
        rawData: ByteArray,
        manifest: EpoManifest,
        profile: EpoProfile,
    ): EpoSelection {
        if (rawData.isEmpty() || rawData.size % RECORD_BYTES != 0) {
            throw EpoError.InvalidLength(rawData.size)
        }

        val selected = ArrayList<ByteArray>()
        val limit3d = 12 // 12 * 6h = 3 days

        if (profile == EpoProfile.FOURTEEN_DAY) {
            selected.addAll(collectValidSlices(rawData, 0, rawData.size, null))
        } else {
            val gr31 = manifest.sources.firstOrNull { it.name == "EPO_GR_3_1.DAT" }
            val gal7 = manifest.sources.firstOrNull { it.name == "EPO_GAL_7.DAT" }
            val bds3 = manifest.sources.firstOrNull { it.name == "EPO_BDS_3.DAT" }
            if (gr31 != null && gal7 != null && bds3 != null) {
                selected.addAll(collectValidSlices(rawData, gr31.offset, gr31.bytes, null))
                selected.addAll(collectValidSlices(rawData, gal7.offset, gal7.bytes, limit3d))
                selected.addAll(collectValidSlices(rawData, bds3.offset, bds3.bytes, null))
            } else {
                selected.addAll(collectValidSlices(rawData, 0, rawData.size, limit3d))
            }
        }

        if (selected.isEmpty()) throw EpoError.EmptySelection

        val payload = ByteArray(selected.size * RECORD_BYTES)
        val hourSets =
            LinkedHashMap<String, MutableSet<Int>>().apply {
                put("G", HashSet())
                put("R", HashSet())
                put("E", HashSet())
                put("C", HashSet())
            }
        var cursor = 0
        for (slice in selected) {
            slice.copyInto(payload, cursor)
            cursor += RECORD_BYTES
            val w0 = readU32LE(slice, 0)
            val svid = (w0 ushr 24) and 0xFF
            val sys = constellationOf(svid)
            if (sys != null) hourSets.getValue(sys).add(w0 and 0x00FF_FFFF)
        }
        val counts: Map<String, Int> = hourSets.mapValues { it.value.size }
        return EpoSelection(payload = payload, recordCount = selected.size, setsBySystem = counts)
    }

    // ------------------------------------------------------- LZ4 raw block 压缩

    /**
     * 标准 raw LZ4 block 压缩器，逐字节移植自 Swift `EpoCodec.lz4CompressBlock`
     * （与 `frontend/src/modules/agnss/EpoCodec.ts::lz4CompressBlock` 镜像）。
     * 输出不含 frame magic/长度/校验，可由固件 `lz4_decompress_block` 解码。
     */
    fun lz4CompressBlock(srcData: ByteArray): ByteArray {
        val src = srcData
        val n = src.size
        val out = ByteArrayOutputStream(n + 16)

        fun emitLen(len: Int) {
            var rem = len
            while (rem >= 255) {
                out.write(255)
                rem -= 255
            }
            out.write(rem)
        }

        if (n <= 12) {
            out.write((min(n, 15) shl 4) and 0xFF)
            if (n >= 15) emitLen(n - 15)
            out.write(src)
            return out.toByteArray()
        }

        val hashBits = 13
        val hashSize = 1 shl hashBits
        val head = IntArray(hashSize) { -1 }
        val prev = IntArray(n) { -1 }
        val golden = 0x9E3779B1.toInt() // 2_654_435_761 (wrapping u32)

        fun hash4(idx: Int): Int {
            val v =
                (src[idx].toInt() and 0xFF) or
                    ((src[idx + 1].toInt() and 0xFF) shl 8) or
                    ((src[idx + 2].toInt() and 0xFF) shl 16) or
                    ((src[idx + 3].toInt() and 0xFF) shl 24)
            return ((v * golden) ushr (32 - hashBits)) and (hashSize - 1)
        }

        fun insertAt(idx: Int) {
            val h = hash4(idx)
            prev[idx] = head[h]
            head[h] = idx
        }

        var anchor = 0
        var i = 0
        val mfLimit = n - 12
        val matchLimit = n - 5

        while (i <= mfLimit) {
            val h = hash4(i)
            var cand = head[h]
            prev[i] = cand
            head[h] = i

            var bestPos = -1
            var bestLen = 3
            var steps = 0

            while (cand >= 0 && steps < 16) {
                val dist = i - cand
                if (dist <= 0 || dist > 65535) break
                if (src[cand] == src[i] &&
                    src[cand + 1] == src[i + 1] &&
                    src[cand + 2] == src[i + 2] &&
                    src[cand + 3] == src[i + 3]
                ) {
                    var ml = 4
                    while (i + ml < matchLimit && src[cand + ml] == src[i + ml]) {
                        ml += 1
                    }
                    if (ml > bestLen) {
                        bestLen = ml
                        bestPos = cand
                    }
                }
                cand = prev[cand]
                steps += 1
            }

            if (bestPos >= 0) {
                val litLen = i - anchor
                val mCode = bestLen - 4
                out.write((min(litLen, 15) shl 4) or min(mCode, 15))
                if (litLen >= 15) emitLen(litLen - 15)
                if (anchor < i) out.write(src, anchor, i - anchor)

                val off = i - bestPos
                out.write(off and 0xFF)
                out.write((off ushr 8) and 0xFF)
                if (mCode >= 15) emitLen(mCode - 15)

                val endMatch = i + bestLen
                if (i + 1 < endMatch) {
                    for (k in (i + 1) until min(endMatch, mfLimit + 1)) {
                        insertAt(k)
                    }
                }
                i = endMatch
                anchor = i
            } else {
                i += 1
            }
        }

        val tailLit = n - anchor
        out.write((min(tailLit, 15) shl 4) and 0xFF)
        if (tailLit >= 15) emitLen(tailLit - 15)
        if (anchor < n) out.write(src, anchor, n - anchor)
        return out.toByteArray()
    }

    // ----------------------------------------------------------- EPOC v1 编码

    private class RecItem(
        val svid: Int,
        val body: ByteArray,
        val raw72: ByteArray,
    )

    private class SetGroup(
        val hour: Int,
        val items: MutableList<RecItem>,
    )

    /**
     * 将 72 字节对齐的原始 EPO 记录压缩为 EPOC v1 流。
     *
     * @param rawRecords 未压缩原始记录（必须非空且为 72 的倍数，每条 XOR 校验合法且非 sentinel SVID）
     * @param maxBlockRecords 每个 block 最多记录数，默认 64（合法范围 1..64；固件只接受 ≤64 的流头）
     */
    fun compressToEpocV1(
        rawRecords: ByteArray,
        maxBlockRecords: Int = EPOC_MAX_BLOCK_RECORDS,
    ): ByteArray {
        if (rawRecords.isEmpty() || rawRecords.size % RECORD_BYTES != 0) {
            throw EpoError.InvalidLength(rawRecords.size)
        }

        val bySys = List(4) { ArrayList<SetGroup>() }
        var off = 0
        while (off < rawRecords.size) {
            val info = validateRecord(rawRecords, off)
            val sysCode = info.constellation ?: throw EpoError.UnknownSvid(info.svid)
            val sid = sysId(sysCode)
            val raw72 = rawRecords.copyOfRange(off, off + RECORD_BYTES)
            val body = rawRecords.copyOfRange(off + 4, off + 68)
            val item = RecItem(info.svid, body, raw72)
            val groups = bySys[sid]
            if (groups.isNotEmpty() && groups.last().hour == info.hour) {
                groups.last().items.add(item)
            } else {
                groups.add(SetGroup(info.hour, arrayListOf(item)))
            }
            off += RECORD_BYTES
        }

        val out = ByteArrayOutputStream(rawRecords.size + 64)
        out.write(EPOC_MAGIC)
        out.write(EPOC_VERSION)
        out.write(0)
        writeU16LE(out, maxBlockRecords and 0xFFFF)
        writeU32LE(out, rawRecords.size)

        var crc: UInt = 0u

        for (sid in 0 until 4) {
            val sets = bySys[sid]
            if (sets.isEmpty()) continue

            val prevValid = BooleanArray(64)
            val prevBody = Array(64) { ByteArray(64) }

            var sIdx = 0
            while (sIdx < sets.size) {
                val blockSets = ArrayList<SetGroup>()
                var blockRecs = 0
                var headerBytes = 1

                while (sIdx < sets.size && blockSets.size < 255) {
                    val candidate = sets[sIdx]
                    val candRecs = candidate.items.size
                    if (candRecs > maxBlockRecords) {
                        if (blockSets.isNotEmpty()) break
                        val take = min(maxBlockRecords, candRecs)
                        blockSets.add(SetGroup(candidate.hour, ArrayList(candidate.items.take(take))))
                        if (take < candRecs) {
                            sets[sIdx] = SetGroup(candidate.hour, ArrayList(candidate.items.drop(take)))
                        } else {
                            sIdx += 1
                        }
                        blockRecs = take
                        headerBytes = 1 + 5 + take
                        break
                    }
                    val nextRecs = blockRecs + candRecs
                    val nextHeaderBytes = headerBytes + 5 + candRecs
                    val nextPlainBytes = nextHeaderBytes + nextRecs * 64
                    if (blockSets.isNotEmpty() &&
                        (nextRecs > maxBlockRecords || nextPlainBytes > EPOC_BUF_BYTES)
                    ) {
                        break
                    }
                    blockSets.add(candidate)
                    blockRecs = nextRecs
                    headerBytes = nextHeaderBytes
                    sIdx += 1
                }

                val plainLen = headerBytes + blockRecs * 64
                val plain = ByteArray(plainLen)
                plain[0] = blockSets.size.toByte()
                var cursor = 1
                val deltas = ArrayList<ByteArray>(blockRecs)

                for (grp in blockSets) {
                    val hour = grp.hour
                    plain[cursor] = (hour and 0xFF).toByte()
                    plain[cursor + 1] = ((hour ushr 8) and 0xFF).toByte()
                    plain[cursor + 2] = ((hour ushr 16) and 0xFF).toByte()
                    plain[cursor + 3] = ((hour ushr 24) and 0xFF).toByte()
                    plain[cursor + 4] = grp.items.size.toByte()
                    cursor += 5

                    for (item in grp.items) {
                        plain[cursor] = item.svid.toByte()
                        cursor += 1
                        val slot = slotOf(sid, item.svid)
                        val d = ByteArray(64)
                        if (prevValid[slot]) {
                            val p = prevBody[slot]
                            for (b in 0 until 64) {
                                d[b] = (item.body[b].toInt() xor p[b].toInt()).toByte()
                            }
                        } else {
                            item.body.copyInto(d)
                        }
                        prevBody[slot] = item.body
                        prevValid[slot] = true
                        deltas.add(d)
                        crc = crc32Update(crc, item.raw72)
                    }
                }

                // 位面转置：plain[delta_start + b * blockRecs + r] = deltas[r][b]
                for (b in 0 until 64) {
                    val laneOff = cursor + b * blockRecs
                    for (r in 0 until blockRecs) {
                        plain[laneOff + r] = deltas[r][b]
                    }
                }

                val lz4 = lz4CompressBlock(plain)
                val useLz4 = lz4.size < plain.size
                val payload = if (useLz4) lz4 else plain

                out.write(sid)
                out.write(if (useLz4) BLOCK_FLAG_LZ4 else 0)
                writeU16LE(out, plain.size)
                writeU16LE(out, payload.size)
                out.write(payload)
            }
        }

        writeU32LE(out, crc.toInt())
        return out.toByteArray()
    }

    // ----------------------------------------------------------- EPOC v1 解码

    /**
     * 仅供测试/端到端自检：按固件 `epo_codec.rs` 状态机语义解码 EPOC v1 流。
     * 成功返回完整原始 72 字节记录串；失败抛 [EpocDecodeException]。
     */
    fun decompressEpocV1(wire: ByteArray): ByteArray {
        if (wire.size < 12) {
            throw EpocDecodeException(EpocDecodeError.INCOMPLETE_STREAM, "EPOC 流头不完整 (${wire.size} B)")
        }
        for (i in 0 until 4) {
            if (wire[i] != EPOC_MAGIC[i]) {
                throw EpocDecodeException(EpocDecodeError.BAD_MAGIC, "EPOC magic 不是 EPC1")
            }
        }
        if ((wire[4].toInt() and 0xFF) != EPOC_VERSION) {
            throw EpocDecodeException(EpocDecodeError.UNSUPPORTED_VERSION, "不支持的 EPOC 版本")
        }
        if ((wire[5].toInt() and 0xFF) != 0) {
            throw EpocDecodeException(EpocDecodeError.INVALID_HEADER, "EPOC 流头 flags 非 0")
        }
        val maxBlockRecords = readU16LE(wire, 6)
        if (maxBlockRecords == 0 || maxBlockRecords > EPOC_MAX_BLOCK_RECORDS) {
            throw EpocDecodeException(EpocDecodeError.INVALID_HEADER, "EPOC max_block_records 非法 ($maxBlockRecords)")
        }
        val expectedRaw = readU32LE(wire, 8)
        if (expectedRaw <= 0 || expectedRaw > MAX_EPO_BUNDLE_BYTES || expectedRaw % RECORD_BYTES != 0) {
            throw EpocDecodeException(EpocDecodeError.INVALID_HEADER, "EPOC expected_raw_bytes 非法 ($expectedRaw)")
        }

        val out = ByteArray(expectedRaw)
        val prevValid = BooleanArray(64)
        val prevBody = Array(64) { ByteArray(64) }
        var activeConstellation = -1
        var pos = 12
        var outRec = 0
        var crc: UInt = 0u

        while (outRec < expectedRaw) {
            if (pos + 6 > wire.size) {
                throw EpocDecodeException(EpocDecodeError.INCOMPLETE_STREAM, "EPOC block 头不完整")
            }
            val constellation = wire[pos].toInt() and 0xFF
            val flags = wire[pos + 1].toInt() and 0xFF
            val plainLen = readU16LE(wire, pos + 2)
            val compLen = readU16LE(wire, pos + 4)
            pos += 6
            if (constellation !in 0..3 ||
                (flags and (BLOCK_FLAG_LZ4 or BLOCK_FLAG_RESET_PREV).inv()) != 0 ||
                plainLen == 0 || plainLen > EPOC_BUF_BYTES ||
                compLen == 0 || compLen > EPOC_BUF_BYTES ||
                ((flags and BLOCK_FLAG_LZ4) == 0 && compLen != plainLen)
            ) {
                throw EpocDecodeException(EpocDecodeError.INVALID_BLOCK_HEADER, "EPOC block 头非法")
            }
            if (pos + compLen > wire.size) {
                throw EpocDecodeException(EpocDecodeError.INCOMPLETE_STREAM, "EPOC block 数据不完整")
            }
            val payload = wire.copyOfRange(pos, pos + compLen)
            pos += compLen

            if (activeConstellation != constellation || (flags and BLOCK_FLAG_RESET_PREV) != 0) {
                prevValid.fill(false)
                activeConstellation = constellation
            }

            val plain: ByteArray =
                if ((flags and BLOCK_FLAG_LZ4) != 0) {
                    lz4DecompressBlock(payload, plainLen)
                } else {
                    payload
                }

            val numSets = plain[0].toInt() and 0xFF
            if (numSets == 0) {
                throw EpocDecodeException(EpocDecodeError.INVALID_BLOCK_BODY, "EPOC block 集合数为 0")
            }
            var cursor = 1
            val hours = ArrayList<Int>()
            val svids = ArrayList<Int>()
            repeat(numSets) {
                if (cursor + 5 > plainLen) {
                    throw EpocDecodeException(EpocDecodeError.INVALID_BLOCK_BODY, "EPOC 集合头越界")
                }
                val gpsHour = readU32LE(plain, cursor)
                cursor += 4
                if ((gpsHour ushr 24) != 0) {
                    throw EpocDecodeException(EpocDecodeError.INVALID_BLOCK_BODY, "EPOC gps_hour 高字节非 0")
                }
                val recCount = plain[cursor].toInt() and 0xFF
                cursor += 1
                if (recCount == 0 || hours.size + recCount > maxBlockRecords || cursor + recCount > plainLen) {
                    throw EpocDecodeException(EpocDecodeError.INVALID_BLOCK_BODY, "EPOC 记录数非法")
                }
                for (k in 0 until recCount) {
                    val svid = plain[cursor].toInt() and 0xFF
                    if (!isValidSlot(constellation, svid)) {
                        throw EpocDecodeException(EpocDecodeError.INVALID_SVID, "EPOC SVID $svid 不属于星座 $constellation")
                    }
                    hours.add(gpsHour)
                    svids.add(svid)
                    cursor += 1
                }
            }
            val m = hours.size
            if (m == 0 || cursor + m * 64 != plainLen) {
                throw EpocDecodeException(EpocDecodeError.INVALID_BLOCK_BODY, "EPOC block 体长度不匹配")
            }
            if (outRec + m * RECORD_BYTES > expectedRaw) {
                throw EpocDecodeException(EpocDecodeError.SIZE_MISMATCH, "EPOC 解码记录数超出 expected_raw_bytes")
            }

            val deltaStart = cursor
            for (r in 0 until m) {
                val hour = hours[r]
                val svid = svids[r]
                val slot = slotFor(constellation, svid)
                val w0 = (svid shl 24) or (hour and 0x00FF_FFFF)
                writeU32LE(out, outRec, w0)
                val hasPrev = prevValid[slot]
                val prev = prevBody[slot]
                for (b in 0 until 64) {
                    val delta = plain[deltaStart + b * m + r]
                    val value = if (hasPrev) (prev[b].toInt() xor delta.toInt()).toByte() else delta
                    prev[b] = value
                    out[outRec + 4 + b] = value
                }
                prevValid[slot] = true
                var xor = w0
                for (w in 0 until 16) {
                    xor = xor xor readU32LE(out, outRec + 4 + w * 4)
                }
                writeU32LE(out, outRec + 68, xor)
                crc = crc32UpdateRange(crc, out, outRec, RECORD_BYTES)
                outRec += RECORD_BYTES
            }
        }

        if (pos + 4 > wire.size) {
            throw EpocDecodeException(EpocDecodeError.INCOMPLETE_STREAM, "EPOC 缺少 trailer")
        }
        val storedCrc = readU32LE(wire, pos).toUInt()
        pos += 4
        if (storedCrc != crc) {
            throw EpocDecodeException(EpocDecodeError.CRC_MISMATCH, "EPOC CRC 不匹配")
        }
        if (pos != wire.size) {
            throw EpocDecodeException(EpocDecodeError.TRAILING_DATA, "EPOC 流尾存在多余字节")
        }
        return out
    }

    private fun isValidSlot(
        constellation: Int,
        svid: Int,
    ): Boolean =
        when (constellation) {
            0 -> svid in 1..32
            1 -> svid in 65..88
            2 -> svid in 101..136
            3 -> svid in 190..253
            else -> false
        }

    private fun slotFor(
        constellation: Int,
        svid: Int,
    ): Int =
        when (constellation) {
            0 -> svid - 1
            1 -> svid - 65
            2 -> svid - 101
            else -> svid - 190
        }

    /** 标准 raw LZ4 block 解码（端口自固件 `lz4_decompress_block`）。 */
    private fun lz4DecompressBlock(
        src: ByteArray,
        dstLen: Int,
    ): ByteArray {
        val dst = ByteArray(dstLen)
        var sp = 0
        var dp = 0
        val srcLen = src.size

        while (sp < srcLen) {
            val token = src[sp].toInt() and 0xFF
            sp += 1

            var litLen = token ushr 4
            if (litLen == 15) {
                while (true) {
                    if (sp >= srcLen) throw EpocDecodeException(EpocDecodeError.LZ4_CORRUPT, "LZ4 literal 长度截断")
                    val ext = src[sp].toInt() and 0xFF
                    sp += 1
                    litLen += ext
                    if (ext != 255) break
                }
            }
            if (sp + litLen > srcLen || dp + litLen > dstLen) {
                throw EpocDecodeException(EpocDecodeError.LZ4_CORRUPT, "LZ4 literal 越界")
            }
            src.copyInto(dst, dp, sp, sp + litLen)
            sp += litLen
            dp += litLen

            if (sp >= srcLen) break
            if (sp + 2 > srcLen) throw EpocDecodeException(EpocDecodeError.LZ4_CORRUPT, "LZ4 offset 截断")
            val offset = (src[sp].toInt() and 0xFF) or ((src[sp + 1].toInt() and 0xFF) shl 8)
            sp += 2
            if (offset == 0 || offset > dp) {
                throw EpocDecodeException(EpocDecodeError.LZ4_CORRUPT, "LZ4 offset 非法")
            }

            var matchLen = (token and 0x0F) + 4
            if ((token and 0x0F) == 15) {
                while (true) {
                    if (sp >= srcLen) throw EpocDecodeException(EpocDecodeError.LZ4_CORRUPT, "LZ4 match 长度截断")
                    val ext = src[sp].toInt() and 0xFF
                    sp += 1
                    matchLen += ext
                    if (ext != 255) break
                }
            }
            if (dp + matchLen > dstLen) {
                throw EpocDecodeException(EpocDecodeError.LZ4_CORRUPT, "LZ4 match 越界")
            }
            for (k in 0 until matchLen) {
                dst[dp] = dst[dp - offset]
                dp += 1
            }
        }
        if (dp != dstLen) {
            throw EpocDecodeException(EpocDecodeError.LZ4_CORRUPT, "LZ4 输出长度不匹配 ($dp != $dstLen)")
        }
        return dst
    }

    // ------------------------------------------------------------- 字节工具

    internal fun readU16LE(
        data: ByteArray,
        off: Int,
    ): Int = (data[off].toInt() and 0xFF) or ((data[off + 1].toInt() and 0xFF) shl 8)

    internal fun readU32LE(
        data: ByteArray,
        off: Int,
    ): Int =
        (data[off].toInt() and 0xFF) or
            ((data[off + 1].toInt() and 0xFF) shl 8) or
            ((data[off + 2].toInt() and 0xFF) shl 16) or
            ((data[off + 3].toInt() and 0xFF) shl 24)

    internal fun readU64LE(
        data: ByteArray,
        off: Int,
    ): Long =
        (readU32LE(data, off).toLong() and 0xFFFF_FFFFL) or
            (readU32LE(data, off + 4).toLong() shl 32)

    internal fun writeU16LE(
        data: ByteArray,
        off: Int,
        v: Int,
    ) {
        data[off] = (v and 0xFF).toByte()
        data[off + 1] = ((v ushr 8) and 0xFF).toByte()
    }

    internal fun writeU32LE(
        data: ByteArray,
        off: Int,
        v: Int,
    ) {
        data[off] = (v and 0xFF).toByte()
        data[off + 1] = ((v ushr 8) and 0xFF).toByte()
        data[off + 2] = ((v ushr 16) and 0xFF).toByte()
        data[off + 3] = ((v ushr 24) and 0xFF).toByte()
    }

    internal fun writeU64LE(
        data: ByteArray,
        off: Int,
        v: Long,
    ) {
        writeU32LE(data, off, v.toInt())
        writeU32LE(data, off + 4, (v ushr 32).toInt())
    }

    private fun writeU16LE(
        out: ByteArrayOutputStream,
        v: Int,
    ) {
        out.write(v and 0xFF)
        out.write((v ushr 8) and 0xFF)
    }

    private fun writeU32LE(
        out: ByteArrayOutputStream,
        v: Int,
    ) {
        out.write(v and 0xFF)
        out.write((v ushr 8) and 0xFF)
        out.write((v ushr 16) and 0xFF)
        out.write((v ushr 24) and 0xFF)
    }
}
