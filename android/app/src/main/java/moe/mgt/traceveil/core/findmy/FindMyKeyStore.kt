package moe.mgt.traceveil.core.findmy

import java.math.BigInteger
import java.security.SecureRandom
import java.time.Instant
import java.time.format.DateTimeFormatter

/**
 * Find My 主密钥包（68 字节打包布局：`[privateKey: 28B][symmetricKey: 32B][epoch: u64 LE]`）。
 *
 * 字段与 iOS `FindMyKeyBundle`（`ios/Traceveil/Core/FindMyKeyStore.swift:4-33`）逐一对应：
 * - [privateKey]：NIST P-224 私钥标量，28 字节大端无符号，合法范围 `1 <= d < n`
 * - [publicKey]：57 字节未压缩 SEC1 公钥 `0x04 || X(28B BE) || Y(28B BE)`
 * - [symmetricKey]：初始对称密钥 SK0，32 字节
 * - [epoch]：Unix 秒，生成时对齐到 900 s 槽位起点
 * - [packed]：68 字节设备写入/读取载荷（不含公钥）
 *
 * 注意：这是敏感密钥材料；[toString] 不输出任何密钥字节，请勿把它写入日志或崩溃报告。
 */
class FindMyKeyBundle(
    val privateKey: ByteArray,
    val publicKey: ByteArray,
    val symmetricKey: ByteArray,
    val epoch: Long,
    val packed: ByteArray,
) {
    /** 对应 Swift `epochDate`（毫秒时间戳）。 */
    val epochDateMs: Long get() = epoch * 1000L

    /**
     * 导出备份 JSON。字段与 iOS `exportJson()` 完全一致：
     * `epoch`（数值）、`epoch_iso`（UTC ISO8601，秒精度，`Z` 结尾）、
     * `private_key` / `public_key` / `symmetric_key`（小写 hex）。
     *
     * 格式模拟 Foundation `JSONSerialization` 的 `.prettyPrinted, .sortedKeys`：
     * key 按字典序、2 空格缩进、`"key" : value`、无尾随换行。
     */
    fun exportJson(): String {
        val iso = DateTimeFormatter.ISO_INSTANT.format(Instant.ofEpochSecond(epoch))
        return buildString(256) {
            append("{\n")
            append("  \"epoch\" : ").append(epoch).append(",\n")
            append("  \"epoch_iso\" : \"").append(iso).append("\",\n")
            append("  \"private_key\" : \"").append(privateKey.toHexString()).append("\",\n")
            append("  \"public_key\" : \"").append(publicKey.toHexString()).append("\",\n")
            append("  \"symmetric_key\" : \"").append(symmetricKey.toHexString()).append("\"\n")
            append("}")
        }
    }

    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is FindMyKeyBundle) return false
        return epoch == other.epoch &&
            privateKey.contentEquals(other.privateKey) &&
            publicKey.contentEquals(other.publicKey) &&
            symmetricKey.contentEquals(other.symmetricKey) &&
            packed.contentEquals(other.packed)
    }

    override fun hashCode(): Int {
        var h = privateKey.contentHashCode()
        h = 31 * h + publicKey.contentHashCode()
        h = 31 * h + symmetricKey.contentHashCode()
        h = 31 * h + epoch.hashCode()
        h = 31 * h + packed.contentHashCode()
        return h
    }

    /** 不包含任何密钥字节，避免日志泄露。 */
    override fun toString(): String = "FindMyKeyBundle(packed=${packed.size}B, epoch=$epoch)"

    companion object {
        /** 小写十六进制（等价于 Swift `Data.hexString`）。 */
        fun hex(data: ByteArray): String = data.toHexString()
    }
}

internal fun ByteArray.toHexString(): String {
    val digits = "0123456789abcdef"
    val out = CharArray(size * 2)
    for (i in indices) {
        val v = this[i].toInt() and 0xFF
        out[i * 2] = digits[v ushr 4]
        out[i * 2 + 1] = digits[v and 0x0F]
    }
    return String(out)
}

/**
 * Find My 密钥包的生成/打包/解包。移植自 `FindMyKeyStore.swift:41-84`。
 */
object FindMyKeyCodec {
    const val PRIVATE_KEY_SIZE = 28
    const val SYMMETRIC_KEY_SIZE = 32
    const val EPOCH_SIZE = 8
    const val KEY_ROTATION_SECS = 900L
    const val PACKED_SIZE = 68

    /**
     * 生成新密钥包：SecureRandom 生成 28 字节私钥（拒绝采样直到 `1 <= d < n`）、57 字节公钥、
     * 32 字节 SK0；epoch = `now - now % 900`（Unix 秒，UTC 15 分钟槽起点）。
     *
     * @param nowEpochSec 当前 Unix 秒（测试可注入；默认 `System.currentTimeMillis() / 1000`）
     */
    fun generate(
        nowEpochSec: Long = System.currentTimeMillis() / 1000L,
        random: SecureRandom = SecureRandom(),
    ): FindMyKeyBundle {
        val priv = ByteArray(PRIVATE_KEY_SIZE)
        do {
            random.nextBytes(priv)
        } while (!P224.isValidPrivateKey(priv))

        val pub = P224.publicKeyForPrivateKey(priv) ?: ByteArray(57)
        val sk0 = ByteArray(SYMMETRIC_KEY_SIZE)
        random.nextBytes(sk0)

        val epoch = alignedEpoch(nowEpochSec)
        val packed = pack(priv, sk0, epoch)
        return FindMyKeyBundle(
            privateKey = priv,
            publicKey = pub,
            symmetricKey = sk0,
            epoch = epoch,
            packed = packed,
        )
    }

    /** `now - (now % 900)`（对非负 Unix 秒与 Swift 完全一致）。 */
    fun alignedEpoch(nowEpochSec: Long): Long = nowEpochSec - Math.floorMod(nowEpochSec, KEY_ROTATION_SECS)

    /**
     * 打包为 68 字节设备载荷：`privateKey(28) || symmetricKey(32) || epoch(u64 LE)`。
     * 与 Swift 不同：Android 严格要求两把密钥长度分别为 28/32 字节，避免产生不足 68 字节的非法包。
     */
    fun pack(
        privateKey: ByteArray,
        symmetricKey: ByteArray,
        epoch: Long,
    ): ByteArray {
        require(privateKey.size == PRIVATE_KEY_SIZE) {
            "Find My 私钥必须为 $PRIVATE_KEY_SIZE 字节，实际 ${privateKey.size}"
        }
        require(symmetricKey.size == SYMMETRIC_KEY_SIZE) {
            "Find My 对称密钥必须为 $SYMMETRIC_KEY_SIZE 字节，实际 ${symmetricKey.size}"
        }
        val out = ByteArray(PACKED_SIZE)
        privateKey.copyInto(out, 0)
        symmetricKey.copyInto(out, PRIVATE_KEY_SIZE)
        writeU64LE(out, PRIVATE_KEY_SIZE + SYMMETRIC_KEY_SIZE, epoch)
        return out
    }

    /**
     * 解包 68 字节设备载荷并重算公钥。长度不为 68、或私钥不在 `[1, n-1]` 时返回 null。
     * 不校验 symmetricKey / epoch（与 Swift 一致）。
     */
    fun unpack(data: ByteArray): FindMyKeyBundle? {
        if (data.size != PACKED_SIZE) return null
        val priv = data.copyOfRange(0, PRIVATE_KEY_SIZE)
        val sk0 = data.copyOfRange(PRIVATE_KEY_SIZE, PRIVATE_KEY_SIZE + SYMMETRIC_KEY_SIZE)
        val epoch = readU64LE(data, PRIVATE_KEY_SIZE + SYMMETRIC_KEY_SIZE)
        val pub = P224.publicKeyForPrivateKey(priv) ?: return null
        return FindMyKeyBundle(
            privateKey = priv,
            publicKey = pub,
            symmetricKey = sk0,
            epoch = epoch,
            packed = data.copyOf(),
        )
    }

    private fun readU64LE(
        data: ByteArray,
        off: Int,
    ): Long {
        var v = 0L
        for (i in 0 until 8) {
            v = v or ((data[off + i].toLong() and 0xFFL) shl (i * 8))
        }
        return v
    }

    private fun writeU64LE(
        data: ByteArray,
        off: Int,
        v: Long,
    ) {
        for (i in 0 until 8) {
            data[off + i] = ((v ushr (i * 8)) and 0xFFL).toByte()
        }
    }
}

/**
 * 纯 Kotlin（`java.math.BigInteger`）NIST P-224 / secp224r1 标量乘。
 * 参数与算法结构对齐 `FindMyKeyStore.swift:88-366` 的纯 Swift 实现（Jacobian 坐标，a = -3 mod p）：
 *
 * - p = 2^224 - 2^96 + 1 = 0xffffffffffffffffffffffffffffffff000000000000000000000001
 * - n = 0xffffffffffffffffffffffffffff16a2e0b8f03e13dd29455c5c2a3d
 * - Gx = 0xb70e0cbd6bb4bf7f321390b94a03c1d356c21122343280d6115c1d21
 * - Gy = 0xbd376388b5f723fb4c22dfe6cd4375a05a07476444d5819985007e34
 *
 * 不使用 Android 默认 JCA 的 EC Provider（各 ROM 对 secp224r1 支持不一致），也不引入第三方库。
 */
object P224 {
    val P: BigInteger = BigInteger("ffffffffffffffffffffffffffffffff000000000000000000000001", 16)
    val N: BigInteger = BigInteger("ffffffffffffffffffffffffffff16a2e0b8f03e13dd29455c5c2a3d", 16)
    val GX: BigInteger = BigInteger("b70e0cbd6bb4bf7f321390b94a03c1d356c21122343280d6115c1d21", 16)
    val GY: BigInteger = BigInteger("bd376388b5f723fb4c22dfe6cd4375a05a07476444d5819985007e34", 16)

    private val THREE: BigInteger = BigInteger.valueOf(3)
    private val FOUR: BigInteger = BigInteger.valueOf(4)
    private val EIGHT: BigInteger = BigInteger.valueOf(8)

    /** 28 字节大端无符号标量 `d` 是否满足 `1 <= d < n`。 */
    fun isValidPrivateKey(data: ByteArray): Boolean {
        if (data.size != FindMyKeyCodec.PRIVATE_KEY_SIZE) return false
        val k = BigInteger(1, data)
        return k.signum() > 0 && k < N
    }

    /**
     * 由 28 字节大端私钥推导 57 字节未压缩公钥 `0x04 || X(28B BE) || Y(28B BE)`。
     * 私钥不合法（长度非 28、为 0 或 >= n）返回 null。
     */
    fun publicKeyForPrivateKey(data: ByteArray): ByteArray? {
        if (!isValidPrivateKey(data)) return null
        val k = BigInteger(1, data)
        val g = JacPoint(GX, GY, BigInteger.ONE, infinity = false)
        val q = scalarMul(g, k)
        if (q.infinity) return null
        val (x, y) = toAffine(q)
        val out = ByteArray(57)
        out[0] = 0x04
        bigIntToFixedBytes(x, 28).copyInto(out, 1)
        bigIntToFixedBytes(y, 28).copyInto(out, 29)
        return out
    }

    /** 维护小端 4 limb 语义的等价物；infinity 时 (x, y, z) 值不参与运算。 */
    private class JacPoint(
        val x: BigInteger,
        val y: BigInteger,
        val z: BigInteger,
        val infinity: Boolean,
    )

    private fun fpAdd(
        a: BigInteger,
        b: BigInteger,
    ): BigInteger = a.add(b).mod(P)

    private fun fpSub(
        a: BigInteger,
        b: BigInteger,
    ): BigInteger = a.subtract(b).mod(P)

    private fun fpMul(
        a: BigInteger,
        b: BigInteger,
    ): BigInteger = a.multiply(b).mod(P)

    private fun fpSqr(a: BigInteger): BigInteger = a.multiply(a).mod(P)

    private fun infinity(): JacPoint = JacPoint(BigInteger.ZERO, BigInteger.ONE, BigInteger.ZERO, infinity = true)

    // Jacobian 曲线运算（a = -3 mod p），与 Swift pointDouble/pointAdd 逐式对应。
    private fun pointDouble(pt: JacPoint): JacPoint {
        if (pt.infinity || pt.y.signum() == 0) return infinity()
        val delta = fpSqr(pt.z)
        val gamma = fpSqr(pt.y)
        val beta = fpMul(pt.x, gamma)

        val t1 = fpSub(pt.x, delta)
        val t2 = fpAdd(pt.x, delta)
        val t3 = fpMul(t1, t2)
        val alpha = fpAdd(fpAdd(t3, t3), t3) // 3 * (X - Z^2) * (X + Z^2)

        val fourBeta = beta.shiftLeft(2).mod(P)
        val eightBeta = fourBeta.shiftLeft(1).mod(P)
        val x3 = fpSub(fpSqr(alpha), eightBeta)

        val zPlusY = fpAdd(pt.y, pt.z)
        val z3 = fpSub(fpSub(fpSqr(zPlusY), gamma), delta)

        val gamma2 = fpSqr(gamma)
        val eightGamma2 = gamma2.shiftLeft(3).mod(P)
        val y3 = fpSub(fpMul(alpha, fpSub(fourBeta, x3)), eightGamma2)

        return JacPoint(x3, y3, z3, infinity = false)
    }

    private fun pointAdd(
        p1: JacPoint,
        p2: JacPoint,
    ): JacPoint {
        if (p1.infinity) return p2
        if (p2.infinity) return p1

        val z1z1 = fpSqr(p1.z)
        val z2z2 = fpSqr(p2.z)
        val u1 = fpMul(p1.x, z2z2)
        val u2 = fpMul(p2.x, z1z1)
        val s1 = fpMul(p1.y, fpMul(p2.z, z2z2))
        val s2 = fpMul(p2.y, fpMul(p1.z, z1z1))

        if (u1 == u2) {
            return if (s1 == s2) pointDouble(p1) else infinity()
        }

        val h = fpSub(u2, u1)
        val twoH = fpAdd(h, h)
        val i = fpSqr(twoH)
        val j = fpMul(h, i)
        val r = fpAdd(fpSub(s2, s1), fpSub(s2, s1))
        val v = fpMul(u1, i)

        val x3 = fpSub(fpSub(fpSqr(r), j), fpAdd(v, v))
        val y3 = fpSub(fpMul(r, fpSub(v, x3)), fpAdd(fpMul(s1, j), fpMul(s1, j)))
        val z3 = fpMul(fpSub(fpSub(fpSqr(fpAdd(p1.z, p2.z)), z1z1), z2z2), h)

        return JacPoint(x3, y3, z3, infinity = false)
    }

    private fun scalarMul(
        base: JacPoint,
        scalar: BigInteger,
    ): JacPoint {
        var r = infinity()
        var q = base
        for (i in 0 until 224) {
            if (scalar.testBit(i)) {
                r = pointAdd(r, q)
            }
            q = pointDouble(q)
        }
        return r
    }

    private fun toAffine(pt: JacPoint): Pair<BigInteger, BigInteger> {
        // z^(p-2) mod p（等价于 Swift fpInv 的 Fermat 快速幂）
        val zInv = pt.z.modInverse(P)
        val zInv2 = fpSqr(zInv)
        val zInv3 = fpMul(zInv2, zInv)
        return fpMul(pt.x, zInv2) to fpMul(pt.y, zInv3)
    }

    private fun bigIntToFixedBytes(
        v: BigInteger,
        len: Int,
    ): ByteArray {
        val raw = v.toByteArray() // 大端，可能带一个 0x00 符号前导字节
        val out = ByteArray(len)
        if (raw.size <= len) {
            raw.copyInto(out, len - raw.size)
        } else {
            val excess = raw.size - len
            for (i in 0 until excess) {
                require(raw[i].toInt() == 0) { "整数超出固定长度 $len 字节" }
            }
            raw.copyInto(out, 0, excess, raw.size)
        }
        return out
    }
}
