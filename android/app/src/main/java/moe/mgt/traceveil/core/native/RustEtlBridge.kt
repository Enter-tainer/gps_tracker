package moe.mgt.traceveil.core.native

import com.sun.jna.Pointer
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import moe.mgt.traceveil.core.CoordTransform
import moe.mgt.traceveil.core.etl.EtlJson
import moe.mgt.traceveil.core.etl.RebuildTrackInput
import moe.mgt.traceveil.core.etl.RebuildTrackRegionRow
import moe.mgt.traceveil.core.etl.RebuildVisitedRegionsResult
import moe.mgt.traceveil.core.etl.TrackRegionClassificationResult
import moe.mgt.traceveil.core.etl.VisitedRegion
import moe.mgt.traceveil.core.track.GpsPoint
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Kotlin counterpart of `ios/Traceveil/Core/RustEtlBridge.swift`: typed wrappers around the
 * `gpsl0-ffi` C ABI (`ios/Bridging/gpsl0_ffi.h`, `gpsl0/gpsl0-ffi/src/lib.rs`) through JNA.
 *
 * Result-buffer protocol (see parity-data.md §5.3.1):
 * ```
 * Generic byte/JSON results: [total_len:u32][status:u32][payload_len:u32][payload:payload_len]
 * Error results:             [total_len:u32][status=1:u32][msg_len:u32][msg:msg_len]
 * gpsl0_decode / inspect:    [total_len:u32][status:u32][meta 52 B][block_index n*24 B][SoA...]
 * tv_decode_gpz:             [total_len:u32][status:u32][n:u32][t:n][lat:n][lon:n][alt:n]
 * ```
 * Every non-null pointer returned by the native library is released with `gpsl0_free_result` in a
 * `finally` block, exactly once.
 *
 * All functions throw [RustEtlException] on Rust errors / truncated buffers / JSON decode failures
 * and [NativeLibraryException] (a subclass) when the native library itself cannot be loaded.
 */
object RustEtlBridge {
    /** TrackTiles record stride: 16-byte header + 512-byte Z21 bitmask. */
    const val TRACK_TILE_STRIDE: Int = 16 + 512

    internal const val FOG_TILE_SIZE: Int = 256
    internal const val FOG_TILE_RGBA_BYTES: Int = FOG_TILE_SIZE * FOG_TILE_SIZE * 4
    internal const val REGION_TILE_MIN_SIZE: Int = 64
    internal const val REGION_TILE_MAX_SIZE: Int = 512

    private const val MAX_RESULT_BYTES: Long = 512L * 1024L * 1024L
    private val summaryJson = Json { ignoreUnknownKeys = true }

    // ---------------------------------------------------------------------------------------------
    // Result buffer plumbing
    // ---------------------------------------------------------------------------------------------

    private fun truncated(detail: String? = null): RustEtlException =
        RustEtlException(
            "Rust FFI 返回数据截断" + if (detail != null) " ($detail)" else "",
            RustEtlErrorKind.TRUNCATED_RESULT,
        )

    private fun rustError(
        msg: String,
        status: Long? = null,
    ): RustEtlException {
        val text = msg.ifEmpty { status?.let { "status=$it" } ?: "unknown error" }
        return RustEtlException(
            "Rust ETL 错误: $text",
            RustEtlErrorKind.RUST_ERROR,
            rustMessage = text,
        )
    }

    private fun jsonFailed(error: Throwable): RustEtlException =
        RustEtlException(
            "Rust ETL JSON 解析失败: ${error.message ?: error.javaClass.simpleName}",
            RustEtlErrorKind.JSON_DECODE_FAILED,
            cause = error,
        )

    private fun freeResult(ptr: Pointer) {
        NativeFfi.library.gpsl0_free_result(ptr)
    }

    /**
     * Copies the owned result buffer into a little-endian [ByteBuffer] and releases it with
     * `gpsl0_free_result` even when parsing fails. `[0..4)` holds `total_len`.
     */
    private inline fun <T> withResult(
        ptr: Pointer?,
        block: (ByteBuffer) -> T,
    ): T {
        if (ptr == null) {
            throw RustEtlException("Rust FFI 返回空指针", RustEtlErrorKind.NULL_RESULT)
        }
        try {
            val totalRaw = ptr.getInt(0L).toLong() and 0xFFFFFFFFL
            if (totalRaw < 4L || totalRaw > MAX_RESULT_BYTES) {
                throw truncated("total_len=$totalRaw")
            }
            val bytes = ptr.getByteArray(0L, totalRaw.toInt())
            return block(ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN))
        } finally {
            freeResult(ptr)
        }
    }

    private fun u32(
        buf: ByteBuffer,
        offset: Int,
    ): Long = buf.getInt(offset).toLong() and 0xFFFFFFFFL

    /**
     * Decodes the generic `[total][status][payload_len][payload]` result (success or error) and
     * returns the payload bytes. Internal so the renderer handles can reuse it.
     */
    internal fun consumeBytesResult(ptr: Pointer?): ByteArray =
        withResult(ptr) { buf ->
            val total = u32(buf, 0)
            if (total < 12L) throw truncated("total_len=$total")
            val status = u32(buf, 4)
            val payloadLen = u32(buf, 8)
            if (12L + payloadLen > total) throw truncated("payload_len=$payloadLen total_len=$total")
            val len = payloadLen.toInt()
            val payload = ByteArray(len)
            buf.position(12)
            buf.get(payload)
            if (status != 0L) {
                throw rustError(String(payload, Charsets.UTF_8), status)
            }
            payload
        }

    // ---------------------------------------------------------------------------------------------
    // SoA helper
    // ---------------------------------------------------------------------------------------------

    private inline fun <T> withPointsSoA(
        points: List<GpsPoint>,
        block: (t: IntArray, lat: IntArray, lon: IntArray, alt: IntArray, n: Int) -> T,
    ): T {
        val n = points.size
        val ts = IntArray(n)
        val lats = IntArray(n)
        val lons = IntArray(n)
        val alts = IntArray(n)
        for (i in 0 until n) {
            val p = points[i]
            // Low 32 bits of the epoch second, matching Swift `Int32(bitPattern: p.timestamp)`.
            ts[i] = p.timestamp.toInt()
            lats[i] = p.lat1e7
            lons[i] = p.lon1e7
            alts[i] = p.alt1e1
        }
        return block(ts, lats, lons, alts, n)
    }

    // ---------------------------------------------------------------------------------------------
    // GPZ V1/V2
    // ---------------------------------------------------------------------------------------------

    /**
     * Decode GPZ V1/V2 through Rust `traceveil-etl::track::decode_gpz` (`tv_decode_gpz`).
     * Empty input returns an empty list. The Rust decoder is tolerant of corrupt trailing blocks
     * (returns the decoded prefix); only invalid arguments (null pointer / truncated result) raise.
     */
    @JvmStatic
    fun decodeGpz(data: ByteArray): List<GpsPoint> {
        if (data.isEmpty()) return emptyList()
        val ptr = NativeFfi.library.tv_decode_gpz(data, data.size)
        return withResult(ptr) { buf ->
            val total = u32(buf, 0)
            if (total < 12L) throw truncated("total_len=$total")
            val status = u32(buf, 4)
            if (status != 0L) {
                val msgLen = u32(buf, 8)
                val end = minOf(total, 12L + msgLen)
                val len = (end - 12L).coerceAtLeast(0L).toInt()
                val msg = String(buf.array(), 12, len, Charsets.UTF_8)
                throw rustError(msg, status)
            }
            val nRaw = u32(buf, 8)
            val need = 12L + nRaw * 16L
            if (total < need) throw truncated("n=$nRaw total_len=$total")
            val n = nRaw.toInt()
            val tOff = 12
            val latOff = tOff + n * 4
            val lonOff = latOff + n * 4
            val altOff = lonOff + n * 4
            val points = ArrayList<GpsPoint>(n)
            for (i in 0 until n) {
                val ts = u32(buf, tOff + i * 4)
                val lat = buf.getInt(latOff + i * 4)
                val lon = buf.getInt(lonOff + i * 4)
                val alt = buf.getInt(altOff + i * 4)
                points.add(GpsPoint(timestamp = ts, lat1e7 = lat, lon1e7 = lon, alt1e1 = alt))
            }
            points
        }
    }

    /** Encode track points into GPZ V2 binary (`tv_encode_gpz_v2`). Empty input returns empty bytes. */
    @JvmStatic
    fun encodeGpzV2(points: List<GpsPoint>): ByteArray {
        if (points.isEmpty()) return ByteArray(0)
        return withPointsSoA(points) { t, lat, lon, alt, n ->
            consumeBytesResult(NativeFfi.library.tv_encode_gpz_v2(t, lat, lon, alt, n))
        }
    }

    // ---------------------------------------------------------------------------------------------
    // GPSL0 v3 (`gpsl0-core`)
    // ---------------------------------------------------------------------------------------------

    /** Encode track points into GPSL0 v3 (version 2, model 22, Auto quantization). */
    @JvmStatic
    fun encodeGpsl0V3(points: List<GpsPoint>): ByteArray {
        if (points.isEmpty()) return ByteArray(0)
        return withPointsSoA(points) { t, lat, lon, alt, n ->
            consumeBytesResult(NativeFfi.library.gpsl0_encode_v3(t, lat, lon, alt, n))
        }
    }

    /**
     * Decode GPSL0 v1/v3 (`gpsl0_decode`) into metadata, block index and points.
     *
     * Buffer layout (pointer offsets): `[0] total_len`, `[4] status`, `[8] version`, `[12] flags`,
     * `[16] coord_quantum`, `[20] alt_quantum`, `[24] n_points`, `[28] block_points`,
     * `[32] sync_blocks`, `[36] n_blocks`, `[40] model_id`, `[44] header_crc32`,
     * `[48] index_crc32`, `[52] byte_length`, `[56] out_points`, `[60 .. 60+24*nBlocks)`
     * block index, then four i32 arrays `t/lat/lon/alt` of `out_points` entries each.
     */
    @JvmStatic
    fun decodeGpsl0(data: ByteArray): Gpsl0DecodedTrack = decodeGpsl0Result(data, inspectOnly = false)

    /** Convenience wrapper returning only the decoded points. */
    @JvmStatic
    fun decodeGpsl0Points(data: ByteArray): List<GpsPoint> = decodeGpsl0(data).points

    /**
     * Inspect only the GPSL0 header + block index (`gpsl0_inspect_header`) without decoding points.
     * `meta.outPoints` is 0 and the returned point list is always empty.
     */
    @JvmStatic
    fun inspectHeader(data: ByteArray): Gpsl0Meta = decodeGpsl0Result(data, inspectOnly = true).meta

    private fun decodeGpsl0Result(
        data: ByteArray,
        inspectOnly: Boolean,
    ): Gpsl0DecodedTrack {
        val lib = NativeFfi.library
        val ptr = if (inspectOnly) lib.gpsl0_inspect_header(data, data.size) else lib.gpsl0_decode(data, data.size)
        return withResult(ptr) { buf ->
            val total = u32(buf, 0)
            if (total < 8L) throw truncated("total_len=$total")
            val status = u32(buf, 4)
            if (status != 0L) {
                if (total < 12L) throw truncated("error buffer total_len=$total")
                val msgLen = u32(buf, 8)
                val end = minOf(total, 12L + msgLen)
                val len = (end - 12L).coerceAtLeast(0L).toInt()
                val msg = String(buf.array(), 12, len, Charsets.UTF_8)
                throw rustError(msg, status)
            }
            // body (after total) must hold the 56-byte fixed header
            if (total < 60L) throw truncated("meta header total_len=$total")

            val version = u32(buf, 8)
            val flagsMode = u32(buf, 12)
            val coordQuantum = u32(buf, 16)
            val altQuantum = u32(buf, 20)
            val nPoints = u32(buf, 24)
            val blockPoints = u32(buf, 28)
            val syncBlocks = u32(buf, 32)
            val nBlocksRaw = u32(buf, 36)
            val modelId = u32(buf, 40)
            val headerCrc32 = u32(buf, 44)
            val indexCrc32 = u32(buf, 48)
            val byteLength = u32(buf, 52)
            val outPointsRaw = u32(buf, 56)

            val indexEnd = 60L + nBlocksRaw * 24L
            if (nBlocksRaw > Int.MAX_VALUE / 24 || indexEnd > total) {
                throw truncated("block index n_blocks=$nBlocksRaw total_len=$total")
            }
            val nBlocks = nBlocksRaw.toInt()
            val blocks = ArrayList<Gpsl0BlockIndex>(nBlocks)
            var off = 60
            repeat(nBlocks) {
                blocks.add(
                    Gpsl0BlockIndex(
                        startTs = u32(buf, off),
                        endTs = u32(buf, off + 4),
                        pointCount = u32(buf, off + 8),
                        byteOffset = u32(buf, off + 12),
                        byteLength = u32(buf, off + 16),
                        crc32 = u32(buf, off + 20),
                    ),
                )
                off += 24
            }

            val arraysStart = indexEnd.toInt()
            val need = indexEnd + outPointsRaw * 16L
            if (outPointsRaw > Int.MAX_VALUE / 16 || need > total) {
                throw truncated("point arrays out_points=$outPointsRaw total_len=$total")
            }
            val outPoints = outPointsRaw.toInt()
            val points = ArrayList<GpsPoint>(outPoints)
            if (outPoints > 0) {
                val tOff = arraysStart
                val latOff = tOff + outPoints * 4
                val lonOff = latOff + outPoints * 4
                val altOff = lonOff + outPoints * 4
                for (i in 0 until outPoints) {
                    points.add(
                        GpsPoint(
                            timestamp = u32(buf, tOff + i * 4),
                            lat1e7 = buf.getInt(latOff + i * 4),
                            lon1e7 = buf.getInt(lonOff + i * 4),
                            alt1e1 = buf.getInt(altOff + i * 4),
                        ),
                    )
                }
            }

            val meta =
                Gpsl0Meta(
                    version = version,
                    flagsMode = flagsMode,
                    tier0 = (flagsMode and 1L) != 0L,
                    hasAlt = (flagsMode and 2L) != 0L,
                    altDamped = (flagsMode and 4L) != 0L,
                    coordMode = ((flagsMode ushr 8) and 0xFFL).toInt(),
                    coordQuantum = coordQuantum,
                    altQuantum = altQuantum,
                    nPoints = nPoints,
                    blockPoints = blockPoints,
                    syncBlocks = syncBlocks,
                    nBlocks = nBlocks,
                    modelId = modelId,
                    headerCrc32 = headerCrc32,
                    indexCrc32 = indexCrc32,
                    byteLength = byteLength,
                    outPoints = outPointsRaw,
                    blockIndex = blocks,
                )
            Gpsl0DecodedTrack(meta = meta, points = points)
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Track summary / fog rasterization / fog pack merge
    // ---------------------------------------------------------------------------------------------

    /**
     * Compute statistics + RDP-simplified overview segments via Rust (`tv_compute_summary_json`).
     * For an empty list Rust returns a zeroed summary with `overviewCoords = []`.
     */
    @JvmStatic
    fun computeSummary(points: List<GpsPoint>): RustTrackSummary {
        val jsonBytes =
            withPointsSoA(points) { t, lat, lon, alt, n ->
                consumeBytesResult(NativeFfi.library.tv_compute_summary_json(t, lat, lon, alt, n))
            }
        val text = jsonBytes.toString(Charsets.UTF_8)
        return try {
            summaryJson.decodeFromString(RustTrackSummary.serializer(), text)
        } catch (e: Exception) {
            throw jsonFailed(e)
        }
    }

    /**
     * Rasterize points into the TrackTiles binary (`[count:u32] + count * 528 B`). An empty point
     * list yields the 4-byte zero count buffer, matching iOS `rasterizeTrackFogBin`.
     */
    @JvmStatic
    fun rasterizeTrackFogBin(points: List<GpsPoint>): ByteArray {
        if (points.isEmpty()) return byteArrayOf(0, 0, 0, 0)
        return withPointsSoA(points) { t, lat, lon, alt, n ->
            consumeBytesResult(NativeFfi.library.tv_rasterize_track_fog(t, lat, lon, alt, n))
        }
    }

    /** Alias of [rasterizeTrackFogBin] mirroring the Rust export name. */
    @JvmStatic
    fun rasterizeTrackFog(points: List<GpsPoint>): ByteArray = rasterizeTrackFogBin(points)

    /**
     * Parse the tile headers (`tileKey`, `pointCount`, `firstTs`, `lastTs`) out of a TrackTiles
     * binary blob. Returns an empty list for a zero count or a truncated blob.
     */
    @JvmStatic
    fun parseTrackTileHeaders(trackTilesBin: ByteArray): List<RasterizedTileHeader> {
        if (trackTilesBin.size < 4) return emptyList()
        val buf = ByteBuffer.wrap(trackTilesBin).order(ByteOrder.LITTLE_ENDIAN)
        val countRaw = u32(buf, 0)
        if (countRaw <= 0L) return emptyList()
        val need = 4L + countRaw * TRACK_TILE_STRIDE.toLong()
        if (countRaw > Int.MAX_VALUE / TRACK_TILE_STRIDE || trackTilesBin.size.toLong() < need) return emptyList()
        val out = ArrayList<RasterizedTileHeader>(countRaw.toInt())
        var off = 4
        repeat(countRaw.toInt()) {
            out.add(
                RasterizedTileHeader(
                    tileKey = u32(buf, off),
                    pointCount = u32(buf, off + 4),
                    firstTs = u32(buf, off + 8),
                    lastTs = u32(buf, off + 12),
                ),
            )
            off += TRACK_TILE_STRIDE
        }
        return out
    }

    /**
     * Merge a TrackTiles blob into a base FGP1 fog pack (`tv_merge_fog_pack`). Pass an empty
     * [baseFog] to create a new pack.
     */
    @JvmStatic
    fun mergeFogPack(
        baseFog: ByteArray,
        trackTilesBin: ByteArray,
        incrementVisitCount: Boolean,
    ): ByteArray {
        val basePtr = baseFog.takeIf { it.isNotEmpty() }
        val tilesPtr = trackTilesBin.takeIf { it.isNotEmpty() }
        val ptr =
            NativeFfi.library.tv_merge_fog_pack(
                basePtr,
                baseFog.size,
                tilesPtr,
                trackTilesBin.size,
                if (incrementVisitCount) 1 else 0,
            )
        return consumeBytesResult(ptr)
    }

    // ---------------------------------------------------------------------------------------------
    // Region classification
    // ---------------------------------------------------------------------------------------------

    /**
     * Classify a batch of Z15 tile keys against one Z10 MVT (`l3`) vector tile
     * (`tv_classify_mvt_tile`). Returns `(tileKey, rid)` pairs. Empty MVT or empty keys -> `[]`.
     */
    @JvmStatic
    fun classifyMvtTile(
        mvtData: ByteArray,
        z15Keys: List<Long>,
    ): List<TileRegionPair> {
        if (z15Keys.isEmpty()) return emptyList()
        val bits =
            IntArray(z15Keys.size) { i ->
                val key = z15Keys[i]
                require(key in 0L..0xFFFFFFFFL) { "tileKey 超出 u32 范围: $key" }
                key.toInt()
            }
        return classifyMvtTileBits(mvtData, bits)
    }

    /** Overload accepting unsigned 32-bit keys as raw [Int] bit patterns. */
    @JvmStatic
    fun classifyMvtTile(
        mvtData: ByteArray,
        z15Keys: IntArray,
    ): List<TileRegionPair> {
        if (z15Keys.isEmpty()) return emptyList()
        return classifyMvtTileBits(mvtData, z15Keys)
    }

    /** Overload accepting unsigned 32-bit keys as [Long]s. */
    @JvmStatic
    fun classifyMvtTile(
        mvtData: ByteArray,
        z15Keys: LongArray,
    ): List<TileRegionPair> {
        if (z15Keys.isEmpty()) return emptyList()
        val bits =
            IntArray(z15Keys.size) { i ->
                val key = z15Keys[i]
                require(key in 0L..0xFFFFFFFFL) { "tileKey 超出 u32 范围: $key" }
                key.toInt()
            }
        return classifyMvtTileBits(mvtData, bits)
    }

    private fun classifyMvtTileBits(
        mvtData: ByteArray,
        keyBits: IntArray,
    ): List<TileRegionPair> {
        if (mvtData.isEmpty() || keyBits.isEmpty()) return emptyList()
        val bin =
            consumeBytesResult(
                NativeFfi.library.tv_classify_mvt_tile(mvtData, mvtData.size, keyBits, keyBits.size),
            )
        if (bin.size < 4) return emptyList()
        val buf = ByteBuffer.wrap(bin).order(ByteOrder.LITTLE_ENDIAN)
        val countRaw = u32(buf, 0)
        if (countRaw > Int.MAX_VALUE / 8 || bin.size.toLong() < 4L + countRaw * 8L) return emptyList()
        val count = countRaw.toInt()
        val pairs = ArrayList<TileRegionPair>(count)
        repeat(count) { i ->
            pairs.add(TileRegionPair(tileKey = u32(buf, 4 + i * 8), rid = u32(buf, 8 + i * 8)))
        }
        return pairs
    }

    /**
     * Incremental administrative region classification + parent rollup
     * (`tv_classify_track_regions_json`).
     *
     * [metaFileData] is the raw `/api/regions/meta` JSON object and is embedded verbatim, matching
     * iOS `RustEtlBridge.classifyTrackRegions`. [tileKeyToRid] maps Z15 tile keys to region ids.
     * [existingVisited] is encoded with explicit `parentRid: null` fields.
     */
    @JvmStatic
    fun classifyTrackRegions(
        trackStartTime: Long,
        trackEndTime: Long,
        trackTilesBin: ByteArray,
        tileKeyToRid: Map<Long, Long>,
        metaFileData: ByteArray,
        existingVisited: List<VisitedRegion>,
    ): TrackRegionClassificationResult {
        val req =
            buildClassifyTrackRegionsRequest(
                trackStartTime = trackStartTime,
                trackEndTime = trackEndTime,
                tileKeyToRid = tileKeyToRid,
                metaFileData = metaFileData,
                existingVisited = existingVisited,
            )
        val out = classifyTrackRegionsRaw(req, trackTilesBin)
        return try {
            EtlJson.lenient.decodeFromString(TrackRegionClassificationResult.serializer(), out.toString(Charsets.UTF_8))
        } catch (e: Exception) {
            throw jsonFailed(e)
        }
    }

    /** Builds the request JSON bytes for [classifyTrackRegions] (exposed for diagnostics/tests). */
    @JvmStatic
    fun buildClassifyTrackRegionsRequest(
        trackStartTime: Long,
        trackEndTime: Long,
        tileKeyToRid: Map<Long, Long>,
        metaFileData: ByteArray,
        existingVisited: List<VisitedRegion>,
    ): ByteArray {
        EtlJson.requireU32(trackStartTime, "trackStartTime")
        EtlJson.requireU32(trackEndTime, "trackEndTime")
        val head = "{\"trackStartTime\":$trackStartTime,\"trackEndTime\":$trackEndTime,\"tileKeyToRid\":".toByteArray(Charsets.UTF_8)
        val pairs = EtlJson.encodeTileKeyToRid(tileKeyToRid).toByteArray(Charsets.UTF_8)
        val mid = ",\"metaFile\":".toByteArray(Charsets.UTF_8)
        val tail = (",\"existingVisited\":" + EtlJson.encodeVisitedRegions(existingVisited) + "}").toByteArray(Charsets.UTF_8)
        val out = ByteArray(head.size + pairs.size + mid.size + metaFileData.size + tail.size)
        var p = 0
        for (chunk in listOf(head, pairs, mid, metaFileData, tail)) {
            System.arraycopy(chunk, 0, out, p, chunk.size)
            p += chunk.size
        }
        return out
    }

    /** Low-level `tv_classify_track_regions_json`: request bytes -> response JSON bytes. */
    @JvmStatic
    fun classifyTrackRegionsRaw(
        reqJson: ByteArray,
        trackTilesBin: ByteArray,
    ): ByteArray {
        val ptr =
            NativeFfi.library.tv_classify_track_regions_json(
                reqJson.takeIf { it.isNotEmpty() },
                reqJson.size,
                trackTilesBin.takeIf { it.isNotEmpty() },
                trackTilesBin.size,
            )
        return consumeBytesResult(ptr)
    }

    /**
     * Full visited-regions rebuild (`tv_rebuild_visited_regions_json`). iOS does not call this
     * endpoint (Web uses it for full rebuilds); exposed for parity and admin tooling.
     *
     * Response: `{ visitedRegions: [...], trackRegions: [[rid, trackId, cellCount, firstTs, lastTs], ...] }`.
     */
    @JvmStatic
    fun rebuildVisitedRegions(
        tracks: List<RebuildTrackInput>,
        tileKeyToRid: Map<Long, Long>,
        metaFileData: ByteArray,
        fogData: ByteArray,
    ): RebuildVisitedRegionsResult {
        val tracksJson = EtlJson.regionRequest.encodeToString(ListSerializer(RebuildTrackInput.serializer()), tracks)
        val head =
            ("{\"tracks\":$tracksJson,\"tileKeyToRid\":" + EtlJson.encodeTileKeyToRid(tileKeyToRid) + ",\"metaFile\":")
                .toByteArray(Charsets.UTF_8)
        val tail = "}".toByteArray(Charsets.UTF_8)
        val req = ByteArray(head.size + metaFileData.size + tail.size)
        System.arraycopy(head, 0, req, 0, head.size)
        System.arraycopy(metaFileData, 0, req, head.size, metaFileData.size)
        System.arraycopy(tail, 0, req, head.size + metaFileData.size, tail.size)

        val out = rebuildVisitedRegionsRaw(req, fogData)
        return try {
            val root = summaryJson.parseToJsonElement(out.toString(Charsets.UTF_8)).jsonObject
            val visitedEl = root["visitedRegions"]
            val visited =
                if (visitedEl != null) {
                    summaryJson.decodeFromJsonElement(ListSerializer(VisitedRegion.serializer()), visitedEl)
                } else {
                    emptyList()
                }
            val rows =
                root["trackRegions"]?.jsonArray?.map { rowEl ->
                    val row = rowEl.jsonArray
                    RebuildTrackRegionRow(
                        rid = row[0].jsonPrimitive.long,
                        trackId = row[1].jsonPrimitive.content,
                        cellCount = row[2].jsonPrimitive.long,
                        firstTs = row[3].jsonPrimitive.long,
                        lastTs = row[4].jsonPrimitive.long,
                    )
                } ?: emptyList()
            RebuildVisitedRegionsResult(visitedRegions = visited, trackRegions = rows)
        } catch (e: Exception) {
            throw jsonFailed(e)
        }
    }

    /** Low-level `tv_rebuild_visited_regions_json`: request bytes + FGP1 fog bytes -> response JSON. */
    @JvmStatic
    fun rebuildVisitedRegionsRaw(
        reqJson: ByteArray,
        fogData: ByteArray,
    ): ByteArray {
        val ptr =
            NativeFfi.library.tv_rebuild_visited_regions_json(
                reqJson.takeIf { it.isNotEmpty() },
                reqJson.size,
                fogData.takeIf { it.isNotEmpty() },
                fogData.size,
            )
        return consumeBytesResult(ptr)
    }

    // ---------------------------------------------------------------------------------------------
    // Spatial helper (Swift `RustEtlBridge.z15TileKeysAround`)
    // ---------------------------------------------------------------------------------------------

    /** Z15 tile keys surrounding a WGS-84 coordinate; see [CoordTransform.z15TileKeysAround]. */
    @JvmStatic
    @JvmOverloads
    fun z15TileKeysAround(
        lat: Double,
        lon: Double,
        radiusTiles: Int = 1,
    ): List<Long> = CoordTransform.z15TileKeysAround(lat, lon, radiusTiles)
}
