package moe.mgt.traceveil.core.etl

import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.Json
import moe.mgt.traceveil.core.cloud.CloudVisitedRegion
import moe.mgt.traceveil.core.native.RasterizedTileHeader

/**
 * Regional inventory DTO shared with the Rust ETL (`traceveil-etl/src/region.rs` `VisitedRegion`,
 * `#[serde(rename_all = "camelCase")]`) and with the cloud `/api/bootstrap` payload. Field names and
 * JSON shape match iOS `CloudVisitedRegion`.
 *
 * `parentRid` is serialised explicitly as `null` for top-level regions (see [EtlJson.regionRequest]),
 * matching the iOS encoder and the Worker/D1 expectations documented in parity-data.md §2.2.
 */
@Serializable
data class VisitedRegion(
    val rid: Long,
    val level: Int,
    val parentRid: Long? = null,
    val country: String,
    val nameZh: String,
    val nameEn: String,
    val directChildCount: Long,
    val leafChildCount: Long,
    val litDirectChildren: Long,
    val litLeafChildren: Long,
    val areaKm2: Double,
    val exploredCells: Long,
    val exploredAreaKm2: Double,
    val visitDays: Long,
    val trackCount: Long,
    val heat: Double,
    val firstTs: Long,
    val lastTs: Long,
    val bbox: List<Double>,
) {
    val id: Long get() = rid

    val displayName: String
        get() = nameZh.trim().ifEmpty { nameEn }

    val levelLabel: String
        get() =
            when (level) {
                0 -> "国家/地区"
                1 -> "省/州"
                2 -> "城市"
                else -> "区/县"
            }
}

/** `(rid, heat)` pair used to build a [moe.mgt.traceveil.core.native.RegionRendererHandle]. */
data class RegionHeat(
    val rid: Long,
    val heat: Float,
)

/**
 * Output of `tv_classify_track_regions_json`:
 * - [trackRegions]: rows of `[rid, cellCount, firstTs, lastTs]` sorted by rid (Rust `u32` tuple).
 * - [visitedRegions]: affected regions sorted by Rust (`level ASC, heat DESC, explored_area_km2 DESC`).
 */
@Serializable
data class TrackRegionClassificationResult(
    val trackRegions: List<List<Long>>,
    val visitedRegions: List<VisitedRegion>,
) {
    /** Typed view over [trackRegions] rows `[rid, cellCount, firstTs, lastTs]`. */
    val trackRegionRows: List<TrackRegionRow>
        get() =
            trackRegions.map { row ->
                require(row.size == 4) { "trackRegions row must have 4 columns, got ${row.size}" }
                TrackRegionRow(rid = row[0], cellCount = row[1], firstTs = row[2], lastTs = row[3])
            }
}

/** One row of [TrackRegionClassificationResult.trackRegions]. */
data class TrackRegionRow(
    val rid: Long,
    val cellCount: Long,
    val firstTs: Long,
    val lastTs: Long,
)

/** Input for [moe.mgt.traceveil.core.native.RustEtlBridge.rebuildVisitedRegions] (Web-only on iOS). */
@Serializable
data class RebuildTrackInput(
    val trackId: String,
    val date: String,
    val tiles: List<RasterizedTileHeader>,
)

/** One row of `RebuiltRegionsResult.trackRegions` (`[rid, trackId, cellCount, firstTs, lastTs]`). */
data class RebuildTrackRegionRow(
    val rid: Long,
    val trackId: String,
    val cellCount: Long,
    val firstTs: Long,
    val lastTs: Long,
)

/** Output of `tv_rebuild_visited_regions_json`. */
data class RebuildVisitedRegionsResult(
    val visitedRegions: List<VisitedRegion>,
    val trackRegions: List<RebuildTrackRegionRow>,
)

/**
 * JSON settings used by the ETL layer.
 * - [lenient]: decode Rust/network JSON, ignoring unknown keys.
 * - [regionRequest]: encode `VisitedRegion` for the Rust region classifier: all fields present and
 *   `parentRid: null` written explicitly (matching Swift's custom `encode(to:)`).
 */
@OptIn(ExperimentalSerializationApi::class)
object EtlJson {
    val lenient: Json =
        Json {
            ignoreUnknownKeys = true
            explicitNulls = true
        }

    val regionRequest: Json =
        Json {
            ignoreUnknownKeys = true
            encodeDefaults = true
            explicitNulls = true
        }

    fun encodeVisitedRegions(regions: List<VisitedRegion>): String =
        regionRequest.encodeToString(ListSerializer(VisitedRegion.serializer()), regions)

    fun encodeTrackInputs(tracks: List<RebuildTrackInput>): String =
        regionRequest.encodeToString(ListSerializer(RebuildTrackInput.serializer()), tracks)

    /** JSON array of `[tileKey, rid]` pairs (u32 values as positive numbers). */
    fun encodeTileKeyToRid(pairs: Map<Long, Long>): String {
        val sb = StringBuilder(pairs.size * 20 + 2)
        sb.append('[')
        var first = true
        for ((key, rid) in pairs) {
            requireU32(key, "tileKey")
            requireU32(rid, "rid")
            if (!first) sb.append(',')
            first = false
            sb
                .append('[')
                .append(key)
                .append(',')
                .append(rid)
                .append(']')
        }
        sb.append(']')
        return sb.toString()
    }

    fun requireU32(
        value: Long,
        name: String,
    ): Long {
        require(value in 0L..0xFFFFFFFFL) { "$name 超出 u32 范围: $value" }
        return value
    }

    fun requireU32(
        value: Int,
        name: String,
    ): Long {
        val unsigned = value.toLong() and 0xFFFFFFFFL
        return unsigned
    }
}

// ---------------------------------------------------------------------------------------------
// Mapping to the cloud layer DTOs (`core/cloud/CloudModels.kt`), kept one-to-one with iOS
// `CloudVisitedRegion` (Int fields) so `CloudSyncStore` can consume native classification output
// and feed cloud regions back into the native renderer.
// ---------------------------------------------------------------------------------------------

/** Converts the ETL (u32/Long) region record into the cloud layer DTO. */
fun VisitedRegion.toCloudVisitedRegion(): CloudVisitedRegion =
    CloudVisitedRegion(
        rid = rid.toInt(),
        level = level,
        parentRid = parentRid?.toInt(),
        country = country,
        nameZh = nameZh,
        nameEn = nameEn,
        directChildCount = directChildCount.toInt(),
        leafChildCount = leafChildCount.toInt(),
        litDirectChildren = litDirectChildren.toInt(),
        litLeafChildren = litLeafChildren.toInt(),
        areaKm2 = areaKm2,
        exploredCells = exploredCells,
        exploredAreaKm2 = exploredAreaKm2,
        visitDays = visitDays.toInt(),
        trackCount = trackCount.toInt(),
        heat = heat,
        firstTs = firstTs,
        lastTs = lastTs,
        bbox = bbox,
    )

/** Converts a cloud layer region DTO into the ETL/native region model. */
fun CloudVisitedRegion.toEtlVisitedRegion(): VisitedRegion =
    VisitedRegion(
        rid = rid.toLong() and 0xFFFFFFFFL,
        level = level,
        parentRid = parentRid?.let { it.toLong() and 0xFFFFFFFFL },
        country = country,
        nameZh = nameZh,
        nameEn = nameEn,
        directChildCount = directChildCount.toLong() and 0xFFFFFFFFL,
        leafChildCount = leafChildCount.toLong() and 0xFFFFFFFFL,
        litDirectChildren = litDirectChildren.toLong() and 0xFFFFFFFFL,
        litLeafChildren = litLeafChildren.toLong() and 0xFFFFFFFFL,
        areaKm2 = areaKm2,
        exploredCells = exploredCells,
        exploredAreaKm2 = exploredAreaKm2,
        visitDays = visitDays.toLong() and 0xFFFFFFFFL,
        trackCount = trackCount.toLong() and 0xFFFFFFFFL,
        heat = heat,
        firstTs = firstTs,
        lastTs = lastTs,
        bbox = bbox,
    )
