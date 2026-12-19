package moe.mgt.traceveil.core.epo

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.security.MessageDigest
import java.util.Random

/**
 * EpoCodec 单测：CRC32 / SVID 映射 / 72B 校验 / selectProfile / raw LZ4 / EPOC v1 编码与自检解码。
 * golden 向量（[EpoGoldenVectors]）由 TS 参考实现 `frontend/src/modules/agnss/EpoCodec.ts` 生成。
 */
class EpoCodecTest {
    // ------------------------------------------------------------- helpers

    private fun hex(s: String): ByteArray {
        if (s.isEmpty()) return ByteArray(0)
        require(s.length % 2 == 0)
        return ByteArray(s.length / 2) { i ->
            s.substring(i * 2, i * 2 + 2).toInt(16).toByte()
        }
    }

    private fun ByteArray.toHex(): String {
        val digits = "0123456789abcdef"
        val out = CharArray(size * 2)
        for (i in indices) {
            val v = this[i].toInt() and 0xFF
            out[i * 2] = digits[v ushr 4]
            out[i * 2 + 1] = digits[v and 0x0F]
        }
        return String(out)
    }

    private fun sha256Hex(data: ByteArray): String = MessageDigest.getInstance("SHA-256").digest(data).toHex()

    private fun expectEpoError(block: () -> Unit): EpoError {
        try {
            block()
        } catch (e: EpoError) {
            return e
        }
        fail("expected EpoError but nothing was thrown")
        throw AssertionError()
    }

    private fun makeRecord(
        svid: Int,
        hour: Int,
        body: ByteArray,
    ): ByteArray {
        require(body.size == 64)
        val rec = ByteArray(72)
        val w0 = ((svid and 0xFF) shl 24) or (hour and 0x00FFFFFF)
        EpoCodec.writeU32LE(rec, 0, w0)
        body.copyInto(rec, 4)
        var xor = 0
        for (w in 0 until 17) xor = xor xor EpoCodec.readU32LE(rec, w * 4)
        EpoCodec.writeU32LE(rec, 68, xor)
        return rec
    }

    private fun patternBody(seed: Int): ByteArray = ByteArray(64) { i -> ((i * 23 + seed * 37 + 5) and 0xFF).toByte() }

    private fun concat(vararg arrays: ByteArray): ByteArray {
        val out = ByteArrayOutputStream(arrays.sumOf { it.size })
        for (a in arrays) out.write(a)
        return out.toByteArray()
    }

    private fun manifest(vararg sources: EpoManifestSource): EpoManifest =
        EpoManifest(
            generatedAt = "2026-12-18T18:00:18.852Z",
            bytes = 0,
            records = 0,
            files = 0,
            validUntil = null,
            sources = sources.toList(),
        )

    private fun source(
        name: String,
        offset: Int,
        bytes: Int,
    ) = EpoManifestSource(
        name = name,
        url = null,
        etag = null,
        offset = offset,
        bytes = bytes,
        records = bytes / 72,
        sha256 = null,
    )

    /** 编码器输出顺序：按星座 sysId 0..3 稳定分组，组内保持输入顺序。 */
    private fun reorderByConstellation(raw: ByteArray): ByteArray {
        val records = (0 until raw.size / 72).map { raw.copyOfRange(it * 72, it * 72 + 72) }

        fun sysOf(r: ByteArray): Int {
            val svid = r[3].toInt() and 0xFF
            return when {
                svid in 1..32 -> 0
                svid in 65..88 -> 1
                svid in 101..136 -> 2
                svid in 190..253 -> 3
                else -> -1
            }
        }
        val out = ByteArray(raw.size)
        var pos = 0
        for (s in 0..3) {
            for (r in records) {
                if (sysOf(r) == s) {
                    r.copyInto(out, pos)
                    pos += 72
                }
            }
        }
        return out
    }

    // ----------------------------------------------------------------- CRC32

    @Test
    fun crc32MatchesKnownVectorAndChains() {
        val check = "123456789".toByteArray(Charsets.US_ASCII)
        assertEquals(0xCBF43926u, EpoCodec.crc32(check))
        assertEquals(0xCBF43926.toInt(), EpoCodec.crc32Update(0, check))
        assertEquals(0xCBF43926u, EpoCodec.crc32Update(0u, check))
        assertEquals(0u, EpoCodec.crc32(ByteArray(0)))

        val partA = "1234".toByteArray(Charsets.US_ASCII)
        val partB = "56789".toByteArray(Charsets.US_ASCII)
        val chained = EpoCodec.crc32Update(EpoCodec.crc32Update(0u, partA), partB)
        assertEquals(0xCBF43926u, chained)
        // 等价于 java.util.zip.CRC32
        val javaCrc = java.util.zip.CRC32()
        javaCrc.update(concat(partA, partB))
        assertEquals(javaCrc.value, EpoCodec.crc32(concat(partA, partB)).toLong())
    }

    @Test
    fun crc32OfAllByteValues() {
        val all = ByteArray(256) { it.toByte() }
        val javaCrc = java.util.zip.CRC32()
        javaCrc.update(all)
        assertEquals(javaCrc.value, EpoCodec.crc32(all).toLong())
        // 单字节流式串接与整体一致
        var c = 0u
        for (b in all) c = EpoCodec.crc32Update(c, byteArrayOf(b))
        assertEquals(EpoCodec.crc32(all), c)
    }

    // ------------------------------------------------------------ SVID 映射

    @Test
    fun constellationOfBoundaries() {
        assertNull(EpoCodec.constellationOf(0))
        assertNull(EpoCodec.constellationOf(254))
        assertNull(EpoCodec.constellationOf(255))

        assertEquals("G", EpoCodec.constellationOf(1))
        assertEquals("G", EpoCodec.constellationOf(32))
        assertEquals("R", EpoCodec.constellationOf(65))
        assertEquals("R", EpoCodec.constellationOf(88))
        assertEquals("E", EpoCodec.constellationOf(101))
        assertEquals("E", EpoCodec.constellationOf(136))
        assertEquals("C", EpoCodec.constellationOf(190))
        assertEquals("C", EpoCodec.constellationOf(253))

        for (bad in listOf(33, 64, 89, 100, 137, 189)) {
            val e = expectEpoError { EpoCodec.constellationOf(bad) }
            assertTrue(e is EpoError.UnknownSvid)
            assertEquals("未知 EPO SVID: $bad", e.message)
        }
    }

    @Test
    fun sysIdAndSlotMapping() {
        assertEquals(0, EpoCodec.sysId("G"))
        assertEquals(1, EpoCodec.sysId("R"))
        assertEquals(2, EpoCodec.sysId("E"))
        assertEquals(3, EpoCodec.sysId("C"))
        assertEquals(3, EpoCodec.sysId("?"))
        assertEquals(3, EpoCodec.sysId("g"))

        assertEquals(0, EpoCodec.slotOf(0, 1))
        assertEquals(31, EpoCodec.slotOf(0, 32))
        assertEquals(0, EpoCodec.slotOf(1, 65))
        assertEquals(23, EpoCodec.slotOf(1, 88))
        assertEquals(0, EpoCodec.slotOf(2, 101))
        assertEquals(35, EpoCodec.slotOf(2, 136))
        assertEquals(0, EpoCodec.slotOf(3, 190))
        assertEquals(63, EpoCodec.slotOf(3, 253))

        for ((sys, svid) in listOf(0 to 0, 0 to 33, 0 to 65, 1 to 64, 1 to 89, 2 to 100, 2 to 137, 3 to 189, 3 to 254, 4 to 1)) {
            val e = expectEpoError { EpoCodec.slotOf(sys, svid) }
            assertTrue(e is EpoError.UnknownSvid)
            assertEquals("未知 EPO SVID: $svid", e.message)
        }
    }

    // ------------------------------------------------------------- 记录校验

    @Test
    fun validateRecordReadsSvidHourAndChecksXor() {
        val rec = makeRecord(5, 0x123456, patternBody(1))
        val info = EpoCodec.validateRecord(rec, 0)
        assertEquals(EpoRecordInfo(svid = 5, hour = 0x123456, constellation = "G"), info)

        val r = makeRecord(65, 0xABCDEF, patternBody(2))
        assertEquals(EpoRecordInfo(65, 0xABCDEF, "R"), EpoCodec.validateRecord(r, 0))

        // 校验错误带绝对偏移；即使后面的记录是 sentinel 也必须先校验
        val raw = concat(makeRecord(1, 10, patternBody(3)), rec, makeRecord(2, 10, patternBody(4)))
        raw[72 + 10] = (raw[72 + 10].toInt() xor 0x01).toByte()
        val e = expectEpoError { EpoCodec.validateRecord(raw, 72) }
        assertTrue(e is EpoError.ChecksumMismatch)
        assertEquals(72, (e as EpoError.ChecksumMismatch).offset)
        assertEquals("EPO 记录校验失败 (offset 72)", e.message)

        // 未定义 SVID 即使校验正确也抛 unknownSvid
        val unknown = makeRecord(50, 10, patternBody(5))
        val ue = expectEpoError { EpoCodec.validateRecord(unknown, 0) }
        assertTrue(ue is EpoError.UnknownSvid)
        assertEquals(50, (ue as EpoError.UnknownSvid).svid)

        // sentinel SVID 校验通过但 constellation=null
        for (sentinel in listOf(0, 254, 255)) {
            val s = makeRecord(sentinel, 0x00FFFFFF, patternBody(6))
            val si = EpoCodec.validateRecord(s, 0)
            assertEquals(sentinel, si.svid)
            assertEquals(0x00FFFFFF, si.hour)
            assertNull(si.constellation)
        }
    }

    // ----------------------------------------------------------- selectProfile

    @Test
    fun selectProfileRejectsInvalidLengths() {
        val m = manifest()
        for (bad in listOf(ByteArray(0), ByteArray(71), ByteArray(73), ByteArray(143), ByteArray(145))) {
            for (profile in EpoProfile.entries) {
                val e = expectEpoError { EpoCodec.selectProfile(bad, m, profile) }
                assertTrue(e is EpoError.InvalidLength)
                assertEquals(bad.size, (e as EpoError.InvalidLength).length)
                assertEquals("EPO 数据长度无效 (${bad.size} B)", e.message)
            }
        }
    }

    @Test
    fun fourteenDaySelectsAllValidRecordsInOrderSkippingSentinels() {
        val r1 = makeRecord(1, 10, patternBody(1))
        val sentinel0 = makeRecord(0, 10, patternBody(2))
        val r2 = makeRecord(65, 11, patternBody(3))
        val sentinel254 = makeRecord(254, 11, patternBody(4))
        val r3 = makeRecord(2, 10, patternBody(5))
        val r4 = makeRecord(101, 12, patternBody(6))
        val r5 = makeRecord(190, 13, patternBody(7))
        val sentinel255 = makeRecord(255, 13, patternBody(8))
        val r6 = makeRecord(3, 10, patternBody(9))
        val raw = concat(r1, sentinel0, r2, sentinel254, r3, r4, r5, sentinel255, r6)

        // 14d 不看 manifest 的 sources
        val sel = EpoCodec.selectProfile(raw, manifest(), EpoProfile.FOURTEEN_DAY)
        assertEquals(6, sel.recordCount)
        assertArrayEquals(concat(r1, r2, r3, r4, r5, r6), sel.payload)
        assertEquals(mapOf("G" to 1, "R" to 1, "E" to 1, "C" to 1), sel.setsBySystem)
        assertEquals(listOf("G", "R", "E", "C"), sel.setsBySystem.keys.toList())
    }

    @Test
    fun fourteenDayCountsDistinctHoursPerConstellation() {
        // 同一星座同一 hour 两颗星只算 1 个 set；不同 hour 累加
        val raw =
            concat(
                makeRecord(1, 100, patternBody(1)),
                makeRecord(2, 100, patternBody(2)),
                makeRecord(1, 106, patternBody(3)),
                makeRecord(65, 100, patternBody(4)),
                makeRecord(66, 100, patternBody(5)),
                makeRecord(101, 500, patternBody(6)),
                makeRecord(190, 7, patternBody(7)),
            )
        val sel = EpoCodec.selectProfile(raw, manifest(), EpoProfile.FOURTEEN_DAY)
        assertEquals(7, sel.recordCount)
        assertEquals(mapOf("G" to 2, "R" to 1, "E" to 1, "C" to 1), sel.setsBySystem)
    }

    @Test
    fun threeDayFallbackLimitsEachConstellationToTwelveDistinctHours() {
        val records = ArrayList<ByteArray>()
        val labels = ArrayList<String>()

        fun add(
            label: String,
            svid: Int,
            hour: Int,
        ) {
            records.add(makeRecord(svid, hour, patternBody(records.size + 1)))
            labels.add(label)
        }
        // G: 15 个 hour（100..114），其中 100 与 101 各多一颗星
        add("G100a", 1, 100)
        add("R100a", 65, 100)
        add("G100b", 2, 100)
        add("E100a", 101, 100)
        add("G101a", 3, 101)
        add("C100a", 190, 100)
        add("G101b", 4, 101)
        for (h in 102..114) add("G$h", 5 + (h % 20), h)
        // R: 13 个 hour
        add("R101", 66, 101)
        for (h in 102..112) add("R$h", 67 + (h % 10), h)
        add("R112", 70, 112)
        // E: 14 个 hour
        add("E101", 102, 101)
        for (h in 102..113) add("E$h", 103 + (h % 20), h)
        // C: 13 个 hour
        add("C101", 191, 101)
        for (h in 102..112) add("C$h", 192, h)
        // 回头再放一个 G hour 100 的记录：hour 100 已在集合内 → 仍保留
        add("G100c", 7, 100)

        val raw = concat(*records.toTypedArray())
        // 缺少 EPO_BDS_3.DAT → 未同时存在三源 → 回退全量 hourLimit=12
        val partialManifest =
            manifest(
                source("EPO_GR_3_1.DAT", 0, 72),
                source("EPO_GAL_7.DAT", 0, 72),
            )
        val sel = EpoCodec.selectProfile(raw, partialManifest, EpoProfile.THREE_DAY)

        val expected = ArrayList<ByteArray>()
        val expectedLabels = ArrayList<String>()
        val seen = HashMap<String, MutableSet<Int>>()
        for (i in records.indices) {
            val rec = records[i]
            val svid = rec[3].toInt() and 0xFF
            val hour = EpoCodec.readU32LE(rec, 0) and 0x00FFFFFF
            val sys = EpoCodec.constellationOf(svid)!!
            val set = seen.getOrPut(sys) { HashSet() }
            if (!set.contains(hour)) {
                if (set.size >= 12) continue
                set.add(hour)
            }
            expected.add(rec)
            expectedLabels.add(labels[i])
        }
        assertEquals(15 + 12 + 12 + 12, sel.recordCount) // G 15 (100×3,101×2,102..111) + R/E/C 各 12
        assertEquals(expected.size, sel.recordCount)
        assertArrayEquals(concat(*expected.toTypedArray()), sel.payload)
        assertEquals(mapOf("G" to 12, "R" to 12, "E" to 12, "C" to 12), sel.setsBySystem)
        // 被丢弃的具体标签：G hour 112..114 与 G101b? 检查按 hour 截断
        assertFalse(expectedLabels.contains("G112"))
        assertTrue(expectedLabels.contains("G100c"))
        assertTrue(expectedLabels.contains("G111"))
    }

    @Test
    fun threeDayFallbackKeepsAllSameHourRecords() {
        // 11 个 hour 内每 hour 6 条 = 66 条（超过 12 条记录但只有 11 个不同 hour）→ 全部保留
        val records = ArrayList<ByteArray>()
        for (h in 0 until 11) {
            for (svid in 1..6) records.add(makeRecord(svid, 200 + h, patternBody(h * 6 + svid)))
        }
        val raw = concat(*records.toTypedArray())
        val sel = EpoCodec.selectProfile(raw, manifest(), EpoProfile.THREE_DAY)
        assertEquals(66, sel.recordCount)
        assertArrayEquals(raw, sel.payload)
        assertEquals(mapOf("G" to 11, "R" to 0, "E" to 0, "C" to 0), sel.setsBySystem)
    }

    @Test
    fun threeDayWithAllThreeSourcesUsesSourceRangesInOrder() {
        val grRecords = (0 until 14).map { i -> makeRecord(1 + i, 300 + i, patternBody(i)) }
        // GAL 区间：14 个 E hour + 2 个 E 重复 hour 记录 + 2 条 G（各自不同 hour，不限）
        val galRecords = ArrayList<ByteArray>()
        for (i in 0 until 14) galRecords.add(makeRecord(101 + i, 400 + i, patternBody(100 + i)))
        galRecords.add(makeRecord(120, 400, patternBody(130))) // 同 hour 400 → 保留
        galRecords.add(makeRecord(121, 400, patternBody(131)))
        galRecords.add(makeRecord(1, 900, patternBody(132)))
        galRecords.add(makeRecord(2, 901, patternBody(133)))
        val bdsRecords = (0 until 13).map { i -> makeRecord(190 + i, 500 + i, patternBody(200 + i)) }
        val fillerBefore = makeRecord(136, 1, patternBody(300))
        val fillerAfter = makeRecord(136, 2, patternBody(301))

        val grOffset = 72
        val galOffset = grOffset + grRecords.size * 72
        val bdsOffset = galOffset + galRecords.size * 72
        val raw =
            concat(
                fillerBefore,
                *grRecords.toTypedArray(),
                *galRecords.toTypedArray(),
                *bdsRecords.toTypedArray(),
                fillerAfter,
            )
        val m =
            manifest(
                source("EPO_GR_3_2.DAT", 0, 72),
                source("EPO_GAL_7.DAT", galOffset, galRecords.size * 72),
                source("EPO_BDS_3.DAT", bdsOffset, bdsRecords.size * 72),
                source("EPO_GR_3_1.DAT", grOffset, grRecords.size * 72),
            )
        val sel = EpoCodec.selectProfile(raw, m, EpoProfile.THREE_DAY)

        // GR: 全部 14；GAL: 12 个不同 E hour（E400..E411 的 14 条记录）+ 2 条 G；BDS: 全部 13
        val expectedGal = ArrayList<ByteArray>()
        for (i in 0 until 12) expectedGal.add(galRecords[i])
        expectedGal.add(galRecords[14])
        expectedGal.add(galRecords[15])
        expectedGal.add(galRecords[16])
        expectedGal.add(galRecords[17])
        val expected = concat(*grRecords.toTypedArray(), *expectedGal.toTypedArray(), *bdsRecords.toTypedArray())

        assertEquals(14 + 16 + 13, sel.recordCount)
        assertArrayEquals(expected, sel.payload)
        assertEquals(mapOf("G" to 16, "R" to 0, "E" to 12, "C" to 13), sel.setsBySystem)
    }

    @Test
    fun threeDaySourceRangesIgnoreCorruptionOutsideSelectedRanges() {
        // filler 记录（不在任何源区间）故意坏校验：不应被校验
        val badFiller = makeRecord(136, 1, patternBody(1)).also { it[10] = (it[10].toInt() xor 0xFF).toByte() }
        val g1 = makeRecord(1, 300, patternBody(2))
        val g2 = makeRecord(2, 306, patternBody(3))
        val e1 = makeRecord(101, 400, patternBody(4))
        val e2 = makeRecord(102, 406, patternBody(5))
        val c1 = makeRecord(190, 500, patternBody(6))
        val raw = concat(badFiller, g1, g2, e1, e2, c1)
        val m =
            manifest(
                source("EPO_GR_3_1.DAT", 72, 144),
                source("EPO_GAL_7.DAT", 216, 144),
                source("EPO_BDS_3.DAT", 360, 72),
            )
        val sel = EpoCodec.selectProfile(raw, m, EpoProfile.THREE_DAY)
        assertEquals(5, sel.recordCount)
        assertArrayEquals(concat(g1, g2, e1, e2, c1), sel.payload)

        // 选中区间内出现坏记录 → 立即抛 ChecksumMismatch（绝对偏移）
        val corrupt = raw.copyOf()
        corrupt[216 + 5] = (corrupt[216 + 5].toInt() xor 0x01).toByte() // GAL 第一条 e1
        val e = expectEpoError { EpoCodec.selectProfile(corrupt, m, EpoProfile.THREE_DAY) }
        assertTrue(e is EpoError.ChecksumMismatch)
        assertEquals(216, (e as EpoError.ChecksumMismatch).offset)
    }

    @Test
    fun threeDaySourceRangeOutOfBoundsAndUnalignedTailAreIgnored() {
        val g1 = makeRecord(1, 300, patternBody(1))
        val g2 = makeRecord(2, 306, patternBody(2))
        val g3 = makeRecord(3, 312, patternBody(3))
        val raw = concat(g1, g2, g3)
        // GR 区间 bytes=154（不是 72 倍数）→ 只完整覆盖前 2 条；第 3 条残片被忽略
        // GAL 区间越界 → 空；BDS 区间 bytes=0 → 空
        val m =
            manifest(
                source("EPO_GR_3_1.DAT", 0, 154),
                source("EPO_GAL_7.DAT", 100_000, 72),
                source("EPO_BDS_3.DAT", 0, 0),
            )
        val sel = EpoCodec.selectProfile(raw, m, EpoProfile.THREE_DAY)
        assertEquals(2, sel.recordCount)
        assertArrayEquals(concat(g1, g2), sel.payload)
        assertEquals(mapOf("G" to 2, "R" to 0, "E" to 0, "C" to 0), sel.setsBySystem)
    }

    @Test
    fun selectProfileValidatesSentinelsThenFailsWhenEmpty() {
        val sentinels =
            concat(
                makeRecord(0, 1, patternBody(1)),
                makeRecord(254, 2, patternBody(2)),
                makeRecord(255, 3, patternBody(3)),
            )
        for (profile in EpoProfile.entries) {
            val e = expectEpoError { EpoCodec.selectProfile(sentinels, manifest(), profile) }
            assertTrue(e is EpoError.EmptySelection)
            assertEquals("没有筛选出有效的 EPO 星历记录", e.message)
        }
        // sentinel 记录校验失败仍先抛 ChecksumMismatch
        val bad = sentinels.copyOf().also { it[72 + 3] = (it[72 + 3].toInt() xor 0x01).toByte() }
        val e = expectEpoError { EpoCodec.selectProfile(bad, manifest(), EpoProfile.FOURTEEN_DAY) }
        assertTrue(e is EpoError.ChecksumMismatch)
        assertEquals(72, (e as EpoError.ChecksumMismatch).offset)

        // 未定义 SVID 在扫描时立即抛 UnknownSvid
        val unknown = concat(makeRecord(1, 1, patternBody(1)), makeRecord(50, 2, patternBody(2)))
        val ue = expectEpoError { EpoCodec.selectProfile(unknown, manifest(), EpoProfile.FOURTEEN_DAY) }
        assertTrue(ue is EpoError.UnknownSvid)
        assertEquals(50, (ue as EpoError.UnknownSvid).svid)
    }

    // ---------------------------------------------------------------- LZ4

    @Test
    fun lz4CompressMatchesTsReferenceGoldenVectors() {
        val cases =
            listOf(
                Triple("empty", EpoGoldenVectors.LZ4_EMPTY_IN, EpoGoldenVectors.LZ4_EMPTY_OUT),
                Triple("one", EpoGoldenVectors.LZ4_ONE_IN, EpoGoldenVectors.LZ4_ONE_OUT),
                Triple("twelve", EpoGoldenVectors.LZ4_TWELVE_IN, EpoGoldenVectors.LZ4_TWELVE_OUT),
                Triple("a16", EpoGoldenVectors.LZ4_A16_IN, EpoGoldenVectors.LZ4_A16_OUT),
                Triple("noise700", EpoGoldenVectors.LZ4_NOISE700_IN, EpoGoldenVectors.LZ4_NOISE700_OUT),
                Triple("pattern4096", EpoGoldenVectors.LZ4_PATTERN4096_IN, EpoGoldenVectors.LZ4_PATTERN4096_OUT),
                Triple("mixed1000", EpoGoldenVectors.LZ4_MIXED1000_IN, EpoGoldenVectors.LZ4_MIXED1000_OUT),
            )
        for ((name, inHex, outHex) in cases) {
            val input = hex(inHex)
            val actual = EpoCodec.lz4CompressBlock(input)
            assertEquals("LZ4 golden mismatch for $name", outHex, actual.toHex())
        }
    }

    @Test
    fun lz4SmallLiteralOnlyEncoding() {
        // n<=12：唯一 token 后跟原始字节
        assertArrayEquals(byteArrayOf(0x00), EpoCodec.lz4CompressBlock(ByteArray(0)))
        assertArrayEquals(byteArrayOf(0x10, 0x42), EpoCodec.lz4CompressBlock(byteArrayOf(0x42)))
        assertEquals("c0000102030405060708090a0b", EpoCodec.lz4CompressBlock(ByteArray(12) { it.toByte() }).toHex())
    }

    // ------------------------------------------------------ EPOC small golden

    @Test
    fun epocSmallBundleMatchesTsReferenceByteForByte() {
        val raw = hex(EpoGoldenVectors.EPOC_SMALL_RAW)
        val expected = hex(EpoGoldenVectors.EPOC_SMALL_OUT)
        assertEquals(1368, raw.size)
        assertEquals("38f44cf739593343d6b1d97577d1c40add1a8f21440a5a2bf877acbd85b5f2f8", sha256Hex(raw))

        val actual = EpoCodec.compressToEpocV1(raw)
        assertEquals("EPOC out size", 1324, actual.size)
        assertEquals("df8f687ec8adc68a0de86045f4a463af3f56e2debc15fa6c5c538ad109a8c9ef", sha256Hex(actual))
        assertArrayEquals(expected, actual)

        // 头与 trailer
        assertEquals("EPC1", String(actual, 0, 4, Charsets.US_ASCII))
        assertEquals(1, actual[4].toInt())
        assertEquals(0, actual[5].toInt())
        assertEquals(64, EpoCodec.readU16LE(actual, 6))
        assertEquals(1368, EpoCodec.readU32LE(actual, 8))
        val decoded = EpoCodec.decompressEpocV1(actual)
        assertEquals("3f0f8ab307e90219bae7210cadee373b7d6fcc2764570edcbbea74c21276e952", sha256Hex(decoded))
        assertArrayEquals(reorderByConstellation(raw), decoded)
        assertEquals(EpoCodec.crc32(decoded), EpoCodec.readU32LE(actual, actual.size - 4).toUInt())
    }

    // ------------------------------------------- deterministic generators

    private class Lcg(
        seed: Int,
    ) {
        private var s: Int = seed

        fun next(): Int {
            s = s * 1664525 + 1013904223
            return s
        }
    }

    /** 与 TS golden 生成脚本 `mixedBundle` 完全一致的确定性数据。 */
    private fun mixedBundle(
        hours: Int,
        seed: Int = 0x51f15e,
    ): ByteArray {
        val rand = Lcg(seed)
        val svidsBySystem =
            listOf(
                (1..32).toList(),
                (65..88).toList(),
                (101..136).toList(),
                (190..253).toList(),
            )
        val counts = listOf(14 to 0, 8 to 1, 12 to 2, 10 to 3)
        val out = ArrayList<ByteArray>()
        for (h in 0 until hours) {
            val hour = 400000 + h * 6
            for ((count, system) in counts) {
                for (idx in 0 until count) {
                    val svid = svidsBySystem[system][idx]
                    val body = ByteArray(64)
                    for (j in 0 until 64) {
                        val base = (svid * 37 + j * 11 + system * 5 + (h shr 1) * 3) and 0xFF
                        body[j] =
                            when {
                                j % 16 < 10 -> {
                                    base.toByte()
                                }

                                j % 16 < 13 -> {
                                    (((svid + system * 17 + (j and 3)) and 0xFF) xor ((h * 7) and 0x3F)).toByte()
                                }

                                else -> {
                                    (rand.next() and 0xFF).toByte()
                                }
                            }
                    }
                    out.add(makeRecord(svid, hour, body))
                }
            }
        }
        return concat(*out.toTypedArray())
    }

    private fun oversizeBundle(): ByteArray {
        val rand = Lcg(0xabc)
        val out = ArrayList<ByteArray>()
        for (i in 0 until 70) {
            val svid = 1 + (i % 32)
            val body =
                ByteArray(64) { j ->
                    (if (j < 48) (svid * 7 + j) and 0xFF else rand.next() and 0xFF).toByte()
                }
            out.add(makeRecord(svid, 500000, body))
        }
        for (h in 1..3) {
            for (svid in listOf(65, 66, 70)) {
                val body =
                    ByteArray(64) { j ->
                        (if (j < 40) (svid + (j and 7)) and 0xFF else (h * 13 + svid + j) and 0xFF).toByte()
                    }
                out.add(makeRecord(svid, 500000 + h * 6, body))
            }
        }
        return concat(*out.toTypedArray())
    }

    private fun noiseBundle(
        n: Int,
        seed: Int,
    ): ByteArray {
        val rand = Lcg(seed)
        val out = ArrayList<ByteArray>()
        for (i in 0 until n) {
            val body = ByteArray(64) { (rand.next() and 0xFF).toByte() }
            out.add(makeRecord(1 + (i % 32), 600000 + i, body))
        }
        return concat(*out.toTypedArray())
    }

    private data class GoldenCase(
        val name: String,
        val raw: ByteArray,
        val maxBlockRecords: Int,
        val outLen: Int,
        val rawSha: String,
        val outSha: String,
        val decodedSha: String,
    )

    @Test
    fun epocLargeBundlesMatchTsReferenceGolden() {
        val cases =
            listOf(
                GoldenCase(
                    "mixed_hours3",
                    mixedBundle(3),
                    64,
                    4146,
                    rawSha = "a2e716dd31500f389baf2dca8fad3e183a9d104c1730fd1351086d6d8743220c",
                    outSha = "b689fbd0962612f378245a5ea23f391f3201aeedefedf18b7c89eb0f44986b46",
                    decodedSha = "6271cc8bae04ac3b63dc37124783c7a7fe17712f1dff8c1276845b823d4a9217",
                ),
                GoldenCase(
                    "mixed_hours24",
                    mixedBundle(24),
                    64,
                    20201,
                    rawSha = "43e3d451347bde2a6ca1ee26ad3575189c0980ec25c668c180ff3eb92655cbfd",
                    outSha = "01691651710c54474c32dba88fb1c3b80391e69ab62449057e589635aa5051d8",
                    decodedSha = "10c35a4f7b60c4be4c3df1b1e47a6bb075e64eb4fdbad47dc795408c8c9b1d99",
                ),
                GoldenCase(
                    "mixed_hours24_max7",
                    mixedBundle(24),
                    7,
                    31856,
                    rawSha = "43e3d451347bde2a6ca1ee26ad3575189c0980ec25c668c180ff3eb92655cbfd",
                    outSha = "e1a3521a3cfb0eb79ed3f54e9f792ef1e96cd459881d3fb5f8091341e1290b3c",
                    decodedSha = "10c35a4f7b60c4be4c3df1b1e47a6bb075e64eb4fdbad47dc795408c8c9b1d99",
                ),
                GoldenCase(
                    "oversize",
                    oversizeBundle(),
                    64,
                    1584,
                    rawSha = "5a579d46d5263285976c627b4032ece372d3405d5edcbc393b8893cb8d4fa744",
                    outSha = "93c336a071a8191797562cf4ce875de17ed0192165a688e9e911b7b4f66acde2",
                    decodedSha = "5a579d46d5263285976c627b4032ece372d3405d5edcbc393b8893cb8d4fa744",
                ),
                GoldenCase(
                    "noise40",
                    noiseBundle(40, 0x777),
                    64,
                    935,
                    rawSha = "9747347102634f57ec7f3bab4ff44190938344c341fd3f6f5796aa7ef4dce185",
                    outSha = "f9a97b74f21c6ddf4a3d2c1bd8b23494ae112b74083191f1b8bc455c3c3f8bcf",
                    decodedSha = "9747347102634f57ec7f3bab4ff44190938344c341fd3f6f5796aa7ef4dce185",
                ),
            )
        for (c in cases) {
            assertEquals("${c.name} raw sha (generator parity)", c.rawSha, sha256Hex(c.raw))
            val wire = EpoCodec.compressToEpocV1(c.raw, c.maxBlockRecords)
            assertEquals("${c.name} out length", c.outLen, wire.size)
            assertEquals("${c.name} out sha", c.outSha, sha256Hex(wire))
            assertEquals(c.maxBlockRecords, EpoCodec.readU16LE(wire, 6))
            assertEquals(c.raw.size, EpoCodec.readU32LE(wire, 8))
            val decoded = EpoCodec.decompressEpocV1(wire)
            assertEquals("${c.name} decoded sha", c.decodedSha, sha256Hex(decoded))
            assertArrayEquals("${c.name} decoded records", reorderByConstellation(c.raw), decoded)
        }
    }

    @Test
    fun epocOversizeGroupSplitsIntoMultipleBlocks() {
        val raw = oversizeBundle()
        val wire = EpoCodec.compressToEpocV1(raw)
        // 头部 12B 后逐块扫描，统计 GPS(0) 块数量及记录数
        var pos = 12
        val blockSizes = ArrayList<Pair<Int, Int>>()
        while (pos < wire.size - 4) {
            val sid = wire[pos].toInt() and 0xFF
            val flags = wire[pos + 1].toInt() and 0xFF
            val plainLen = EpoCodec.readU16LE(wire, pos + 2)
            val compLen = EpoCodec.readU16LE(wire, pos + 4)
            pos += 6 + compLen
            blockSizes.add(sid to plainLen)
            assertTrue(flags == 0 || flags == 1)
        }
        assertEquals(wire.size - 4, pos)
        // GPS：70 条同 hour → 64 + 6 两块；GLO：3 个 hour 各 3 条 → 1 块（9 条）
        assertEquals(3, blockSizes.size)
        assertEquals(0, blockSizes[0].first)
        assertEquals(0, blockSizes[1].first)
        assertEquals(1, blockSizes[2].first) // GLO sid=1
        // 单块 plainLen = 1 + (5 + recCount) + recCount * 64（单组）
        assertEquals(1 + 5 + 64 + 64 * 64, blockSizes[0].second)
        assertEquals(1 + 5 + 6 + 6 * 64, blockSizes[1].second)
        assertEquals(1 + 3 * (5 + 3) + 9 * 64, blockSizes[2].second)
        assertArrayEquals(raw, EpoCodec.decompressEpocV1(wire))
    }

    // ------------------------------------------------- EPOC 结构/语义细节

    @Test
    fun epocSingleGroupWireLayoutIsExact() {
        val rnd = Random(7)
        val records =
            (1..3).map { svid ->
                val body = ByteArray(64).also { rnd.nextBytes(it) }
                makeRecord(svid, 1000, body)
            }
        val raw = concat(*records.toTypedArray())
        val wire = EpoCodec.compressToEpocV1(raw)

        assertEquals("EPC1", String(wire, 0, 4, Charsets.US_ASCII))
        assertEquals(1, wire[4].toInt() and 0xFF)
        assertEquals(0, wire[5].toInt() and 0xFF)
        assertEquals(64, EpoCodec.readU16LE(wire, 6))
        assertEquals(216, EpoCodec.readU32LE(wire, 8))

        assertEquals(0, wire[12].toInt() and 0xFF) // sid = GPS
        val flags = wire[13].toInt() and 0xFF
        assertEquals("随机星历体不可压缩，应回退 plain", 0, flags)
        val plainLen = EpoCodec.readU16LE(wire, 14)
        val compLen = EpoCodec.readU16LE(wire, 16)
        assertEquals(1 + 5 + 3 + 3 * 64, plainLen)
        assertEquals(plainLen, compLen)

        val plain = wire.copyOfRange(18, 18 + compLen)
        assertEquals(1, plain[0].toInt() and 0xFF) // 1 个 set
        assertEquals(1000, EpoCodec.readU32LE(plain, 1))
        assertEquals(3, plain[5].toInt() and 0xFF)
        assertArrayEquals(byteArrayOf(1, 2, 3), plain.copyOfRange(6, 9))
        val deltaStart = 9
        // 位面转置：plain[deltaStart + b * M + r] = delta[r][b]；首次出现 delta=body
        for (b in 0 until 64) {
            for (r in 0 until 3) {
                assertEquals("lane b=$b r=$r", records[r][4 + b], plain[deltaStart + b * 3 + r])
            }
        }
        assertEquals(12 + 6 + compLen + 4, wire.size)
        assertEquals(EpoCodec.crc32(raw), EpoCodec.readU32LE(wire, wire.size - 4).toUInt())
        assertArrayEquals(raw, EpoCodec.decompressEpocV1(wire))
    }

    @Test
    fun epocUsesLz4WhenSmallerAndRoundTrips() {
        // 高重复 body + 相同 SVID 跨多个 hour（XOR delta 稀疏）→ 必定 LZ4
        val records = ArrayList<ByteArray>()
        for (h in 0 until 6) {
            for (svid in 1..8) {
                val body = ByteArray(64) { j -> (if (j < 56) (svid * 3 + (j and 7)) and 0xFF else h and 0xFF).toByte() }
                records.add(makeRecord(svid, 100 + h * 6, body))
            }
        }
        val raw = concat(*records.toTypedArray())
        val wire = EpoCodec.compressToEpocV1(raw)
        val flags = wire[13].toInt() and 0xFF
        assertEquals("可压缩数据应使用 LZ4", 1, flags)
        val plainLen = EpoCodec.readU16LE(wire, 14)
        val compLen = EpoCodec.readU16LE(wire, 16)
        assertTrue(compLen < plainLen)
        assertTrue(wire.size < raw.size)
        assertArrayEquals(raw, EpoCodec.decompressEpocV1(wire))
        assertEquals(EpoCodec.crc32(raw), EpoCodec.readU32LE(wire, wire.size - 4).toUInt())
    }

    @Test
    fun epocXorPredictionAcrossGroupsForSameSvid() {
        val rnd = Random(11)

        fun randBody() = ByteArray(64).also { rnd.nextBytes(it) }
        val bodyA = randBody()
        val bodyB = randBody()
        val bodyC = randBody()
        // 同一 hour 相邻：hour100 [svid5, svid6]，随后 hour106 [svid5]
        val rec1 = makeRecord(5, 100, bodyA)
        val rec2 = makeRecord(6, 100, bodyC)
        val rec3 = makeRecord(5, 106, bodyB)
        val raw = concat(rec1, rec2, rec3)
        val wire = EpoCodec.compressToEpocV1(raw)
        assertEquals(0, wire[13].toInt() and 0xFF) // 随机体：plain
        val plainLen = EpoCodec.readU16LE(wire, 14)
        val plain = wire.copyOfRange(18, 18 + plainLen)
        // plain[0]=2 sets；set1: hour100(4)+count2(1)+svid5,6；set2: hour106(4)+count1(1)+svid5
        assertEquals(2, plain[0].toInt() and 0xFF)
        assertEquals(100, EpoCodec.readU32LE(plain, 1))
        assertEquals(2, plain[5].toInt() and 0xFF)
        assertEquals(5, plain[6].toInt() and 0xFF)
        assertEquals(6, plain[7].toInt() and 0xFF)
        assertEquals(106, EpoCodec.readU32LE(plain, 8))
        assertEquals(1, plain[12].toInt() and 0xFF)
        assertEquals(5, plain[13].toInt() and 0xFF)
        val deltaStart = 14
        val m = 3
        for (b in 0 until 64) {
            // r0 首次出现 svid5 → 原 bodyA
            assertEquals(bodyA[b], plain[deltaStart + b * m + 0])
            // r1 首次出现 svid6 → 原 bodyC
            assertEquals(bodyC[b], plain[deltaStart + b * m + 1])
            // r2 svid5 第二次出现 → bodyB XOR bodyA
            assertEquals((bodyB[b].toInt() xor bodyA[b].toInt()).toByte(), plain[deltaStart + b * m + 2])
        }
        assertArrayEquals(raw, EpoCodec.decompressEpocV1(wire))
        assertEquals(EpoCodec.crc32(raw), EpoCodec.readU32LE(wire, wire.size - 4).toUInt())
    }

    @Test
    fun epocInterleavedSystemsReorderByConstellationForOutputAndCrc() {
        val g = makeRecord(1, 10, patternBody(1))
        val r = makeRecord(65, 11, patternBody(2))
        val e = makeRecord(101, 12, patternBody(3))
        val c = makeRecord(190, 13, patternBody(4))
        val g2 = makeRecord(2, 10, patternBody(5))
        val r2 = makeRecord(66, 11, patternBody(6))
        val raw = concat(g, r, e, c, g2, r2)
        val wire = EpoCodec.compressToEpocV1(raw)
        val decoded = EpoCodec.decompressEpocV1(wire)
        assertArrayEquals(concat(g, g2, r, r2, e, c), decoded)
        // CRC 覆盖输出顺序（按系统分组后的顺序），不是输入顺序
        assertEquals(EpoCodec.crc32(concat(g, g2, r, r2, e, c)), EpoCodec.readU32LE(wire, wire.size - 4).toUInt())
        // 块按 sid 0,1,2,3 排列；空星座不产生块
        val wire2 = EpoCodec.compressToEpocV1(concat(e, g, c))
        val sids = ArrayList<Int>()
        var pos = 12
        while (pos < wire2.size - 4) {
            sids.add(wire2[pos].toInt() and 0xFF)
            val compLen = EpoCodec.readU16LE(wire2, pos + 4)
            pos += 6 + compLen
        }
        assertEquals(listOf(0, 2, 3), sids)
        assertArrayEquals(concat(g, e, c), EpoCodec.decompressEpocV1(wire2))
    }

    @Test
    fun epocPredictorPersistsAcrossBlocksWithinSameConstellation() {
        // 70 条同 hour 同星座 → 分 64 + 6 两块；第二块重复 SVID 必须沿用第一块最后的 body
        val rand = Random(21)
        val records =
            (0 until 70).map { i ->
                val body = ByteArray(64).also { rand.nextBytes(it) }
                makeRecord(1 + (i % 32), 777000, body)
            }
        val raw = concat(*records.toTypedArray())
        // 使用重复 body 提高跨块 XOR 的覆盖：把第 2 条起的 body 与 32 位之前的 body 建立关系
        for (i in 32 until 70) {
            val prev = records[i - 32]
            prev.copyInto(records[i], 4, 4, 68)
            // 重新计算校验和
            var xor = 0
            for (w in 0 until 17) xor = xor xor EpoCodec.readU32LE(records[i], w * 4)
            EpoCodec.writeU32LE(records[i], 68, xor)
        }
        val raw2 = concat(*records.toTypedArray())
        val wire = EpoCodec.compressToEpocV1(raw2, maxBlockRecords = 64)
        val decoded = EpoCodec.decompressEpocV1(wire)
        assertArrayEquals(raw2, decoded)
        assertEquals(70, decoded.size / 72)
    }

    // --------------------------------------------------- decompress 错误边界

    private fun baseRawStream(): ByteArray {
        val rnd = Random(31)
        val rec1 = makeRecord(1, 100, ByteArray(64).also { rnd.nextBytes(it) })
        val rec2 = makeRecord(2, 100, ByteArray(64).also { rnd.nextBytes(it) })
        return concat(rec1, rec2)
    }

    private fun expectDecodeError(
        expected: EpocDecodeError,
        wire: ByteArray,
    ) {
        try {
            EpoCodec.decompressEpocV1(wire)
        } catch (e: EpocDecodeException) {
            assertEquals("decode error kind", expected, e.error)
            return
        }
        fail("expected EpocDecodeException($expected) but decode succeeded")
    }

    @Test
    fun decompressRejectsHeaderCorruption() {
        val raw = baseRawStream()
        val wire = EpoCodec.compressToEpocV1(raw)
        assertEquals(0, wire[13].toInt() and 0xFF) // base 为 plain block，便于定点篡改

        expectDecodeError(EpocDecodeError.INCOMPLETE_STREAM, wire.copyOf(6))
        expectDecodeError(EpocDecodeError.INCOMPLETE_STREAM, ByteArray(0))
        expectDecodeError(EpocDecodeError.BAD_MAGIC, wire.copyOf().also { it[0] = (0x45 + 1).toByte() })
        expectDecodeError(EpocDecodeError.UNSUPPORTED_VERSION, wire.copyOf().also { it[4] = 2.toByte() })
        expectDecodeError(EpocDecodeError.INVALID_HEADER, wire.copyOf().also { it[5] = 1.toByte() })
        expectDecodeError(EpocDecodeError.INVALID_HEADER, wire.copyOf().also { EpoCodec.writeU16LE(it, 6, 0) })
        expectDecodeError(EpocDecodeError.INVALID_HEADER, wire.copyOf().also { EpoCodec.writeU16LE(it, 6, 65) })
        expectDecodeError(EpocDecodeError.INVALID_HEADER, wire.copyOf().also { EpoCodec.writeU32LE(it, 8, 0) })
        expectDecodeError(EpocDecodeError.INVALID_HEADER, wire.copyOf().also { EpoCodec.writeU32LE(it, 8, 73) })
        expectDecodeError(
            EpocDecodeError.INVALID_HEADER,
            wire.copyOf().also { EpoCodec.writeU32LE(it, 8, 368_640 + 72) },
        )
    }

    @Test
    fun decompressRejectsBlockHeaderAndBodyCorruption() {
        val raw = baseRawStream()
        val wire = EpoCodec.compressToEpocV1(raw)
        val plainLen = EpoCodec.readU16LE(wire, 14)
        assertEquals(0, wire[13].toInt() and 0xFF)

        // 块头
        expectDecodeError(EpocDecodeError.INVALID_BLOCK_HEADER, wire.copyOf().also { it[12] = 4.toByte() })
        expectDecodeError(EpocDecodeError.INVALID_BLOCK_HEADER, wire.copyOf().also { it[13] = 0x04.toByte() })
        expectDecodeError(EpocDecodeError.INVALID_BLOCK_HEADER, wire.copyOf().also { EpoCodec.writeU16LE(it, 14, 0) })
        expectDecodeError(EpocDecodeError.INVALID_BLOCK_HEADER, wire.copyOf().also { EpoCodec.writeU16LE(it, 14, 4609) })
        expectDecodeError(EpocDecodeError.INVALID_BLOCK_HEADER, wire.copyOf().also { EpoCodec.writeU16LE(it, 16, 0) })
        expectDecodeError(
            EpocDecodeError.INVALID_BLOCK_HEADER,
            wire.copyOf().also { EpoCodec.writeU16LE(it, 16, plainLen - 1) },
        )
        expectDecodeError(EpocDecodeError.INCOMPLETE_STREAM, wire.copyOf(wire.size - 1))
        expectDecodeError(EpocDecodeError.INCOMPLETE_STREAM, wire.copyOf(18 + plainLen - 10))
        expectDecodeError(
            EpocDecodeError.CRC_MISMATCH,
            wire.copyOf().also { it[wire.size - 1] = (it[wire.size - 1].toInt() xor 1).toByte() },
        )
        expectDecodeError(EpocDecodeError.TRAILING_DATA, concat(wire, byteArrayOf(0)))

        // 块体（plain block 从 offset 18 开始）
        expectDecodeError(EpocDecodeError.INVALID_BLOCK_BODY, wire.copyOf().also { it[18] = 0.toByte() })
        expectDecodeError(
            EpocDecodeError.INVALID_BLOCK_BODY,
            wire.copyOf().also { it[18 + 5] = 0.toByte() }, // rec_count=0 非法
        )
        expectDecodeError(
            EpocDecodeError.INVALID_BLOCK_BODY,
            wire.copyOf().also { it[18 + 5] = 1.toByte() }, // 声明 1 条但 delta 区按 2 条转置 → 长度不匹配
        )
        expectDecodeError(
            EpocDecodeError.INVALID_SVID,
            wire.copyOf().also { it[18 + 6] = 50.toByte() }, // 第一条 SVID=50 不属于 GPS
        )
        expectDecodeError(
            EpocDecodeError.CRC_MISMATCH,
            wire.copyOf().also { it[18 + plainLen - 1] = (it[18 + plainLen - 1].toInt() xor 1).toByte() },
        )
    }

    @Test
    fun decompressHonorsResetPrevAndConstellationSwitch() {
        val bodyA = patternBody(1)
        val bodyB = patternBody(2)
        val recordA = makeRecord(1, 100, bodyA)
        val recordB = makeRecord(1, 106, bodyB)

        fun plainSingle(
            hour: Int,
            svid: Int,
            delta: ByteArray,
        ): ByteArray {
            require(delta.size == 64)
            val p = ByteArray(1 + 5 + 1 + 64)
            p[0] = 1
            EpoCodec.writeU32LE(p, 1, hour)
            p[5] = 1
            p[6] = svid.toByte()
            delta.copyInto(p, 7)
            return p
        }

        fun craft(
            blocks: List<Pair<Int, Pair<Int, ByteArray>>>,
            decoded: ByteArray,
        ): ByteArray {
            val buf = ByteArrayOutputStream()
            // 12B 流头：EPC1 | ver=1 | flags=0 | max_block_records=64 u16 LE | expected_raw_bytes u32 LE
            buf.write(EpoCodec.EPOC_MAGIC)
            buf.write(1)
            buf.write(0)
            buf.write(64)
            buf.write(0)
            buf.write(decoded.size and 0xFF)
            buf.write((decoded.size ushr 8) and 0xFF)
            buf.write((decoded.size ushr 16) and 0xFF)
            buf.write((decoded.size ushr 24) and 0xFF)
            for ((sid, rest) in blocks) {
                val (flags, plain) = rest
                buf.write(sid)
                buf.write(flags)
                buf.write(plain.size and 0xFF)
                buf.write((plain.size ushr 8) and 0xFF)
                buf.write(plain.size and 0xFF)
                buf.write((plain.size ushr 8) and 0xFF)
                buf.write(plain)
            }
            val crc = EpoCodec.crc32(decoded)
            buf.write(crc.toInt() and 0xFF)
            buf.write((crc.toInt() ushr 8) and 0xFF)
            buf.write((crc.toInt() ushr 16) and 0xFF)
            buf.write((crc.toInt() ushr 24) and 0xFF)
            return buf.toByteArray()
        }

        // 第二块带 RESET_PREV(0x02)：delta 直接是 bodyB（不与 bodyA 异或）
        val withReset =
            craft(
                listOf(0 to (0 to plainSingle(100, 1, bodyA)), 0 to (0x02 to plainSingle(106, 1, bodyB))),
                concat(recordA, recordB),
            )
        assertArrayEquals(concat(recordA, recordB), EpoCodec.decompressEpocV1(withReset))

        // 不带 RESET_PREV：第二块 delta = bodyB XOR bodyA → 仍还原 recordB
        val xorDelta = ByteArray(64) { (bodyB[it].toInt() xor bodyA[it].toInt()).toByte() }
        val noReset =
            craft(
                listOf(0 to (0 to plainSingle(100, 1, bodyA)), 0 to (0 to plainSingle(106, 1, xorDelta))),
                concat(recordA, recordB),
            )
        assertArrayEquals(concat(recordA, recordB), EpoCodec.decompressEpocV1(noReset))

        // 切换星座（sid 0→1）自动重置预测器：GLO svid 65(slot 0) 的 delta 直接是 bodyB
        val recordC = makeRecord(65, 200, bodyB)
        val switchSid =
            craft(
                listOf(0 to (0 to plainSingle(100, 1, bodyA)), 1 to (0 to plainSingle(200, 65, bodyB))),
                concat(recordA, recordC),
            )
        assertArrayEquals(concat(recordA, recordC), EpoCodec.decompressEpocV1(switchSid))
    }

    // -------------------------------------------------- compress 错误边界

    @Test
    fun compressRejectsInvalidInputsAndSentinels() {
        val e0 = expectEpoError { EpoCodec.compressToEpocV1(ByteArray(0)) }
        assertTrue(e0 is EpoError.InvalidLength)
        assertEquals(0, (e0 as EpoError.InvalidLength).length)

        val e71 = expectEpoError { EpoCodec.compressToEpocV1(ByteArray(71)) }
        assertTrue(e71 is EpoError.InvalidLength)
        assertEquals("EPO 数据长度无效 (71 B)", e71.message)

        val e73 = expectEpoError { EpoCodec.compressToEpocV1(ByteArray(73)) }
        assertTrue(e73 is EpoError.InvalidLength)
        assertEquals(73, (e73 as EpoError.InvalidLength).length)

        // 合法记录后跟 sentinel（0/254/255）→ 不同于 selectProfile 的跳过，压缩直接抛 unknownSvid
        for (sentinel in listOf(0, 254, 255)) {
            val raw = concat(makeRecord(1, 10, patternBody(1)), makeRecord(sentinel, 10, patternBody(2)))
            val e = expectEpoError { EpoCodec.compressToEpocV1(raw) }
            assertTrue(e is EpoError.UnknownSvid)
            assertEquals(sentinel, (e as EpoError.UnknownSvid).svid)
            assertEquals("未知 EPO SVID: $sentinel", e.message)
        }

        // 校验失败：错误偏移为原始输入中的绝对偏移
        val bad = concat(makeRecord(1, 10, patternBody(1)), makeRecord(2, 10, patternBody(2)))
        bad[72 + 68] = (bad[72 + 68].toInt() xor 0x01).toByte()
        val ce = expectEpoError { EpoCodec.compressToEpocV1(bad) }
        assertTrue(ce is EpoError.ChecksumMismatch)
        assertEquals(72, (ce as EpoError.ChecksumMismatch).offset)

        // 未定义 SVID
        val ue = expectEpoError { EpoCodec.compressToEpocV1(makeRecord(50, 10, patternBody(3))) }
        assertTrue(ue is EpoError.UnknownSvid)
        assertEquals(50, (ue as EpoError.UnknownSvid).svid)
    }

    @Test
    fun epocMaxBlockRecordsOneSplitsEveryRecord() {
        val records = (1..5).map { makeRecord(1, 100 + it, patternBody(it)) }
        val raw = concat(*records.toTypedArray())
        val wire = EpoCodec.compressToEpocV1(raw, maxBlockRecords = 1)
        assertEquals(1, EpoCodec.readU16LE(wire, 6))
        var pos = 12
        var blocks = 0
        while (pos < wire.size - 4) {
            val sid = wire[pos].toInt() and 0xFF
            assertEquals(0, sid)
            val compLen = EpoCodec.readU16LE(wire, pos + 4)
            pos += 6 + compLen
            blocks++
        }
        assertEquals(5, blocks)
        assertArrayEquals(raw, EpoCodec.decompressEpocV1(wire))
        // 自定义 maxBlockRecords 超过 64 时固件会拒绝流头
        val bad = EpoCodec.compressToEpocV1(raw, maxBlockRecords = 65)
        expectDecodeError(EpocDecodeError.INVALID_HEADER, bad)
    }

    @Test
    fun epocEmptySelectionIsNotProducedByCodecButNoCacheErrorHasSwiftText() {
        val e = EpoError.NoCachedBundle
        assertEquals("本机尚无离线星历缓存，请先在有网时更新", e.message)
        val n = EpoError.NetworkError("epo HTTP 404")
        assertEquals("星历下载失败: epo HTTP 404", n.message)
        assertNotNull(EpoCodec.EPOC_MAGIC)
        assertTrue(EpoCodec.BLOCK_FLAG_LZ4 == 0x01 && EpoCodec.BLOCK_FLAG_RESET_PREV == 0x02)
        assertNull(EpoCodec.constellationOf(0))
    }
}
