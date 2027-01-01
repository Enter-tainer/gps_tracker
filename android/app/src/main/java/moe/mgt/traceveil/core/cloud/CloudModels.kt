package moe.mgt.traceveil.core.cloud

import kotlinx.serialization.EncodeDefault
import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

/**
 * JSON codec used for every cloud DTO and for the encrypted credential blob.
 *
 * - [Json.ignoreUnknownKeys] mirrors Swift `JSONDecoder` tolerance for additive server fields.
 * - [Json.encodeDefaults] = false mirrors Swift's synthesized `encodeIfPresent`: optional
 *   properties carrying a default (`null`) are omitted entirely.
 * - [Json.explicitNulls] = true plus [EncodeDefault] on [CloudVisitedRegion.parentRid] keeps
 *   `"parentRid": null` in the payload, which the Cloudflare Worker D1 binding requires.
 */
@OptIn(ExperimentalSerializationApi::class)
val CloudJson: Json =
    Json {
        ignoreUnknownKeys = true
        encodeDefaults = false
        explicitNulls = true
        isLenient = false
        allowStructuredMapKeys = false
    }

// ---------------------------------------------------------------------------
// Auth / OAuth DTOs (mirror CloudAuthManager.swift:324-361)
// ---------------------------------------------------------------------------

@Serializable
data class ProtectedResourceMetadata(
    val resource: String? = null,
    @SerialName("team_domain") val teamDomain: String? = null,
    @SerialName("authorization_servers") val authorizationServers: List<String>? = null,
)

@Serializable
data class OAuthAsMetadata(
    val issuer: String? = null,
    @SerialName("authorization_endpoint") val authorizationEndpoint: String,
    @SerialName("token_endpoint") val tokenEndpoint: String,
    @SerialName("registration_endpoint") val registrationEndpoint: String? = null,
    @SerialName("revocation_endpoint") val revocationEndpoint: String? = null,
)

@Serializable
data class DynamicClientResponse(
    @SerialName("client_id") val clientId: String? = null,
    @SerialName("client_secret") val clientSecret: String? = null,
)

@Serializable
data class TokenEndpointResponse(
    @SerialName("access_token") val accessToken: String? = null,
    @SerialName("refresh_token") val refreshToken: String? = null,
    @SerialName("expires_in") val expiresIn: Int? = null,
    val error: String? = null,
    @SerialName("error_description") val errorDescription: String? = null,
)

@Serializable
data class AgentMeUser(
    val email: String? = null,
    val sub: String? = null,
)

@Serializable
data class AgentMeResponse(
    @SerialName("local_dev") val localDev: Boolean? = null,
    val email: String? = null,
    val sub: String? = null,
    val user: AgentMeUser? = null,
)

/**
 * Credential blob persisted in the Android Keystore-encrypted store.
 * Field names match CloudAuthManager.swift:10-28 one-to-one.
 */
@Serializable
data class CloudCredentials(
    val url: String,
    val localDev: Boolean,
    val resource: String,
    val issuer: String? = null,
    val clientId: String,
    val clientSecret: String? = null,
    val authorizationEndpoint: String,
    val tokenEndpoint: String,
    val registrationEndpoint: String? = null,
    val revocationEndpoint: String? = null,
    val redirectUri: String,
    val accessToken: String,
    val refreshToken: String? = null,
    val expiresAt: Long,
    val email: String? = null,
    val sub: String? = null,
    val updatedAt: Long,
)

// ---------------------------------------------------------------------------
// ETL / Rust bridge DTOs (mirror RustEtlBridge.swift:24-61, 194-197)
// ---------------------------------------------------------------------------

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
    /** Multi-segment simplified overview: segments of [lon, lat] pairs (WGS-84). */
    val overviewCoords: List<List<List<Double>>>,
)

/** Compact tile header extracted from a Rust `TrackTiles` binary blob (16 B prefix of each 528 B record). */
data class RasterizedTileHeader(
    val tileKey: Long,
    val pointCount: Long,
    val firstTs: Long,
    val lastTs: Long,
) {
    val tx: Int get() = ((tileKey ushr 16) and 0xFFFFL).toInt()
    val ty: Int get() = (tileKey and 0xFFFFL).toInt()

    /** `[tileKey, pointCount, firstTs, lastTs]` tuple expected by both upload endpoints. */
    fun compactTuple(): List<Long> = listOf(tileKey, pointCount, firstTs, lastTs)
}

/** Sourced from `tv_fog_handle_stats_json` / `tv_fog_handle_stats_json` equivalent (FogStatsJson, camelCase). */
@Serializable
data class FogStats(
    val version: Long = 1,
    val tileCount: Long = 0,
    val totalCells: Long = 0,
    val exploredAreaKm2: Double = 0.0,
)

@Serializable
data class TrackRegionClassificationResult(
    /** Each tuple: `[rid, cellCount, firstTs, lastTs]`. */
    val trackRegions: List<List<Long>>,
    val visitedRegions: List<CloudVisitedRegion>,
)

// ---------------------------------------------------------------------------
// Cloud data-plane DTOs (mirror RustEtlBridge.swift:81-192 and worker JSON)
// ---------------------------------------------------------------------------

@Serializable
data class CloudBootstrapStats(
    val trackCount: Int,
    val totalPoints: Long,
    val totalDistanceM: Double,
    val totalDurationS: Long,
    val totalElevGainM: Double,
    val firstDate: String? = null,
    val lastDate: String? = null,
    val visitedTilesZ15: Int,
    val exploredCellsZ21: Int,
    val exploredAreaKm2: Double,
)

@Serializable
data class CloudTrackMetadata(
    val id: String,
    val date: String,
    val title: String,
    @SerialName("source_file") val sourceFile: String,
    @SerialName("point_count") val pointCount: Int,
    @SerialName("distance_m") val distanceM: Double,
    @SerialName("duration_s") val durationS: Long,
    @SerialName("elev_gain_m") val elevGainM: Double,
    @SerialName("min_ele") val minEle: Double,
    @SerialName("max_ele") val maxEle: Double,
    @SerialName("start_time") val startTime: Long,
    @SerialName("end_time") val endTime: Long,
    @SerialName("min_lat") val minLat: Double,
    @SerialName("max_lat") val maxLat: Double,
    @SerialName("min_lon") val minLon: Double,
    @SerialName("max_lon") val maxLon: Double,
    @SerialName("r2_key") val r2Key: String,
    @SerialName("overview_coords") val overviewCoords: List<List<List<Double>>>,
    @SerialName("created_at") val createdAt: Long,
)

/**
 * Visited administrative region. `parentRid` is annotated with
 * [EncodeDefault] so JSON always carries `"parentRid": null` when absent
 * (iOS CloudVisitedRegion.encode(to:), RustEtlBridge.swift:153-176).
 */
@OptIn(ExperimentalSerializationApi::class)
@Serializable
data class CloudVisitedRegion(
    val rid: Int,
    val level: Int,
    @EncodeDefault(EncodeDefault.Mode.ALWAYS)
    val parentRid: Int? = null,
    val country: String,
    val nameZh: String,
    val nameEn: String,
    val directChildCount: Int,
    val leafChildCount: Int,
    val litDirectChildren: Int,
    val litLeafChildren: Int,
    val areaKm2: Double,
    val exploredCells: Long,
    val exploredAreaKm2: Double,
    val visitDays: Int,
    val trackCount: Int,
    val heat: Double,
    val firstTs: Long,
    val lastTs: Long,
    val bbox: List<Double>,
) {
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

@Serializable
data class CloudBootstrapResponse(
    val stats: CloudBootstrapStats,
    val tracks: List<CloudTrackMetadata>,
    val regions: List<CloudVisitedRegion> = emptyList(),
)

@Serializable
data class SpatialQueryMatch(
    val trackId: String,
    val matchedPoints: Long,
    val firstTs: Long,
    val lastTs: Long,
    val minDistanceM: Double? = null,
    val closestTs: Long? = null,
)

@Serializable
data class SpatialQueryResponse(
    val matches: List<SpatialQueryMatch> = emptyList(),
)

@Serializable
data class RegionTileVersionResponse(
    val version: String? = null,
    val uploaded: String? = null,
)

@Serializable
data class UploadTrackMetaBody(
    val track: CloudTrackMetadata,
    val tiles: List<List<Long>>,
    val trackRegions: List<List<Long>>? = null,
    val visitedRegions: List<CloudVisitedRegion>? = null,
)

@Serializable
data class UploadTrackResponse(
    val ok: Boolean? = null,
    val track: CloudTrackMetadata? = null,
    val error: String? = null,
)

@Serializable
data class UploadBatchTrackBody(
    val track: CloudTrackMetadata,
    val tiles: List<List<Long>>,
    val trackRegions: List<List<Long>>? = null,
)

/** Payload for `POST /api/tracks/batch-upload`; `visitedRegions` is the final rollup for the whole batch. */
@Serializable
data class UploadBatchMetaBody(
    val tracks: List<UploadBatchTrackBody>,
    val visitedRegions: List<CloudVisitedRegion>? = null,
)

@Serializable
data class UploadBatchResponse(
    val ok: Boolean? = null,
    val count: Int? = null,
    val tracks: List<CloudTrackMetadata>? = null,
    val error: String? = null,
)

@Serializable
data class SpatialQueryRequest(
    val tileKeys: List<Long>,
)

// ---------------------------------------------------------------------------
// Cloud sync errors (mirror CloudSyncStore.swift:4-16)
// ---------------------------------------------------------------------------

sealed class CloudSyncError(
    message: String,
) : Exception(message) {
    class HttpError(
        val code: Int,
        val detail: String,
    ) : CloudSyncError("云端请求失败 (HTTP $code): $detail")

    object EmptyTrack : CloudSyncError("轨迹中无有效坐标点")

    object InvalidResponse : CloudSyncError("云端返回数据格式异常")
}

/** Batch result of [CloudSyncStore.ingestAllPending] (iOS tuple `(succeeded, failed, lastError)`). */
data class IngestAllResult(
    val succeeded: Int,
    val failed: Int,
    val lastError: String?,
)
