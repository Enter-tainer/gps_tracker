@testable import Traceveil
import XCTest

final class RustEtlTests: XCTestCase {
    private func sampleTrackPoints() -> [GpsPoint] {
        var pts: [GpsPoint] = []
        let t0: UInt32 = 1_710_000_000
        for i in 0 ..< 120 {
            let lat = 31.2304 + Double(i) * 0.00008
            let lon = 121.4737 + Double(i) * 0.00006
            let alt = 15.0 + Double(i / 4)
            pts.append(GpsPoint(
                timestamp: t0 + UInt32(i * 2),
                lat1e7: Int32((lat * 1e7).rounded()),
                lon1e7: Int32((lon * 1e7).rounded()),
                alt1e1: Int32((alt * 10).rounded())
            ))
        }
        return pts
    }

    func testGpzAndGpsl0RoundtripThroughRustFFI() throws {
        let pts = sampleTrackPoints()

        let gpz = try RustEtlBridge.encodeGpzV2(pts)
        XCTAssertGreaterThan(gpz.count, 32)
        let decodedGpz = try RustEtlBridge.decodeGpz(gpz)
        XCTAssertEqual(decodedGpz.count, pts.count)
        XCTAssertEqual(decodedGpz.first, pts.first)
        XCTAssertEqual(decodedGpz.last, pts.last)

        let gpsl0 = try RustEtlBridge.encodeGpsl0V3(pts)
        XCTAssertTrue(TrackCodec.isGpsl0(gpsl0))
        let decodedGpsl0 = try TrackCodec.decodeGpsl0(gpsl0)
        XCTAssertEqual(decodedGpsl0.count, pts.count)
        // Lossless or <=1 quantum accuracy
        XCTAssertEqual(decodedGpsl0[0].timestamp, pts[0].timestamp)
        XCTAssertLessThanOrEqual(abs(decodedGpsl0[50].lat1e7 - pts[50].lat1e7), 100)
    }

    func testSummaryFogMergeAndPngTileRender() throws {
        let pts = sampleTrackPoints()
        let summary = try RustEtlBridge.computeSummary(pts)
        XCTAssertEqual(summary.pointCount, pts.count)
        XCTAssertGreaterThan(summary.distanceM, 1000)
        XCTAssertGreaterThan(summary.elevGainM, 20)
        XCTAssertGreaterThanOrEqual(summary.overviewCoords.count, 1)

        let tilesBin = try RustEtlBridge.rasterizeTrackFogBin(pts)
        let headers = RustEtlBridge.parseTrackTileHeaders(tilesBin)
        XCTAssertGreaterThanOrEqual(headers.count, 1)

        let fogBytes = try RustEtlBridge.mergeFogPack(baseFog: Data(), trackTilesBin: tilesBin, incrementVisitCount: true)
        XCTAssertGreaterThan(fogBytes.count, 16)

        let handle = FogRendererHandle(fogPackData: fogBytes)
        XCTAssertEqual(Int(handle.stats.tileCount), headers.count)
        XCTAssertGreaterThan(handle.stats.totalCells, 0)
        XCTAssertGreaterThan(handle.stats.exploredAreaKm2, 0)

        // Render tile covering Shanghai at Z14 (high-res bilinear path) & Z12 (macro blur path)
        let pngZ14 = handle.renderTilePNG(
            FogTileRenderRequest(z: 14, x: 13721, y: 6689, useGcj02: true, style: .dark, opacity: 215)
        )
        XCTAssertNotNil(pngZ14)
        XCTAssertEqual(pngZ14?.prefix(4), Data([0x89, 0x50, 0x4E, 0x47]))

        let pngZ12 = handle.renderTilePNG(
            FogTileRenderRequest(z: 12, x: 3430, y: 1672, useGcj02: true, style: .dark, opacity: 215)
        )
        XCTAssertNotNil(pngZ12)
        XCTAssertEqual(pngZ12?.prefix(4), Data([0x89, 0x50, 0x4E, 0x47]))

        // Region choropleth renderer handle (empty ocean tile returns valid dark shroud PNG)
        let regionHandle = RegionRendererHandle(visitedRegions: [])
        let regionPng = regionHandle.renderRegionTilePNG(
            RegionTileRenderRequest(
                mvtData: Data(),
                layerId: 1,
                tileZ: 4,
                tileX: 13,
                tileY: 6,
                mvtZ: 4,
                mvtX: 13,
                mvtY: 6,
                useGcj02: true,
                shroudAlpha: 180,
                selectedRid: 0,
                outSize: 256
            )
        )
        XCTAssertNotNil(regionPng)
        XCTAssertEqual(regionPng?.prefix(4), Data([0x89, 0x50, 0x4E, 0x47]))
    }

    func testServerUrlNormalization() {
        XCTAssertEqual(CloudAuthManager.normalizeBaseUrl("example.com/"), "https://example.com")
        XCTAssertEqual(CloudAuthManager.normalizeBaseUrl("https://track.example.com///"), "https://track.example.com")
        XCTAssertEqual(CloudAuthManager.normalizeBaseUrl("http://127.0.0.1:8787/"), "http://127.0.0.1:8787")
        XCTAssertNil(CloudAuthManager.normalizeBaseUrl("   "))
    }

    func testVisitedRegionEncodesExplicitNullParentRid() throws {
        let country = CloudVisitedRegion(
            rid: 1, level: 0, parentRid: nil, country: "CN",
            nameZh: "中国", nameEn: "China",
            directChildCount: 34, leafChildCount: 2800,
            litDirectChildren: 5, litLeafChildren: 42,
            areaKm2: 9_600_000, exploredCells: 1200, exploredAreaKm2: 0.3,
            visitDays: 10, trackCount: 8, heat: 0.4,
            firstTs: 1_700_000_000, lastTs: 1_710_000_000, bbox: [73, 18, 135, 53]
        )
        let data = try JSONEncoder().encode(country)
        let json = try XCTUnwrap(String(bytes: data, encoding: .utf8))
        XCTAssertTrue(json.contains("\"parentRid\":null"), "parentRid must encode explicitly as null, got: \(json)")
    }
}
