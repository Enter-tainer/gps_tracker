package moe.mgt.traceveil.core.epo

import com.sun.net.httpserver.HttpServer
import kotlinx.coroutines.runBlocking
import moe.mgt.traceveil.core.location.PhoneLocationFix
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.net.InetSocketAddress
import java.util.concurrent.Executors

/**
 * L76K CASIC A-GNSS 编解码与拉取测试。
 * 参考 `ios/TraceveilTests/ProtocolTests.swift:234-263` 与 `EpoCodec.swift:716-876`。
 */
class CasicAgnssCodecTest {
    private fun concat(vararg arrays: ByteArray): ByteArray {
        val out = ByteArrayOutputStream(arrays.sumOf { it.size })
        for (a in arrays) out.write(a)
        return out.toByteArray()
    }

    private fun u32(bits: Float): Int = bits.toRawBits()

    // ------------------------------------------------------------ AID-INI

    @Test
    fun aidIniPacketMatchesSwiftFixedTimeVector() {
        val pkt =
            CasicAgnssCodec.createAidIniPacket(
                latitude = 31.2304,
                longitude = 121.4737,
                altitude = 15.0,
                nowEpochSec = 1_760_000_000.0,
            )
        assertEquals(66, pkt.size)
        assertEquals(0xBA.toByte(), pkt[0])
        assertEquals(0xCE.toByte(), pkt[1])
        assertEquals(56, EpoCodec.readU16LE(pkt, 2))
        assertEquals(0x0B.toByte(), pkt[4])
        assertEquals(0x01.toByte(), pkt[5])

        // payload: 6..61（56 B），尾部 62..65 为 u32 LE 校验和
        assertEquals(31.2304.toRawBits(), EpoCodec.readU64LE(pkt, 6))
        assertEquals(121.4737.toRawBits(), EpoCodec.readU64LE(pkt, 14))
        assertEquals(15.0.toRawBits(), EpoCodec.readU64LE(pkt, 22))

        // 2006-01-01 epoch：1760000000 - 1136073600 = 623926400 s → week 1031, tow 377600.0
        assertEquals(377600.0.toRawBits(), EpoCodec.readU64LE(pkt, 30))
        assertEquals(0.0f.toRawBits(), EpoCodec.readU32LE(pkt, 38))
        assertEquals(50.0f.toRawBits(), EpoCodec.readU32LE(pkt, 42))
        assertEquals(1.0f.toRawBits(), EpoCodec.readU32LE(pkt, 46))
        assertEquals(1.0f.toRawBits(), EpoCodec.readU32LE(pkt, 50))
        assertEquals(0, EpoCodec.readU32LE(pkt, 54))
        assertEquals(1031, EpoCodec.readU16LE(pkt, 58))
        assertEquals(1, pkt[60].toInt() and 0xFF) // timerSource
        assertEquals(0b0110_0011, pkt[61].toInt() and 0xFF) // flags: hasPos bit set
        assertEquals(0b0110_0011, pkt[6 + 55].toInt() and 0xFF) // 与 Swift 测试同址断言

        // 校验和覆盖整个 payload（56B 恰为 14 个 u32）
        val stored = EpoCodec.readU32LE(pkt, 62).toUInt()
        val expected = CasicAgnssCodec.calculateChecksum(0x0B, 0x01, 56, pkt.copyOfRange(6, 62))
        assertEquals(expected, stored)

        val parsed = CasicAgnssCodec.parsePackets(pkt)
        assertEquals(1, parsed.size)
        assertArrayEquals(pkt, parsed[0])
    }

    @Test
    fun aidIniWithoutPositionUsesShanghaiDefaultsAndNoPosFlag() {
        val pkt = CasicAgnssCodec.createAidIniPacket(nowEpochSec = 1_760_000_000.0)
        assertEquals(31.2304.toRawBits(), EpoCodec.readU64LE(pkt, 6))
        assertEquals(121.4737.toRawBits(), EpoCodec.readU64LE(pkt, 14))
        assertEquals(10.0.toRawBits(), EpoCodec.readU64LE(pkt, 22))
        assertEquals(0.0f.toRawBits(), EpoCodec.readU32LE(pkt, 38))
        assertEquals(10_000.0f.toRawBits(), EpoCodec.readU32LE(pkt, 42))
        assertEquals(0b0110_0010, pkt[61].toInt() and 0xFF)
        assertEquals(1031, EpoCodec.readU16LE(pkt, 58))
    }

    @Test
    fun aidIniPartialPositionFollowsSwiftNilRules() {
        // 仅提供 lat/lon（alt=null）：hasPos=true，alt 用默认 10.0
        val noAlt =
            CasicAgnssCodec.createAidIniPacket(
                latitude = -33.8688,
                longitude = 151.2093,
                altitude = null,
                nowEpochSec = 1_760_000_000.0,
            )
        assertEquals((-33.8688).toRawBits(), EpoCodec.readU64LE(noAlt, 6))
        assertEquals(151.2093.toRawBits(), EpoCodec.readU64LE(noAlt, 14))
        assertEquals(10.0.toRawBits(), EpoCodec.readU64LE(noAlt, 22))
        assertEquals(50.0f.toRawBits(), EpoCodec.readU32LE(noAlt, 42))
        assertEquals(0x63, noAlt[61].toInt() and 0xFF)

        // 仅提供 alt（lat/lon=null）：hasPos=false，lat/lon 回退默认值，alt 使用传入值
        val altOnly =
            CasicAgnssCodec.createAidIniPacket(
                latitude = null,
                longitude = null,
                altitude = 88.5,
                nowEpochSec = 1_760_000_000.0,
            )
        assertEquals(31.2304.toRawBits(), EpoCodec.readU64LE(altOnly, 6))
        assertEquals(121.4737.toRawBits(), EpoCodec.readU64LE(altOnly, 14))
        assertEquals(88.5.toRawBits(), EpoCodec.readU64LE(altOnly, 22))
        assertEquals(10_000.0f.toRawBits(), EpoCodec.readU32LE(altOnly, 42))
        assertEquals(0x62, altOnly[61].toInt() and 0xFF)

        // 仅有 latitude（longitude=null）：hasPos=false，longitude 用默认值，latitude 用传入值
        val latOnly =
            CasicAgnssCodec.createAidIniPacket(
                latitude = 10.0,
                longitude = null,
                altitude = null,
                nowEpochSec = 1_760_000_000.0,
            )
        assertEquals(10.0.toRawBits(), EpoCodec.readU64LE(latOnly, 6))
        assertEquals(121.4737.toRawBits(), EpoCodec.readU64LE(latOnly, 14))
        assertEquals(10.0.toRawBits(), EpoCodec.readU64LE(latOnly, 22))
        assertEquals(0x62, latOnly[61].toInt() and 0xFF)
    }

    @Test
    fun aidIniWeekAndTimeOfWeekBoundaries() {
        val epoch = 1_136_073_600.0
        // 恰好 2006-01-01T00:00:00Z → week 0, tow 0
        val atEpoch = CasicAgnssCodec.createAidIniPacket(nowEpochSec = epoch)
        assertEquals(0, EpoCodec.readU16LE(atEpoch, 58))
        assertEquals(0.0.toRawBits(), EpoCodec.readU64LE(atEpoch, 30))

        // 早于 2006 epoch → 钳制为 0
        val beforeEpoch = CasicAgnssCodec.createAidIniPacket(nowEpochSec = 1_000_000_000.0)
        assertEquals(0, EpoCodec.readU16LE(beforeEpoch, 58))
        assertEquals(0.0.toRawBits(), EpoCodec.readU64LE(beforeEpoch, 30))

        // 1 周 + 0.5 s：小数保留在 Double 位模式中
        val oneWeekHalf = CasicAgnssCodec.createAidIniPacket(nowEpochSec = epoch + 604_800.5)
        assertEquals(1, EpoCodec.readU16LE(oneWeekHalf, 58))
        assertEquals(0.5.toRawBits(), EpoCodec.readU64LE(oneWeekHalf, 30))

        // 1760000000.25 → tow 377600.25
        val frac = CasicAgnssCodec.createAidIniPacket(nowEpochSec = 1_760_000_000.25)
        assertEquals(1031, EpoCodec.readU16LE(frac, 58))
        assertEquals(377600.25.toRawBits(), EpoCodec.readU64LE(frac, 30))

        // 周数上限钳制到 65535（70000 周 > 65535）
        val huge = CasicAgnssCodec.createAidIniPacket(nowEpochSec = epoch + 70_000.0 * 604_800.0)
        assertEquals(65535, EpoCodec.readU16LE(huge, 58))
        assertEquals(((70_000.0 * 604_800.0) % 604_800.0).toRawBits(), EpoCodec.readU64LE(huge, 30))
        // 未超上限的 60000 周仍是 60000
        val week60000 = CasicAgnssCodec.createAidIniPacket(nowEpochSec = epoch + 60_000.0 * 604_800.0)
        assertEquals(60000, EpoCodec.readU16LE(week60000, 58))

        // 65535 周边界仍是 65535；65536 周开始钳制
        assertEquals(65535, EpoCodec.readU16LE(CasicAgnssCodec.createAidIniPacket(nowEpochSec = epoch + 65535.0 * 604_800.0), 58))
        assertEquals(65535, EpoCodec.readU16LE(CasicAgnssCodec.createAidIniPacket(nowEpochSec = epoch + 65536.0 * 604_800.0), 58))
    }

    // ------------------------------------------------------- 校验和 / 组包

    @Test
    fun checksumWrapsModulo2Pow32AndIgnoresTailBytes() {
        // payload 5 字节：只有前 4 字节参与（word = 0x04030201），末尾 0x05 被忽略
        val payload = byteArrayOf(0x01, 0x02, 0x03, 0x04, 0x05)
        val expected = ((0x07 shl 24) + (0x08 shl 16) + payload.size + 0x04030201).toUInt()
        assertEquals(expected, CasicAgnssCodec.calculateChecksum(0x08, 0x07, payload.size, payload))
        // 尾字节不影响结果
        val payloadAlt = byteArrayOf(0x01, 0x02, 0x03, 0x04, 0x7F)
        assertEquals(expected, CasicAgnssCodec.calculateChecksum(0x08, 0x07, 5, payloadAlt))
        // 空 payload：仅 (msg<<24)+(class<<16)+length
        assertEquals((0x07 shl 24) + (0x08 shl 16), CasicAgnssCodec.calculateChecksum(0x08, 0x07, 0, ByteArray(0)).toInt())

        // 32 位回绕：0xFF*4 + (0xFF<<24) + (0xFF<<16) + 0xFFFF + 0xFFFFFFFF
        val ff = ByteArray(4) { 0xFF.toByte() }
        val expectedWrap = ((0xFFL shl 24) + (0xFFL shl 16) + 0xFFFFL + 0xFFFFFFFFL).toUInt()
        assertEquals(expectedWrap, CasicAgnssCodec.calculateChecksum(0xFF, 0xFF, 0xFFFF, ff))
        // 额外字节超过 4 的倍数时只累计整字
        val ff5 = ByteArray(5) { 0xFF.toByte() }
        assertEquals(expectedWrap, CasicAgnssCodec.calculateChecksum(0xFF, 0xFF, 0xFFFF, ff5))
    }

    @Test
    fun buildPacketLayoutAndChecksum() {
        val payload = ByteArray(72) { 0x5A }
        val pkt = CasicAgnssCodec.buildPacket(0x08, 0x07, payload)
        assertEquals(10 + 72, pkt.size)
        assertEquals(0xBA.toByte(), pkt[0])
        assertEquals(0xCE.toByte(), pkt[1])
        assertEquals(72, EpoCodec.readU16LE(pkt, 2))
        assertEquals(0x08.toByte(), pkt[4])
        assertEquals(0x07.toByte(), pkt[5])
        assertArrayEquals(payload, pkt.copyOfRange(6, 6 + 72))
        val stored = EpoCodec.readU32LE(pkt, 6 + 72).toUInt()
        val expected =
            ((0x07L shl 24) + (0x08L shl 16) + 72L + (0..17).sumOf { EpoCodec.readU32LE(payload, it * 4).toLong() and 0xFFFFFFFFL })
                .toUInt()
        assertEquals(expected, stored)

        // 空 payload
        val empty = CasicAgnssCodec.buildPacket(0x0B, 0x01, ByteArray(0))
        assertEquals(10, empty.size)
        assertEquals(0, EpoCodec.readU16LE(empty, 2))
        assertEquals(((0x01L shl 24) + (0x0BL shl 16)).toUInt(), EpoCodec.readU32LE(empty, 6).toUInt())
    }

    // ----------------------------------------------------------- parsePackets

    @Test
    fun parsePacketsMirrorsSwiftProtocolTest() {
        val aidIni =
            CasicAgnssCodec.createAidIniPacket(
                latitude = 31.2304,
                longitude = 121.4737,
                altitude = 15.0,
                nowEpochSec = 1_760_000_000.0,
            )
        val ephPayload = ByteArray(72) { 0x5A }
        val ephPkt = CasicAgnssCodec.buildPacket(0x08, 0x07, ephPayload)
        val badPkt = ephPkt.copyOf().also { it[it.size - 1] = (it[it.size - 1].toInt() xor 0xFF).toByte() }

        val stream = concat(byteArrayOf(0x00, 0xFF.toByte()), aidIni, badPkt, ephPkt)
        val parsed = CasicAgnssCodec.parsePackets(stream)
        assertEquals(2, parsed.size)
        assertArrayEquals(aidIni, parsed[0])
        assertArrayEquals(ephPkt, parsed[1])
    }

    @Test
    fun parsePacketsRejectsOversizeAndHonorsMaxPacketBytes() {
        // payload 558 → total 568 = MAX_PACKET_BYTES：接受
        val pkt568 = CasicAgnssCodec.buildPacket(0x08, 0x07, ByteArray(558) { 0x11 })
        assertEquals(568, pkt568.size)
        assertEquals(1, CasicAgnssCodec.parsePackets(pkt568).size)

        // payload 559 → total 569：拒绝
        val pkt569 = CasicAgnssCodec.buildPacket(0x08, 0x07, ByteArray(559) { 0x11 })
        assertEquals(569, pkt569.size)
        assertEquals(0, CasicAgnssCodec.parsePackets(pkt569).size)

        // 超长包后跟合法包：跳过超长（offset += 2），扫描仍能命中后续合法包
        val oversize = CasicAgnssCodec.buildPacket(0x08, 0x07, ByteArray(600) { 0x22 })
        val good = CasicAgnssCodec.buildPacket(0x08, 0x07, ByteArray(72) { 0x5A })
        val parsed = CasicAgnssCodec.parsePackets(concat(oversize, good))
        assertEquals(1, parsed.size)
        assertArrayEquals(good, parsed[0])
    }

    @Test
    fun parsePacketsBreaksOnTruncatedLengthAndSkipsNoise() {
        val good = CasicAgnssCodec.buildPacket(0x08, 0x07, ByteArray(16) { 0x33.toByte() })
        // 头部声称 payloadLen=255 → totalLen=265 超过输入长度 → 立即 break，不再扫描后面的合法包
        val truncatedHeader = byteArrayOf(0xBA.toByte(), 0xCE.toByte(), 0xFF.toByte(), 0x00.toByte(), 0x08, 0x07, 0x01, 0x02, 0x03)
        val stream = concat(truncatedHeader, good)
        assertEquals(0, CasicAgnssCodec.parsePackets(stream).size)

        // 完整包 + 截断尾：返回完整包
        val withTail = concat(good, truncatedHeader)
        val parsed = CasicAgnssCodec.parsePackets(withTail)
        assertEquals(1, parsed.size)
        assertArrayEquals(good, parsed[0])

        // 少于 10 字节的尾部不会进入循环
        assertEquals(0, CasicAgnssCodec.parsePackets(byteArrayOf(0xBA.toByte(), 0xCE.toByte(), 0x00, 0x00)).size)
        // 空输入
        assertEquals(0, CasicAgnssCodec.parsePackets(ByteArray(0)).size)
    }

    @Test
    fun parsePacketsChecksumIgnoresPayloadTailBytesAndSkipsBadChecksum() {
        // 5 字节 payload：校验和只覆盖前 4 字节
        val pkt = CasicAgnssCodec.buildPacket(0x08, 0x07, byteArrayOf(1, 2, 3, 4, 5))
        val alteredTail = pkt.copyOf().also { it[6 + 4] = 0x99.toByte() }
        val parsed = CasicAgnssCodec.parsePackets(alteredTail)
        assertEquals(1, parsed.size)
        assertArrayEquals(alteredTail, parsed[0])

        // 修改被校验覆盖的字节 → 校验失败 → 跳过
        val alteredCovered = pkt.copyOf().also { it[6] = 0x7F.toByte() }
        assertEquals(0, CasicAgnssCodec.parsePackets(alteredCovered).size)

        // 连续坏包中的内部伪同步头：坏包后 offset 只 += 2，不吞掉后面的合法包
        val good = CasicAgnssCodec.buildPacket(0x0B, 0x01, ByteArray(8) { 0x44 })
        val bad = CasicAgnssCodec.buildPacket(0x0B, 0x01, ByteArray(8) { 0x44 })
        bad[bad.size - 1] = (bad[bad.size - 1].toInt() xor 0x01).toByte()
        val result = CasicAgnssCodec.parsePackets(concat(bad, good))
        assertEquals(1, result.size)
        assertArrayEquals(good, result[0])
    }

    // ---------------------------------------------------- fetchAndPrepare

    private class Capture {
        @Volatile var hits: Int = 0

        @Volatile var method: String? = null

        @Volatile var path: String? = null
        val headers = java.util.concurrent.ConcurrentHashMap<String, String>()

        fun header(name: String): String? = headers.entries.firstOrNull { it.key.equals(name, ignoreCase = true) }?.value
    }

    private fun withHttpServer(
        status: Int,
        body: ByteArray,
        block: suspend (baseUrl: String, capture: Capture) -> Unit,
    ) {
        val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
        val executor = Executors.newCachedThreadPool()
        server.executor = executor
        val capture = Capture()
        server.createContext("/") { ex ->
            capture.hits += 1
            capture.method = ex.requestMethod
            capture.path = ex.requestURI.path
            for (name in listOf("Cache-Control", "User-Agent")) {
                ex.requestHeaders.getFirst(name)?.let { capture.headers[name] = it }
            }
            ex.responseHeaders.add("Content-Type", "application/octet-stream")
            if (body.isEmpty()) {
                ex.sendResponseHeaders(status, -1)
                ex.close()
            } else {
                ex.sendResponseHeaders(status, body.size.toLong())
                ex.responseBody.use { it.write(body) }
            }
        }
        server.start()
        try {
            runBlocking { block("http://127.0.0.1:${server.address.port}", capture) }
        } finally {
            server.stop(0)
            executor.shutdownNow()
        }
    }

    private fun expectCasicError(block: suspend () -> Unit): CasicAgnssError {
        try {
            runBlocking { block() }
        } catch (e: CasicAgnssError) {
            return e
        }
        fail("expected CasicAgnssError but nothing was thrown")
        throw AssertionError()
    }

    @Test
    fun fetchAndPreparePrependsAidIniAndCapsAt70Packets() {
        val packets =
            (0 until 80).map { i ->
                CasicAgnssCodec.buildPacket(0x08, 0x07, ByteArray(72) { ((i + it) and 0xFF).toByte() })
            }
        val body = concat(*packets.toTypedArray())
        withHttpServer(200, body) { base, capture ->
            val loc = PhoneLocationFix(latitude = 31.2304, longitude = 121.4737, altitude = 15.0, timeMs = 1L)
            val result =
                CasicAgnssCodec.fetchAndPrepare(
                    location = loc,
                    nowEpochSec = 1_760_000_000.0,
                    endpointUrl = "$base/api/cached",
                )
            assertEquals(70, result.size)
            val expectedAid =
                CasicAgnssCodec.createAidIniPacket(
                    latitude = 31.2304,
                    longitude = 121.4737,
                    altitude = 15.0,
                    nowEpochSec = 1_760_000_000.0,
                )
            assertArrayEquals(expectedAid, result[0])
            assertEquals(0x63, result[0][61].toInt() and 0xFF)
            for (i in 1 until 70) {
                assertArrayEquals("packet $i", packets[i - 1], result[i])
            }
            // 请求形状
            assertEquals(1, capture.hits)
            assertEquals("GET", capture.method)
            assertEquals("/api/cached", capture.path)
            assertEquals("no-cache", capture.header("Cache-Control"))
            assertEquals("Traceveil-iOS/1.0", capture.header("User-Agent"))
        }
    }

    @Test
    fun fetchAndPrepareNullLocationUsesDefaultAidIniAndKeepsFewPackets() {
        val packets =
            (0 until 3).map { i ->
                CasicAgnssCodec.buildPacket(0x08, 0x07, ByteArray(72) { (i + it).toByte() })
            }
        withHttpServer(200, concat(*packets.toTypedArray())) { base, _ ->
            val result =
                CasicAgnssCodec.fetchAndPrepare(
                    location = null,
                    nowEpochSec = 1_760_000_000.0,
                    endpointUrl = "$base/api/cached",
                )
            assertEquals(4, result.size)
            val expectedAid = CasicAgnssCodec.createAidIniPacket(nowEpochSec = 1_760_000_000.0)
            assertArrayEquals(expectedAid, result[0])
            assertEquals(0x62, result[0][61].toInt() and 0xFF)
            assertEquals(31.2304.toRawBits(), EpoCodec.readU64LE(result[0], 6))
            for (i in 0 until 3) assertArrayEquals(packets[i], result[i + 1])
        }
    }

    @Test
    fun fetchAndPrepareSkipsNoiseAndBadPacketsFromServer() {
        val good1 = CasicAgnssCodec.buildPacket(0x08, 0x07, ByteArray(72) { 0x5A })
        val bad = good1.copyOf().also { it[it.size - 1] = (it[it.size - 1].toInt() xor 0xFF).toByte() }
        val good2 = CasicAgnssCodec.buildPacket(0x08, 0x06, ByteArray(40) { 0x21 })
        val body = concat(byteArrayOf(0x00, 0xFF.toByte(), 0xBA.toByte()), bad, good1, good2)
        withHttpServer(200, body) { base, _ ->
            val result =
                CasicAgnssCodec.fetchAndPrepare(
                    location = null,
                    nowEpochSec = 1_760_000_000.0,
                    endpointUrl = "$base/api/cached",
                )
            assertEquals(3, result.size)
            assertArrayEquals(good1, result[1])
            assertArrayEquals(good2, result[2])
        }
    }

    @Test
    fun fetchAndPrepareHttpAndPayloadErrorsMatchSwiftMessages() {
        // HTTP 非 2xx
        withHttpServer(503, "busy".toByteArray()) { base, _ ->
            val e =
                expectCasicError {
                    CasicAgnssCodec.fetchAndPrepare(endpointUrl = "$base/api/cached")
                }
            assertTrue(e is CasicAgnssError.HttpError)
            assertEquals(503, (e as CasicAgnssError.HttpError).statusCode)
            assertEquals("CASIC 星历服务器返回 HTTP 503", e.message)
        }
        // HTTP 404 即使 body 是合法 CASIC 也先报 HTTP 错
        val good = CasicAgnssCodec.buildPacket(0x08, 0x07, ByteArray(16))
        withHttpServer(404, good) { base, _ ->
            val e =
                expectCasicError {
                    CasicAgnssCodec.fetchAndPrepare(endpointUrl = "$base/api/cached")
                }
            assertTrue(e is CasicAgnssError.HttpError)
            assertEquals(404, (e as CasicAgnssError.HttpError).statusCode)
        }
        // 200 空 body
        withHttpServer(200, ByteArray(0)) { base, _ ->
            val e =
                expectCasicError {
                    CasicAgnssCodec.fetchAndPrepare(endpointUrl = "$base/api/cached")
                }
            assertEquals(CasicAgnssError.EmptyPayload, e)
            assertEquals("未获取到 CASIC 星历数据", e.message)
        }
        // 200 但无有效 CASIC 报文
        withHttpServer(200, byteArrayOf(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11)) { base, _ ->
            val e =
                expectCasicError {
                    CasicAgnssCodec.fetchAndPrepare(endpointUrl = "$base/api/cached")
                }
            assertEquals(CasicAgnssError.NoValidPackets, e)
            assertEquals("星历数据包校验失败，未解析到有效 CASIC 报文", e.message)
        }
    }

    @Test
    fun fetchAndPrepareTransportFailureIsReportedAsNetworkError() {
        // 先占用再释放一个本地端口，确保连接被拒绝
        val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
        val port = server.address.port
        server.stop(0)
        val e =
            expectCasicError {
                CasicAgnssCodec.fetchAndPrepare(endpointUrl = "http://127.0.0.1:$port/api/cached")
            }
        assertTrue("expected NetworkError, got $e", e is CasicAgnssError.NetworkError)
        assertNotNull(e.message)
        assertTrue(e.message!!.startsWith("CASIC 星历下载失败:"))
    }
}
