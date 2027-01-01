package moe.mgt.traceveil.core.cloud

import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.longOrNull
import moe.mgt.traceveil.core.CoordTransform
import moe.mgt.traceveil.core.track.GpsPoint
import java.io.ByteArrayOutputStream
import java.net.URI
import java.security.MessageDigest
import java.security.SecureRandom
import java.time.Instant
import java.time.ZoneId
import java.time.ZoneOffset
import java.util.Base64
import java.util.Locale
import java.util.UUID
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.floor
import kotlin.math.ln
import kotlin.math.max
import kotlin.math.min
import kotlin.math.round
import kotlin.math.tan

// ---------------------------------------------------------------------------
// Base URL normalization (CloudAuthManager.swift:431-449)
// ---------------------------------------------------------------------------

/**
 * Mirrors `CloudAuthManager.normalizeBaseUrl`:
 * trims whitespace, prepends `https://` when no scheme is present, requires an
 * `http`/`https` URL with a non-empty host, drops query and fragment, strips all
 * trailing `/` from the path while keeping any path prefix.
 */
fun normalizeBaseUrl(raw: String?): String? {
    var trimmed = raw?.trim().orEmpty()
    if (trimmed.isEmpty()) return null
    if (!trimmed.contains("://")) trimmed = "https://$trimmed"
    val uri =
        try {
            URI(trimmed)
        } catch (_: Exception) {
            return null
        }
    val scheme = uri.scheme?.lowercase(Locale.ROOT) ?: return null
    if (scheme != "https" && scheme != "http") return null
    val host = uri.host
    if (host.isNullOrEmpty()) return null
    val authority = uri.rawAuthority ?: return null
    var path = uri.rawPath ?: ""
    while (path.endsWith("/")) path = path.dropLast(1)
    return "$scheme://$authority$path"
}

// ---------------------------------------------------------------------------
// Base64URL / PKCE / JWT (CloudAuthManager.swift:453-488, 466-476, 617)
// ---------------------------------------------------------------------------

fun base64Url(bytes: ByteArray): String = Base64.getUrlEncoder().withoutPadding().encodeToString(bytes)

fun base64UrlDecode(value: String): ByteArray? {
    val normalized = value.replace('-', '+').replace('_', '/')
    val padded = if (normalized.length % 4 == 0) normalized else normalized + "=".repeat(4 - normalized.length % 4)
    return try {
        Base64.getDecoder().decode(padded)
    } catch (_: Exception) {
        null
    }
}

fun sha256(bytes: ByteArray): ByteArray = MessageDigest.getInstance("SHA-256").digest(bytes)

data class PkcePair(
    val verifier: String,
    val challenge: String,
)

/**
 * Cloudflare Access Managed OAuth requires the `code_challenge` to start with
 * `[a-zA-Z0-9]` (CloudAuthManager.swift:466-476).
 */
fun generatePkcePair(random: SecureRandom = SecureRandom()): PkcePair {
    while (true) {
        val verifierBytes = ByteArray(48)
        random.nextBytes(verifierBytes)
        val verifier = base64Url(verifierBytes)
        val challenge = base64Url(sha256(verifier.toByteArray(Charsets.UTF_8)))
        val first = challenge.firstOrNull()
        if (first != null && (first in 'a'..'z' || first in 'A'..'Z' || first in '0'..'9')) {
            return PkcePair(verifier, challenge)
        }
    }
}

fun generateState(random: SecureRandom = SecureRandom()): String {
    val bytes = ByteArray(16)
    random.nextBytes(bytes)
    return base64Url(bytes)
}

/** Decode the JWT payload segment. Returns null for malformed/non-3-part/non-JSON tokens. */
fun decodeJwtPayload(token: String): JsonObject? {
    val parts = token.split('.')
    if (parts.size != 3) return null
    val data = base64UrlDecode(parts[1]) ?: return null
    return try {
        Json.parseToJsonElement(String(data, Charsets.UTF_8)) as? JsonObject
    } catch (_: Exception) {
        null
    }
}

fun jwtString(
    payload: JsonObject?,
    key: String,
): String? {
    val primitive = payload?.get(key) as? JsonPrimitive ?: return null
    if (!primitive.isString) return null
    return primitive.contentOrNull
}

fun jwtLong(
    payload: JsonObject?,
    key: String,
): Long? {
    val primitive = payload?.get(key) as? JsonPrimitive ?: return null
    if (primitive.isString) return null
    return primitive.longOrNull
}

// ---------------------------------------------------------------------------
// application/x-www-form-urlencoded (CloudAuthManager.swift:957-966)
// ---------------------------------------------------------------------------

private const val UNRESERVED = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~"

fun percentEncodeFormComponent(value: String): String {
    val bytes = value.toByteArray(Charsets.UTF_8)
    val sb = StringBuilder(bytes.size * 3)
    for (b in bytes) {
        val c = (b.toInt() and 0xFF).toChar()
        if (c in UNRESERVED) {
            sb.append(c)
        } else {
            sb.append('%')
            sb.append(HEX_UPPER[(b.toInt() ushr 4) and 0x0F])
            sb.append(HEX_UPPER[b.toInt() and 0x0F])
        }
    }
    return sb.toString()
}

private const val HEX_UPPER = "0123456789ABCDEF"

fun encodeForm(pairs: List<Pair<String, String>>): String =
    pairs.joinToString("&") { (k, v) ->
        "${percentEncodeFormComponent(k)}=${percentEncodeFormComponent(v)}"
    }

// ---------------------------------------------------------------------------
// Credential building (CloudAuthManager.swift:913-955)
// ---------------------------------------------------------------------------

fun buildCloudCredentials(
    baseUrl: String,
    resource: String,
    issuer: String?,
    clientId: String,
    clientSecret: String?,
    authorizationEndpoint: String,
    tokenEndpoint: String,
    registrationEndpoint: String?,
    revocationEndpoint: String?,
    redirectUri: String,
    accessToken: String,
    refreshToken: String?,
    expiresIn: Int?,
    identityEmail: String?,
    identitySub: String?,
    nowSec: Long,
): CloudCredentials {
    val payload = decodeJwtPayload(accessToken)
    val expFromJwt = jwtLong(payload, "exp")
    val ttl = if ((expiresIn ?: 0) > 0) expiresIn!!.toLong() else 900L
    val expiresAt = expFromJwt ?: (nowSec + ttl)
    val email = identityEmail ?: jwtString(payload, "email")
    val sub = identitySub ?: jwtString(payload, "sub")
    return CloudCredentials(
        url = baseUrl,
        localDev = false,
        resource = resource,
        issuer = issuer,
        clientId = clientId,
        clientSecret = clientSecret,
        authorizationEndpoint = authorizationEndpoint,
        tokenEndpoint = tokenEndpoint,
        registrationEndpoint = registrationEndpoint,
        revocationEndpoint = revocationEndpoint,
        redirectUri = redirectUri,
        accessToken = accessToken,
        refreshToken = refreshToken,
        expiresAt = expiresAt,
        email = email,
        sub = sub,
        updatedAt = nowSec,
    )
}

// ---------------------------------------------------------------------------
// Track identity / sanitization (CloudSyncStore.swift:677-712, 422)
// ---------------------------------------------------------------------------

private val TRACK_EXTENSION_RE = Regex("\\.(gpx|gpz|gpsl0|gl0)$", RegexOption.IGNORE_CASE)
private val TRACK_FILENAME_DATE_RE = Regex("(\\d{4})[-_]?(\\d{2})[-_]?(\\d{2})")
private val TRACK_ID_INVALID_RE = Regex("[^a-z0-9_-]+")
private val TRACK_ID_PATH_INVALID_RE = Regex("[^a-zA-Z0-9_.-]")
private val MVT_VERSION_INVALID_RE = Regex("[^a-zA-Z0-9._-]")

/** iOS regex `[^a-z0-9_-]+` replacement with "-", trim "-", fallback `track-<epochSeconds>`. */
fun sanitizeTrackId(
    raw: String,
    fallbackNowSeconds: Long = System.currentTimeMillis() / 1000,
): String {
    val stripped = TRACK_EXTENSION_RE.replace(raw, "")
    val lower = stripped.lowercase(Locale.ROOT)
    val cleaned = TRACK_ID_INVALID_RE.replace(lower, "-").trim('-')
    return cleaned.ifEmpty { "track-$fallbackNowSeconds" }
}

/** Removes characters outside `[a-zA-Z0-9_.-]` (used before building cache paths / URL segments). */
fun sanitizeTrackIdForPath(raw: String): String = TRACK_ID_PATH_INVALID_RE.replace(raw, "")

/** MVT version prefix sanitized to `[a-zA-Z0-9._-]` with `_` (CloudSyncStore.swift:541, 552). */
fun sanitizeMvtVersion(raw: String): String = MVT_VERSION_INVALID_RE.replace(raw, "_")

data class TrackIdentity(
    val id: String,
    val date: String,
    val title: String,
)

/**
 * Mirrors `CloudSyncStore.inferTrackIdentity`:
 * - date: first `YYYY[-_]?MM[-_]?DD` match in the full file name, else the first
 *   point timestamp shifted by +8h and formatted in UTC, else today's date in [zone];
 * - title: `date` when `base` without dashes contains `date`, else `base`;
 * - id: [sanitizeTrackId] of the base name without extension.
 */
fun inferTrackIdentity(
    fileName: String,
    points: List<GpsPoint>,
    nowMillis: Long = System.currentTimeMillis(),
    zone: ZoneId = ZoneId.systemDefault(),
    fallbackNowSeconds: Long = nowMillis / 1000,
): TrackIdentity {
    val base = TRACK_EXTENSION_RE.replace(fileName, "")
    var date = ""
    val match = TRACK_FILENAME_DATE_RE.find(fileName)
    if (match != null) {
        date = "${match.groupValues[1]}-${match.groupValues[2]}-${match.groupValues[3]}"
    }
    if (date.isEmpty()) {
        val firstTs = points.firstOrNull()?.timestamp ?: 0L
        if (firstTs > 0L) {
            date =
                Instant
                    .ofEpochSecond(firstTs + 8L * 3600L)
                    .atOffset(ZoneOffset.UTC)
                    .toLocalDate()
                    .toString()
        }
    }
    if (date.isEmpty()) {
        date =
            Instant
                .ofEpochMilli(nowMillis)
                .atZone(zone)
                .toLocalDate()
                .toString()
    }
    val title = if (date.isNotEmpty() && base.contains(date.replace("-", ""))) date else base
    return TrackIdentity(sanitizeTrackId(base, fallbackNowSeconds), date, title)
}

// ---------------------------------------------------------------------------
// Byte helpers
// ---------------------------------------------------------------------------

object CloudBytes {
    fun readU32Le(
        bytes: ByteArray,
        offset: Int,
    ): Long =
        (bytes[offset].toLong() and 0xFFL) or
            ((bytes[offset + 1].toLong() and 0xFFL) shl 8) or
            ((bytes[offset + 2].toLong() and 0xFFL) shl 16) or
            ((bytes[offset + 3].toLong() and 0xFFL) shl 24)

    fun readI32Le(
        bytes: ByteArray,
        offset: Int,
    ): Int = readU32Le(bytes, offset).toInt()

    fun writeU32Le(
        out: ByteArrayOutputStream,
        value: Long,
    ) {
        out.write((value and 0xFFL).toInt())
        out.write(((value ushr 8) and 0xFFL).toInt())
        out.write(((value ushr 16) and 0xFFL).toInt())
        out.write(((value ushr 24) and 0xFFL).toInt())
    }
}

/** iOS `TrackCodec.isGpsl0`: first 5 bytes are ASCII "GPSL0". */
fun isGpsl0Bytes(bytes: ByteArray): Boolean =
    bytes.size >= 5 &&
        bytes[0] == 'G'.code.toByte() &&
        bytes[1] == 'P'.code.toByte() &&
        bytes[2] == 'S'.code.toByte() &&
        bytes[3] == 'L'.code.toByte() &&
        bytes[4] == '0'.code.toByte()

/** Pure Kotlin mirror of `RustEtlBridge.parseTrackTileHeaders` (RustEtlBridge.swift:542-558). */
object CloudTrackTiles {
    const val STRIDE = 16 + 512

    fun parseHeaders(trackTilesBin: ByteArray): List<RasterizedTileHeader> {
        if (trackTilesBin.size < 4) return emptyList()
        val countLong = CloudBytes.readU32Le(trackTilesBin, 0)
        if (countLong <= 0L) return emptyList()
        val needed = 4L + countLong * STRIDE.toLong()
        if (trackTilesBin.size.toLong() < needed) return emptyList()
        val count = countLong.toInt()
        val out = ArrayList<RasterizedTileHeader>(count)
        var off = 4
        repeat(count) {
            out.add(
                RasterizedTileHeader(
                    tileKey = CloudBytes.readU32Le(trackTilesBin, off),
                    pointCount = CloudBytes.readU32Le(trackTilesBin, off + 4),
                    firstTs = CloudBytes.readU32Le(trackTilesBin, off + 8),
                    lastTs = CloudBytes.readU32Le(trackTilesBin, off + 12),
                ),
            )
            off += STRIDE
        }
        return out
    }
}

/**
 * Fallback FGP1 header reader used when no native FogRendererHandle is wired:
 * version @4, tileCount @8, totalCells @12. Area is not in the header, so it is 0.0.
 */
fun parseFogHeaderStats(fogBytes: ByteArray): FogStats {
    if (fogBytes.size < 16) return FogStats()
    if (fogBytes[0] != 'F'.code.toByte() || fogBytes[1] != 'G'.code.toByte() ||
        fogBytes[2] != 'P'.code.toByte() || fogBytes[3] != '1'.code.toByte()
    ) {
        return FogStats()
    }
    return FogStats(
        version = CloudBytes.readU32Le(fogBytes, 4),
        tileCount = CloudBytes.readU32Le(fogBytes, 8),
        totalCells = CloudBytes.readU32Le(fogBytes, 12),
        exploredAreaKm2 = 0.0,
    )
}

// ---------------------------------------------------------------------------
// Web Mercator Z15 tile keys (RustEtlBridge.swift:640-660 / coord.rs:61-68)
// ---------------------------------------------------------------------------

object CloudTileMath {
    /**
     * 3x3 (radius 1) Z15 tile keys around a WGS-84 point, with X wrap-around,
     * no Y wrap-around, radius clamped to 0..4 and latitude clamped to Web Mercator bounds.
     */
    fun z15TileKeysAround(
        lat: Double,
        lon: Double,
        radiusTiles: Int = 1,
    ): LongArray {
        val clampedLat = lat.coerceIn(-85.05112878, 85.05112878)
        val n = 32768.0 // 1 shl 15
        val fx = ((lon + 180.0) / 360.0) * n
        val latRad = clampedLat * PI / 180.0
        val fy = (1.0 - ln(tan(latRad) + 1.0 / cos(latRad)) / PI) * 0.5 * n
        val cx = floor(fx).toInt().coerceIn(0, 32767)
        val cy = floor(fy).toInt().coerceIn(0, 32767)
        val r = radiusTiles.coerceIn(0, 4)
        val keys = ArrayList<Long>((2 * r + 1) * (2 * r + 1))
        for (dx in -r..r) {
            val tx = (cx + dx + 32768) and 0x7FFF
            for (dy in -r..r) {
                val ty = cy + dy
                if (ty < 0 || ty >= 32768) continue
                keys.add((tx.toLong() shl 16) or ty.toLong())
            }
        }
        return keys.toLongArray()
    }
}

// ---------------------------------------------------------------------------
// Multipart upload body (CloudSyncStore.swift:352-374)
// ---------------------------------------------------------------------------

object CloudMultipart {
    fun newBoundary(): String = "----TraceveilAndroid" + UUID.randomUUID().toString().replace("-", "")

    private fun writeField(
        out: ByteArrayOutputStream,
        boundary: String,
        name: String,
        filename: String?,
        contentType: String?,
        data: ByteArray,
    ) {
        out.write("--$boundary\r\n".toByteArray(Charsets.UTF_8))
        val disposition =
            buildString {
                append("Content-Disposition: form-data; name=\"").append(name).append('"')
                if (filename != null) append("; filename=\"").append(filename).append('"')
            }
        out.write(disposition.toByteArray(Charsets.UTF_8))
        out.write("\r\n".toByteArray(Charsets.UTF_8))
        if (contentType != null) {
            out.write("Content-Type: $contentType\r\n".toByteArray(Charsets.UTF_8))
        }
        out.write("\r\n".toByteArray(Charsets.UTF_8))
        out.write(data)
        out.write("\r\n".toByteArray(Charsets.UTF_8))
    }

    /**
     * Builds the `/api/tracks/upload` multipart/form-data body:
     * 1. `gpsl0` (filename `<id>.gpsl0`, Content-Type application/octet-stream)
     * 2. `meta` (no filename, **no Content-Type**)
     * 3. `fog` (optional, filename `global-fog.bin`, Content-Type application/octet-stream)
     * Callers pass `fog = null` when the merged pack is shorter than 16 bytes.
     */
    fun buildUploadBody(
        boundary: String,
        gpsl0: ByteArray,
        gpsl0Filename: String,
        metaJson: ByteArray,
        fog: ByteArray?,
    ): ByteArray {
        val out = ByteArrayOutputStream(gpsl0.size + metaJson.size + (fog?.size ?: 0) + 512)
        writeField(out, boundary, "gpsl0", gpsl0Filename, "application/octet-stream", gpsl0)
        writeField(out, boundary, "meta", null, null, metaJson)
        if (fog != null) writeField(out, boundary, "fog", "global-fog.bin", "application/octet-stream", fog)
        out.write("--$boundary--\r\n".toByteArray(Charsets.UTF_8))
        return out.toByteArray()
    }

    /**
     * Builds `/api/tracks/batch-upload`: every `gpsl0` blob in metadata order, then one
     * `meta` JSON and one optional `fog` part. Pair.first is the filename (`<id>.gpsl0`).
     */
    fun buildBatchUploadBody(
        boundary: String,
        gpsl0Files: List<Pair<String, ByteArray>>,
        metaJson: ByteArray,
        fog: ByteArray?,
    ): ByteArray {
        val size =
            gpsl0Files.sumOf { it.second.size } +
                metaJson.size +
                (fog?.size ?: 0) +
                512 +
                gpsl0Files.size * 160
        val out = ByteArrayOutputStream(size)
        for ((filename, data) in gpsl0Files) {
            writeField(out, boundary, "gpsl0", filename, "application/octet-stream", data)
        }
        writeField(out, boundary, "meta", null, null, metaJson)
        if (fog != null) writeField(out, boundary, "fog", "global-fog.bin", "application/octet-stream", fog)
        out.write("--$boundary--\r\n".toByteArray(Charsets.UTF_8))
        return out.toByteArray()
    }
}

// ---------------------------------------------------------------------------
// Request JSON for Rust `tv_classify_track_regions_json` (RustEtlBridge.swift:610-628)
// ---------------------------------------------------------------------------

private val CLOUD_VISITED_LIST_SERIALIZER = ListSerializer(CloudVisitedRegion.serializer())

/**
 * Builds the exact request body read by `traceveil-etl/src/bridge.rs:70-98`.
 * `metaFileData` is embedded verbatim (still needs to be a JSON object).
 */
fun buildClassifyTrackRegionsRequest(
    trackStartTime: Long,
    trackEndTime: Long,
    tileKeyToRid: Map<Long, Long>,
    metaFileData: ByteArray,
    existingVisited: List<CloudVisitedRegion>,
): ByteArray {
    val pairsJson =
        tileKeyToRid.entries.joinToString(prefix = "[", postfix = "]") { (key, rid) ->
            "[$key,$rid]"
        }
    val visitedJson = CloudJson.encodeToString(CLOUD_VISITED_LIST_SERIALIZER, existingVisited)
    val out = ByteArrayOutputStream(metaFileData.size + visitedJson.length + pairsJson.length + 128)
    out.write("{\"trackStartTime\":$trackStartTime,\"trackEndTime\":$trackEndTime,\"tileKeyToRid\":".toByteArray(Charsets.UTF_8))
    out.write(pairsJson.toByteArray(Charsets.UTF_8))
    out.write(",\"metaFile\":".toByteArray(Charsets.UTF_8))
    out.write(metaFileData)
    out.write(",\"existingVisited\":".toByteArray(Charsets.UTF_8))
    out.write(visitedJson.toByteArray(Charsets.UTF_8))
    out.write("}".toByteArray(Charsets.UTF_8))
    return out.toByteArray()
}

/** UTF-8 decoding lenient for HTTP error snippet logging (replaces malformed bytes). */
fun ByteArray.utf8Text(): String = String(this, Charsets.UTF_8)

// ---------------------------------------------------------------------------
// Exact client-side spatial verification (mirrors frontend/src/services/trackCache.ts)
// ---------------------------------------------------------------------------

/**
 * Verifies a candidate track against a point + radius query using point and segment distances.
 * Returns null if the track never comes within [radiusMeters].
 */
fun verifyPointSpatialMatch(
    queryLat: Double,
    queryLon: Double,
    radiusMeters: Double,
    candidate: SpatialQueryMatch,
    points: List<GpsPoint>,
): SpatialQueryMatch? {
    if (points.isEmpty()) return null
    var minDist = Double.POSITIVE_INFINITY
    var closestTs = candidate.firstTs
    var hitCount = 0L
    var firstHitTs = Long.MAX_VALUE
    var lastHitTs = 0L

    val degPadLat = (radiusMeters * 1.5) / 111_000.0
    val degPadLon = (radiusMeters * 1.5) / (111_000.0 * max(0.2, cos((queryLat * PI) / 180.0)))

    for (i in points.indices) {
        val p = points[i]
        val lat = p.latitude
        val lon = p.longitude

        if (abs(lat - queryLat) <= degPadLat * 4.0 && abs(lon - queryLon) <= degPadLon * 4.0) {
            val dPt = CoordTransform.haversineMeters(queryLat, queryLon, lat, lon)
            if (dPt < minDist) {
                minDist = dPt
                closestTs = p.timestamp
            }
            if (dPt <= radiusMeters) {
                hitCount++
                if (p.timestamp < firstHitTs) firstHitTs = p.timestamp
                if (p.timestamp > lastHitTs) lastHitTs = p.timestamp
            }
        }

        if (i > 0) {
            val prev = points[i - 1]
            val pLat = prev.latitude
            val pLon = prev.longitude
            val segMinLat = min(lat, pLat) - degPadLat
            val segMaxLat = max(lat, pLat) + degPadLat
            val segMinLon = min(lon, pLon) - degPadLon
            val segMaxLon = max(lon, pLon) + degPadLon

            if (queryLat in segMinLat..segMaxLat &&
                queryLon in segMinLon..segMaxLon &&
                CoordTransform.haversineMeters(pLat, pLon, lat, lon) <= 500.0
            ) {
                val dSeg = CoordTransform.pointToSegmentDistanceMeters(queryLat, queryLon, pLat, pLon, lat, lon)
                if (dSeg < minDist) {
                    minDist = dSeg
                    closestTs = (prev.timestamp + p.timestamp) / 2L
                }
            }
        }
    }

    if (minDist > radiusMeters) return null
    return SpatialQueryMatch(
        trackId = candidate.trackId,
        matchedPoints = max(1L, hitCount),
        firstTs = if (firstHitTs < Long.MAX_VALUE) firstHitTs else closestTs,
        lastTs = if (lastHitTs > 0L) lastHitTs else closestTs,
        minDistanceM = round(minDist * 10.0) / 10.0,
        closestTs = closestTs,
    )
}

/**
 * Verifies a candidate track against a WGS-84 bounding box. Returns null if no point lies inside.
 */
fun verifyBboxSpatialMatch(
    minLat: Double,
    minLon: Double,
    maxLat: Double,
    maxLon: Double,
    candidate: SpatialQueryMatch,
    points: List<GpsPoint>,
): SpatialQueryMatch? {
    val loLat = min(minLat, maxLat)
    val hiLat = max(minLat, maxLat)
    val loLon = min(minLon, maxLon)
    val hiLon = max(minLon, maxLon)
    var hits = 0L
    var firstHitTs = Long.MAX_VALUE
    var lastHitTs = 0L
    for (p in points) {
        val lat = p.latitude
        val lon = p.longitude
        if (lat in loLat..hiLat && lon in loLon..hiLon) {
            hits++
            if (p.timestamp < firstHitTs) firstHitTs = p.timestamp
            if (p.timestamp > lastHitTs) lastHitTs = p.timestamp
        }
    }
    if (hits == 0L) return null
    return SpatialQueryMatch(
        trackId = candidate.trackId,
        matchedPoints = hits,
        firstTs = firstHitTs,
        lastTs = lastHitTs,
    )
}

// ---------------------------------------------------------------------------
// Full fog & visited-regions rebuild helpers (mirrors frontend clientEtl.ts)
// ---------------------------------------------------------------------------

/** One track entry decoded from `GET /api/tracks/all-gpsl0`. */
data class AllGpsl0BundleEntry(
    val trackId: String,
    val gpsl0Bytes: ByteArray,
)

/**
 * Decodes the binary bundle returned by `GET /api/tracks/all-gpsl0`:
 * `[count: u32 LE]` followed by `count` entries of `[idLen: u16 LE][id UTF-8][dataLen: u32 LE][blob]`.
 */
fun parseAllGpsl0Bundle(bytes: ByteArray): List<AllGpsl0BundleEntry> {
    if (bytes.size < 4) throw CloudSyncError.InvalidResponse
    val countLong = CloudBytes.readU32Le(bytes, 0)
    if (countLong > 100_000L) throw CloudSyncError.InvalidResponse
    val count = countLong.toInt()
    val out = ArrayList<AllGpsl0BundleEntry>(count)
    var off = 4
    repeat(count) {
        if (off + 2 > bytes.size) throw CloudSyncError.InvalidResponse
        val idLen = (bytes[off].toInt() and 0xFF) or ((bytes[off + 1].toInt() and 0xFF) shl 8)
        off += 2
        if (off + idLen + 4 > bytes.size) throw CloudSyncError.InvalidResponse
        val trackId = String(bytes, off, idLen, Charsets.UTF_8)
        off += idLen
        val dataLenLong = CloudBytes.readU32Le(bytes, off)
        off += 4
        if (dataLenLong > bytes.size.toLong() - off.toLong()) throw CloudSyncError.InvalidResponse
        val dataLen = dataLenLong.toInt()
        val blob = bytes.copyOfRange(off, off + dataLen)
        off += dataLen
        out.add(AllGpsl0BundleEntry(trackId, blob))
    }
    return out
}

/** Input item for `tv_rebuild_visited_regions_json` request construction. */
data class RebuildTrackPayload(
    val trackId: String,
    val date: String,
    val tiles: List<RasterizedTileHeader>,
)

/** Builds the request JSON bytes for Rust `tv_rebuild_visited_regions_json`, embedding [metaFileData] verbatim. */
fun buildRebuildVisitedRegionsRequest(
    tracks: List<RebuildTrackPayload>,
    tileKeyToRid: Map<Long, Long>,
    metaFileData: ByteArray,
): ByteArray {
    val sb = StringBuilder(tracks.size * 96 + tileKeyToRid.size * 20 + 64)
    sb.append("{\"tracks\":[")
    tracks.forEachIndexed { idx, item ->
        if (idx > 0) sb.append(',')
        sb.append("{\"trackId\":")
        sb.append(Json.encodeToString(JsonPrimitive.serializer(), JsonPrimitive(item.trackId)))
        sb.append(",\"date\":")
        sb.append(Json.encodeToString(JsonPrimitive.serializer(), JsonPrimitive(item.date)))
        sb.append(",\"tiles\":[")
        item.tiles.forEachIndexed { tIdx, t ->
            if (tIdx > 0) sb.append(',')
            sb
                .append("{\"tileKey\":")
                .append(t.tileKey)
                .append(",\"pointCount\":")
                .append(t.pointCount)
                .append(",\"firstTs\":")
                .append(t.firstTs)
                .append(",\"lastTs\":")
                .append(t.lastTs)
                .append('}')
        }
        sb.append("]}")
    }
    sb.append("],\"tileKeyToRid\":[")
    var firstPair = true
    for ((key, rid) in tileKeyToRid) {
        if (!firstPair) sb.append(',')
        firstPair = false
        sb
            .append('[')
            .append(key)
            .append(',')
            .append(rid)
            .append(']')
    }
    sb.append("],\"metaFile\":")
    val head = sb.toString().toByteArray(Charsets.UTF_8)
    val tail = "}".toByteArray(Charsets.UTF_8)
    val out = ByteArrayOutputStream(head.size + metaFileData.size + tail.size)
    out.write(head)
    out.write(metaFileData)
    out.write(tail)
    return out.toByteArray()
}
