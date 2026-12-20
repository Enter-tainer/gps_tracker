import CoreGraphics
import Foundation
import Gpsl0FFI
import UIKit

// MARK: - Rust ETL Errors & Models

enum RustEtlError: LocalizedError {
    case nullResult
    case truncatedResult
    case rustError(String)
    case jsonDecodeFailed(String)

    var errorDescription: String? {
        switch self {
        case .nullResult: "Rust FFI 返回空指针"
        case .truncatedResult: "Rust FFI 返回数据截断"
        case let .rustError(msg): "Rust ETL 错误: \(msg)"
        case let .jsonDecodeFailed(msg): "Rust ETL JSON 解析失败: \(msg)"
        }
    }
}

struct RustTrackSummary: Codable, Hashable, Sendable {
    let pointCount: Int
    let distanceM: Double
    let durationS: Int
    let elevGainM: Double
    let minEle: Double
    let maxEle: Double
    let startTime: Int
    let endTime: Int
    let minLat: Double
    let maxLat: Double
    let minLon: Double
    let maxLon: Double
    /// Multi-segment simplified overview coordinates: `[[[lon, lat], ...], ...]`.
    let overviewCoords: [[[Double]]]
}

struct RasterizedTileHeader: Hashable, Sendable {
    let tileKey: UInt32
    let pointCount: UInt32
    let firstTs: UInt32
    let lastTs: UInt32

    var tx: UInt16 { UInt16((tileKey >> 16) & 0xFFFF) }
    var ty: UInt16 { UInt16(tileKey & 0xFFFF) }

    /// Compact `[tileKey, pointCount, firstTs, lastTs]` tuple expected by `/api/tracks/upload`.
    var compactTuple: [Int] {
        [Int(tileKey), Int(pointCount), Int(firstTs), Int(lastTs)]
    }
}

struct FogStats: Codable, Hashable, Sendable {
    let version: UInt32
    let tileCount: UInt32
    let totalCells: UInt32
    let exploredAreaKm2: Double
}

enum FogRenderStyle: UInt32, CaseIterable, Identifiable, Codable {
    case dark = 0
    case midnight = 1
    case paper = 2

    var id: UInt32 { rawValue }

    var label: String {
        switch self {
        case .dark: "暗幕"
        case .midnight: "深海蓝"
        case .paper: "羊皮纸"
        }
    }
}

// MARK: - Cloud API Shared Models

struct CloudBootstrapStats: Codable, Hashable, Sendable {
    let trackCount: Int
    let totalPoints: Int
    let totalDistanceM: Double
    let totalDurationS: Int
    let totalElevGainM: Double
    let firstDate: String?
    let lastDate: String?
    let visitedTilesZ15: Int
    let exploredCellsZ21: Int
    let exploredAreaKm2: Double
}

struct CloudTrackMetadata: Codable, Identifiable, Hashable, Sendable {
    let id: String
    let date: String
    let title: String
    let source_file: String
    let point_count: Int
    let distance_m: Double
    let duration_s: Int
    let elev_gain_m: Double
    let min_ele: Double
    let max_ele: Double
    let start_time: Int
    let end_time: Int
    let min_lat: Double
    let max_lat: Double
    let min_lon: Double
    let max_lon: Double
    let r2_key: String
    let overview_coords: [[[Double]]]
    let created_at: Int
}

struct CloudVisitedRegion: Codable, Identifiable, Hashable, Sendable {
    let rid: Int
    let level: Int
    let parentRid: Int?
    let country: String
    let nameZh: String
    let nameEn: String
    let directChildCount: Int
    let leafChildCount: Int
    let litDirectChildren: Int
    let litLeafChildren: Int
    let areaKm2: Double
    let exploredCells: Int
    let exploredAreaKm2: Double
    let visitDays: Int
    let trackCount: Int
    let heat: Double
    let firstTs: Int
    let lastTs: Int
    let bbox: [Double]

    var id: Int { rid }

    var displayName: String {
        let zh = nameZh.trimmingCharacters(in: .whitespacesAndNewlines)
        return zh.isEmpty ? nameEn : zh
    }

    var levelLabel: String {
        switch level {
        case 0: "国家/地区"
        case 1: "省/州"
        case 2: "城市"
        default: "区/县"
        }
    }

    /// Explicitly encode `parentRid: null` (Swift's default `encodeIfPresent` omits `nil`,
    /// which becomes `undefined` in Cloudflare Worker D1 bindings and throws `D1_TYPE_ERROR`).
    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(rid, forKey: .rid)
        try c.encode(level, forKey: .level)
        try c.encode(parentRid, forKey: .parentRid)
        try c.encode(country, forKey: .country)
        try c.encode(nameZh, forKey: .nameZh)
        try c.encode(nameEn, forKey: .nameEn)
        try c.encode(directChildCount, forKey: .directChildCount)
        try c.encode(leafChildCount, forKey: .leafChildCount)
        try c.encode(litDirectChildren, forKey: .litDirectChildren)
        try c.encode(litLeafChildren, forKey: .litLeafChildren)
        try c.encode(areaKm2, forKey: .areaKm2)
        try c.encode(exploredCells, forKey: .exploredCells)
        try c.encode(exploredAreaKm2, forKey: .exploredAreaKm2)
        try c.encode(visitDays, forKey: .visitDays)
        try c.encode(trackCount, forKey: .trackCount)
        try c.encode(heat, forKey: .heat)
        try c.encode(firstTs, forKey: .firstTs)
        try c.encode(lastTs, forKey: .lastTs)
        try c.encode(bbox, forKey: .bbox)
    }
}

struct CloudBootstrapResponse: Codable, Sendable {
    let stats: CloudBootstrapStats
    let tracks: [CloudTrackMetadata]
    let regions: [CloudVisitedRegion]
}

struct SpatialQueryMatch: Codable, Identifiable, Hashable, Sendable {
    let trackId: String
    let matchedPoints: Int
    let firstTs: Int
    let lastTs: Int
    let minDistanceM: Double?
    let closestTs: Int?

    var id: String { trackId }

    init(
        trackId: String,
        matchedPoints: Int,
        firstTs: Int,
        lastTs: Int,
        minDistanceM: Double? = nil,
        closestTs: Int? = nil
    ) {
        self.trackId = trackId
        self.matchedPoints = matchedPoints
        self.firstTs = firstTs
        self.lastTs = lastTs
        self.minDistanceM = minDistanceM
        self.closestTs = closestTs
    }
}

struct TrackRegionClassificationResult: Codable, Sendable {
    let trackRegions: [[Int]]
    let visitedRegions: [CloudVisitedRegion]
}

// MARK: - Stateful Immutable Fog Renderer Handle

/// Thread-safe handle wrapping a decoded Rust `FogPack` for high-FPS `MKTileOverlay` rendering.
/// The underlying Rust `FogPack` is read-only after creation and freed on `deinit`.
final class FogRendererHandle: @unchecked Sendable {
    private let rawHandle: UnsafeMutableRawPointer?
    let stats: FogStats

    init(fogPackData: Data) {
        if fogPackData.isEmpty {
            rawHandle = tv_fog_handle_new(nil, 0)
        } else {
            rawHandle = fogPackData.withUnsafeBytes { raw in
                let ptr = raw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                return tv_fog_handle_new(ptr, UInt32(fogPackData.count))
            }
        }

        if let h = rawHandle,
           let res = tv_fog_handle_stats_json(h),
           let data = try? RustEtlBridge.consumeBytesResult(res),
           let decoded = try? JSONDecoder().decode(FogStats.self, from: data) {
            stats = decoded
        } else {
            stats = FogStats(version: 1, tileCount: 0, totalCells: 0, exploredAreaKm2: 0)
        }
    }

    deinit {
        if let h = rawHandle {
            tv_fog_handle_free(h)
        }
    }

    /// Render a 256×256 premultiplied RGBA fog tile directly as a `CGImage` (zero PNG encode/decode overhead).
    func renderTileCGImage(_ request: FogTileRenderRequest) -> CGImage? {
        guard let h = rawHandle, request.z >= 0, request.x >= 0, request.y >= 0, let resPtr = tv_fog_handle_render_tile(
                  h,
                  UInt32(request.z),
                  UInt32(request.x),
                  UInt32(request.y),
                  request.useGcj02 ? 1 : 0,
                  request.style.rawValue,
                  UInt32(request.opacity)
              ),
              let rgba = try? RustEtlBridge.consumeBytesResult(resPtr),
              rgba.count == 256 * 256 * 4,
              let provider = CGDataProvider(data: rgba as CFData) else { return nil }
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue)
        return CGImage(
            width: 256,
            height: 256,
            bitsPerComponent: 8,
            bitsPerPixel: 32,
            bytesPerRow: 256 * 4,
            space: colorSpace,
            bitmapInfo: bitmapInfo,
            provider: provider,
            decode: nil,
            shouldInterpolate: true,
            intent: .defaultIntent
        )
    }

    /// Render a 256×256 premultiplied RGBA fog tile as PNG data.
    func renderTilePNG(_ request: FogTileRenderRequest) -> Data? {
        guard let cg = renderTileCGImage(request) else {
            return nil
        }
        return UIImage(cgImage: cg).pngData()
    }
}

/// Thread-safe immutable handle wrapping a Rust `RegionRenderState` (rid -> heat map)
/// for high-FPS administrative region choropleth rendering (`l0`/`l1`/`l2`/`l3` MVT -> PNG).
final class RegionRendererHandle: @unchecked Sendable {
    private let rawHandle: UnsafeMutableRawPointer?

    init(visitedRegions: [CloudVisitedRegion]) {
        if visitedRegions.isEmpty {
            rawHandle = tv_region_state_new(nil, nil, 0)
        } else {
            let rids = visitedRegions.map { UInt32(max(0, $0.rid)) }
            let heats = visitedRegions.map { Float($0.heat) }
            rawHandle = rids.withUnsafeBufferPointer { rBuf in
                heats.withUnsafeBufferPointer { hBuf in
                    tv_region_state_new(rBuf.baseAddress, hBuf.baseAddress, UInt32(visitedRegions.count))
                }
            }
        }
    }

    deinit {
        if let h = rawHandle {
            tv_region_state_free(h)
        }
    }

    /// Render an administrative region MVT tile directly to a premultiplied RGBA `CGImage` (`outSize` = 256 or 512).
    /// Pass empty `mvtData` for ocean/empty tiles to emit the uniform dark shroud.
    func renderRegionTileCGImage(_ request: RegionTileRenderRequest) -> CGImage? {
        guard let h = rawHandle,
              request.tileZ >= 0, request.tileX >= 0, request.tileY >= 0,
              request.mvtZ >= 0, request.mvtX >= 0, request.mvtY >= 0 else {
            return nil
        }
        let dim = max(64, min(512, request.outSize))
        let resPtr: UnsafeMutablePointer<UInt8>? = if request.mvtData.isEmpty {
            tv_render_region_mvt_tile(
                h, nil, 0, request.layerId,
                UInt32(request.tileZ), UInt32(request.tileX), UInt32(request.tileY),
                UInt32(request.mvtZ), UInt32(request.mvtX), UInt32(request.mvtY),
                request.useGcj02 ? 1 : 0, UInt32(request.shroudAlpha), request.selectedRid, UInt32(dim)
            )
        } else {
            request.mvtData.withUnsafeBytes { raw in
                let ptr = raw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                return tv_render_region_mvt_tile(
                    h, ptr, UInt32(request.mvtData.count), request.layerId,
                    UInt32(request.tileZ), UInt32(request.tileX), UInt32(request.tileY),
                    UInt32(request.mvtZ), UInt32(request.mvtX), UInt32(request.mvtY),
                    request.useGcj02 ? 1 : 0, UInt32(request.shroudAlpha), request.selectedRid, UInt32(dim)
                )
            }
        }
        guard let rgba = try? RustEtlBridge.consumeBytesResult(resPtr),
              rgba.count == dim * dim * 4,
              let provider = CGDataProvider(data: rgba as CFData) else { return nil }
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue)
        return CGImage(
            width: dim,
            height: dim,
            bitsPerComponent: 8,
            bitsPerPixel: 32,
            bytesPerRow: dim * 4,
            space: colorSpace,
            bitmapInfo: bitmapInfo,
            provider: provider,
            decode: nil,
            shouldInterpolate: true,
            intent: .defaultIntent
        )
    }

    /// Render an administrative region MVT tile to premultiplied RGBA PNG (`outSize` = 256 or 512).
    func renderRegionTilePNG(_ request: RegionTileRenderRequest) -> Data? {
        guard let cg = renderRegionTileCGImage(request) else {
            return nil
        }
        return UIImage(cgImage: cg).pngData()
    }
}

// MARK: - Rust ETL FFI Bridge

enum RustEtlBridge {
    private static let trackTileStride = 16 + 512

    static func consumeBytesResult(_ ptr: UnsafeMutablePointer<UInt8>?) throws -> Data {
        guard let ptr else { throw RustEtlError.nullResult }
        defer { gpsl0_free_result(ptr) }

        let totalLen = Int(Data(bytes: ptr, count: 4).readUInt32LE(at: 0))
        guard totalLen >= 12 else { throw RustEtlError.truncatedResult }

        let status = Data(bytes: ptr.advanced(by: 4), count: 4).readUInt32LE(at: 0)
        let payloadLen = Int(Data(bytes: ptr.advanced(by: 8), count: 4).readUInt32LE(at: 0))
        guard 12 + payloadLen <= totalLen else { throw RustEtlError.truncatedResult }

        let payload = Data(bytes: ptr.advanced(by: 12), count: payloadLen)
        if status != 0 {
            let msg = String(data: payload, encoding: .utf8) ?? "status=\(status)"
            throw RustEtlError.rustError(msg)
        }
        return payload
    }

    private static func withPointsSoA<T>(
        _ points: [GpsPoint],
        _ body: (UnsafePointer<Int32>?, UnsafePointer<Int32>?, UnsafePointer<Int32>?, UnsafePointer<Int32>?, UInt32) throws -> T
    ) rethrows -> T {
        let n = points.count
        var ts = [Int32](repeating: 0, count: n)
        var lats = [Int32](repeating: 0, count: n)
        var lons = [Int32](repeating: 0, count: n)
        var alts = [Int32](repeating: 0, count: n)
        for i in 0 ..< n {
            let p = points[i]
            ts[i] = Int32(bitPattern: p.timestamp)
            lats[i] = p.lat1e7
            lons[i] = p.lon1e7
            alts[i] = p.alt1e1
        }
        return try ts.withUnsafeBufferPointer { tBuf in
            try lats.withUnsafeBufferPointer { latBuf in
                try lons.withUnsafeBufferPointer { lonBuf in
                    try alts.withUnsafeBufferPointer { altBuf in
                        try body(tBuf.baseAddress, latBuf.baseAddress, lonBuf.baseAddress, altBuf.baseAddress, UInt32(n))
                    }
                }
            }
        }
    }

    /// Decode GPZ V1/V2 via Rust `traceveil-etl`.
    static func decodeGpz(_ data: Data) throws -> [GpsPoint] {
        guard !data.isEmpty else { return [] }
        let resPtr: UnsafeMutablePointer<UInt8>? = data.withUnsafeBytes { raw in
            guard let base = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else { return nil }
            return tv_decode_gpz(base, UInt32(data.count))
        }
        guard let ptr = resPtr else { throw RustEtlError.nullResult }
        defer { gpsl0_free_result(ptr) }

        let totalLen = Int(Data(bytes: ptr, count: 4).readUInt32LE(at: 0))
        guard totalLen >= 12 else { throw RustEtlError.truncatedResult }
        let body = Data(bytes: ptr.advanced(by: 4), count: totalLen - 4)
        let status = body.readUInt32LE(at: 0)
        if status != 0 {
            let msgLen = Int(body.readUInt32LE(at: 4))
            let msgData = body.subdata(in: 8 ..< min(body.count, 8 + msgLen))
            throw RustEtlError.rustError(String(data: msgData, encoding: .utf8) ?? "decodeGpz failed")
        }
        let n = Int(body.readUInt32LE(at: 4))
        guard body.count >= 8 + n * 16 else { throw RustEtlError.truncatedResult }

        var points: [GpsPoint] = []
        points.reserveCapacity(n)
        let tOff = 8
        let latOff = tOff + n * 4
        let lonOff = latOff + n * 4
        let altOff = lonOff + n * 4
        for i in 0 ..< n {
            points.append(GpsPoint(
                timestamp: body.readUInt32LE(at: tOff + i * 4),
                lat1e7: body.readInt32LE(at: latOff + i * 4),
                lon1e7: body.readInt32LE(at: lonOff + i * 4),
                alt1e1: body.readInt32LE(at: altOff + i * 4)
            ))
        }
        return points
    }

    /// Encode track points into GPZ V2 binary.
    static func encodeGpzV2(_ points: [GpsPoint]) throws -> Data {
        guard !points.isEmpty else { return Data() }
        return try withPointsSoA(points) { t, lat, lon, alt, n in
            try consumeBytesResult(tv_encode_gpz_v2(t, lat, lon, alt, n))
        }
    }

    /// Encode track points into GPSL0 v3 binary (default cloud storage format).
    static func encodeGpsl0V3(_ points: [GpsPoint]) throws -> Data {
        guard !points.isEmpty else { return Data() }
        return try withPointsSoA(points) { t, lat, lon, alt, n in
            try consumeBytesResult(gpsl0_encode_v3(t, lat, lon, alt, n))
        }
    }

    /// Compute track stats & RDP-simplified overview segments (<=260 vertices).
    static func computeSummary(_ points: [GpsPoint]) throws -> RustTrackSummary {
        let jsonBytes = try withPointsSoA(points) { t, lat, lon, alt, n in
            try consumeBytesResult(tv_compute_summary_json(t, lat, lon, alt, n))
        }
        do {
            return try JSONDecoder().decode(RustTrackSummary.self, from: jsonBytes)
        } catch {
            throw RustEtlError.jsonDecodeFailed(error.localizedDescription)
        }
    }

    /// Rasterize points into Z15/Z21 TrackTiles binary format.
    static func rasterizeTrackFogBin(_ points: [GpsPoint]) throws -> Data {
        guard !points.isEmpty else { return Data([0, 0, 0, 0]) }
        return try withPointsSoA(points) { t, lat, lon, alt, n in
            try consumeBytesResult(tv_rasterize_track_fog(t, lat, lon, alt, n))
        }
    }

    /// Extract tile headers (`[tileKey, pointCount, firstTs, lastTs]`) from a TrackTiles binary blob.
    static func parseTrackTileHeaders(_ trackTilesBin: Data) -> [RasterizedTileHeader] {
        guard trackTilesBin.count >= 4 else { return [] }
        let count = Int(trackTilesBin.readUInt32LE(at: 0))
        guard count > 0, trackTilesBin.count >= 4 + count * trackTileStride else { return [] }
        var out: [RasterizedTileHeader] = []
        out.reserveCapacity(count)
        var off = 4
        for _ in 0 ..< count {
            let key = trackTilesBin.readUInt32LE(at: off)
            let pts = trackTilesBin.readUInt32LE(at: off + 4)
            let firstTs = trackTilesBin.readUInt32LE(at: off + 8)
            let lastTs = trackTilesBin.readUInt32LE(at: off + 12)
            out.append(RasterizedTileHeader(tileKey: key, pointCount: pts, firstTs: firstTs, lastTs: lastTs))
            off += trackTileStride
        }
        return out
    }

    /// Merge a TrackTiles binary blob into an existing (or empty) FGP1 global fog pack.
    static func mergeFogPack(baseFog: Data, trackTilesBin: Data, incrementVisitCount: Bool) throws -> Data {
        try baseFog.withUnsafeBytes { baseRaw in
            try trackTilesBin.withUnsafeBytes { tilesRaw in
                let basePtr = baseRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                let tilesPtr = tilesRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                let res = tv_merge_fog_pack(
                    basePtr,
                    UInt32(baseFog.count),
                    tilesPtr,
                    UInt32(trackTilesBin.count),
                    incrementVisitCount ? 1 : 0
                )
                return try consumeBytesResult(res)
            }
        }
    }

    /// Classify Z15 tile keys against a Z10 MVT (`l3`) tile. Returns `(tileKey, regionId)` pairs.
    static func classifyMvtTile(mvtData: Data, z15Keys: [UInt32]) throws -> [(UInt32, UInt32)] {
        guard !mvtData.isEmpty, !z15Keys.isEmpty else { return [] }
        let bin = try mvtData.withUnsafeBytes { mvtRaw in
            try z15Keys.withUnsafeBufferPointer { keyBuf in
                let mvtPtr = mvtRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                let res = tv_classify_mvt_tile(mvtPtr, UInt32(mvtData.count), keyBuf.baseAddress, UInt32(z15Keys.count))
                return try consumeBytesResult(res)
            }
        }
        guard bin.count >= 4 else { return [] }
        let count = Int(bin.readUInt32LE(at: 0))
        guard bin.count >= 4 + count * 8 else { return [] }
        var pairs: [(UInt32, UInt32)] = []
        pairs.reserveCapacity(count)
        for i in 0 ..< count {
            let k = bin.readUInt32LE(at: 4 + i * 8)
            let rid = bin.readUInt32LE(at: 8 + i * 8)
            pairs.append((k, rid))
        }
        return pairs
    }

    /// Run incremental administrative region classification & parent rollup in Rust.
    static func classifyTrackRegions(_ request: TrackRegionClassificationRequest) throws -> TrackRegionClassificationResult {
        // Embed the raw metaFile JSON object directly to avoid re-parsing 40k+ compact region rows in Swift.
        let pairsJson = try JSONSerialization.data(withJSONObject: request.tileKeyToRid.map { [Int($0.key), Int($0.value)] })
        let visitedJson = try JSONEncoder().encode(request.existingVisited)

        var req = Data()
        req.append(Data("{\"trackStartTime\":\(request.trackStartTime),\"trackEndTime\":\(request.trackEndTime),\"tileKeyToRid\":".utf8))
        req.append(pairsJson)
        req.append(Data(",\"metaFile\":".utf8))
        req.append(request.metaFileData)
        req.append(Data(",\"existingVisited\":".utf8))
        req.append(visitedJson)
        req.append(Data("}".utf8))

        let outBytes = try req.withUnsafeBytes { reqRaw in
            try request.trackTilesBin.withUnsafeBytes { tilesRaw in
                let reqPtr = reqRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                let tilesPtr = tilesRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                let res = tv_classify_track_regions_json(reqPtr, UInt32(req.count), tilesPtr, UInt32(request.trackTilesBin.count))
                return try consumeBytesResult(res)
            }
        }
        do {
            return try JSONDecoder().decode(TrackRegionClassificationResult.self, from: outBytes)
        } catch {
            throw RustEtlError.jsonDecodeFailed(error.localizedDescription)
        }
    }

    // MARK: - Spatial Tile Helpers

    static func z15TileKeysAround(lat: Double, lon: Double, radiusTiles: Int = 1) -> [Int] {
        let clampedLat = max(-85.05112878, min(85.05112878, lat))
        let n = Double(1 << 15)
        let fx = ((lon + 180.0) / 360.0) * n
        let latRad = clampedLat * .pi / 180.0
        let fy = (1.0 - log(tan(latRad) + 1.0 / cos(latRad)) / .pi) * 0.5 * n
        let cx = max(0, min((1 << 15) - 1, Int(floor(fx))))
        let cy = max(0, min((1 << 15) - 1, Int(floor(fy))))

        var keys: [Int] = []
        let r = max(0, min(4, radiusTiles))
        for dx in -r ... r {
            let tx = (cx + dx + (1 << 15)) & ((1 << 15) - 1)
            for dy in -r ... r {
                let ty = cy + dy
                guard ty >= 0, ty < (1 << 15) else { continue }
                keys.append((tx << 16) | ty)
            }
        }
        return keys
    }

    static func z15TileKeysForBbox(
        minLat: Double,
        minLon: Double,
        maxLat: Double,
        maxLon: Double,
        maxTiles: Int = 1600
    ) -> [Int] {
        let loLat = max(-85.05112878, min(85.05112878, min(minLat, maxLat)))
        let hiLat = max(-85.05112878, min(85.05112878, max(minLat, maxLat)))
        let loLon = max(-180.0, min(180.0, min(minLon, maxLon)))
        let hiLon = max(-180.0, min(180.0, max(minLon, maxLon)))
        let n = Double(1 << 15)
        let maxIdx = (1 << 15) - 1

        func tileXY(lat: Double, lon: Double) -> (Int, Int) {
            let fx = ((lon + 180.0) / 360.0) * n
            let rad = lat * .pi / 180.0
            let fy = (1.0 - log(tan(rad) + 1.0 / cos(rad)) / .pi) * 0.5 * n
            return (max(0, min(maxIdx, Int(floor(fx)))), max(0, min(maxIdx, Int(floor(fy)))))
        }

        let (nwX, nwY) = tileXY(lat: hiLat, lon: loLon)
        let (seX, seY) = tileXY(lat: loLat, lon: hiLon)
        var keys: [Int] = []
        for tx in min(nwX, seX) ... max(nwX, seX) {
            for ty in min(nwY, seY) ... max(nwY, seY) {
                keys.append((tx << 16) | ty)
                if keys.count >= maxTiles { return keys }
            }
        }
        return keys
    }

    static func z15TileKeysForPointRadius(
        lat: Double,
        lon: Double,
        radiusMeters: Double,
        maxTiles: Int = 1600
    ) -> [Int] {
        let pad = max(10.0, radiusMeters) * 1.15
        let dLat = pad / 111_000.0
        let dLon = pad / (111_000.0 * max(0.2, cos(lat * .pi / 180.0)))
        return z15TileKeysForBbox(
            minLat: lat - dLat,
            minLon: lon - dLon,
            maxLat: lat + dLat,
            maxLon: lon + dLon,
            maxTiles: maxTiles
        )
    }

    static func verifyPointSpatialMatch(
        queryLat: Double,
        queryLon: Double,
        radiusMeters: Double,
        candidate: SpatialQueryMatch,
        points: [GpsPoint]
    ) -> SpatialQueryMatch? {
        guard !points.isEmpty else { return nil }
        var minDist = Double.infinity
        var closestTs = candidate.firstTs
        var hitCount = 0
        var firstHitTs = Int.max
        var lastHitTs = 0

        let degPadLat = (radiusMeters * 1.5) / 111_000.0
        let degPadLon = (radiusMeters * 1.5) / (111_000.0 * max(0.2, cos(queryLat * .pi / 180.0)))

        for i in 0 ..< points.count {
            let p = points[i]
            let lat = p.latitude
            let lon = p.longitude
            let ts = Int(p.timestamp)

            if abs(lat - queryLat) <= degPadLat * 4.0, abs(lon - queryLon) <= degPadLon * 4.0 {
                let dPt = CoordTransform.haversineMeters(lat1: queryLat, lon1: queryLon, lat2: lat, lon2: lon)
                if dPt < minDist {
                    minDist = dPt
                    closestTs = ts
                }
                if dPt <= radiusMeters {
                    hitCount += 1
                    if ts < firstHitTs { firstHitTs = ts }
                    if ts > lastHitTs { lastHitTs = ts }
                }
            }

            if i > 0 {
                let prev = points[i - 1]
                let pLat = prev.latitude
                let pLon = prev.longitude
                let segMinLat = min(lat, pLat) - degPadLat
                let segMaxLat = max(lat, pLat) + degPadLat
                let segMinLon = min(lon, pLon) - degPadLon
                let segMaxLon = max(lon, pLon) + degPadLon

                if queryLat >= segMinLat, queryLat <= segMaxLat,
                   queryLon >= segMinLon, queryLon <= segMaxLon,
                   CoordTransform.haversineMeters(lat1: pLat, lon1: pLon, lat2: lat, lon2: lon) <= 500.0 {
                    let dSeg = CoordTransform.pointToSegmentDistanceMeters(
                        point: (queryLat, queryLon),
                        segStart: (pLat, pLon),
                        segEnd: (lat, lon)
                    )
                    if dSeg < minDist {
                        minDist = dSeg
                        closestTs = (Int(prev.timestamp) + ts) / 2
                    }
                }
            }
        }

        guard minDist <= radiusMeters else { return nil }
        return SpatialQueryMatch(
            trackId: candidate.trackId,
            matchedPoints: max(1, hitCount),
            firstTs: firstHitTs < Int.max ? firstHitTs : closestTs,
            lastTs: lastHitTs > 0 ? lastHitTs : closestTs,
            minDistanceM: (minDist * 10.0).rounded() / 10.0,
            closestTs: closestTs
        )
    }

    static func verifyBboxSpatialMatch(
        minCorner: (lat: Double, lon: Double),
        maxCorner: (lat: Double, lon: Double),
        candidate: SpatialQueryMatch,
        points: [GpsPoint]
    ) -> SpatialQueryMatch? {
        let loLat = min(minCorner.lat, maxCorner.lat)
        let hiLat = max(minCorner.lat, maxCorner.lat)
        let loLon = min(minCorner.lon, maxCorner.lon)
        let hiLon = max(minCorner.lon, maxCorner.lon)
        var hits = 0
        var firstHitTs = Int.max
        var lastHitTs = 0
        for p in points {
            let lat = p.latitude
            let lon = p.longitude
            if lat >= loLat, lat <= hiLat, lon >= loLon, lon <= hiLon {
                hits += 1
                let ts = Int(p.timestamp)
                if ts < firstHitTs { firstHitTs = ts }
                if ts > lastHitTs { lastHitTs = ts }
            }
        }
        guard hits > 0 else { return nil }
        return SpatialQueryMatch(
            trackId: candidate.trackId,
            matchedPoints: hits,
            firstTs: firstHitTs,
            lastTs: lastHitTs
        )
    }
}

// MARK: - Render / classification requests

/// Tile coordinates and style for one fog tile render.
struct FogTileRenderRequest {
    let z: Int
    let x: Int
    let y: Int
    let useGcj02: Bool
    let style: FogRenderStyle
    let opacity: UInt8
}

/// Tile coordinates, MVT payload and styling for one administrative-region tile render.
struct RegionTileRenderRequest {
    let mvtData: Data
    let layerId: UInt32
    let tileZ: Int
    let tileX: Int
    let tileY: Int
    let mvtZ: Int
    let mvtX: Int
    let mvtY: Int
    let useGcj02: Bool
    let shroudAlpha: UInt8
    let selectedRid: UInt32
    var outSize: Int = 512
}

/// Inputs of one incremental region classification pass.
struct TrackRegionClassificationRequest {
    let trackStartTime: Int
    let trackEndTime: Int
    let trackTilesBin: Data
    let tileKeyToRid: [UInt32: UInt32]
    let metaFileData: Data
    let existingVisited: [CloudVisitedRegion]
}
