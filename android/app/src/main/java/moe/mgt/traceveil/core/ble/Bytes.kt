package moe.mgt.traceveil.core.ble

import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.nio.charset.StandardCharsets

/** Little-endian helpers shared by the mux codec, GPZ/GPSL0 track decoders and cloud protocol. */
fun ByteArray.readU16LE(offset: Int): Int {
    if (offset < 0 || offset + 2 > size) return 0
    return (this[offset].toInt() and 0xFF) or ((this[offset + 1].toInt() and 0xFF) shl 8)
}

fun ByteArray.readU32LE(offset: Int): Long {
    if (offset < 0 || offset + 4 > size) return 0
    return (this[offset].toLong() and 0xFF) or
        ((this[offset + 1].toLong() and 0xFF) shl 8) or
        ((this[offset + 2].toLong() and 0xFF) shl 16) or
        ((this[offset + 3].toLong() and 0xFF) shl 24)
}

fun ByteArray.readU32IntLE(offset: Int): Int = readU32LE(offset).toInt()

fun ByteArray.readI32LE(offset: Int): Int = readU32LE(offset).toInt()

fun ByteArray.readU64LE(offset: Int): Long {
    if (offset < 0 || offset + 8 > size) return 0
    return readU32LE(offset) or (readU32LE(offset + 4) shl 32)
}

fun ByteArray.readF32LE(offset: Int): Float = Float.fromBits(readU32IntLE(offset))

fun ByteArray.readF64LE(offset: Int): Double = Double.fromBits(readU64LE(offset))

class LeWriter(
    initialCapacity: Int = 32,
) {
    private var buf = ByteArray(initialCapacity)
    var size: Int = 0
        private set

    private fun ensure(extra: Int) {
        if (size + extra <= buf.size) return
        var n = buf.size * 2
        while (n < size + extra) n *= 2
        buf = buf.copyOf(n)
    }

    fun u8(v: Int): LeWriter {
        ensure(1)
        buf[size++] = (v and 0xFF).toByte()
        return this
    }

    fun u16(v: Int): LeWriter {
        ensure(2)
        buf[size++] = (v and 0xFF).toByte()
        buf[size++] = ((v ushr 8) and 0xFF).toByte()
        return this
    }

    fun u32(v: Long): LeWriter {
        ensure(4)
        buf[size++] = (v and 0xFF).toByte()
        buf[size++] = ((v ushr 8) and 0xFF).toByte()
        buf[size++] = ((v ushr 16) and 0xFF).toByte()
        buf[size++] = ((v ushr 24) and 0xFF).toByte()
        return this
    }

    fun u32(v: Int): LeWriter = u32(v.toLong() and 0xFFFF_FFFFL)

    fun i32(v: Int): LeWriter = u32(v)

    fun u64(v: Long): LeWriter {
        u32(v and 0xFFFF_FFFFL)
        u32((v ushr 32) and 0xFFFF_FFFFL)
        return this
    }

    fun f32(v: Float): LeWriter = u32(v.toRawBits())

    fun f64(v: Double): LeWriter = u64(v.toRawBits())

    fun bytes(v: ByteArray): LeWriter {
        ensure(v.size)
        v.copyInto(buf, size)
        size += v.size
        return this
    }

    fun ascii(v: String): LeWriter = bytes(v.toByteArray(StandardCharsets.UTF_8))

    fun toByteArray(): ByteArray = buf.copyOf(size)
}

fun littleEndian(bytes: ByteArray): ByteBuffer = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)
