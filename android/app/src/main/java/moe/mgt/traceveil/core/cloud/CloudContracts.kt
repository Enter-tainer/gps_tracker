package moe.mgt.traceveil.core.cloud

import moe.mgt.traceveil.core.track.GpsPoint

/**
 * Narrow port over the Rust ETL (gpsl0-ffi / traceveil-etl) used by [CloudSyncStore].
 *
 * `core-native-tracks` exposes the concrete bridge; wire it in by implementing this
 * interface (or adapt your `RustEtlBridge` object). All heavy calls are invoked on
 * [kotlinx.coroutines.Dispatchers.Default] by [CloudSyncStore] and may block.
 *
 * Required semantics match `ios/Traceveil/Core/RustEtlBridge.swift`:
 * - [decodeTrack]: GPZ or GPSL0 -> points. Throws [CloudEtlException] on a fatal GPSL0
 *   decode error (GPZ decoding is prefix-tolerant and should return the decoded prefix);
 *   an empty file/array -> empty list.
 * - [encodeGpsl0V3]: default v3 write settings (`version=2`, `model_id=22`,
 *   `block_points=32768`, `sync_blocks=0`, `coord_quantum=Auto`, `alt_quantum=Fixed(10)`).
 * - [computeSummary]: JSON from `tv_compute_summary_json` decoded as [RustTrackSummary].
 * - [rasterizeTrackFogBin]: `tv_rasterize_track_fog` TrackTiles binary (528 B stride).
 * - [mergeFogPack]: `tv_merge_fog_pack`; empty base -> new pack; output is FGP1.
 * - [classifyMvtTile]: `tv_classify_mvt_tile` pairs `(tileKey, rid)`; tile keys are
 *   unsigned 32-bit values widened to [Long].
 * - [classifyTrackRegions]: UTF-8 JSON response from `tv_classify_track_regions_json`
 *   decoded as [TrackRegionClassificationResult].
 */
interface CloudEtl {
    suspend fun decodeTrack(bytes: ByteArray): List<GpsPoint>

    suspend fun encodeGpsl0V3(points: List<GpsPoint>): ByteArray

    suspend fun computeSummary(points: List<GpsPoint>): RustTrackSummary

    suspend fun rasterizeTrackFogBin(points: List<GpsPoint>): ByteArray

    suspend fun mergeFogPack(
        baseFog: ByteArray,
        trackTilesBin: ByteArray,
        incrementVisitCount: Boolean,
    ): ByteArray

    suspend fun classifyMvtTile(
        mvtData: ByteArray,
        z15Keys: LongArray,
    ): List<Pair<Long, Long>>

    suspend fun classifyTrackRegions(
        reqJson: ByteArray,
        trackTilesBin: ByteArray,
    ): TrackRegionClassificationResult

    /**
     * Full visited-regions rebuild (`tv_rebuild_visited_regions_json`): returns the raw UTF-8 JSON
     * `{ "visitedRegions": [...], "trackRegions": [[rid, trackId, cellCount, firstTs, lastTs], ...] }`,
     * which matches the exact request body of `PUT /api/regions/visited`.
     */
    suspend fun rebuildVisitedRegionsRaw(
        reqJson: ByteArray,
        fogBytes: ByteArray,
    ): ByteArray = throw CloudEtlException("当前环境未提供全量行政区重刷实现")
}

class CloudEtlException(
    message: String,
    cause: Throwable? = null,
) : Exception(message, cause)

/**
 * Read/update contract for the local offline track store (implemented by the
 * `LocalTrackStore`/`TrackStore` owner). All members are called from cloud sync code.
 */
interface CloudStoredRecord {
    /** Stable local record id (iOS `StoredTrackRecord.id.uuidString`). */
    val id: String

    /** Original device file name (iOS `sourceName`). */
    val sourceName: String

    /** Cloud track id once uploaded (iOS `uploadedTrackId`). */
    val uploadedTrackId: String?
    val isUploaded: Boolean get() = uploadedTrackId != null
}

interface CloudTrackStore {
    val tracks: List<CloudStoredRecord>

    /** Read the raw `.gpz`/`.gpsl0` bytes of a stored record (iOS `rawURL(for:)` + `Data(contentsOf:)`). */
    fun readRawTrack(record: CloudStoredRecord): ByteArray

    /** Mark a record as uploaded with the id returned by the server (iOS `markUploaded(recordId:cloudTrackId:)`). */
    fun markUploaded(
        recordId: String,
        cloudTrackId: String,
    )

    /** Reconcile local records against cloud metadata (iOS `reconcileWithCloudTracks(_:)`). */
    fun reconcileWithCloudTracks(cloudTracks: List<CloudTrackMetadata>)
}

/**
 * Convenience adapter so a store that does not directly implement [CloudTrackStore]
 * can be wired with lambdas. Useful for UI/ViewModel glue or tests.
 */
class CallbackCloudTrackStore(
    private val tracksProvider: () -> List<CloudStoredRecord>,
    private val rawReader: (CloudStoredRecord) -> ByteArray,
    private val markUploadedHandler: (String, String) -> Unit,
    private val reconcileHandler: (List<CloudTrackMetadata>) -> Unit,
) : CloudTrackStore {
    override val tracks: List<CloudStoredRecord> get() = tracksProvider()

    override fun readRawTrack(record: CloudStoredRecord): ByteArray = rawReader(record)

    override fun markUploaded(
        recordId: String,
        cloudTrackId: String,
    ) = markUploadedHandler(recordId, cloudTrackId)

    override fun reconcileWithCloudTracks(cloudTracks: List<CloudTrackMetadata>) = reconcileHandler(cloudTracks)
}

/**
 * Adapter for the native `FogRendererHandle` (core-native-tracks). Until the native
 * classes exist, [CloudSyncStore] accepts a factory `(ByteArray) -> CloudFogHandle`.
 * Implementations must make [renderTileRgba] safe for concurrent tile requests and
 * release Rust resources in [close].
 */
interface CloudFogHandle : AutoCloseable {
    val stats: FogStats

    /**
     * Render a 256x256 premultiplied RGBA8 tile (`256*256*4` bytes) or null on failure.
     * [style] is the raw `FogRenderStyle` value (0 dark / 1 midnight / 2 paper).
     */
    fun renderTileRgba(
        z: Int,
        x: Int,
        y: Int,
        style: Int,
        opacity: Int,
    ): ByteArray?
}

/** Adapter for the native `RegionRendererHandle` (core-native-tracks). */
interface CloudRegionHandle : AutoCloseable {
    /**
     * Render an administrative region MVT tile to premultiplied RGBA8
     * (`outSize*outSize*4` bytes) or null on failure. Pass an empty array for ocean/empty tiles.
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
        selectedRid: Int,
        outSize: Int,
    ): ByteArray?
}
