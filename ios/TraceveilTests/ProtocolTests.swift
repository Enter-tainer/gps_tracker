import XCTest
@testable import Traceveil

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
        appendF32(101325.0)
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
        if case .gsv(let sats) = gsv {
            XCTAssertEqual(sats.count, 2)
            XCTAssertEqual(sats[0].constellation, .gb)
            XCTAssertEqual(sats[0].cn0, 38)
            XCTAssertEqual(sats[0].signalLabel, "B1I")
        } else {
            XCTFail("Expected GSV")
        }

        let epe = NmeaParser.parseLine("$PQTMEPE,2,1.50,1.20,2.80,1.92,3.39*5A")
        if case .pqtmepe(let val) = epe {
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
        XCTAssertEqual(pub?.subdata(in: 1..<29), P224.gx.bigEndian28)
        XCTAssertEqual(pub?.subdata(in: 29..<57), P224.gy.bigEndian28)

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
}
