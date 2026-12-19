package moe.mgt.traceveil.core.findmy

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.math.BigInteger
import java.security.MessageDigest
import java.security.SecureRandom

/**
 * FindMyKeyStore（FindMyKeyBundle / FindMyKeyCodec / P224）单测。
 * P-224 期望公钥向量由 OpenSSL（Node `crypto.createECDH('secp224r1')`）独立生成，作为与 Swift 纯实现的对拍基准。
 */
class FindMyKeyStoreTest {
    private fun hex(s: String): ByteArray {
        if (s.isEmpty()) return ByteArray(0)
        return ByteArray(s.length / 2) { i -> s.substring(i * 2, i * 2 + 2).toInt(16).toByte() }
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

    private fun sha256(data: ByteArray): ByteArray = MessageDigest.getInstance("SHA-256").digest(data)

    private val gxHex = "b70e0cbd6bb4bf7f321390b94a03c1d356c21122343280d6115c1d21"
    private val gyHex = "bd376388b5f723fb4c22dfe6cd4375a05a07476444d5819985007e34"
    private val dOneHex = "00000000000000000000000000000000000000000000000000000001"
    private val pubOneHex = "04$gxHex$gyHex"

    // 由 OpenSSL secp224r1 生成（d → 04||X||Y，57 字节未压缩）
    private val knownVectors: List<Pair<String, String>> =
        listOf(
            dOneHex to pubOneHex,
            "00000000000000000000000000000000000000000000000000000002" to
                "04706a46dc76dcb76798e60e6d89474788d16dc18032d268fd1a704fa61c2b76a7bc25e7702a704fa986892849fca629487acf3709d2e4e8bb",
            "00000000000000000000000000000000000000000000000000000003" to
                "04df1b1d66a551d0d31eff822558b9d2cc75c2180279fe0d08fd896d04a3f7f03cadd0be444c0aa56830130ddf77d317344e1af3591981a925",
            "ffffffffffffffffffffffffffff16a2e0b8f03e13dd29455c5c2a3c" to
                "04b70e0cbd6bb4bf7f321390b94a03c1d356c21122343280d6115c1d2142c89c774a08dc04b3dd201932bc8a5ea5f8b89bbb2a7e667aff81cd",
            "0123456789abcdef0123456789abcdef0123456789abcdef01234567" to
                "042c223f1ecf2fd9b2aeda31e4f4df7a7ea1b1885d94e9ddacbf0908b6f3d7981a62a9bde1494981d3d7424f06bf7b05d84729c9405c3870e2",
            "deadbeefcafebabe00112233445566778899aabbccddeeff00112233" to
                "043b1b124aa9f629878dafeaece0e6c1cf3dcf2e2b11c6f1e4af60d3078ff8773f12e96817a2f431fc91f3242de1b7951ec7f4b71e18a4ce7b",
            "188e7206c11f7fc250a003dbd9bf77ab4f456800d58b3b358da29471" to
                "04a3ca8170d6f7e14c38887c350e7c523a72a50628e62d7d35beaf0e923eea4ae93d79f97304c5556e4b623d4f773e0fd5968e8c4c06f3417a",
        )

    // --------------------------------------------------------------- P224

    @Test
    fun p224CurveConstantsMatchSwift() {
        assertEquals(BigInteger("ffffffffffffffffffffffffffffffff000000000000000000000001", 16), P224.P)
        assertEquals(BigInteger("ffffffffffffffffffffffffffff16a2e0b8f03e13dd29455c5c2a3d", 16), P224.N)
        assertEquals(gxHex, P224.GX.toString(16).padStart(56, '0'))
        assertEquals(gyHex, P224.GY.toString(16).padStart(56, '0'))
        // p = 2^224 - 2^96 + 1
        assertEquals(
            BigInteger.ONE
                .shiftLeft(224)
                .subtract(BigInteger.ONE.shiftLeft(96))
                .add(BigInteger.ONE),
            P224.P,
        )
        // 生成元在曲线上：y^2 = x^3 - 3x + b (mod p)
        val b = BigInteger("b4050a850c04b3abf54132565044b0b7d7bfd8ba270b39432355ffb4", 16)
        val lhs = P224.GY.modPow(BigInteger.TWO, P224.P)
        val rhs =
            P224.GX
                .modPow(BigInteger.valueOf(3), P224.P)
                .subtract(P224.GX.multiply(BigInteger.valueOf(3)))
                .add(b)
                .mod(P224.P)
        assertEquals(lhs, rhs)
    }

    @Test
    fun p224PrivateKeyOneYieldsGeneratorPoint() {
        val one = hex(dOneHex)
        val pub = P224.publicKeyForPrivateKey(one)
        assertNotNull(pub)
        assertEquals(57, pub!!.size)
        assertEquals(0x04, pub[0].toInt() and 0xFF)
        assertEquals(gxHex, pub.copyOfRange(1, 29).toHex())
        assertEquals(gyHex, pub.copyOfRange(29, 57).toHex())
        assertEquals(pubOneHex, pub.toHex())
    }

    @Test
    fun p224MatchesOpenSslVectors() {
        for ((dHex, pubHex) in knownVectors) {
            val pub = P224.publicKeyForPrivateKey(hex(dHex))
            assertNotNull("private key $dHex", pub)
            assertEquals("public key for $dHex", pubHex, pub!!.toHex())
            assertEquals(57, pub.size)
            assertEquals(0x04.toByte(), pub[0])
        }
    }

    @Test
    fun p224RejectsInvalidPrivateKeys() {
        val nHex = "ffffffffffffffffffffffffffff16a2e0b8f03e13dd29455c5c2a3d"
        val nPlusOneHex = "ffffffffffffffffffffffffffff16a2e0b8f03e13dd29455c5c2a3e"
        val invalid =
            listOf(
                ByteArray(28), // 0
                hex(nHex), // n
                hex(nPlusOneHex), // n+1
                ByteArray(28) { 0xFF.toByte() },
                hex(dOneHex).copyOf(27), // 27 字节
                hex(dOneHex) + byteArrayOf(0), // 29 字节
                ByteArray(0),
            )
        for (key in invalid) {
            assertFalse("isValidPrivateKey should reject ${key.toHex()}", P224.isValidPrivateKey(key))
            assertNull("publicKey should reject ${key.toHex()}", P224.publicKeyForPrivateKey(key))
        }
        // 1 与 n-1 合法
        assertTrue(P224.isValidPrivateKey(hex(dOneHex)))
        assertTrue(P224.isValidPrivateKey(hex("ffffffffffffffffffffffffffff16a2e0b8f03e13dd29455c5c2a3c")))
        // 带前导 0 的 28 字节表示合法小标量
        assertTrue(P224.isValidPrivateKey(hex("00000000000000000000000000000000000000000000000000000002")))
    }

    @Test
    fun p224RandomKeysAreOnCurveAndNegationHolds() {
        val random = SecureRandom()
        val b = BigInteger("b4050a850c04b3abf54132565044b0b7d7bfd8ba270b39432355ffb4", 16)
        val seen = HashSet<String>()
        var checked = 0
        while (checked < 8) {
            val k = ByteArray(28).also { random.nextBytes(it) }
            if (!P224.isValidPrivateKey(k)) continue
            val pub = P224.publicKeyForPrivateKey(k)!!
            assertEquals(57, pub.size)
            assertEquals(0x04, pub[0].toInt() and 0xFF)
            assertTrue("duplicate random key ${k.toHex()}", seen.add(pub.toHex()))
            val x = BigInteger(1, pub.copyOfRange(1, 29))
            val y = BigInteger(1, pub.copyOfRange(29, 57))
            assertTrue(x < P224.P && y < P224.P)
            val lhs = y.modPow(BigInteger.TWO, P224.P)
            val rhs =
                x
                    .modPow(BigInteger.valueOf(3), P224.P)
                    .subtract(x.multiply(BigInteger.valueOf(3)))
                    .add(b)
                    .mod(P224.P)
            assertEquals("point not on curve for key ${k.toHex()}", lhs, rhs)

            // d 与 n-d 公钥关于 x 轴对称：同 x，y' = p - y
            val negK = P224.N.subtract(BigInteger(1, k)).toFixedBytes(28)
            val negPub = P224.publicKeyForPrivateKey(negK)!!
            assertEquals(x, BigInteger(1, negPub.copyOfRange(1, 29)))
            assertEquals(P224.P.subtract(y).mod(P224.P), BigInteger(1, negPub.copyOfRange(29, 57)))
            checked++
        }
    }

    private fun BigInteger.toFixedBytes(len: Int): ByteArray {
        val raw = toByteArray()
        val out = ByteArray(len)
        val copyLen = minOf(raw.size, len)
        raw.copyInto(out, len - copyLen, raw.size - copyLen, raw.size)
        return out
    }

    // --------------------------------------------------------- FindMyKeyCodec

    @Test
    fun generateAlignsEpochAndRoundTripsThroughPackUnpack() {
        val nowSec = 1_766_000_123L // 1766000100 - 1766000123? 1766000123 % 900 = 323
        assertEquals(323L, nowSec % 900L)
        val bundle = FindMyKeyCodec.generate(nowEpochSec = nowSec)
        assertEquals(nowSec - 323L, bundle.epoch)
        assertEquals(0L, bundle.epoch % 900L)
        assertEquals(1_765_999_800_000L, bundle.epochDateMs)

        assertEquals(28, bundle.privateKey.size)
        assertEquals(57, bundle.publicKey.size)
        assertEquals(32, bundle.symmetricKey.size)
        assertEquals(68, bundle.packed.size)
        assertEquals(0x04, bundle.publicKey[0].toInt() and 0xFF)
        assertTrue(P224.isValidPrivateKey(bundle.privateKey))
        assertArrayEquals(P224.publicKeyForPrivateKey(bundle.privateKey), bundle.publicKey)

        // packed = priv(28) || sk(32) || epoch u64 LE(8)
        assertArrayEquals(bundle.privateKey, bundle.packed.copyOfRange(0, 28))
        assertArrayEquals(bundle.symmetricKey, bundle.packed.copyOfRange(28, 60))
        val epochLe = bundle.packed.copyOfRange(60, 68)
        var epoch = 0L
        for (i in 0 until 8) epoch = epoch or ((epochLe[i].toLong() and 0xFFL) shl (8 * i))
        assertEquals(bundle.epoch, epoch)

        val unpacked = FindMyKeyCodec.unpack(bundle.packed)
        assertNotNull(unpacked)
        assertEquals(bundle, unpacked)
        assertArrayEquals(bundle.publicKey, unpacked!!.publicKey)
        assertArrayEquals(bundle.privateKey, unpacked.privateKey)
        assertArrayEquals(bundle.symmetricKey, unpacked.symmetricKey)
        assertEquals(bundle.epoch, unpacked.epoch)
        assertArrayEquals(bundle.packed, unpacked.packed)
    }

    @Test
    fun epochAlignmentBoundaries() {
        assertEquals(0L, FindMyKeyCodec.alignedEpoch(0))
        assertEquals(0L, FindMyKeyCodec.alignedEpoch(899))
        assertEquals(900L, FindMyKeyCodec.alignedEpoch(900))
        assertEquals(900L, FindMyKeyCodec.alignedEpoch(1799))
        assertEquals(1800L, FindMyKeyCodec.alignedEpoch(1800))
        assertEquals(1_765_999_800L, FindMyKeyCodec.alignedEpoch(1_765_999_800))
        assertEquals(1_765_999_800L, FindMyKeyCodec.alignedEpoch(1_765_999_800 + 899))
        assertEquals(1_765_999_800L + 900, FindMyKeyCodec.alignedEpoch(1_765_999_800 + 900))

        // 两个不同槽位生成的 epoch 各自对齐
        val b0 = FindMyKeyCodec.generate(nowEpochSec = 899)
        assertEquals(0L, b0.epoch)
        val b1 = FindMyKeyCodec.generate(nowEpochSec = 900)
        assertEquals(900L, b1.epoch)
    }

    @Test
    fun generateUsesRejectionSamplingForPrivateKeyAndSecureRandomForAllFields() {
        val script = ArrayDeque<ByteArray>()
        var calls = 0
        val random =
            object : SecureRandom() {
                override fun nextBytes(bytes: ByteArray) {
                    val src = script.removeFirst()
                    calls += 1
                    System.arraycopy(src, 0, bytes, 0, minOf(bytes.size, src.size))
                }
            }
        val validPriv = hex(dOneHex)
        val sk = ByteArray(32) { (0xA0 + it).toByte() }
        // 第 1 次私钥为全 0（非法，拒绝重采）；第 2 次 d=1（合法）；第 3 次为 SK0
        script.add(ByteArray(28))
        script.add(validPriv)
        script.add(sk)
        val bundle = FindMyKeyCodec.generate(nowEpochSec = 1_800_000_000L, random = random)
        assertEquals(3, calls)
        assertArrayEquals(validPriv, bundle.privateKey)
        assertArrayEquals(sk, bundle.symmetricKey)
        assertArrayEquals(hex(pubOneHex), bundle.publicKey)
        assertEquals(1_800_000_000L / 900L * 900L, bundle.epoch)
        assertArrayEquals(FindMyKeyCodec.pack(validPriv, sk, bundle.epoch), bundle.packed)

        // 连续出现非法私钥（全 0、n）都会重采直到合法
        val script2 = ArrayDeque<ByteArray>()
        var calls2 = 0
        val random2 =
            object : SecureRandom() {
                override fun nextBytes(bytes: ByteArray) {
                    val src = script2.removeFirst()
                    calls2 += 1
                    System.arraycopy(src, 0, bytes, 0, minOf(bytes.size, src.size))
                }
            }
        script2.add(ByteArray(28)) // 0
        script2.add(ByteArray(28) { 0xFF.toByte() }) // >= n
        script2.add(validPriv) // d=1
        script2.add(ByteArray(32) { 0x5A }) // SK0 不校验
        val b2 = FindMyKeyCodec.generate(nowEpochSec = 1234L, random = random2)
        assertEquals(4, calls2)
        assertArrayEquals(validPriv, b2.privateKey)
        assertArrayEquals(ByteArray(32) { 0x5A }, b2.symmetricKey)
        assertEquals(900L, b2.epoch)
    }

    @Test
    fun generateProducesDistinctFreshKeysAndValidPublicKeys() {
        val a = FindMyKeyCodec.generate()
        val b = FindMyKeyCodec.generate()
        assertNotEquals(a.privateKey.toHex(), b.privateKey.toHex())
        assertNotEquals(a.symmetricKey.toHex(), b.symmetricKey.toHex())
        for (bundle in listOf(a, b)) {
            assertEquals(68, bundle.packed.size)
            assertEquals(57, bundle.publicKey.size)
            assertArrayEquals(P224.publicKeyForPrivateKey(bundle.privateKey), bundle.publicKey)
            assertEquals(bundle, FindMyKeyCodec.unpack(bundle.packed))
            // epoch 为最近 15 分钟槽（允许极小时间差）
            val nowSec = System.currentTimeMillis() / 1000
            assertTrue(kotlin.math.abs(nowSec - bundle.epoch) < 1000)
            assertEquals(0L, bundle.epoch % 900L)
        }
    }

    @Test
    fun packEnforcesExactKeyLengths() {
        val priv = hex(dOneHex)
        val sk = ByteArray(32)
        for (badPriv in listOf(ByteArray(27), ByteArray(29), ByteArray(0))) {
            try {
                FindMyKeyCodec.pack(badPriv, sk, 0L)
                throw AssertionError("expected IllegalArgumentException for priv size ${badPriv.size}")
            } catch (e: IllegalArgumentException) {
                assertTrue(e.message!!.contains("28"))
            }
        }
        for (badSk in listOf(ByteArray(31), ByteArray(33), ByteArray(0))) {
            try {
                FindMyKeyCodec.pack(priv, badSk, 0L)
                throw AssertionError("expected IllegalArgumentException for sk size ${badSk.size}")
            } catch (e: IllegalArgumentException) {
                assertTrue(e.message!!.contains("32"))
            }
        }
        // 正确长度 → 恰好 68 字节
        val packed = FindMyKeyCodec.pack(priv, sk, 123L)
        assertEquals(68, packed.size)
        assertEquals(0x7B.toByte(), packed[60])
        assertEquals(0, packed[61].toInt())
    }

    @Test
    fun unpackRejectsWrongLengthAndInvalidPrivateKeysButDoesNotValidateSkOrEpoch() {
        val base = FindMyKeyCodec.generate(nowEpochSec = 1_800_000_000L).packed
        for (bad in listOf(ByteArray(0), ByteArray(67), ByteArray(69), base + byteArrayOf(0), base.copyOf(67))) {
            assertNull(FindMyKeyCodec.unpack(bad))
        }

        // 私钥全 0 → null
        val zeroPriv = base.copyOf().also { for (i in 0 until 28) it[i] = 0 }
        assertNull(FindMyKeyCodec.unpack(zeroPriv))

        // 私钥 = n → null
        val nBytes = hex("ffffffffffffffffffffffffffff16a2e0b8f03e13dd29455c5c2a3d")
        val nPriv = base.copyOf().also { nBytes.copyInto(it, 0) }
        assertNull(FindMyKeyCodec.unpack(nPriv))

        // 私钥 = n-1 → 有效（公钥 x = Gx，y = p - Gy）
        val nMinus1 = hex("ffffffffffffffffffffffffffff16a2e0b8f03e13dd29455c5c2a3c")
        val nMinus1Packed = base.copyOf().also { nMinus1.copyInto(it, 0) }
        val unpacked = FindMyKeyCodec.unpack(nMinus1Packed)
        assertNotNull(unpacked)
        assertEquals(gxHex, unpacked!!.publicKey.copyOfRange(1, 29).toHex())

        // SK0 / epoch 不校验：任意 32B + 任意 8B 都接受，且字段按原样读出
        val wildSk = ByteArray(32) { 0xFF.toByte() }
        val epochBytes = byteArrayOf(0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01)
        val packed = ByteArray(68)
        hex(dOneHex).copyInto(packed, 0)
        wildSk.copyInto(packed, 28)
        epochBytes.copyInto(packed, 60)
        val w = FindMyKeyCodec.unpack(packed)
        assertNotNull(w)
        assertArrayEquals(wildSk, w!!.symmetricKey)
        assertEquals(0x0102030405060708L, w.epoch)
        assertEquals(hex(pubOneHex).toHex(), w.publicKey.toHex())
        // packed 为输入副本（不共享引用）
        assertArrayEquals(packed, w.packed)
        packed[10] = 0x77
        assertFalse(w.packed[10].toInt() == 0x77)
    }

    // --------------------------------------------------------------- JSON

    @Test
    fun exportJsonMatchesIosFieldsAndFormatting() {
        val priv = hex(dOneHex)
        val pub = hex(pubOneHex)
        val sk = hex("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f")
        val epoch = 1_765_999_800L
        val b = FindMyKeyBundle(priv, pub, sk, epoch, FindMyKeyCodec.pack(priv, sk, epoch))

        val expected =
            buildString {
                append("{\n")
                append("  \"epoch\" : 1765999800,\n")
                append("  \"epoch_iso\" : \"2025-12-17T19:30:00Z\",\n")
                append("  \"private_key\" : \"00000000000000000000000000000000000000000000000000000001\",\n")
                append("  \"public_key\" : \"$pubOneHex\",\n")
                append("  \"symmetric_key\" : \"000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f\"\n")
                append("}")
            }
        assertEquals(expected, b.exportJson())
        assertFalse(b.exportJson().endsWith("\n"))

        // 同字段（JSON 语义）：key 集合、类型与值
        val obj = Json.parseToJsonElement(b.exportJson()).jsonObject
        assertEquals(setOf("epoch", "epoch_iso", "private_key", "public_key", "symmetric_key"), obj.keys)
        assertEquals("1765999800", obj["epoch"]!!.jsonPrimitive.content)
        assertEquals("2025-12-17T19:30:00Z", obj["epoch_iso"]!!.jsonPrimitive.content)
        assertEquals(dOneHex, obj["private_key"]!!.jsonPrimitive.content)
        assertEquals(pubOneHex, obj["public_key"]!!.jsonPrimitive.content)
        assertEquals(sk.toHex(), obj["symmetric_key"]!!.jsonPrimitive.content)
        // key 排序：epoch < epoch_iso < private_key < public_key < symmetric_key
        assertEquals(listOf("epoch", "epoch_iso", "private_key", "public_key", "symmetric_key"), obj.keys.toList())
    }

    @Test
    fun exportJsonUsesLowercaseHexAndEpochZeroFormatting() {
        val priv = ByteArray(28) { 0xAB.toByte() }
        priv[27] = 1
        val pub = P224.publicKeyForPrivateKey(priv)!!
        val sk = ByteArray(32) { 0xCD.toByte() }
        val b = FindMyKeyBundle(priv, pub, sk, 0L, FindMyKeyCodec.pack(priv, sk, 0L))
        val json = b.exportJson()
        val obj: JsonObject = Json.parseToJsonElement(json).jsonObject
        assertEquals("0", obj["epoch"]!!.jsonPrimitive.content)
        assertEquals("1970-01-01T00:00:00Z", obj["epoch_iso"]!!.jsonPrimitive.content)
        val privJson = obj["private_key"]!!.jsonPrimitive.content
        val skJson = obj["symmetric_key"]!!.jsonPrimitive.content
        assertEquals(56, privJson.length)
        assertEquals(64, skJson.length)
        assertTrue(privJson.all { it in '0'..'9' || it in 'a'..'f' })
        assertTrue(skJson.all { it in '0'..'9' || it in 'a'..'f' })
        assertEquals(priv.toHex(), privJson)
        assertEquals(sk.toHex(), skJson)
        assertEquals(pub.toHex(), obj["public_key"]!!.jsonPrimitive.content)
        // 小写 hex 与 Swift Data.hexString 一致（无大写、无 0x 前缀）
        assertFalse(privJson.contains('A') || privJson.contains("0x"))
    }

    @Test
    fun exportJsonOfGeneratedBundleMatchesFieldValues() {
        val bundle = FindMyKeyCodec.generate(nowEpochSec = 1_766_000_100L)
        val obj = Json.parseToJsonElement(bundle.exportJson()).jsonObject
        assertEquals(bundle.epoch.toString(), obj["epoch"]!!.jsonPrimitive.content)
        assertEquals("2025-12-17T19:30:00Z", obj["epoch_iso"]!!.jsonPrimitive.content)
        assertEquals(bundle.privateKey.toHex(), obj["private_key"]!!.jsonPrimitive.content)
        assertEquals(bundle.publicKey.toHex(), obj["public_key"]!!.jsonPrimitive.content)
        assertEquals(bundle.symmetricKey.toHex(), obj["symmetric_key"]!!.jsonPrimitive.content)
        // 16 进制往返：private_key 解回原私钥可重算公钥
        val restored =
            FindMyKeyCodec.unpack(
                FindMyKeyCodec.pack(
                    hex(obj["private_key"]!!.jsonPrimitive.content),
                    hex(obj["symmetric_key"]!!.jsonPrimitive.content),
                    obj["epoch"]!!.jsonPrimitive.content.toLong(),
                ),
            )
        assertEquals(bundle, restored)
    }

    // ------------------------------------------------------------- misc

    @Test
    fun bundleEqualityAndSecurityToString() {
        val a = FindMyKeyCodec.generate(nowEpochSec = 1_800_000_000L)
        val b =
            FindMyKeyBundle(
                a.privateKey.copyOf(),
                a.publicKey.copyOf(),
                a.symmetricKey.copyOf(),
                a.epoch,
                a.packed.copyOf(),
            )
        assertEquals(a, b)
        assertEquals(a.hashCode(), b.hashCode())
        val c =
            FindMyKeyBundle(
                a.privateKey.copyOf(),
                a.publicKey.copyOf(),
                a.symmetricKey.copyOf(),
                a.epoch + 900,
                a.packed.copyOf(),
            )
        assertNotEquals(a, c)
        val d =
            FindMyKeyBundle(
                a.privateKey.copyOf().also { it[0] = (it[0].toInt() xor 1).toByte() },
                a.publicKey.copyOf(),
                a.symmetricKey.copyOf(),
                a.epoch,
                a.packed.copyOf(),
            )
        assertNotEquals(a, d)
        assertFalse(a.equals(null))
        assertFalse(a.equals("FindMyKeyBundle"))

        // toString / hex 帮助方法不泄露密钥（toString 仅 epoch/长度）
        val text = a.toString()
        assertTrue(text.contains("FindMyKeyBundle"))
        assertFalse(text.contains(a.privateKey.toHex()))
        assertFalse(text.contains(a.symmetricKey.toHex()))
        assertEquals(a.privateKey.toHex(), FindMyKeyBundle.hex(a.privateKey))

        // SHA-256 只是确认测试环境可用（FindMy 生成/导出不依赖 SHA-256）
        assertEquals(32, sha256(byteArrayOf(1, 2, 3)).size)
    }
}
