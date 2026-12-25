@testable import Traceveil
import XCTest

final class ProtocolTests: XCTestCase {
    func testBleMuxFrameRoundtrip() throws {
        let payload = Data([0x02, 0xAB, 0xCD])
        let encoded = BleMuxCodec.encodeFrame(channel: .rpc, flags: [.resp, .fin], op: RpcOp.hello.rawValue, seq: 7, payload: payload)
        let decoded = try XCTUnwrap(BleMuxCodec.decodeFrame(encoded))
        XCTAssertEqual(decoded.channel, .rpc)
        XCTAssertTrue(decoded.flags.contains(.resp))
        XCTAssertTrue(decoded.flags.contains(.fin))
        XCTAssertEqual(decoded.op, RpcOp.hello.rawValue)
        XCTAssertEqual(decoded.seq, 7)
        XCTAssertEqual(decoded.payload, payload)
    }

    func testSysInfoParsing63Bytes() throws {
        var data = Data()
        data.append(2) // version
        func appendF64(_ v: Double) { data.appendUInt64LE(v.bitPattern) }
        func appendF32(_ v: Float) { data.appendUInt32LE(v.bitPattern) }
        appendF64(31.23041)
        appendF64(121.47370)
        appendF32(42.5)
        data.appendUInt32LE(12)
        appendF32(0.9)
        appendF32(62.4)
        appendF32(48.0)
        data.appendUInt16LE(2026)
        data.append(contentsOf: [12, 14, 12, 30, 45, 1, 1])
        appendF32(4.07)
        data.append(3) // trackingFixed
        data.appendUInt16LE(900)
        data.append(84)
        data.append(0)
        appendF32(24.5)
        appendF32(101_325.0)
        XCTAssertEqual(data.count, 63)

        let info = try BleMuxCodec.parseSysInfoPayload(data)
        XCTAssertEqual(info.version, 2)
        XCTAssertEqual(info.latitude, 31.23041, accuracy: 1e-6)
        XCTAssertEqual(info.longitude, 121.47370, accuracy: 1e-6)
        XCTAssertEqual(info.satellites, 12)
        XCTAssertEqual(info.gpsState, .trackingFixed)
        XCTAssertEqual(info.batteryPercent, 84)
        XCTAssertEqual(info.keepAliveRemainingS, 900)
        XCTAssertFalse(info.isStationary)
    }

    func testGpzV2DeltaDecode() {
        // V2 full block (0xFE) + V2 delta block (0x1F: all 4 fields changed)
        var raw = Data()
        raw.append(0xFE)
        raw.appendUInt32LE(1_700_000_000)
        raw.appendInt32LE(312_304_100)
        raw.appendInt32LE(1_214_737_000)
        raw.appendInt32LE(420)
        // Delta: dTs=+10 (zigzag 20), dLat=+5 (zigzag 10), dLon=-3 (zigzag 5), dAlt=+2 (zigzag 4)
        raw.append(0x1F)
        raw.append(contentsOf: [20, 10, 5, 4])

        let pts = TrackCodec.decodeGpz(raw)
        XCTAssertEqual(pts.count, 2)
        XCTAssertEqual(pts[1].timestamp, 1_700_000_010)
        XCTAssertEqual(pts[1].lat1e7, 312_304_105)
        XCTAssertEqual(pts[1].lon1e7, 1_214_736_997)
        XCTAssertEqual(pts[1].alt1e1, 422)
    }

    func testNmeaGsvAndPqtmEpe() {
        let gsv = NmeaParser.parseLine("$GBGSV,1,1,02,05,60,100,38,11,50,200,41,1*70")
        if case let .gsv(sats) = gsv {
            XCTAssertEqual(sats.count, 2)
            XCTAssertEqual(sats[0].constellation, .gb)
            XCTAssertEqual(sats[0].cn0, 38)
            XCTAssertEqual(sats[0].signalLabel, "B1I")
        } else {
            XCTFail("Expected GSV")
        }

        let epe = NmeaParser.parseLine("$PQTMEPE,2,1.50,1.20,2.80,1.92,3.39*5A")
        if case let .pqtmepe(val) = epe {
            XCTAssertEqual(val.epe2dM, 1.92, accuracy: 0.01)
            XCTAssertEqual(val.epe3dM, 3.39, accuracy: 0.01)
        } else {
            XCTFail("Expected PQTMEPE")
        }
    }

    func testP224GeneratorAndUnpack() {
        // Private key = 1 => public key must equal (Gx, Gy)
        var one = Data(repeating: 0, count: 28)
        one[27] = 1
        let pub = P224.publicKey(forPrivateKey: one)
        XCTAssertEqual(pub?.count, 57)
        XCTAssertEqual(pub?.first, 0x04)
        XCTAssertEqual(pub?.subdata(in: 1 ..< 29), P224.gx.bigEndian28)
        XCTAssertEqual(pub?.subdata(in: 29 ..< 57), P224.gy.bigEndian28)

        let bundle = FindMyKeyCodec.generate()
        XCTAssertEqual(bundle.packed.count, 68)
        let unpacked = FindMyKeyCodec.unpack(bundle.packed)
        XCTAssertEqual(unpacked?.publicKey, bundle.publicKey)
    }

    func testCoordTransformGcj02() {
        // Beijing Tiananmen (inside China) should shift ~300-600m in GCJ-02
        let bjLat = 39.908722
        let bjLon = 116.397499
        XCTAssertFalse(CoordTransform.outOfChina(lat: bjLat, lon: bjLon))
        let gcj = CoordTransform.wgs84ToGcj02(lat: bjLat, lon: bjLon)
        let shiftM = CoordTransform.haversineMeters(lat1: bjLat, lon1: bjLon, lat2: gcj.lat, lon2: gcj.lon)
        XCTAssertGreaterThan(shiftM, 200.0)
        XCTAssertLessThan(shiftM, 800.0)

        let back = CoordTransform.gcj02ToWgs84(lat: gcj.lat, lon: gcj.lon)
        XCTAssertEqual(back.lat, bjLat, accuracy: 1e-4)
        XCTAssertEqual(back.lon, bjLon, accuracy: 1e-4)

        // Tokyo (outside China) should remain untouched in .auto mode
        let tyLat = 35.681236
        let tyLon = 139.767125
        XCTAssertTrue(CoordTransform.outOfChina(lat: tyLat, lon: tyLon))
        let tyDisplay = CoordTransform.displayCoordinate(lat: tyLat, lon: tyLon, mode: .auto)
        XCTAssertEqual(tyDisplay.latitude, tyLat, accuracy: 1e-9)
        XCTAssertEqual(tyDisplay.longitude, tyLon, accuracy: 1e-9)
    }

    func testAgnssInfoV1AndV2ParsingAndValidity() throws {
        // v1 (16-byte) backwards compatibility
        var v1 = Data()
        v1.append(1) // version
        v1.append(1) // LC76G EPO
        v1.append(3) // verifiedOk
        v1.append(0) // err
        v1.appendUInt16LE(1200)
        v1.appendUInt16LE(1200)
        v1.appendUInt16LE(12) // gps
        v1.appendUInt16LE(12) // glo
        v1.appendUInt16LE(12) // gal
        v1.appendUInt16LE(12) // bds
        let parsedV1 = try BleMuxCodec.parseAgnssInfoPayload(v1)
        XCTAssertEqual(parsedV1.version, 1)
        XCTAssertEqual(parsedV1.startUtc, 0)
        XCTAssertEqual(parsedV1.expiresUtc, 0)
        XCTAssertEqual(parsedV1.validityStatus(), .verifiedNoTimestamp)
        XCTAssertFalse(parsedV1.needsAutoRenew())

        // v2 (24-byte) with start_utc & expires_utc (uniform 3-day: 12 sets = 72h each)
        let startUtc: UInt32 = 1_800_000_000
        let now = Date(timeIntervalSince1970: TimeInterval(startUtc + 19 * 3600)) // 19h elapsed -> 2d 5h left
        let expires3d: UInt32 = startUtc + 12 * 21600
        var v2 = v1
        v2[0] = 2
        v2.appendUInt32LE(startUtc)
        v2.appendUInt32LE(expires3d)
        let parsedV2 = try BleMuxCodec.parseAgnssInfoPayload(v2)
        XCTAssertEqual(parsedV2.version, 2)
        XCTAssertEqual(parsedV2.startUtc, startUtc)
        XCTAssertEqual(parsedV2.expiresUtc, expires3d)
        XCTAssertFalse(parsedV2.needsAutoRenew(now: now))
        XCTAssertEqual(parsedV2.headlineSummary(now: now), "全星座有效 · 剩余 2 天 5 小时")

        // Mixed long-cycle (GPS 38 sets = 9.5d, GLO 38, GAL 28 = 7d, BDS 12 = 3d):
        // At +54h (2d 6h elapsed): BDS has 18h left (< 24h) while GPS has 7d 6h left -> triggers auto-renew!
        var v2Mixed = Data()
        v2Mixed.append(2); v2Mixed.append(1); v2Mixed.append(3); v2Mixed.append(0)
        v2Mixed.appendUInt16LE(3000); v2Mixed.appendUInt16LE(3000)
        v2Mixed.appendUInt16LE(38) // gps
        v2Mixed.appendUInt16LE(38) // glo
        v2Mixed.appendUInt16LE(28) // gal
        v2Mixed.appendUInt16LE(12) // bds
        v2Mixed.appendUInt32LE(startUtc)
        v2Mixed.appendUInt32LE(startUtc + 38 * 21600)
        let parsedMixed = try BleMuxCodec.parseAgnssInfoPayload(v2Mixed)
        let earlyNow = Date(timeIntervalSince1970: TimeInterval(startUtc + 16 * 3600))
        XCTAssertFalse(parsedMixed.needsAutoRenew(now: earlyNow))
        XCTAssertEqual(parsedMixed.headlineSummary(now: earlyNow), "全星座有效 · 最长剩 8 天 20 小时")
        let bdsSoonNow = Date(timeIntervalSince1970: TimeInterval(startUtc + 54 * 3600))
        XCTAssertTrue(parsedMixed.needsAutoRenew(now: bdsSoonNow))
        XCTAssertEqual(parsedMixed.headlineSummary(now: bdsSoonNow), "部分星座即将过期 · 最短剩 18 小时")
        let bdsExpiredNow = Date(timeIntervalSince1970: TimeInterval(startUtc + 80 * 3600))
        XCTAssertTrue(parsedMixed.needsAutoRenew(now: bdsExpiredNow))
        XCTAssertTrue(parsedMixed.headlineSummary(now: bdsExpiredNow).hasPrefix("部分星座已过期"))

        // All expired triggers auto-renew
        let allExpiredNow = Date(timeIntervalSince1970: TimeInterval(startUtc + 40 * 21600))
        XCTAssertEqual(parsedMixed.validityStatus(now: allExpiredNow), .expired)
        XCTAssertTrue(parsedMixed.needsAutoRenew(now: allExpiredNow))
    }

    @MainActor
    func testLiveTrailSplitsOnBackgroundTimeGapAndSpatialJump() {
        var segs: [[PreviewCoord]] = []
        var lastAt: Date?
        var brk = false
        let t0 = Date(timeIntervalSince1970: 1_700_000_000)

        func append(_ lat: Double, _ lon: Double, at time: Date) {
            BleManager.appendLiveTrailSample(
                segments: &segs,
                lastSampleAt: &lastAt,
                breakPending: &brk,
                coord: PreviewCoord(lat: lat, lon: lon),
                at: time
            )
        }

        // Normal continuous motion (each ~11 m apart, 1s apart) stays in segment 0
        append(31.2300, 121.4700, at: t0)
        append(31.2301, 121.4700, at: t0.addingTimeInterval(1))
        append(31.2302, 121.4700, at: t0.addingTimeInterval(2))
        XCTAssertEqual(segs.count, 1)
        XCTAssertEqual(segs[0].count, 3)

        // Explicit background break forces a new segment even if close in time
        brk = true
        append(31.2400, 121.4800, at: t0.addingTimeInterval(5))
        append(31.2401, 121.4800, at: t0.addingTimeInterval(6))
        XCTAssertEqual(segs.count, 2)
        XCTAssertEqual(segs[1].count, 2)

        // Time gap > 20s forces a new segment
        append(31.2402, 121.4800, at: t0.addingTimeInterval(40))
        append(31.2403, 121.4800, at: t0.addingTimeInterval(41))
        XCTAssertEqual(segs.count, 3)

        // Spatial jump > 250m within 1s forces a new segment
        append(31.2500, 121.4900, at: t0.addingTimeInterval(42))
        XCTAssertEqual(segs.count, 4)
    }

    func testTrackProfileCapabilitiesAndRawValues() {
        XCTAssertEqual(TrackProfile(rawValue: 0), .auto)
        XCTAssertEqual(TrackProfile(rawValue: 1), .walk)
        XCTAssertEqual(TrackProfile(rawValue: 2), .flight)
        XCTAssertNil(TrackProfile(rawValue: 3))
        XCTAssertTrue(DeviceCapabilities(rawValue: 1 << 6).contains(.trackProfile))
        XCTAssertEqual(RpcOp.getProfile.rawValue, 0x0C)
        XCTAssertEqual(RpcOp.setProfile.rawValue, 0x0D)
    }

    func testDisplayBrightnessCapabilitiesAndRawValues() {
        XCTAssertEqual(DisplayBrightnessMode(rawValue: 0), .auto)
        XCTAssertEqual(DisplayBrightnessMode(rawValue: 1), .dim)
        XCTAssertEqual(DisplayBrightnessMode(rawValue: 2), .normal)
        XCTAssertEqual(DisplayBrightnessMode(rawValue: 3), .bright)
        XCTAssertNil(DisplayBrightnessMode(rawValue: 4))
        XCTAssertTrue(DeviceCapabilities(rawValue: 1 << 7).contains(.displayBrightness))
        XCTAssertEqual(RpcOp.getBrightness.rawValue, 0x0E)
        XCTAssertEqual(RpcOp.setBrightness.rawValue, 0x0F)
    }

    func testCasicAidIniBuildAndPacketParsing() {
        let aidIni = CasicAgnssCodec.createAidIniPacket(
            latitude: 31.2304,
            longitude: 121.4737,
            altitude: 15.0,
            now: Date(timeIntervalSince1970: 1_760_000_000)
        )
        XCTAssertEqual(aidIni.count, 66)
        XCTAssertEqual(aidIni[0], 0xBA)
        XCTAssertEqual(aidIni[1], 0xCE)
        XCTAssertEqual(aidIni.readUInt16LE(at: 2), 56)
        XCTAssertEqual(aidIni[4], 0x0B)
        XCTAssertEqual(aidIni[5], 0x01)
        XCTAssertEqual(aidIni[6 + 55], 0b0110_0011) // hasPos bit set

        let ephPayload = Data(repeating: 0x5A, count: 72)
        let ephPkt = CasicAgnssCodec.buildPacket(classId: 0x08, messageId: 0x07, payload: ephPayload)
        var badPkt = ephPkt
        badPkt[badPkt.count - 1] ^= 0xFF

        var stream = Data([0x00, 0xFF]) // leading noise
        stream.append(aidIni)
        stream.append(badPkt) // corrupt checksum must be skipped
        stream.append(ephPkt)

        let parsed = CasicAgnssCodec.parsePackets(stream)
        XCTAssertEqual(parsed.count, 2)
        XCTAssertEqual(parsed[0], aidIni)
        XCTAssertEqual(parsed[1], ephPkt)
    }

    func testSpatialVerificationPointAndBbox() {
        let d = CoordTransform.pointToSegmentDistanceMeters(
            point: (31.2305, 121.4705),
            segStart: (31.2300, 121.4700),
            segEnd: (31.2300, 121.4710)
        )
        XCTAssertEqual(d, 55.66, accuracy: 1.5)

        let cand = SpatialQueryMatch(trackId: "t1", matchedPoints: 5, firstTs: 1000, lastTs: 1010)
        let pts = [
            GpsPoint(timestamp: 1000, lat1e7: 312_300_000, lon1e7: 1_214_700_000, alt1e1: 100),
            GpsPoint(timestamp: 1005, lat1e7: 312_300_000, lon1e7: 1_214_720_000, alt1e1: 100)
        ]
        let hit = RustEtlBridge.verifyPointSpatialMatch(
            queryLat: 31.2305,
            queryLon: 121.4710,
            radiusMeters: 100.0,
            candidate: cand,
            points: pts
        )
        XCTAssertNotNil(hit)
        XCTAssertEqual(hit?.minDistanceM ?? 0, 55.7, accuracy: 1.5)
        XCTAssertEqual(hit?.closestTs, 1002)

        let miss = RustEtlBridge.verifyPointSpatialMatch(
            queryLat: 31.2305,
            queryLon: 121.4710,
            radiusMeters: 30.0,
            candidate: cand,
            points: pts
        )
        XCTAssertNil(miss)

        let bboxHit = RustEtlBridge.verifyBboxSpatialMatch(
            minCorner: (31.229, 121.469),
            maxCorner: (31.231, 121.471),
            candidate: cand,
            points: pts
        )
        XCTAssertEqual(bboxHit?.matchedPoints, 1)
        XCTAssertEqual(bboxHit?.firstTs, 1000)

        let keys = RustEtlBridge.z15TileKeysForPointRadius(lat: 31.2304, lon: 121.4737, radiusMeters: 200.0)
        XCTAssertFalse(keys.isEmpty)
    }

    func testParseAllGpsl0Bundle() throws {
        var raw = Data()
        raw.append(contentsOf: [2, 0, 0, 0]) // count = 2
        let id1 = Data("2026-12-19".utf8)
        let blob1 = Data([1, 2, 3, 4])
        raw.append(contentsOf: [UInt8(id1.count), 0])
        raw.append(id1)
        raw.append(contentsOf: [UInt8(blob1.count), 0, 0, 0])
        raw.append(blob1)

        let id2 = Data("2026-12-20".utf8)
        let blob2 = Data([9, 8, 7])
        raw.append(contentsOf: [UInt8(id2.count), 0])
        raw.append(id2)
        raw.append(contentsOf: [UInt8(blob2.count), 0, 0, 0])
        raw.append(blob2)

        let parsed = try RustEtlBridge.parseAllGpsl0Bundle(raw)
        XCTAssertEqual(parsed.count, 2)
        XCTAssertEqual(parsed[0].trackId, "2026-12-19")
        XCTAssertEqual(parsed[0].gpsl0Bytes, blob1)
        XCTAssertEqual(parsed[1].trackId, "2026-12-20")
        XCTAssertEqual(parsed[1].gpsl0Bytes, blob2)
    }

    func testTerminalRefreshGrantErrorDetection() {
        XCTAssertTrue(CloudAuthManager.isTerminalRefreshGrantError(errorCode: "invalid_grant", description: "grant not found"))
        XCTAssertTrue(CloudAuthManager.isTerminalRefreshGrantError(errorCode: "INVALID_CLIENT", description: nil))
        XCTAssertTrue(CloudAuthManager.isTerminalRefreshGrantError(errorCode: nil, description: "Grant Not Found"))
        XCTAssertFalse(CloudAuthManager.isTerminalRefreshGrantError(errorCode: "temporarily_unavailable", description: "try again"))
        XCTAssertFalse(CloudAuthManager.isTerminalRefreshGrantError(errorCode: nil, description: nil))
    }
}
