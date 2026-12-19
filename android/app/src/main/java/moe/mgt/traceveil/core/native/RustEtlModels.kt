package moe.mgt.traceveil.core.native

import kotlinx.serialization.Serializable
import moe.mgt.traceveil.core.track.GpsPoint

/** Category of a Rust ETL/FFI failure. */
enum class RustEtlErrorKind {
    NULL_RESULT,
    TRUNCATED_RESULT,
    RUST_ERROR,
    JSON_DECODE_FAILED,
    NATIVE_LIBRARY,
}

/**
 * Failure raised by the native bridge. [rustMessage] holds the raw UTF-8 message returned by the
 * Rust side (without the `Rust ETL 错误: ` prefix), mirroring what iOS `RustEtlError.rustError`
 * carries.
 */
open class RustEtlException(
    message: String,
    val kind: RustEtlErrorKind = RustEtlErrorKind.RUST_ERROR,
    val rustMessage: String? = null,
    cause: Throwable? = null,
) : RuntimeException(message, cause)

/**
 * Thrown when `libgpsl0_ffi` / JNA's dispatcher cannot be loaded. Subclasses [RustEtlException] so
 * callers that treat any bridge failure gracefully (e.g. `TrackCodec.computeStats` fallback) keep
 * working when the native library is unavailable.
 */
class NativeLibraryException(
    message: String,
    cause: Throwable? = null,
) : RustEtlException(message, RustEtlErrorKind.NATIVE_LIBRARY, rustMessage = null, cause = cause)

/** Mirrors `ComputedTrackSummary` from `traceveil-etl/src/track.rs` (`camelCase` JSON). */
@Serializable
data class RustTrackSummary(
    val pointCount: Int,
    val distanceM: Double,
    val durationS: Long,
    val elevGainM: Double,
    val minEle: Double,
    val maxEle: Double,
    val startTime: Long,
    val endTime: Long,
    val minLat: Double,
    val maxLat: Double,
    val minLon: Double,
    val maxLon: Double,
    /** Multi-segment RDP-simplified overview: `[[[lon, lat], ...], ...]`, WGS-84. */
    val overviewCoords: List<List<List<Double>>>,
)

/** One Z15 tile entry of the TrackTiles binary (`[count:u32] + count * 528 B`). */
@Serializable
data class RasterizedTileHeader(
    /** Unsigned 32-bit tile key `(tx << 16) | ty`, stored in a [Long]. */
    val tileKey: Long,
    val pointCount: Long,
    val firstTs: Long,
    val lastTs: Long,
) {
    val tx: Int get() = ((tileKey ushr 16) and 0xFFFFL).toInt()
    val ty: Int get() = (tileKey and 0xFFFFL).toInt()

    /** Compact `[tileKey, pointCount, firstTs, lastTs]` tuple expected by `/api/tracks/upload`. */
    val compactTuple: List<Long> get() = listOf(tileKey, pointCount, firstTs, lastTs)
}

/** Mirrors `FogStatsJson` from `traceveil-etl/src/bridge.rs`. */
@Serializable
data class FogStats(
    val version: Long = 1,
    val tileCount: Long = 0,
    val totalCells: Long = 0,
    val exploredAreaKm2: Double = 0.0,
)

/** Fog render colour scheme; [wire] is passed to `tv_fog_handle_render_tile(style)`. */
enum class FogRenderStyle(
    val wire: Int,
    val label: String,
) {
    DARK(0, "暗幕"),
    MIDNIGHT(1, "深海蓝"),
    PAPER(2, "羊皮纸"),
    ;

    val id: Int get() = wire

    companion object {
        @JvmStatic
        fun fromWire(wire: Int): FogRenderStyle? = entries.firstOrNull { it.wire == wire }

        @JvmStatic
        fun fromName(name: String?): FogRenderStyle? = entries.firstOrNull { it.name.equals(name, ignoreCase = true) }
    }
}

/** One entry of the GPSL0 block index (`24 B` in the FFI `pack_meta_and_track` layout). */
data class Gpsl0BlockIndex(
    val startTs: Long,
    val endTs: Long,
    val pointCount: Long,
    val byteOffset: Long,
    val byteLength: Long,
    val crc32: Long,
)

/**
 * GPSL0 header + block index as packed by `pack_meta_and_track`
 * (`gpsl0/gpsl0-ffi/src/lib.rs:92-143`). Unsigned fields are widened to [Long].
 */
data class Gpsl0Meta(
    val version: Long,
    /** Raw `flags_mode` word: bit0 tier0, bit1 has_alt, bit2 alt_damped, bits 8.. coord_mode. */
    val flagsMode: Long,
    val tier0: Boolean,
    val hasAlt: Boolean,
    val altDamped: Boolean,
    val coordMode: Int,
    val coordQuantum: Long,
    val altQuantum: Long,
    val nPoints: Long,
    val blockPoints: Long,
    val syncBlocks: Long,
    val nBlocks: Int,
    val modelId: Long,
    val headerCrc32: Long,
    val indexCrc32: Long,
    val byteLength: Long,
    /** Number of decoded points; always 0 for `inspectHeader` (no point arrays are returned). */
    val outPoints: Long,
    val blockIndex: List<Gpsl0BlockIndex>,
)

/** Result of `gpsl0_decode`: decoded metadata/index plus the SoA point arrays as [GpsPoint]s. */
data class Gpsl0DecodedTrack(
    val meta: Gpsl0Meta,
    val points: List<GpsPoint>,
)

/** `(tileKey, rid)` pair returned by `tv_classify_mvt_tile`; both values are unsigned 32-bit in [Long]. */
data class TileRegionPair(
    val tileKey: Long,
    val rid: Long,
)
