package moe.mgt.traceveil.core.etl

import moe.mgt.traceveil.core.track.GpsPoint
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class EtlTileConverterTest {
    @Test
    fun unpremultiplyChannelRoundsHalfUpAndClamps() {
        assertEquals(0, EtlTileConverter.unpremultiplyChannel(0, 0))
        assertEquals(0, EtlTileConverter.unpremultiplyChannel(255, 0))
        assertEquals(255, EtlTileConverter.unpremultiplyChannel(128, 128))
        assertEquals(128, EtlTileConverter.unpremultiplyChannel(64, 128))
        assertEquals(253, EtlTileConverter.unpremultiplyChannel(127, 128)) // (127*255+64)/128 = 253
        assertEquals(255, EtlTileConverter.unpremultiplyChannel(255, 1)) // clamped
        assertEquals(1, EtlTileConverter.unpremultiplyChannel(1, 255))
        assertEquals(10, EtlTileConverter.unpremultiplyChannel(10, 255))
        assertEquals(201, EtlTileConverter.unpremultiplyChannel(100, 127)) // (100*255+63)/127 = 201
    }

    @Test
    fun unpremultiplyRgbaHandlesTransparentOpaqueAndSemiTransparentPixels() {
        val rgba =
            byteArrayOf(
                0,
                0,
                0,
                0, // fully transparent
                10,
                20,
                30,
                255.toByte(), // opaque: unchanged
                128.toByte(),
                64,
                0,
                128.toByte(), // premultiplied half-red -> (255,128,0,128)
                100,
                50,
                25,
                200.toByte(), // -> (128,64,32,200)
            )
        val out = EtlTileConverter.unpremultiplyRgba(rgba)
        assertEquals(rgba.size, out.size)
        assertEquals(listOf(0, 0, 0, 0), out.slice(0..3).map { it.toInt() and 0xFF })
        assertEquals(listOf(10, 20, 30, 255), out.slice(4..7).map { it.toInt() and 0xFF })
        assertEquals(listOf(255, 128, 0, 128), out.slice(8..11).map { it.toInt() and 0xFF })
        assertEquals(listOf(128, 64, 32, 200), out.slice(12..15).map { it.toInt() and 0xFF })

        // Invalid length is rejected.
        assertThrows(IllegalArgumentException::class.java) { EtlTileConverter.unpremultiplyRgba(ByteArray(3)) }
        assertTrue(EtlTileConverter.unpremultiplyRgba(ByteArray(0)).isEmpty())
    }

    @Test
    fun rgbaToArgbProducesAndroidColorInts() {
        val rgba =
            byteArrayOf(
                128.toByte(),
                64,
                0,
                128.toByte(), // 0x80FF8000
                0,
                0,
                0,
                0, // 0x00000000
                10,
                20,
                30,
                255.toByte(), // opaque 0xFF0A141E
                10,
                20,
                30,
                128.toByte(), // straight mode in non-premultiplied test (or weird premult) - see below
            )
        val premultiplied = EtlTileConverter.rgbaToArgb(rgba, 2, 2, premultiplied = true)
        assertEquals(4, premultiplied.size)
        assertEquals(0x80FF8000.toInt(), premultiplied[0])
        assertEquals(0x00000000, premultiplied[1])
        assertEquals(0xFF0A141E.toInt(), premultiplied[2])
        // premultiplied (10,20,30,a=128) -> straight (20,40,60,128) -> 0x8014283C
        assertEquals(0x8014283C.toInt(), premultiplied[3])

        // Straight mode reinterprets the bytes as straight RGBA without unpremultiplying.
        val straight = EtlTileConverter.rgbaToArgb(rgba, 2, 2, premultiplied = false)
        assertEquals(0x800A141E.toInt(), straight[3])
        assertEquals(0x80804000.toInt(), straight[0])
        assertEquals(0xFF0A141E.toInt(), straight[2])

        // Wrong dimensions are rejected.
        assertThrows(IllegalArgumentException::class.java) {
            EtlTileConverter.rgbaToArgb(ByteArray(16), 2, 1, premultiplied = true)
        }
    }

    @Test
    fun rgbaToArgbMatchesUnpremultipliedRgbaHelper() {
        val premult = ByteArray(64 * 4)
        for (i in 0 until 64) {
            val a = (i * 4) and 0xFF
            val r = if (a == 0) 0 else (100 * a) / 255
            premult[i * 4] = r.toByte()
            premult[i * 4 + 1] = (r / 2).toByte()
            premult[i * 4 + 2] = 0
            premult[i * 4 + 3] = a.toByte()
        }
        val argb = EtlTileConverter.rgbaToArgb(premult, 8, 8, premultiplied = true)
        val rgba = EtlTileConverter.unpremultiplyRgba(premult)
        for (i in 0 until 64) {
            val expected =
                ((rgba[i * 4 + 3].toInt() and 0xFF) shl 24) or
                    ((rgba[i * 4].toInt() and 0xFF) shl 16) or
                    ((rgba[i * 4 + 1].toInt() and 0xFF) shl 8) or
                    (rgba[i * 4 + 2].toInt() and 0xFF)
            assertEquals(expected, argb[i])
            if ((premult[i * 4 + 3].toInt() and 0xFF) == 0) assertEquals(0, argb[i])
        }
    }

    @Test
    fun tileDimensionConstantsMatchNativeContract() {
        assertEquals(256, EtlTileConverter.FOG_TILE_SIZE)
        assertEquals(262144, EtlTileConverter.FOG_TILE_RGBA_BYTES)
        assertEquals(64, EtlTileConverter.REGION_TILE_MIN_SIZE)
        assertEquals(512, EtlTileConverter.REGION_TILE_MAX_SIZE)
    }
}

class EtlRegionModelsTest {
    private val leafRegion =
        VisitedRegion(
            rid = 200,
            level = 3,
            parentRid = 100,
            country = "CN",
            nameZh = "浦东新区",
            nameEn = "Pudong",
            directChildCount = 0,
            leafChildCount = 0,
            litDirectChildren = 0,
            litLeafChildren = 0,
            areaKm2 = 1210.4,
            exploredCells = 12,
            exploredAreaKm2 = 0.003,
            visitDays = 1,
            trackCount = 1,
            heat = 0.55,
            firstTs = 1_700_000_000,
            lastTs = 1_700_000_100,
            bbox = listOf(121.4, 31.0, 121.9, 31.4),
        )

    private val topRegion =
        leafRegion.copy(
            rid = 1,
            level = 0,
            parentRid = null,
            country = "CN",
            nameZh = "中国",
            nameEn = "China",
            directChildCount = 34,
            leafChildCount = 2800,
            areaKm2 = 9_600_000.0,
            heat = 0.4,
            bbox = listOf(73.0, 18.0, 135.0, 53.0),
        )

    @Test
    fun visitedRegionJsonUsesSwiftKeysAndExplicitNullParentRid() {
        val json = EtlJson.encodeVisitedRegions(listOf(topRegion, leafRegion))
        assertTrue(json, json.contains("\"rid\":1"))
        assertTrue(json, json.contains("\"parentRid\":null"))
        assertTrue(json, json.contains("\"parentRid\":100"))
        assertTrue(json, json.contains("\"nameZh\":\"中国\""))
        assertTrue(json, json.contains("\"exploredAreaKm2\":0.003"))
        assertTrue(json, json.contains("\"litLeafChildren\":0"))
        assertTrue(json, json.contains("\"trackCount\":1"))
        assertTrue(json, json.contains("\"bbox\":[73.0,18.0,135.0,53.0]"))

        // Decodes with missing parentRid, explicit null, or a numeric value.
        val decoded =
            EtlJson.lenient.decodeFromString(
                VisitedRegion.serializer(),
                """{"rid":5,"level":0,"country":"CN","nameZh":"","nameEn":"Earth","directChildCount":1,"leafChildCount":2,"litDirectChildren":0,"litLeafChildren":0,"areaKm2":1.0,"exploredCells":0,"exploredAreaKm2":0.0,"visitDays":0,"trackCount":0,"heat":0.2,"firstTs":0,"lastTs":0,"bbox":[0,0,1,1]}""",
            )
        assertNull(decoded.parentRid)
        assertEquals("Earth", decoded.displayName)
        assertEquals("国家/地区", decoded.levelLabel)
        assertEquals("省/州", decoded.copy(level = 1).levelLabel)
        assertEquals("城市", decoded.copy(level = 2).levelLabel)
        assertEquals("区/县", decoded.copy(level = 3).levelLabel)
        assertEquals("浦东新区", leafRegion.displayName)
        assertEquals(200L, leafRegion.id)
    }

    @Test
    fun classificationResultDecodesRustResponseShape() {
        val json =
            """
            {"trackRegions":[[100,24,1700000000,1700000100],[200,24,1700000000,1700000100]],
             "visitedRegions":[
               {"rid":100,"level":2,"parentRid":null,"country":"CN","nameZh":"上海市","nameEn":"Shanghai","directChildCount":1,"leafChildCount":1,"litDirectChildren":1,"litLeafChildren":1,"areaKm2":100.0,"exploredCells":24,"exploredAreaKm2":0.006,"visitDays":1,"trackCount":1,"heat":0.6,"firstTs":1700000000,"lastTs":1700000100,"bbox":[121.0,30.5,122.0,31.5]},
               {"rid":200,"level":3,"parentRid":100,"country":"CN","nameZh":"浦东新区","nameEn":"Pudong","directChildCount":0,"leafChildCount":0,"litDirectChildren":0,"litLeafChildren":0,"areaKm2":1210.4,"exploredCells":24,"exploredAreaKm2":0.006,"visitDays":1,"trackCount":1,"heat":0.5,"firstTs":1700000000,"lastTs":1700000100,"bbox":[121.4,31.0,121.9,31.4]}
             ]}
            """.trimIndent()
        val result = EtlJson.lenient.decodeFromString(TrackRegionClassificationResult.serializer(), json)
        assertEquals(2, result.trackRegions.size)
        assertEquals(2, result.visitedRegions.size)
        assertNull(result.visitedRegions[0].parentRid)
        assertEquals(100L, result.visitedRegions[1].parentRid)
        val rows = result.trackRegionRows
        assertEquals(TrackRegionRow(100, 24, 1_700_000_000, 1_700_000_100), rows[0])
        assertEquals(TrackRegionRow(200, 24, 1_700_000_000, 1_700_000_100), rows[1])
    }

    @Test
    fun cloudModelMappingRoundTrips() {
        val cloud = leafRegion.toCloudVisitedRegion()
        assertEquals(200, cloud.rid)
        assertEquals(100, cloud.parentRid)
        assertEquals("浦东新区", cloud.nameZh)
        assertEquals(12L, cloud.exploredCells)
        assertEquals(1, cloud.visitDays)
        assertEquals(1, cloud.trackCount)
        val back = cloud.toEtlVisitedRegion()
        assertEquals(leafRegion, back)
        val cloudTop = topRegion.toCloudVisitedRegion()
        assertNull(cloudTop.parentRid)
        assertEquals(topRegion, cloudTop.toEtlVisitedRegion())
        assertEquals("中国", cloudTop.displayName)
        assertEquals("CN", cloud.country)
        assertEquals(1210.4, cloud.areaKm2, 0.0)
        assertEquals(0.55, cloud.heat, 1e-9)
        assertEquals(listOf(121.4, 31.0, 121.9, 31.4), cloud.bbox)
    }

    @Test
    fun tileKeyToRidJsonAndU32Validation() {
        val json = EtlJson.encodeTileKeyToRid(linkedMapOf(1_798_321_229L to 200L, 4_294_967_295L to 4_294_967_294L))
        assertEquals("[[1798321229,200],[4294967295,4294967294]]", json)
        assertEquals("[]", EtlJson.encodeTileKeyToRid(emptyMap()))
        assertThrows(IllegalArgumentException::class.java) {
            EtlJson.encodeTileKeyToRid(mapOf(-1L to 1L))
        }
        assertThrows(IllegalArgumentException::class.java) {
            EtlJson.encodeTileKeyToRid(mapOf(1L to 0x1_0000_0000L))
        }
        assertEquals(4_294_967_295L, EtlJson.requireU32(-1, "v"))
        assertEquals(5L, EtlJson.requireU32(5L, "v"))
    }

    @Test
    fun rebuildModelsSerializeWithRustFieldNames() {
        val input =
            RebuildTrackInput(
                trackId = "track-1",
                date = "2025-05-03",
                tiles =
                    listOf(
                        moe.mgt.traceveil.core.native
                            .RasterizedTileHeader(tileKey = 1_798_321_229L, pointCount = 10, firstTs = 100, lastTs = 200),
                    ),
            )
        val json = EtlJson.encodeTrackInputs(listOf(input))
        assertTrue(json.contains("\"trackId\":\"track-1\""))
        assertTrue(json.contains("\"date\":\"2025-05-03\""))
        assertTrue(json.contains("\"tileKey\":1798321229"))
        assertTrue(json.contains("\"pointCount\":10"))
        assertTrue(json.contains("\"firstTs\":100"))
        assertTrue(json.contains("\"lastTs\":200"))
        // GpsPoint sanity for helper imports
        assertEquals(150, GpsPoint(1L, 10, 20, 150).alt1e1)
    }
}
