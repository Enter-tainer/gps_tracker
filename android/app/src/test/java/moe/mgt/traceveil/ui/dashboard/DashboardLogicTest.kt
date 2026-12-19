package moe.mgt.traceveil.ui.dashboard

import moe.mgt.traceveil.core.ble.AgnssInfo
import moe.mgt.traceveil.core.ble.AgnssStateKind
import moe.mgt.traceveil.core.ble.ConnectionPhase
import moe.mgt.traceveil.core.ble.GpsStateKind
import moe.mgt.traceveil.core.ble.SysInfo
import moe.mgt.traceveil.core.ble.TrackProfile
import moe.mgt.traceveil.core.epo.CachedEpoBundle
import moe.mgt.traceveil.core.epo.EpoCacheManager
import moe.mgt.traceveil.core.epo.EpoManifest
import moe.mgt.traceveil.core.track.PreviewCoord
import moe.mgt.traceveil.ui.explore.MapStyleChoice
import moe.mgt.traceveil.ui.preview.MapPreviewCamera
import moe.mgt.traceveil.ui.preview.MapPreviewProjection
import moe.mgt.traceveil.ui.preview.livePreviewCamera
import moe.mgt.traceveil.ui.preview.updatedLivePreviewCamera
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.time.Instant
import kotlin.math.abs

class DashboardLogicTest {
    private fun sysInfo(
        latitude: Double = 31.230416,
        longitude: Double = 121.473701,
        altitude: Float = 12.5f,
        satellites: Int = 18,
        hdop: Float = 1.2f,
        speed: Float = 12.34f,
        course: Float = 45.4f,
        dateTimeValid: Boolean = true,
        locationValid: Boolean = true,
        gpsState: GpsStateKind = GpsStateKind.TRACKING_FIXED,
        keepAliveRemainingS: Int = 0,
        batteryPercent: Int = 72,
        isStationary: Boolean = false,
        temperatureC: Float = 31.5f,
        pressurePa: Float = 101_320f,
        batteryVoltage: Float = 3.92f,
    ) = SysInfo(
        version = 1,
        latitude = latitude,
        longitude = longitude,
        altitude = altitude,
        satellites = satellites,
        hdop = hdop,
        speed = speed,
        course = course,
        year = 2026,
        month = 12,
        day = 19,
        hour = 3,
        minute = 5,
        second = 44,
        locationValid = locationValid,
        dateTimeValid = dateTimeValid,
        batteryVoltage = batteryVoltage,
        gpsState = gpsState,
        keepAliveRemainingS = keepAliveRemainingS,
        batteryPercent = batteryPercent,
        isStationary = isStationary,
        temperatureC = temperatureC,
        pressurePa = pressurePa,
    )

    private fun agnssInfo(
        protocolId: Int = 1,
        state: AgnssStateKind = AgnssStateKind.IDLE,
        lastError: Int = 0,
        totalRecords: Int = 0,
        sentRecords: Int = 0,
        verifiedGps: Int = 0,
        verifiedGlonass: Int = 0,
        verifiedGalileo: Int = 0,
        verifiedBds: Int = 0,
        startUtc: Long = 0,
        expiresUtc: Long = 0,
    ) = AgnssInfo(
        version = 1,
        protocolId = protocolId,
        state = state,
        lastError = lastError,
        totalRecords = totalRecords,
        sentRecords = sentRecords,
        verifiedGps = verifiedGps,
        verifiedGlonass = verifiedGlonass,
        verifiedGalileo = verifiedGalileo,
        verifiedBds = verifiedBds,
        startUtc = startUtc,
        expiresUtc = expiresUtc,
    )

    private fun bundle(
        records: Int = 100,
        generatedAt: String = "2026-12-19T03:05:44Z",
        fetchedAt: Long = 1_766_000_000_000L,
    ) = CachedEpoBundle(
        data = ByteArray(72 * records),
        manifest = EpoManifest(generatedAt = generatedAt, records = records, bytes = 72 * records),
        fetchedAt = fetchedAt,
    )

    // ------------------------------------------------------------------ hero

    @Test
    fun disconnectedHeroTitleMatchesIOS() {
        assertEquals("未连接到追踪器", disconnectedHeroTitle(ConnectionPhase.Disconnected))
        assertEquals("扫描设备中…", disconnectedHeroTitle(ConnectionPhase.Scanning))
        assertEquals("正在连接 Traceveil…", disconnectedHeroTitle(ConnectionPhase.Connecting("Traceveil")))
        assertEquals("握手初始化 Traceveil…", disconnectedHeroTitle(ConnectionPhase.Handshaking("Traceveil")))
        assertEquals("Traceveil", disconnectedHeroTitle(ConnectionPhase.Connected("Traceveil")))
    }

    @Test
    fun heroValuesFollowLocationValidity() {
        val fixed = sysInfo()
        assertEquals(GpsStateKind.TRACKING_FIXED, heroGpsState(fixed))
        assertEquals("定位追踪", heroGpsStateLabel(fixed))
        assertEquals("运动中", heroStationaryLabel(fixed))
        assertEquals("静止", heroStationaryLabel(fixed.copy(isStationary = true)))
        assertEquals("12.3", heroSpeedText(fixed))
        assertEquals("NE 45°", heroCourseText(fixed))
        assertEquals(fixed.formattedLocalTime, heroSecondaryText(fixed))

        val negativeSpeed = sysInfo(speed = -3.5f)
        assertEquals("0.0", heroSpeedText(negativeSpeed))

        val noFix = sysInfo(locationValid = false, dateTimeValid = false)
        assertNull(heroSpeedText(noFix))
        assertNull(heroCourseText(noFix))
        assertEquals("--:--:--", heroClockText(noFix))
        assertEquals("----/--/--", heroSecondaryText(noFix))

        assertNull(heroSpeedText(null))
        assertNull(heroCourseText(null))
        assertEquals("--:--:--", heroClockText(null))
        assertEquals("等待时钟同步", heroSecondaryText(null))
        assertEquals(GpsStateKind.INITIALIZING, heroGpsState(null))
        assertEquals("初始化", heroGpsStateLabel(null))
    }

    // ------------------------------------------------------------- telemetry

    @Test
    fun batteryThresholdsMatchIOS() {
        assertEquals(BatteryTier.LOW, batteryTier(20))
        assertEquals(BatteryTier.MEDIUM, batteryTier(21))
        assertEquals(BatteryTier.MEDIUM, batteryTier(45))
        assertEquals(BatteryTier.NORMAL, batteryTier(46))

        assertEquals(BatteryIconKind.LOW, batteryIconKind(20))
        assertEquals(BatteryIconKind.MEDIUM, batteryIconKind(21))
        assertEquals(BatteryIconKind.MEDIUM, batteryIconKind(60))
        assertEquals(BatteryIconKind.FULL, batteryIconKind(61))
    }

    @Test
    fun telemetryTileFormattingMatchesIOS() {
        val info = sysInfo()
        assertEquals("72%", batteryPercentText(info))
        assertEquals("3.92 V", batteryVoltageText(info))
        assertEquals("18 颗", satelliteCountText(info))
        assertEquals("±3.2 m", accuracyDetailText(3.24, info))
        assertEquals("HDOP 1.2", accuracyDetailText(null, info))
        assertEquals("HDOP --", accuracyDetailText(null, info.copy(hdop = 99f)))
        assertNull(accuracyDetailText(null, null))

        assertEquals("12.5 m", altitudeValueText(info))
        assertEquals("--", altitudeValueText(info.copy(locationValid = false)))
        assertEquals("--", altitudeValueText(null))
        assertEquals("1013.2 hPa", altitudeDetailText(info))
        assertEquals("GNSS 椭球高", altitudeDetailText(info.copy(pressurePa = 900f)))
        assertEquals("GNSS 椭球高", altitudeDetailText(info.copy(pressurePa = Float.NaN)))
        assertEquals("GNSS 椭球高", altitudeDetailText(null))

        assertEquals("31.5 °C", temperatureValueText(info))
        assertEquals("--", temperatureValueText(info.copy(temperatureC = Float.NaN)))
        assertEquals("--", temperatureValueText(null))
        assertEquals("IMU 活跃", temperatureDetailText(info))
        assertEquals("IMU 静止", temperatureDetailText(info.copy(isStationary = true)))
        assertEquals("IMU 活跃", temperatureDetailText(null))

        assertEquals("--", batteryPercentText(null))
        assertNull(batteryVoltageText(null))
        assertEquals("--", satelliteCountText(null))
    }

    // ----------------------------------------------------------- coordinates

    @Test
    fun coordinateFormattingAndCopyFeedback() {
        assertEquals("31.230416, 121.473701", coordinatePairText(31.230416, 121.473701))
        assertEquals("31.230416°", latitudeText(31.230416))
        assertEquals("121.473701°", longitudeText(121.473701))
        assertEquals("已复制坐标 31.230416, 121.473701", copyCoordinateFeedback(31.230416, 121.473701))
    }

    // -------------------------------------------------------- quick controls

    @Test
    fun keepAlivePresetsAndMessagesMatchIOS() {
        assertEquals(
            listOf("30 分" to 30, "1 小时" to 60, "2 小时" to 120, "4 小时" to 240, "8 小时" to 480, "12 小时" to 720),
            KEEP_ALIVE_PRESETS,
        )
        assertEquals("3 小时", formatMinutesLabel(180))
        assertEquals("1 小时", formatMinutesLabel(60))
        assertEquals("1h 30m", formatMinutesLabel(90))
        assertEquals("45 分钟", formatMinutesLabel(45))

        assertEquals(15, clampCustomKeepAlive(0))
        assertEquals(720, clampCustomKeepAlive(900))
        assertEquals(195, stepCustomKeepAlive(180, KEEP_ALIVE_CUSTOM_STEP))
        assertEquals(165, stepCustomKeepAlive(180, -KEEP_ALIVE_CUSTOM_STEP))
        assertEquals(15, stepCustomKeepAlive(15, -KEEP_ALIVE_CUSTOM_STEP))
        assertEquals(720, stepCustomKeepAlive(720, KEEP_ALIVE_CUSTOM_STEP))

        assertEquals("已关闭 Keep-Alive", keepAliveSuccessMessage(0))
        assertEquals("已开启保活 3 小时", keepAliveSuccessMessage(180))
        assertNull(keepAliveGuardMessage(180, sysInfo(keepAliveRemainingS = 1)))
        assertNull(keepAliveGuardMessage(0, sysInfo(keepAliveRemainingS = 0)))
        assertEquals(
            "设备未响应保活（请检查电量是否过低）",
            keepAliveGuardMessage(180, sysInfo(keepAliveRemainingS = 0)),
        )
    }

    @Test
    fun profileButtonsUseIOSOrder() {
        assertEquals(listOf(TrackProfile.WALK, TrackProfile.AUTO, TrackProfile.FLIGHT), PROFILE_BUTTON_ORDER)
        assertEquals("步行", TrackProfile.WALK.shortTitle)
        assertEquals("驾车·高铁", TrackProfile.AUTO.shortTitle)
        assertEquals("飞行", TrackProfile.FLIGHT.shortTitle)
    }

    // -------------------------------------------------------------- A-GNSS

    @Test
    fun agnssStatusPillTextsCoverEveryValidityState() {
        val nowSec = System.currentTimeMillis() / 1000
        assertEquals("未注入", agnssStatusPillText(agnssInfo()))
        assertEquals("写入中", agnssStatusPillText(agnssInfo(state = AgnssStateKind.INJECTING, totalRecords = 10, sentRecords = 2)))
        assertEquals("写入失败", agnssStatusPillText(agnssInfo(state = AgnssStateKind.FAILED, lastError = 7)))
        assertEquals("已生效", agnssStatusPillText(agnssInfo(verifiedGps = 4)))
        assertEquals("已过期", agnssStatusPillText(agnssInfo(verifiedGps = 4, expiresUtc = nowSec - 60)))
        assertEquals(
            "有效",
            agnssStatusPillText(agnssInfo(verifiedGps = 12, expiresUtc = nowSec + 3 * 86_400)),
        )
        assertEquals(
            "即将过期",
            agnssStatusPillText(agnssInfo(verifiedGps = 4, expiresUtc = nowSec + 6 * 3_600)),
        )
    }

    @Test
    fun agnssRefreshMessageMatchesIOS() {
        assertEquals(
            "L76K 正在注入 CASIC 星历 (3/12)",
            agnssRefreshMessage(
                agnssInfo(protocolId = 0, state = AgnssStateKind.INJECTING, totalRecords = 12, sentRecords = 3),
            ).text,
        )
        assertEquals(
            "L76K 就绪（CASIC 实时模式，不支持剩余时长查询）",
            agnssRefreshMessage(agnssInfo(protocolId = 0)).text,
        )
        val epo = agnssRefreshMessage(agnssInfo(protocolId = 1, verifiedGps = 4))
        assertFalse(epo.isError)
        assertEquals("已刷新：星历已生效（旧版固件无到期时间）", epo.text)
    }

    @Test
    fun casicAndEpoPushMessagesMatchIOS() {
        assertEquals(
            "已注入 24 条 CASIC 星历报文（含参考位置）",
            casicPushSuccessMessage(24, hadLocation = true),
        )
        assertEquals(
            "已注入 24 条 CASIC 星历报文（无定位，仅时间+星历）",
            casicPushSuccessMessage(24, hadLocation = false),
        )

        val verified = epoPushOutcome(agnssInfo(state = AgnssStateKind.VERIFIED_OK, verifiedGps = 4))
        assertFalse(verified.isError)
        assertTrue(verified.isSuccess)
        assertEquals("写入校验完成 · 星历已生效（旧版固件无到期时间）", verified.text)

        val failed = epoPushOutcome(agnssInfo(state = AgnssStateKind.FAILED, lastError = 5))
        assertTrue(failed.isError)
        assertEquals("LC76G 写入校验失败 (错误码 5)", failed.text)

        val unknown = epoPushOutcome(agnssInfo(state = AgnssStateKind.UPLOADING))
        assertFalse(unknown.isError)
        assertEquals("已下发至设备，请稍后点刷新确认结果", unknown.text)

        val pending = epoPushOutcome(null)
        assertFalse(pending.isError)
        assertEquals("已下发至设备，请稍后点刷新确认结果", pending.text)
    }

    @Test
    fun epoCacheUpdateOutcomeMapsEveryRefreshResult() {
        val cached = bundle(records = 100)

        val downloaded = epoCacheUpdateOutcome(EpoCacheManager.RefreshOutcome.Downloaded(cached))
        assertTrue(downloaded.isSuccess)
        assertFalse(downloaded.isError)
        assertEquals("星历已缓存 (100 条记录)，后续可完全离线推送", downloaded.text)

        val upToDate = epoCacheUpdateOutcome(EpoCacheManager.RefreshOutcome.AlreadyUpToDate(cached))
        assertTrue(upToDate.isSuccess)
        assertEquals("星历已缓存 (100 条记录)，后续可完全离线推送", upToDate.text)

        val skippedWithCache = epoCacheUpdateOutcome(EpoCacheManager.RefreshOutcome.SkippedCooldown(cached))
        assertTrue(skippedWithCache.isSuccess)
        assertEquals("星历已缓存 (100 条记录)，后续可完全离线推送", skippedWithCache.text)

        val skippedWithoutCache = epoCacheUpdateOutcome(EpoCacheManager.RefreshOutcome.SkippedCooldown(null))
        assertFalse(skippedWithoutCache.isError)
        assertEquals("星历更新仍在进行中，请稍后重试", skippedWithoutCache.text)

        val failed = epoCacheUpdateOutcome(EpoCacheManager.RefreshOutcome.Failed("timeout"))
        assertTrue(failed.isError)
        assertEquals("下载失败: timeout", failed.text)
    }

    @Test
    fun iso8601ParsingAndCacheTimestampLine() {
        val parsed = parseIso8601Millis("2026-12-19T03:05:44Z")
        assertEquals(Instant.parse("2026-12-19T03:05:44Z").toEpochMilli(), parsed)
        assertEquals(
            Instant.parse("2026-12-18T19:05:44Z").toEpochMilli(),
            parseIso8601Millis("2026-12-19T03:05:44+08:00"),
        )
        assertNull(parseIso8601Millis(null))
        assertNull(parseIso8601Millis(""))
        assertNull(parseIso8601Millis("not-a-date"))

        assertTrue(epoCacheTimestampLine(bundle(generatedAt = "2026-12-19T03:05:44Z")).startsWith("星历版本: "))
        assertTrue(epoCacheTimestampLine(bundle(generatedAt = "garbage")).startsWith("缓存时间: "))
        assertTrue(epoCacheTimestampLine(bundle(generatedAt = "")).startsWith("缓存时间: "))
    }

    // ---------------------------------------------------- LiveMiniMapPreview (real data only)

    @Test
    fun validSingleFixBuildsRealMapInputWithoutSyntheticTrail() {
        assertNull(buildLiveMapPath(currentFix = null, trailSegments = emptyList()))

        val fix = PreviewCoord(31.230416, 121.473701)
        val path = requireNotNull(buildLiveMapPath(currentFix = fix, trailSegments = emptyList()))
        assertTrue(path.trail.isEmpty())
        assertEquals(fix, path.marker)

        val camera = requireNotNull(livePreviewCamera(fix.lat, fix.lon, 15.6))
        val projection = MapPreviewProjection(camera, 900, 520, 2.0f)
        val geometry = buildLiveMapGeometry(path, 3.5, camera, 900, 520, 2.0f)
        assertTrue(geometry.trail.isEmpty())
        val marker = requireNotNull(geometry.marker)
        val expectedMarker = projection.project(fix.lat, fix.lon)
        assertEquals(expectedMarker.x, marker.x, 0.001f)
        assertEquals(expectedMarker.y, marker.y, 0.001f)
        assertEquals(
            requireNotNull(projection.epeRadiusPx(fix.lat, fix.lon, 3.5)),
            requireNotNull(geometry.epeRadiusPx),
            0.001f,
        )
    }

    @Test
    fun invalidCoordinatesAreDroppedAndNeverSynthesised() {
        val nan = PreviewCoord(Double.NaN, 121.0)
        val latOut = PreviewCoord(91.0, 121.0)
        val lonOut = PreviewCoord(31.0, 181.0)
        val infinite = PreviewCoord(31.0, Double.POSITIVE_INFINITY)
        assertNull(sanitizeLiveMapCoord(nan))
        assertNull(sanitizeLiveMapCoord(latOut))
        assertNull(sanitizeLiveMapCoord(lonOut))
        assertNull(sanitizeLiveMapCoord(infinite))
        assertNull(buildLiveMapPath(nan, emptyList()))
        assertNull(buildLiveMapPath(null, listOf(listOf(nan, latOut, lonOut, infinite))))

        val valid = PreviewCoord(31.0, 121.0)
        // A single surviving real point is neither a fix nor a drawable two-point trail.
        assertNull(buildLiveMapPath(nan, listOf(listOf(nan, latOut, valid, lonOut))))
        assertNull(buildLiveMapPath(nan, listOf(listOf(valid))))

        // Without a valid live fix there is no marker and no EPE ring, but a real two-point
        // trail is still projected through the snapshot camera.
        val realTrail = listOf(listOf(valid, PreviewCoord(31.001, 121.001)))
        val trailOnly = requireNotNull(buildLiveMapPath(nan, realTrail))
        assertNull(trailOnly.marker)
        assertEquals(1, trailOnly.trail.size)
        assertEquals(2, trailOnly.trail.single().size)
        val camera = requireNotNull(livePreviewCamera(31.0005, 121.0005, 15.6))
        val geometry = buildLiveMapGeometry(trailOnly, 5.0, camera, 400, 200, 2.0f)
        assertNull(geometry.marker)
        assertNull(geometry.epeRadiusPx)
        assertEquals(1, geometry.trail.size)
        assertEquals(2, geometry.trail.single().size)
    }

    @Test
    fun trailSamplingKeepsRealPointsSegmentsOrderAndEndpoints() {
        val segments =
            listOf(
                List(50) { index -> PreviewCoord(31.0 + index * 0.0001, 121.0) },
                listOf(PreviewCoord(31.01, 121.01)),
                List(80) { index -> PreviewCoord(31.2, 121.2 + index * 0.0001) },
            )
        val sampled = sampleTrailSegments(segments, maxPoints = 20)
        assertEquals(3, sampled.size)
        assertTrue(sampled.sumOf { it.size } <= 20)
        assertEquals(1, sampled[1].size)
        for (segmentIndex in listOf(0, 2)) {
            val original = segments[segmentIndex]
            val selected = sampled[segmentIndex]
            assertTrue(selected.size >= 2)
            assertEquals(original.first(), selected.first())
            assertEquals(original.last(), selected.last())
            val indices = selected.map { original.indexOf(it) }
            assertTrue(indices.all { it >= 0 })
            assertTrue(indices.zipWithNext().all { (a, b) -> a < b })
        }
        // Every returned point is an exact supplied coordinate: no interpolation or invention.
        val originals = segments.flatten().toSet()
        val sampledPoints = sampled.flatten()
        assertEquals(20, sampledPoints.size)
        assertTrue(sampledPoints.all { it in originals })
        assertTrue(sampledPoints.none { it.lat.isNaN() || it.lon.isNaN() })

        // Below budget the real segments pass through untouched.
        val small = listOf(segments[0].take(5), segments[1])
        assertEquals(small, sampleTrailSegments(small, maxPoints = 160))
        assertTrue(sampleTrailSegments(emptyList(), 160).isEmpty())
        assertTrue(sampleTrailSegments(segments, maxPoints = 0).isEmpty())

        // A tight budget smaller than 2 x segment count never invents points to fill it.
        val tight = sampleTrailSegments(segments, maxPoints = 3)
        assertEquals(2, tight.size)
        assertEquals(2, tight[0].size)
        assertEquals(1, tight[1].size)
        assertEquals(segments[0].first(), tight[0].first())
        assertEquals(segments[0].last(), tight[0].last())
    }

    @Test
    fun realTrailAndFixProjectThroughSnapshotCameraAndRealMetreEpe() {
        val fix = PreviewCoord(31.0, 121.0)
        val north = PreviewCoord(31.0005, 121.0)
        val east = PreviewCoord(31.0, 121.0005)
        val path =
            requireNotNull(
                buildLiveMapPath(currentFix = fix, trailSegments = listOf(listOf(fix, north, east))),
            )
        assertEquals(fix, path.marker)
        assertEquals(1, path.trail.size)
        assertEquals(3, path.trail.single().size)

        val camera = requireNotNull(livePreviewCamera(fix.lat, fix.lon, 15.6))
        val projection = MapPreviewProjection(camera, 800, 480, 2.5f)
        val geometry =
            buildLiveMapGeometry(
                path = path,
                epeMeters = 2.0,
                camera = camera,
                widthPx = 800,
                heightPx = 480,
                density = 2.5f,
            )
        val marker = requireNotNull(geometry.marker)
        val expectedMarker = projection.project(fix.lat, fix.lon)
        assertEquals(expectedMarker.x, marker.x, 0.001f)
        assertEquals(expectedMarker.y, marker.y, 0.001f)

        val mapped = geometry.trail.single()
        mapped.forEachIndexed { index, point ->
            val source = path.trail.single()[index]
            val expected = projection.project(source.lat, source.lon)
            assertEquals(expected.x, point.x, 0.001f)
            assertEquals(expected.y, point.y, 0.001f)
            assertTrue("x=${point.x} out of canvas", point.x >= -0.5f && point.x <= 800.5f)
            assertTrue("y=${point.y} out of canvas", point.y >= -0.5f && point.y <= 480.5f)
        }
        // North is above the fix, east is to its right on the same map viewport.
        assertTrue(abs(mapped[1].x - marker.x) < 0.001f && mapped[1].y < marker.y)
        assertTrue(mapped[2].x > marker.x && abs(mapped[2].y - marker.y) < 0.001f)

        // EPE pixel radius equals the projected real-metre offset with no minimum/clamp.
        val ring = requireNotNull(geometry.epeRadiusPx)
        val northOfFix = projection.project(fix.lat + 2.0 / 111_320.0, fix.lon)
        val expectedRing = abs(northOfFix.y - marker.y)
        assertEquals(expectedRing, ring, 0.002f)
        assertEquals(requireNotNull(projection.epeRadiusPx(fix.lat, fix.lon, 2.0)), ring, 0.001f)
        assertTrue("2 m real radius ($ring px) must not get the old 14 dp floor", ring < 8f)
    }

    @Test
    fun rawWgs84FixAndTrailStayUnshiftedInChinaAndAbroad() {
        val fix = PreviewCoord(31.230416, 121.473701)
        val trailPoint = PreviewCoord(31.2320, 121.4750)
        val path = requireNotNull(buildLiveMapPath(fix, listOf(listOf(trailPoint, fix))))
        val camera = requireNotNull(livePreviewCamera(fix.lat, fix.lon, 15.6))
        val projection = MapPreviewProjection(camera, 640, 320, 3.0f)
        val geometry = buildLiveMapGeometry(path, 3.0, camera, 640, 320, 3.0f)
        // OpenFreeMap and the data are both WGS-84: no offset is ever applied, including in China.
        assertEquals(fix, path.marker)
        assertEquals(listOf(trailPoint, fix), path.trail.single())
        val marker = requireNotNull(geometry.marker)
        val expectedMarker = projection.project(fix.lat, fix.lon)
        assertEquals(expectedMarker.x, marker.x, 0.001f)
        assertEquals(expectedMarker.y, marker.y, 0.001f)
        assertTrue(marker.x in 0f..640f && marker.y in 0f..320f)
        assertTrue(geometry.trail.size == 1 && geometry.trail.single().size == 2)
        geometry.trail.single().forEachIndexed { index, point ->
            val raw = path.trail.single()[index]
            val expected = projection.project(raw.lat, raw.lon)
            assertEquals(expected.x, point.x, 0.001f)
            assertEquals(expected.y, point.y, 0.001f)
        }
        assertNotNull(geometry.epeRadiusPx)

        // Coordinates abroad are passed through identically as well.
        val outside = PreviewCoord(48.8566, 2.3522)
        val outPath = requireNotNull(buildLiveMapPath(outside, emptyList()))
        val outCamera = requireNotNull(livePreviewCamera(outside.lat, outside.lon, 15.6))
        val outGeometry = buildLiveMapGeometry(outPath, null, outCamera, 320, 160, 3.0f)
        val outProjection = MapPreviewProjection(outCamera, 320, 160, 3.0f)
        val outMarker = requireNotNull(outGeometry.marker)
        val expectedOut = outProjection.project(outside.lat, outside.lon)
        assertEquals(expectedOut.x, outMarker.x, 0.001f)
        assertEquals(expectedOut.y, outMarker.y, 0.001f)
        assertNull(outGeometry.epeRadiusPx)
    }

    @Test
    fun epeRingUsesRealMetresWithoutFloorOrClampAndRejectsInvalidGeometry() {
        val fix = PreviewCoord(31.0, 121.0)
        val path = requireNotNull(buildLiveMapPath(fix, emptyList()))
        val camera = requireNotNull(livePreviewCamera(fix.lat, fix.lon, 15.6))
        val projection = MapPreviewProjection(camera, 800, 480, 3.0f)

        // Same visibility window as TraceveilMapView's tv-epe-fill layer (1 m < EPE < 1000 m).
        // The Compose layer mirrors the real projected metres exactly, with no 14 dp floor and
        // no fraction-of-card clamp.
        val small = buildLiveMapGeometry(path, 2.0, camera, 800, 480, 3.0f)
        val smallRing = requireNotNull(small.epeRadiusPx)
        assertEquals(requireNotNull(projection.epeRadiusPx(fix.lat, fix.lon, 2.0)), smallRing, 0.001f)
        assertTrue("2 m radius ($smallRing px) must not be floored to 14 dp", smallRing < 14f)

        val large = buildLiveMapGeometry(path, 900.0, camera, 800, 480, 3.0f)
        val largeRing = requireNotNull(large.epeRadiusPx)
        assertEquals(requireNotNull(projection.epeRadiusPx(fix.lat, fix.lon, 900.0)), largeRing, 0.001f)
        assertTrue("900 m radius ($largeRing px) must not be clamped to a card fraction", largeRing > 480f)

        for (bad in listOf(
            null,
            Double.NaN,
            Double.POSITIVE_INFINITY,
            0.0,
            -4.0,
            1.0,
            0.999,
            1000.0,
            1_000_000_000.0,
        )) {
            val geometry = buildLiveMapGeometry(path, bad, camera, 800, 480, 3.0f)
            assertNull(geometry.epeRadiusPx)
            // Trail/fix overlays remain real and visible even when no EPE ring applies.
            assertNotNull(geometry.marker)
        }

        // Degenerate size/density/camera yields no projected overlay geometry instead of crashing.
        val zero = buildLiveMapGeometry(path, 5.0, camera, 0, 0, 3.0f)
        assertTrue(zero.trail.isEmpty())
        assertNull(zero.marker)
        assertNull(zero.epeRadiusPx)
        val zeroDensity = buildLiveMapGeometry(path, 5.0, camera, 800, 480, 0f)
        assertNull(zeroDensity.marker)
        assertNull(zeroDensity.epeRadiusPx)
        val noCamera = buildLiveMapGeometry(path, 5.0, null, 800, 480, 3.0f)
        assertNull(noCamera.marker)
        assertNull(noCamera.epeRadiusPx)
        val badLatCamera = MapPreviewCamera(90.0, 121.0, 15.6)
        val badCamera = buildLiveMapGeometry(path, 5.0, badLatCamera, 800, 480, 3.0f)
        assertTrue(badCamera.trail.isEmpty())
        assertNull(badCamera.marker)
        assertNull(badCamera.epeRadiusPx)
    }

    @Test
    fun stableCameraKeepsOverlayMovingWithFixAndRecentersOnlyOutsideSafeArea() {
        val start = PreviewCoord(31.0, 121.0)
        val camera = requireNotNull(livePreviewCamera(start.lat, start.lon, 15.6))
        val density = 2.5f
        val width = 800
        val height = 480

        // A real move inside the central 24% safe-area bounds keeps the cached basemap camera.
        val nearbyFix = PreviewCoord(31.0004, 121.0004)
        val stayed =
            updatedLivePreviewCamera(
                current = camera,
                latitude = nearbyFix.lat,
                longitude = nearbyFix.lon,
                zoom = 15.6,
                widthPx = width,
                heightPx = height,
                density = density,
            )
        assertEquals(camera, stayed)
        val nearbyPath = requireNotNull(buildLiveMapPath(nearbyFix, emptyList()))
        val nearbyGeometry = buildLiveMapGeometry(nearbyPath, 2.0, stayed, width, height, density)
        val expectedNearby = MapPreviewProjection(camera, width, height, density).project(nearbyFix.lat, nearbyFix.lon)
        val nearbyMarker = requireNotNull(nearbyGeometry.marker)
        assertEquals(expectedNearby.x, nearbyMarker.x, 0.001f)
        assertEquals(expectedNearby.y, nearbyMarker.y, 0.001f)
        assertTrue(
            "Fix must move off the card centre while the camera is stable",
            abs(nearbyMarker.x - width / 2f) > 5f || abs(nearbyMarker.y - height / 2f) > 5f,
        )

        // A zoom change invalidates the stable camera immediately.
        val zoomed = updatedLivePreviewCamera(camera, nearbyFix.lat, nearbyFix.lon, 14.0, width, height, density)
        assertEquals(14.0, requireNotNull(zoomed).zoom, 0.0)

        // A move beyond 24% of the viewport recentres the camera on the new fix; the overlay
        // still projects the same real fix through that new camera.
        val farFix = PreviewCoord(31.01, 121.01)
        val recentered =
            requireNotNull(
                updatedLivePreviewCamera(stayed, farFix.lat, farFix.lon, 15.6, width, height, density),
            )
        assertNotEquals(camera, recentered)
        assertEquals(livePreviewCamera(farFix.lat, farFix.lon, 15.6), recentered)
        val movedGeometry = buildLiveMapGeometry(nearbyPath, 2.0, recentered, width, height, density)
        val expectedMoved =
            MapPreviewProjection(recentered, width, height, density)
                .project(nearbyFix.lat, nearbyFix.lon)
        val movedMarker = requireNotNull(movedGeometry.marker)
        assertEquals(expectedMoved.x, movedMarker.x, 0.001f)
        assertEquals(expectedMoved.y, movedMarker.y, 0.001f)
    }

    @Test
    fun headingArrowMatchesIosMovingRuleAndAttributionMatchesOpenFreeMap() {
        // iOS TrackerPinView: arrow only while moving (>= 1.5 km/h) with a finite course.
        assertFalse(showLiveHeadingArrow(speedKmh = 0f, courseDegrees = 90f))
        assertFalse(showLiveHeadingArrow(speedKmh = 1.49f, courseDegrees = 90f))
        assertTrue(showLiveHeadingArrow(speedKmh = 1.5f, courseDegrees = 90f))
        assertTrue(showLiveHeadingArrow(speedKmh = 24f, courseDegrees = -45f))
        assertFalse(showLiveHeadingArrow(speedKmh = Float.NaN, courseDegrees = 90f))
        assertFalse(showLiveHeadingArrow(speedKmh = Float.POSITIVE_INFINITY, courseDegrees = 90f))
        assertFalse(showLiveHeadingArrow(speedKmh = 8f, courseDegrees = Float.NaN))

        val vectorCredit = listOf("© OpenFreeMap · OpenMapTiles", "© OpenStreetMap contributors")
        assertEquals(vectorCredit, liveMapAttributionLines(MapStyleChoice.BRIGHT))
        assertEquals(vectorCredit, liveMapAttributionLines(MapStyleChoice.LIBERTY))
        assertEquals(vectorCredit, liveMapAttributionLines(MapStyleChoice.DARK))
        assertEquals(vectorCredit, liveMapAttributionLines(MapStyleChoice.FIORD))
        assertEquals(
            listOf("© Esri World Imagery · OpenFreeMap", "© OpenStreetMap contributors"),
            liveMapAttributionLines(MapStyleChoice.SATELLITE),
        )
    }
}
