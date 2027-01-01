package moe.mgt.traceveil.core.cloud

import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.jsonObject
import moe.mgt.traceveil.core.cloud.CloudBytes.writeU32Le
import moe.mgt.traceveil.core.track.GpsPoint
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.security.SecureRandom
import java.time.ZoneId
import java.time.ZoneOffset

class CloudPureTest {
    // -----------------------------------------------------------------------
    // normalizeBaseUrl
    // -----------------------------------------------------------------------

    @Test
    fun normalizeBaseUrl_matchesIosUnitTests() {
        assertEquals("https://example.com", normalizeBaseUrl("example.com/"))
        assertEquals("https://track.example.com", normalizeBaseUrl("https://track.example.com///"))
        assertEquals("http://127.0.0.1:8787", normalizeBaseUrl("http://127.0.0.1:8787/"))
        assertNull(normalizeBaseUrl("   "))
        assertNull(normalizeBaseUrl(null))
    }

    @Test
    fun normalizeBaseUrl_dropsQueryFragmentKeepsPathPrefix() {
        assertEquals("https://host.example/base/path", normalizeBaseUrl("https://host.example/base/path/?q=1#frag"))
        assertEquals("https://host.example/prefix", normalizeBaseUrl("  host.example/prefix/  "))
        assertEquals("http://localhost:3000", normalizeBaseUrl("http://localhost:3000"))
        assertNull(normalizeBaseUrl("ftp://example.com"))
        assertNull(normalizeBaseUrl("https://"))
        assertNull(normalizeBaseUrl("https:///path"))
    }

    // -----------------------------------------------------------------------
    // PKCE / Base64URL / JWT / form
    // -----------------------------------------------------------------------

    @Test
    fun pkcePair_hasExpectedShapeAndS256Challenge() {
        val pair = generatePkcePair(SecureRandom())
        // 48 random bytes -> 64 base64url characters, no padding
        assertEquals(64, pair.verifier.length)
        assertTrue(pair.verifier.all { it.isLetterOrDigit() || it == '-' || it == '_' })
        val expected = base64Url(sha256(pair.verifier.toByteArray(Charsets.UTF_8)))
        assertEquals(expected, pair.challenge)
        val first = pair.challenge.first()
        assertTrue(first in 'a'..'z' || first in 'A'..'Z' || first in '0'..'9')
        assertFalse(pair.challenge.contains('='))
    }

    @Test
    fun pkcePair_distinctAcrossCalls() {
        val a = generatePkcePair()
        val b = generatePkcePair()
        assertTrue(a.verifier != b.verifier)
        assertEquals(64, a.verifier.length)
        assertEquals(64, b.verifier.length)
    }

    @Test
    fun base64Url_roundTripAndNoPadding() {
        val bytes = ByteArray(48) { (it * 7 + 3).toByte() }
        val encoded = base64Url(bytes)
        assertFalse(encoded.contains('='))
        assertFalse(encoded.contains('+'))
        assertFalse(encoded.contains('/'))
        assertArrayEquals(bytes, base64UrlDecode(encoded))
        // Known RFC 7636 example verifier/challenge
        val verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
        assertEquals("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM", base64Url(sha256(verifier.toByteArray(Charsets.UTF_8))))
    }

    @Test
    @Suppress("ktlint:standard:max-line-length")
    fun jwtPayload_decodeAndClaims() {
        val header = base64Url("{\"alg\":\"RS256\",\"typ\":\"JWT\"}".toByteArray())
        val payloadJson = "{\"sub\":\"user-123\",\"email\":\"a@example.com\",\"exp\":1893456000,\"iss\":\"https://team.cloudflareaccess.com\"}"
        val payload = base64Url(payloadJson.toByteArray())
        val token = "$header.$payload.signature"
        val decoded = decodeJwtPayload(token)
        assertNotNull(decoded)
        assertEquals("user-123", jwtString(decoded, "sub"))
        assertEquals("a@example.com", jwtString(decoded, "email"))
        assertEquals(1893456000L, jwtLong(decoded, "exp"))
        assertEquals("https://team.cloudflareaccess.com", jwtString(decoded, "iss"))
        assertNull(jwtString(decoded, "missing"))
        assertNull(jwtLong(decoded, "email")) // not a number
        assertNull(decodeJwtPayload("only-two.parts"))
        assertNull(decodeJwtPayload("a.!!!notbase64!!!.c"))
        assertNull(decodeJwtPayload("a.${base64Url("not json".toByteArray())}.c"))
    }

    @Test
    fun encodeForm_percentEncodesUnreservedOnly() {
        val encoded =
            encodeForm(
                listOf(
                    "grant_type" to "authorization_code",
                    "redirect_uri" to "http://localhost:8400/callback",
                    "resource" to "https://host.example/base",
                    "code_verifier" to "abc-._~XYZ",
                    "scope" to "a b+c",
                ),
            )
        assertEquals(
            "grant_type=authorization_code" +
                "&redirect_uri=http%3A%2F%2Flocalhost%3A8400%2Fcallback" +
                "&resource=https%3A%2F%2Fhost.example%2Fbase" +
                "&code_verifier=abc-._~XYZ" +
                "&scope=a%20b%2Bc",
            encoded,
        )
    }

    @Test
    fun buildCredentials_expiryAndIdentityPrecedence() {
        val header = base64Url("{\"alg\":\"RS256\"}".toByteArray())
        val payload = base64Url("{\"exp\":2000,\"email\":\"jwt@example.com\",\"sub\":\"jwt-sub\"}".toByteArray())
        val token = "$header.$payload.sig"

        val withJwtExp =
            buildCloudCredentials(
                baseUrl = "https://host.example",
                resource = "https://host.example",
                issuer = "https://team.cloudflareaccess.com",
                clientId = "cid",
                clientSecret = null,
                authorizationEndpoint = "https://team.cloudflareaccess.com/cdn-cgi/access/oauth/authorize",
                tokenEndpoint = "https://team.cloudflareaccess.com/cdn-cgi/access/oauth/token",
                registrationEndpoint = "https://team.cloudflareaccess.com/cdn-cgi/access/oauth/register",
                revocationEndpoint = "https://team.cloudflareaccess.com/cdn-cgi/access/oauth/revoke",
                redirectUri = "http://localhost:8400/callback",
                accessToken = token,
                refreshToken = "rt",
                expiresIn = 3600,
                identityEmail = null,
                identitySub = null,
                nowSec = 1000L,
            )
        assertEquals(2000L, withJwtExp.expiresAt) // JWT exp wins over expires_in
        assertEquals("jwt@example.com", withJwtExp.email)
        assertEquals("jwt-sub", withJwtExp.sub)
        assertEquals(1000L, withJwtExp.updatedAt)

        val identityWins =
            buildCloudCredentials(
                baseUrl = "https://host.example",
                resource = "https://host.example",
                issuer = null,
                clientId = "cid",
                clientSecret = "secret",
                authorizationEndpoint = "a",
                tokenEndpoint = "t",
                registrationEndpoint = null,
                revocationEndpoint = null,
                redirectUri = "http://localhost:8400/callback",
                accessToken = token,
                refreshToken = null,
                expiresIn = null,
                identityEmail = "idp@example.com",
                identitySub = "idp-sub",
                nowSec = 1000L,
            )
        assertEquals("idp@example.com", identityWins.email)
        assertEquals("idp-sub", identityWins.sub)
        assertEquals("secret", identityWins.clientSecret)

        val ttlFallback =
            buildCloudCredentials(
                baseUrl = "https://host.example",
                resource = "https://host.example",
                issuer = null,
                clientId = "cid",
                clientSecret = null,
                authorizationEndpoint = "a",
                tokenEndpoint = "t",
                registrationEndpoint = null,
                revocationEndpoint = null,
                redirectUri = "r",
                accessToken = "not-a-jwt",
                refreshToken = null,
                expiresIn = null,
                identityEmail = null,
                identitySub = null,
                nowSec = 1000L,
            )
        assertEquals(1900L, ttlFallback.expiresAt) // now + 900 default
        assertNull(ttlFallback.email)

        val expiresInWins =
            buildCloudCredentials(
                baseUrl = "https://host.example",
                resource = "https://host.example",
                issuer = null,
                clientId = "cid",
                clientSecret = null,
                authorizationEndpoint = "a",
                tokenEndpoint = "t",
                registrationEndpoint = null,
                revocationEndpoint = null,
                redirectUri = "r",
                accessToken = "not-a-jwt",
                refreshToken = null,
                expiresIn = 3600,
                identityEmail = null,
                identitySub = null,
                nowSec = 1000L,
            )
        assertEquals(4600L, expiresInWins.expiresAt)
    }

    // -----------------------------------------------------------------------
    // Track identity / sanitization
    // -----------------------------------------------------------------------

    @Test
    fun sanitizeTrackId_matchesIosRules() {
        // base "我的轨迹_2025-05-03" -> "-_2025-05-03" -> trim '-' -> "_2025-05-03"
        assertEquals("_2025-05-03", sanitizeTrackId("我的轨迹_2025-05-03.gpz"))
        // "2025-05-03_Shanghai Loop.GPZ" -> lower -> "2025-05-03_shanghai loop" -> invalid run to "-"
        assertEquals("2025-05-03_shanghai-loop", sanitizeTrackId("2025-05-03_Shanghai Loop.GPZ"))
        // only a trailing extension is stripped; the interior "." is replaced by "-"
        assertEquals("track-gpz-name", sanitizeTrackId("Track.GPZ-name.gpx"))
        assertEquals("track-1700000000", sanitizeTrackId("中文文件名.gpz", fallbackNowSeconds = 1700000000L))
        assertEquals("abc_123", sanitizeTrackId("ABC_123"))
        assertEquals("track-42", sanitizeTrackId("---", fallbackNowSeconds = 42L))
    }

    @Test
    fun sanitizePathAndMvtHelpers() {
        assertEquals("track-1_a.b", sanitizeTrackIdForPath("track-1_a.b/"))
        assertEquals("..track-1_a.b", sanitizeTrackIdForPath("../track-1_a.b/"))
        assertEquals("v1_2_3", sanitizeMvtVersion("v1/2:3"))
        assertEquals("___", sanitizeMvtVersion("///"))
    }

    @Test
    fun inferTrackIdentity_dateFromFileName() {
        val pts = listOf(GpsPoint(1746259200L, 312304000, 1214737000, 150))
        val id = inferTrackIdentity("Ride-2025-05-03.gpz", pts, nowMillis = 1800000000000L, zone = ZoneOffset.UTC)
        assertEquals("ride-2025-05-03", id.id)
        assertEquals("2025-05-03", id.date)
        assertEquals("Ride-2025-05-03", id.title) // base lacks "20250503"
    }

    @Test
    fun inferTrackIdentity_titleUsesDateWhenBaseContainsCompactDate() {
        val id = inferTrackIdentity("20250503_ride.gpz", emptyList(), nowMillis = 1800000000000L, zone = ZoneOffset.UTC)
        assertEquals("20250503_ride", id.id)
        assertEquals("2025-05-03", id.date)
        assertEquals("2025-05-03", id.title)
    }

    @Test
    fun inferTrackIdentity_timestampFallbackUsesFixedUtcPlus8() {
        // 2025-05-03T20:00:00Z + 8h = 2025-05-04T04:00:00Z -> date 2025-05-04 regardless of device zone.
        val ts = 1746302400L
        val pts = listOf(GpsPoint(ts, 312304000, 1214737000, 150))
        val id = inferTrackIdentity("ride.gpz", pts, nowMillis = 1800000000000L, zone = ZoneId.of("America/Los_Angeles"))
        assertEquals("ride", id.id)
        assertEquals("2025-05-04", id.date)
        assertEquals("ride", id.title)
    }

    @Test
    fun inferTrackIdentity_usesNowWhenNoDateOrPointTimestamp() {
        val now = 1746288000000L // 2025-05-03T08:00:00Z? computed by Instant in test below
        val expected =
            java.time.Instant
                .ofEpochMilli(now)
                .atZone(ZoneId.of("Asia/Shanghai"))
                .toLocalDate()
                .toString()
        val id = inferTrackIdentity("track.gpz", listOf(GpsPoint(0L, 0, 0, 0)), nowMillis = now, zone = ZoneId.of("Asia/Shanghai"))
        assertEquals(expected, id.date)
        assertEquals("track", id.title)
    }

    // -----------------------------------------------------------------------
    // JSON models
    // -----------------------------------------------------------------------

    private fun sampleRegion(parentRid: Int? = null) =
        CloudVisitedRegion(
            rid = 123,
            level = 3,
            parentRid = parentRid,
            country = "CN",
            nameZh = "浦东新区",
            nameEn = "Pudong",
            directChildCount = 0,
            leafChildCount = 0,
            litDirectChildren = 0,
            litLeafChildren = 0,
            areaKm2 = 1210.4,
            exploredCells = 100,
            exploredAreaKm2 = 0.026,
            visitDays = 2,
            trackCount = 1,
            heat = 0.35,
            firstTs = 1746259200,
            lastTs = 1746262800,
            bbox = listOf(121.4, 31.0, 121.9, 31.4),
        )

    @Test
    fun cloudVisitedRegion_encodesExplicitNullParentRid() {
        val json = CloudJson.encodeToString(CloudVisitedRegion.serializer(), sampleRegion(null))
        val obj =
            kotlinx.serialization.json.Json
                .parseToJsonElement(json)
                .jsonObject
        assertTrue("parentRid key must be present explicitly", obj.containsKey("parentRid"))
        assertEquals(JsonNull, obj["parentRid"])
        assertFalse(json.contains("\"parentRid\":123"))
        // number-typed parent is preserved
        val withParent = CloudJson.encodeToString(CloudVisitedRegion.serializer(), sampleRegion(7))
        assertTrue(withParent.contains("\"parentRid\":7"))
        // round trip
        val decoded = CloudJson.decodeFromString(CloudVisitedRegion.serializer(), json)
        assertEquals(sampleRegion(null), decoded)
        assertEquals("浦东新区", decoded.displayName)
        assertEquals("区/县", decoded.levelLabel)
    }

    @Test
    fun cloudVisitedRegion_decodeToleratesMissingParentRid() {
        val json =
            CloudJson
                .encodeToString(CloudVisitedRegion.serializer(), sampleRegion(null))
                .replace("\"parentRid\":null,", "")
        assertFalse(json.contains("parentRid"))
        val decoded = CloudJson.decodeFromString(CloudVisitedRegion.serializer(), json)
        assertNull(decoded.parentRid)
    }

    @Test
    fun uploadMetaBody_omitsOptionalNullFieldsAndKeepsRegionsWithNullParent() {
        val track =
            CloudTrackMetadata(
                id = "t1",
                date = "2025-05-03",
                title = "Ride",
                sourceFile = "Ride.gpz",
                pointCount = 3,
                distanceM = 10.5,
                durationS = 20,
                elevGainM = 1.5,
                minEle = 5.0,
                maxEle = 9.0,
                startTime = 100,
                endTime = 120,
                minLat = 31.0,
                maxLat = 31.1,
                minLon = 121.0,
                maxLon = 121.2,
                r2Key = "d1://track_blobs/t1",
                overviewCoords = listOf(listOf(listOf(121.0, 31.0), listOf(121.2, 31.1))),
                createdAt = 120,
            )
        val plain =
            CloudJson.encodeToString(
                UploadTrackMetaBody.serializer(),
                UploadTrackMetaBody(track = track, tiles = listOf(listOf(1L, 2L, 3L, 4L))),
            )
        assertTrue(plain.contains("\"tiles\":[[1,2,3,4]]"))
        assertFalse(plain.contains("trackRegions"))
        assertFalse(plain.contains("visitedRegions"))
        assertTrue(plain.contains("\"source_file\":\"Ride.gpz\""))
        assertTrue(plain.contains("\"overview_coords\":[[[121.0,31.0],[121.2,31.1]]]"))

        val withRegions =
            CloudJson.encodeToString(
                UploadTrackMetaBody.serializer(),
                UploadTrackMetaBody(
                    track = track,
                    tiles = emptyList(),
                    trackRegions = listOf(listOf(123L, 4L, 100L, 120L)),
                    visitedRegions = listOf(sampleRegion(null)),
                ),
            )
        assertTrue(withRegions.contains("\"trackRegions\":[[123,4,100,120]]"))
        assertTrue(withRegions.contains("\"visitedRegions\":["))
        assertTrue(withRegions.contains("\"parentRid\":null"))
    }

    @Test
    fun bootstrapAndTrackJson_decodeFromWorkerShape() {
        val json =
            """
            {
              "stats": {"trackCount":1,"totalPoints":120,"totalDistanceM":1234.0,"totalDurationS":240,
                        "totalElevGainM":15.0,"firstDate":"2025-05-03","lastDate":"2025-05-03",
                        "visitedTilesZ15":7,"exploredCellsZ21":300,"exploredAreaKm2":0.078},
              "tracks": [{
                "id":"t1","date":"2025-05-03","title":"Ride","source_file":"Ride.gpz",
                "point_count":120,"distance_m":1234.0,"duration_s":240,"elev_gain_m":15.0,
                "min_ele":5.0,"max_ele":20.0,"start_time":100,"end_time":340,
                "min_lat":31.0,"max_lat":31.1,"min_lon":121.0,"max_lon":121.2,
                "r2_key":"d1://track_blobs/t1",
                "overview_coords":[[[121.0,31.0],[121.2,31.1]]],"created_at":340
              }],
              "regions": [{
                "rid":123,"level":3,"parentRid":null,"country":"CN","nameZh":"浦东新区","nameEn":"Pudong",
                "directChildCount":0,"leafChildCount":0,"litDirectChildren":0,"litLeafChildren":0,
                "areaKm2":1210.4,"exploredCells":100,"exploredAreaKm2":0.026,"visitDays":2,
                "trackCount":1,"heat":0.35,"firstTs":100,"lastTs":340,"bbox":[121.4,31.0,121.9,31.4]
              }],
              "unknown_top_level": true
            }
            """.trimIndent()
        val parsed = CloudJson.decodeFromString(CloudBootstrapResponse.serializer(), json)
        assertEquals(1, parsed.stats.trackCount)
        assertEquals(
            120L,
            parsed.tracks
                .first()
                .pointCount
                .toLong(),
        )
        assertEquals("Ride.gpz", parsed.tracks.first().sourceFile)
        assertEquals("d1://track_blobs/t1", parsed.tracks.first().r2Key)
        assertEquals(340L, parsed.tracks.first().createdAt)
        assertNull(parsed.regions.first().parentRid)
        assertEquals(listOf(121.4, 31.0, 121.9, 31.4), parsed.regions.first().bbox)

        val noDates =
            CloudBootstrapStats(
                trackCount = 0,
                totalPoints = 0,
                totalDistanceM = 0.0,
                totalDurationS = 0,
                totalElevGainM = 0.0,
                firstDate = null,
                lastDate = null,
                visitedTilesZ15 = 0,
                exploredCellsZ21 = 0,
                exploredAreaKm2 = 0.0,
            )
        val noDatesJson = CloudJson.encodeToString(CloudBootstrapStats.serializer(), noDates)
        assertFalse(noDatesJson.contains("firstDate"))
        val decodedStats =
            CloudJson
                .decodeFromString(
                    CloudBootstrapStats.serializer(),
                    """{"trackCount":0,"totalPoints":0,"totalDistanceM":0,"totalDurationS":0,"totalElevGainM":0,"firstDate":null,"lastDate":null,"visitedTilesZ15":0,"exploredCellsZ21":0,"exploredAreaKm2":0}""",
                )
        assertNull(decodedStats.firstDate)
    }

    @Test
    @Suppress("ktlint:standard:max-line-length")
    fun spatialMatch_ignoresUnknownFieldsAndOrdersAsServerSends() {
        val json = """{"matches":[{"trackId":"a","matchedPoints":4,"firstTs":20,"lastTs":30,"minDistanceM":12.5,"closestTs":25},{"trackId":"b","matchedPoints":2,"firstTs":10,"lastTs":15}]}"""
        val parsed = CloudJson.decodeFromString(SpatialQueryResponse.serializer(), json)
        assertEquals(listOf("a", "b"), parsed.matches.map { it.trackId })
        assertEquals(4L, parsed.matches[0].matchedPoints)
        val req = CloudJson.encodeToString(SpatialQueryRequest.serializer(), SpatialQueryRequest(listOf(1L, 200L)))
        assertEquals("{\"tileKeys\":[1,200]}", req)
    }

    @Test
    @Suppress("ktlint:standard:max-line-length")
    fun rustDtos_decode() {
        val summaryJson = """{"pointCount":3,"distanceM":10.5,"durationS":10,"elevGainM":1.0,"minEle":5.0,"maxEle":9.0,"startTime":100,"endTime":110,"minLat":31.0,"maxLat":31.1,"minLon":121.0,"maxLon":121.2,"overviewCoords":[[[121.0,31.0],[121.2,31.1]]]}"""
        val summary = CloudJson.decodeFromString(RustTrackSummary.serializer(), summaryJson)
        assertEquals(3, summary.pointCount)
        assertEquals(10.5, summary.distanceM, 0.0)
        assertEquals(10L, summary.durationS)
        assertEquals(1, summary.overviewCoords.size)

        val fog =
            CloudJson.decodeFromString(FogStats.serializer(), """{"version":1,"tileCount":7,"totalCells":300,"exploredAreaKm2":0.078}""")
        assertEquals(1L, fog.version)
        assertEquals(7L, fog.tileCount)
        assertEquals(300L, fog.totalCells)
        assertEquals(0.078, fog.exploredAreaKm2, 0.0)

        val classification =
            CloudJson.decodeFromString(
                TrackRegionClassificationResult.serializer(),
                """{"trackRegions":[[123,4,100,120]],"visitedRegions":[{"rid":123,"level":3,"parentRid":null,"country":"CN","nameZh":"浦东新区","nameEn":"Pudong","directChildCount":0,"leafChildCount":0,"litDirectChildren":0,"litLeafChildren":0,"areaKm2":1210.4,"exploredCells":100,"exploredAreaKm2":0.026,"visitDays":2,"trackCount":1,"heat":0.35,"firstTs":100,"lastTs":340,"bbox":[121.4,31.0,121.9,31.4]}]}""",
            )
        assertEquals(listOf(123L, 4L, 100L, 120L), classification.trackRegions.first())
        assertEquals(123, classification.visitedRegions.first().rid)
        assertNull(classification.visitedRegions.first().parentRid)

        val version =
            CloudJson.decodeFromString(RegionTileVersionResponse.serializer(), """{"version":"abc123","uploaded":"2025-05-03T00:00:00Z"}""")
        assertEquals("abc123", version.version)
        // RegionTileVersionResponse ignores uploaded if absent / unknown
        assertEquals("v1", CloudJson.decodeFromString(RegionTileVersionResponse.serializer(), """{"version":"v1","extra":1}""").version)
    }

    @Test
    @Suppress("ktlint:standard:max-line-length")
    fun uploadResponse_decodeWithAndWithoutTrack() {
        val trackJson = """{"id":"t1","date":"2025-05-03","title":"Ride","source_file":"Ride.gpz","point_count":3,"distance_m":10.5,"duration_s":20,"elev_gain_m":1.5,"min_ele":5.0,"max_ele":9.0,"start_time":100,"end_time":120,"min_lat":31.0,"max_lat":31.1,"min_lon":121.0,"max_lon":121.2,"r2_key":"d1://track_blobs/t1","overview_coords":[],"created_at":120}"""
        val ok = CloudJson.decodeFromString(UploadTrackResponse.serializer(), """{"ok":true,"track":$trackJson}""")
        assertEquals(true, ok.ok)
        assertEquals("t1", ok.track?.id)
        val err = CloudJson.decodeFromString(UploadTrackResponse.serializer(), """{"error":"Missing pre-encoded 'gpsl0' binary field"}""")
        assertNull(err.track)
        assertEquals("Missing pre-encoded 'gpsl0' binary field", err.error)
    }

    @Test
    fun authDtos_decode() {
        val pr =
            CloudJson.decodeFromString(
                ProtectedResourceMetadata.serializer(),
                """{"resource":"https://host.example/api","team_domain":"team.cloudflareaccess.com","authorization_servers":["https://team.cloudflareaccess.com/"],"extra":1}""",
            )
        assertEquals("https://team.cloudflareaccess.com/", pr.authorizationServers?.first())
        assertEquals("team.cloudflareaccess.com", pr.teamDomain)
        val asMeta =
            CloudJson.decodeFromString(
                OAuthAsMetadata.serializer(),
                """{"issuer":"https://team.cloudflareaccess.com","authorization_endpoint":"https://team.cloudflareaccess.com/cdn-cgi/access/oauth/authorize","token_endpoint":"https://team.cloudflareaccess.com/cdn-cgi/access/oauth/token","registration_endpoint":"https://team.cloudflareaccess.com/cdn-cgi/access/oauth/register","revocation_endpoint":"https://team.cloudflareaccess.com/cdn-cgi/access/oauth/revoke"}""",
            )
        assertEquals("https://team.cloudflareaccess.com/cdn-cgi/access/oauth/token", asMeta.tokenEndpoint)
        val token =
            CloudJson.decodeFromString(
                TokenEndpointResponse.serializer(),
                """{"access_token":"at","refresh_token":"rt","expires_in":3600,"token_type":"Bearer","scope":"x"}""",
            )
        assertEquals("at", token.accessToken)
        assertEquals(3600, token.expiresIn)
        assertNull(token.error)
        val me =
            CloudJson.decodeFromString(
                AgentMeResponse.serializer(),
                """{"local_dev":true,"email":"local@dev","user":{"email":"u@example.com","sub":"u1"}}""",
            )
        assertEquals(true, me.localDev)
        assertEquals("u@example.com", me.user?.email)
    }

    // -----------------------------------------------------------------------
    // Binary helpers / tile math / request builder
    // -----------------------------------------------------------------------

    @Test
    fun trackTiles_parseHeadersAndRejectTruncated() {
        val out = ByteArrayOutputStream()
        writeU32Le(out, 2) // count
        repeat(2) { idx ->
            writeU32Le(out, if (idx == 0) 0x1F123456L else 0x00010002L) // tileKey (u32, high bit not set)
            writeU32Le(out, (idx + 3).toLong()) // pointCount
            writeU32Le(out, 100L + idx) // firstTs
            writeU32Le(out, 200L + idx) // lastTs
            out.write(ByteArray(512))
        }
        val parsed = CloudTrackTiles.parseHeaders(out.toByteArray())
        assertEquals(2, parsed.size)
        assertEquals(0x1F123456L, parsed[0].tileKey)
        assertEquals(0x1F12, parsed[0].tx)
        assertEquals(0x3456, parsed[0].ty)
        assertEquals(3L, parsed[0].pointCount)
        assertEquals(100L, parsed[0].firstTs)
        assertEquals(200L, parsed[0].lastTs)
        assertEquals(listOf(0x1F123456L, 3L, 100L, 200L), parsed[0].compactTuple())

        // high-bit u32 keys remain positive Longs
        val high =
            ByteArrayOutputStream()
                .also { b ->
                    writeU32Le(b, 1)
                    writeU32Le(b, 0xF0000001L)
                    writeU32Le(b, 1)
                    writeU32Le(b, 0)
                    writeU32Le(b, 0)
                    b.write(ByteArray(512))
                }.toByteArray()
        assertEquals(0xF0000001L, CloudTrackTiles.parseHeaders(high).first().tileKey)

        assertTrue(CloudTrackTiles.parseHeaders(ByteArray(0)).isEmpty())
        assertTrue(CloudTrackTiles.parseHeaders(ByteArray(4)).isEmpty()) // count 0
        assertTrue(CloudTrackTiles.parseHeaders(out.toByteArray().copyOf(100)).isEmpty()) // truncated
        assertTrue(CloudTrackTiles.parseHeaders(byteArrayOf(0, 0, 0, 0)).isEmpty())
    }

    @Test
    fun fogHeaderStats_parseAndFallback() {
        val header =
            ByteArrayOutputStream()
                .apply {
                    write("FGP1".toByteArray())
                    writeU32Le(this, 1)
                    writeU32Le(this, 7)
                    writeU32Le(this, 300)
                }.toByteArray()
        val stats = parseFogHeaderStats(header)
        assertEquals(1L, stats.version)
        assertEquals(7L, stats.tileCount)
        assertEquals(300L, stats.totalCells)
        assertEquals(0.0, stats.exploredAreaKm2, 0.0)
        assertEquals(FogStats(), parseFogHeaderStats(ByteArray(0)))
        assertEquals(FogStats(), parseFogHeaderStats(ByteArray(16)))
    }

    @Test
    fun z15TileKeysAround_matchesIosFormula() {
        val keys = CloudTileMath.z15TileKeysAround(31.2304, 121.4737, 1).toList()
        assertEquals(
            listOf(1798255692L, 1798255693L, 1798255694L, 1798321228L, 1798321229L, 1798321230L, 1798386764L, 1798386765L, 1798386766L),
            keys,
        )
        // radius clamp 0..4
        assertEquals(1, CloudTileMath.z15TileKeysAround(31.2304, 121.4737, 0).size)
        assertEquals(81, CloudTileMath.z15TileKeysAround(31.2304, 121.4737, 99).size)
        // X wraps around the antimeridian (cx = 32767 -> tx in {32766, 32767, 0})
        val wrapped = CloudTileMath.z15TileKeysAround(0.0, 179.9999999, 1).toList()
        assertEquals(9, wrapped.size)
        assertEquals(setOf(32766L, 32767L, 0L), wrapped.map { it ushr 16 }.toSet())
        // Y does not wrap: north pole clamps cy=0 -> only dy 0..1 survive for radius 1 => 3*2 = 6 keys
        val north = CloudTileMath.z15TileKeysAround(90.0, 0.0, 1).toList()
        assertEquals(6, north.size)
        assertTrue(north.all { (it and 0xFFFFL) in 0L..1L })
    }

    @Test
    fun multipartBody_matchesIosFieldOrderAndHeaders() {
        val gpsl0 = byteArrayOf(1, 2, 3)
        val meta = "{\"a\":1}".toByteArray()
        val body = CloudMultipart.buildUploadBody("BOUND", gpsl0, "t1.gpsl0", meta, null)
        val expected =
            (
                "--BOUND\r\n" +
                    "Content-Disposition: form-data; name=\"gpsl0\"; filename=\"t1.gpsl0\"\r\n" +
                    "Content-Type: application/octet-stream\r\n" +
                    "\r\n" +
                    "\u0001\u0002\u0003\r\n" +
                    "--BOUND\r\n" +
                    "Content-Disposition: form-data; name=\"meta\"\r\n" +
                    "\r\n" +
                    "{\"a\":1}\r\n" +
                    "--BOUND--\r\n"
            ).toByteArray(Charsets.ISO_8859_1)
        assertArrayEquals(expected, body)

        val fog = ByteArray(16) { 0x46 }
        val withFog = CloudMultipart.buildUploadBody("B2", gpsl0, "id.gpsl0", meta, fog)
        val text = String(withFog, Charsets.ISO_8859_1)
        assertTrue(
            text
                .contains(
                    "name=\"gpsl0\"; filename=\"id.gpsl0\"\r\nContent-Type: application/octet-stream\r\n\r\n\u0001\u0002\u0003\r\n--B2\r\nContent-Disposition: form-data; name=\"meta\"\r\n\r\n{\"a\":1}\r\n--B2\r\n",
                ),
        )
        assertTrue(
            text
                .contains(
                    "Content-Disposition: form-data; name=\"fog\"; filename=\"global-fog.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n",
                ),
        )
        assertTrue(text.endsWith("--B2--\r\n"))
        // meta part must NOT carry a Content-Type line
        val metaPartStart = text.indexOf("name=\"meta\"")
        val nextBoundary = text.indexOf("--B2", metaPartStart)
        assertFalse(text.substring(metaPartStart, nextBoundary).contains("Content-Type"))
        assertTrue(CloudMultipart.newBoundary().startsWith("----TraceveilAndroid"))
    }

    @Test
    fun batchMultipartBody_keepsBlobOrderAndSingleMetaFogParts() {
        val meta = "{\"tracks\":[]}".toByteArray()
        val fog = ByteArray(16) { 0x46 }
        val body =
            CloudMultipart.buildBatchUploadBody(
                boundary = "BATCH",
                gpsl0Files =
                    listOf(
                        "a.gpsl0" to byteArrayOf(1),
                        "b.gpsl0" to byteArrayOf(2, 3),
                    ),
                metaJson = meta,
                fog = fog,
            )
        val text = String(body, Charsets.ISO_8859_1)
        val first = text.indexOf("name=\"gpsl0\"; filename=\"a.gpsl0\"")
        val second = text.indexOf("name=\"gpsl0\"; filename=\"b.gpsl0\"")
        val metaAt = text.indexOf("name=\"meta\"")
        val fogAt = text.indexOf("name=\"fog\"; filename=\"global-fog.bin\"")
        assertTrue(first >= 0 && second > first && metaAt > second && fogAt > metaAt)
        assertEquals(2, Regex("name=\"gpsl0\"").findAll(text).count())
        assertEquals(1, Regex("name=\"meta\"").findAll(text).count())
        assertEquals(1, Regex("name=\"fog\"").findAll(text).count())
        val metaPart = text.substring(metaAt, fogAt)
        assertFalse(metaPart.contains("Content-Type"))
        assertTrue(text.endsWith("--BATCH--\r\n"))
    }

    @Test
    @Suppress("ktlint:standard:max-line-length")
    fun classifyRequestJson_embedsMetaAndExplicitNullParent() {
        val meta = "{\"rows\":[[123,3,null,0,0,1210.4,1,\"CN\",\"浦东新区\",\"Pudong\",121.4,31.0,121.9,31.4]]}".toByteArray()
        val req =
            buildClassifyTrackRegionsRequest(
                trackStartTime = 1746259200,
                trackEndTime = 1746262800,
                tileKeyToRid = linkedMapOf(1798255692L to 123L),
                metaFileData = meta,
                existingVisited = listOf(sampleRegion(null)),
            )
        val text = String(req, Charsets.UTF_8)
        val expectedVisited =
            CloudJson
                .encodeToString(kotlinx.serialization.builtins.ListSerializer(CloudVisitedRegion.serializer()), listOf(sampleRegion(null)))
        val expected = "{\"trackStartTime\":1746259200,\"trackEndTime\":1746262800,\"tileKeyToRid\":[[1798255692,123]],\"metaFile\":{\"rows\":[[123,3,null,0,0,1210.4,1,\"CN\",\"浦东新区\",\"Pudong\",121.4,31.0,121.9,31.4]]},\"existingVisited\":$expectedVisited}"
        assertEquals(expected, text)
        assertTrue(text.contains("\"parentRid\":null"))
        // empty existingVisited -> []
        val empty =
            String(
                buildClassifyTrackRegionsRequest(1, 2, emptyMap(), "{}".toByteArray(), emptyList()),
                Charsets.UTF_8,
            )
        assertEquals("{\"trackStartTime\":1,\"trackEndTime\":2,\"tileKeyToRid\":[],\"metaFile\":{},\"existingVisited\":[]}", empty)
    }

    @Test
    fun isGpsl0Bytes_checksFiveByteMagicPrefix() {
        assertTrue(isGpsl0Bytes("GPSL0\u0000\u0000\u0000rest".toByteArray(Charsets.ISO_8859_1)))
        assertTrue(isGpsl0Bytes("GPSL0".toByteArray()))
        assertFalse(isGpsl0Bytes("GPSL".toByteArray()))
        assertFalse(isGpsl0Bytes("GPL0\u0000\u0000\u0000".toByteArray(Charsets.ISO_8859_1)))
        assertFalse(isGpsl0Bytes(ByteArray(0)))
    }
}
