package moe.mgt.traceveil.core.native

import com.sun.jna.Pointer
import moe.mgt.traceveil.core.cloud.CloudRegionHandle
import moe.mgt.traceveil.core.cloud.CloudVisitedRegion
import moe.mgt.traceveil.core.etl.RegionHeat
import moe.mgt.traceveil.core.etl.VisitedRegion
import java.io.Closeable
import java.util.Locale

/**
 * Stateful immutable region-heat lookup table (`rid -> heat`) wrapping a Rust
 * `RegionRenderState` for administrative choropleth MVT tile rendering. Kotlin counterpart of iOS
 * `RegionRendererHandle` (`RustEtlBridge.swift:296-413`), implementing [CloudRegionHandle] and
 * [Closeable].
 *
 * Construction:
 * - `RegionRendererHandle()` - empty heat table (still renders the uniform dark shroud).
 * - `RegionRendererHandle(visitedRegions: List<CloudVisitedRegion>)` - cloud DTO list.
 * - [fromVisitedRegions] / [fromRegionHeats] - ETL model / raw `(rid, heat)` lists.
 *
 * `renderRegionTileRgba` returns `dim * dim * 4` bytes of **premultiplied RGBA8**, where `dim`
 * is `outSize` clamped to `64..512` (Rust clamps identically). Pass an empty `mvtData` array for
 * ocean/empty tiles to get the uniform shroud. Use `EtlTileImages` helpers to obtain an Android
 * `Bitmap` / PNG.
 */
class RegionRendererHandle private constructor(
    rids: IntArray,
    heats: FloatArray,
) : CloudRegionHandle,
    Closeable {
    constructor() : this(IntArray(0), FloatArray(0))

    /**
     * Builds the heat table from cloud visited-region DTOs. `rid` is used as its raw 32-bit
     * pattern (iOS: `UInt32(max(0, rid))`); `heat` is narrowed to `f32` like Rust's map.
     */
    constructor(visitedRegions: List<CloudVisitedRegion>) : this(
        rids = IntArray(visitedRegions.size) { i -> visitedRegions[i].rid },
        heats = FloatArray(visitedRegions.size) { i -> visitedRegions[i].heat.toFloat() },
    )

    private val lock = Any()
    private val handle: Pointer? =
        NativeFfi.library.tv_region_state_new(
            rids.takeIf { it.isNotEmpty() },
            heats.takeIf { it.isNotEmpty() },
            rids.size,
        )

    @Volatile
    private var closed: Boolean = false

    val isClosed: Boolean get() = closed

    /**
     * [CloudRegionHandle] entry point. [layerId] 0..3 selects MVT layer `l0`/`l1`/`l2`/`l3`
     * (other values map to `l3`, as in Rust). [selectedRid] carries the raw 32-bit rid pattern.
     * Returns `null` on failure (negative coordinates, closed handle, native error, bad size).
     */
    override fun renderRegionTileRgba(
        mvtData: ByteArray,
        layerId: Int,
        tileZ: Int,
        tileX: Int,
        tileY: Int,
        mvtZ: Int,
        mvtX: Int,
        mvtY: Int,
        shroudAlpha: Int,
        selectedRid: Int,
        outSize: Int,
    ): ByteArray? =
        try {
            renderInternal(
                mvtData,
                layerId,
                tileZ,
                tileX,
                tileY,
                mvtZ,
                mvtX,
                mvtY,
                shroudAlpha,
                selectedRid,
                outSize,
            )
        } catch (_: Throwable) {
            null
        }

    /**
     * Typed overload with unsigned [selectedRid] in [Long] (`0` selects nothing). Throws
     * [IllegalArgumentException] for invalid coordinates / rid / negative arguments and
     * [RustEtlException] on native errors.
     */
    fun renderRegionTileRgba(
        mvtData: ByteArray,
        layerId: Int,
        tileZ: Int,
        tileX: Int,
        tileY: Int,
        mvtZ: Int,
        mvtX: Int,
        mvtY: Int,
        shroudAlpha: Int,
        selectedRid: Long,
        outSize: Int = 512,
    ): ByteArray {
        require(selectedRid in 0L..0xFFFFFFFFL) { "selectedRid 超出 u32 范围: $selectedRid" }
        return renderInternal(
            mvtData,
            layerId,
            tileZ,
            tileX,
            tileY,
            mvtZ,
            mvtX,
            mvtY,
            shroudAlpha,
            selectedRid.toInt(),
            outSize,
        )
    }

    /** Nullable variant of the [Long] `selectedRid` overload (iOS `renderRegionTileCGImage` nil). */
    fun renderRegionTileRgbaOrNull(
        mvtData: ByteArray,
        layerId: Int,
        tileZ: Int,
        tileX: Int,
        tileY: Int,
        mvtZ: Int,
        mvtX: Int,
        mvtY: Int,
        shroudAlpha: Int,
        selectedRid: Long,
        outSize: Int = 512,
    ): ByteArray? =
        try {
            require(selectedRid in 0L..0xFFFFFFFFL) { "selectedRid 超出 u32 范围: $selectedRid" }
            renderInternal(
                mvtData,
                layerId,
                tileZ,
                tileX,
                tileY,
                mvtZ,
                mvtX,
                mvtY,
                shroudAlpha,
                selectedRid.toInt(),
                outSize,
            )
        } catch (_: Throwable) {
            null
        }

    private fun renderInternal(
        mvtData: ByteArray,
        layerId: Int,
        tileZ: Int,
        tileX: Int,
        tileY: Int,
        mvtZ: Int,
        mvtX: Int,
        mvtY: Int,
        shroudAlpha: Int,
        selectedRidBits: Int,
        outSize: Int,
    ): ByteArray {
        if (tileZ < 0 || tileX < 0 || tileY < 0 || mvtZ < 0 || mvtX < 0 || mvtY < 0) {
            throw IllegalArgumentException(
                "瓦片坐标必须为非负数: tile=($tileZ,$tileX,$tileY) mvt=($mvtZ,$mvtX,$mvtY)",
            )
        }
        // Match Rust `out_size.clamp(64, 512)` and iOS `max(64, min(512, outSize))`.
        val dim = outSize.coerceIn(RustEtlBridge.REGION_TILE_MIN_SIZE, RustEtlBridge.REGION_TILE_MAX_SIZE)
        synchronized(lock) {
            check(!closed) { "RegionRendererHandle 已关闭" }
            val h =
                handle ?: throw RustEtlException(
                    "Rust FFI 返回空指针",
                    RustEtlErrorKind.NULL_RESULT,
                )
            val ptr =
                NativeFfi.library.tv_render_region_mvt_tile(
                    h,
                    mvtData.takeIf { it.isNotEmpty() },
                    mvtData.size,
                    layerId,
                    tileZ,
                    tileX,
                    tileY,
                    mvtZ,
                    mvtX,
                    mvtY,
                    0, // legacy shared-FFI coordinate flag slot; Android always renders raw WGS-84
                    shroudAlpha.coerceIn(0, 255),
                    selectedRidBits,
                    dim,
                )
            val rgba = RustEtlBridge.consumeBytesResult(ptr)
            val expected = dim * dim * 4
            if (rgba.size != expected) {
                throw RustEtlException(
                    "Rust FFI 返回数据截断 (region tile bytes=${rgba.size}, expected=$expected)",
                    RustEtlErrorKind.TRUNCATED_RESULT,
                )
            }
            return rgba
        }
    }

    /** Releases the Rust heat table; idempotent and thread-safe. */
    override fun close() {
        synchronized(lock) {
            if (closed) return
            closed = true
            handle?.let { NativeFfi.library.tv_region_state_free(it) }
        }
    }

    /** Finalizer safety net only; deterministic release must use [close] / `use {}`. */
    @Suppress("deprecation")
    protected fun finalize() {
        try {
            close()
        } catch (_: Throwable) {
            // Never throw from a finalizer.
        }
    }

    companion object {
        /** Builds a handle from ETL model regions (unsigned rid in [Long], heat [Double]). */
        @JvmStatic
        fun fromVisitedRegions(regions: List<VisitedRegion>): RegionRendererHandle =
            fromRegionHeats(
                regions.map { RegionHeat(rid = it.rid.coerceIn(0L, 0xFFFFFFFFL), heat = it.heat.toFloat()) },
            )

        /** Builds a handle from explicit `(rid, heat)` pairs; negative rids clamp to 0 (iOS parity). */
        @JvmStatic
        fun fromRegionHeats(heats: List<RegionHeat>): RegionRendererHandle {
            val rids = IntArray(heats.size) { i -> heats[i].rid.coerceIn(0L, 0xFFFFFFFFL).toInt() }
            val h = FloatArray(heats.size) { i -> heats[i].heat }
            return RegionRendererHandle(rids, h)
        }

        /** Builds a handle from unsigned 32-bit rid/heat arrays keyed by [rids] == [heats]. */
        @JvmStatic
        fun fromArrays(
            rids: LongArray,
            heats: FloatArray,
        ): RegionRendererHandle {
            require(rids.size == heats.size) { "rids 与 heats 长度必须一致" }
            return RegionRendererHandle(
                IntArray(rids.size) { i -> rids[i].coerceIn(0L, 0xFFFFFFFFL).toInt() },
                heats.copyOf(),
            )
        }
    }
}

/** Formats a region id for logs (unsigned 32-bit). */
internal fun Long.toRidString(): String = String.format(Locale.US, "%d", this)
