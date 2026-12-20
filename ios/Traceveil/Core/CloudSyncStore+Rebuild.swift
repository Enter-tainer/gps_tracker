import Foundation

/// Input track descriptor for Rust `tv_rebuild_visited_regions_json`.
struct RebuildTrackInput: Encodable, Sendable {
    struct TileHeader: Encodable, Sendable {
        let tileKey: UInt32
        let pointCount: UInt32
        let firstTs: UInt32
        let lastTs: UInt32
    }

    let trackId: String
    let date: String
    let tiles: [TileHeader]
}

/// One track entry unpacked from `GET /api/tracks/all-gpsl0`.
struct AllGpsl0BundleEntry: Sendable {
    let trackId: String
    let gpsl0Bytes: Data
}

private struct RebuildRegionsResponseOnly: Decodable {
    let visitedRegions: [CloudVisitedRegion]
}

private struct RasterizeAllOutput: Sendable {
    let fogBytes: Data
    let tracks: [RebuildTrackInput]
    let allTileKeys: Set<UInt32>
}

private struct TrackRasterStep: Sendable {
    let fogBytes: Data
    let headers: [RasterizedTileHeader]
    let date: String
}

extension RustEtlBridge {
    /// Decodes `[count: u32 LE]` followed by `[idLen: u16 LE][id UTF-8][dataLen: u32 LE][blob]` entries.
    static func parseAllGpsl0Bundle(_ data: Data) throws -> [AllGpsl0BundleEntry] {
        guard data.count >= 4 else { throw CloudSyncError.invalidResponse }
        let count = Int(readU32LE(data, at: 0))
        guard count >= 0, count <= 100_000 else { throw CloudSyncError.invalidResponse }
        var out: [AllGpsl0BundleEntry] = []
        out.reserveCapacity(count)
        var off = 4
        for _ in 0 ..< count {
            guard off + 2 <= data.count else { throw CloudSyncError.invalidResponse }
            let idLen = Int(UInt16(data[off]) | (UInt16(data[off + 1]) << 8))
            off += 2
            guard off + idLen + 4 <= data.count else { throw CloudSyncError.invalidResponse }
            let idSlice = data.subdata(in: off ..< (off + idLen))
            guard let trackId = String(data: idSlice, encoding: .utf8) else { throw CloudSyncError.invalidResponse }
            off += idLen
            let dataLen = Int(readU32LE(data, at: off))
            off += 4
            guard dataLen >= 0, off + dataLen <= data.count else { throw CloudSyncError.invalidResponse }
            let blob = data.subdata(in: off ..< (off + dataLen))
            off += dataLen
            out.append(AllGpsl0BundleEntry(trackId: trackId, gpsl0Bytes: blob))
        }
        return out
    }

    /// Calls `tv_rebuild_visited_regions_json` and returns the raw UTF-8 JSON matching `PUT /api/regions/visited`.
    static func rebuildVisitedRegionsRaw(
        tracks: [RebuildTrackInput],
        tileKeyToRid: [UInt32: UInt32],
        metaFileData: Data,
        fogData: Data
    ) throws -> Data {
        let tracksJson = try JSONEncoder().encode(tracks)
        let pairsJson = try JSONSerialization.data(withJSONObject: tileKeyToRid.map { [Int($0.key), Int($0.value)] })

        var req = Data()
        req.append(Data("{\"tracks\":".utf8))
        req.append(tracksJson)
        req.append(Data(",\"tileKeyToRid\":".utf8))
        req.append(pairsJson)
        req.append(Data(",\"metaFile\":".utf8))
        req.append(metaFileData)
        req.append(Data("}".utf8))

        return try req.withUnsafeBytes { reqRaw in
            try fogData.withUnsafeBytes { fogRaw in
                let reqPtr = reqRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                let fogPtr = fogRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                let res = tv_rebuild_visited_regions_json(
                    reqPtr,
                    UInt32(req.count),
                    fogPtr,
                    UInt32(fogData.count)
                )
                return try consumeBytesResult(res)
            }
        }
    }

    private static func readU32LE(_ data: Data, at offset: Int) -> UInt32 {
        let b0 = UInt32(data[offset])
        let b1 = UInt32(data[offset + 1]) << 8
        let b2 = UInt32(data[offset + 2]) << 16
        let b3 = UInt32(data[offset + 3]) << 24
        return b0 | b1 | b2 | b3
    }
}

extension CloudSyncStore {
    /// Full cloud fog & visited-regions rebuild matching Web `rebuildGlobalFogInBrowser`.
    func rebuildGlobalFog() async throws -> FogStats {
        guard auth.isSignedIn else { throw CloudAuthError.notSignedIn }
        syncError = nil
        rebuildStage = "拉取全量 GPSL0 轨迹真源…"
        defer { rebuildStage = nil }

        let (baseUrl, _) = try await auth.validAccessToken()
        let entries = try await fetchAllGpsl0Bundle(baseUrl: baseUrl)
        let raster = try await rasterizeAllTracks(entries: entries)

        rebuildStage = "正在写回全局迷雾 global-fog.bin…"
        try await uploadRebuiltFog(baseUrl: baseUrl, fogBytes: raster.fogBytes)
        saveFogCache(raster.fogBytes, etag: nil)

        let nextRegions = await bestEffortRebuildRegions(
            baseUrl: baseUrl,
            fogBytes: raster.fogBytes,
            rebuildTracks: raster.tracks,
            allTileKeys: raster.allTileKeys
        )
        applyRebuiltCloudState(visitedRegions: nextRegions)
        return fogHandle.stats
    }

    private func fetchAllGpsl0Bundle(baseUrl: String) async throws -> [AllGpsl0BundleEntry] {
        guard let url = URL(string: "\(baseUrl)/api/tracks/all-gpsl0") else {
            throw CloudAuthError.invalidServerUrl
        }
        var req = URLRequest(url: url)
        req.timeoutInterval = 120
        let (data, resp) = try await auth.authorizedData(for: req)
        guard (200 ..< 300).contains(resp.statusCode) else {
            throw CloudSyncError.httpError(resp.statusCode, "拉取全量轨迹失败")
        }
        return try await Task.detached(priority: .userInitiated) {
            try RustEtlBridge.parseAllGpsl0Bundle(data)
        }.value
    }

    private func rasterizeAllTracks(entries: [AllGpsl0BundleEntry]) async throws -> RasterizeAllOutput {
        let dateById = Dictionary(uniqueKeysWithValues: tracks.map { ($0.id, $0.date) })
        let total = entries.count
        var fogBytes = Data()
        var rebuildTracks: [RebuildTrackInput] = []
        rebuildTracks.reserveCapacity(total)
        var allTileKeys: Set<UInt32> = []

        for (index, entry) in entries.enumerated() {
            if index == 0 || (index + 1) % 10 == 0 || index + 1 == total {
                rebuildStage = "正在重算迷雾 (\(index + 1)/\(total))…"
            }
            let safeId = entry.trackId.replacingOccurrences(of: "[^a-zA-Z0-9_.-]", with: "", options: .regularExpression)
            try? entry.gpsl0Bytes.write(to: tracksCacheDir.appendingPathComponent("\(safeId).gpsl0"), options: .atomic)

            let baseFog = fogBytes
            let knownDate = dateById[entry.trackId]
            let step = try await Task.detached(priority: .userInitiated) { () throws -> TrackRasterStep in
                let pts = try TrackCodec.decodeTrack(entry.gpsl0Bytes)
                let tilesBin = try RustEtlBridge.rasterizeTrackFogBin(pts)
                let headers = RustEtlBridge.parseTrackTileHeaders(tilesBin)
                let merged = try RustEtlBridge.mergeFogPack(baseFog: baseFog, trackTilesBin: tilesBin, incrementVisitCount: true)
                let date: String = if let knownDate, !knownDate.isEmpty {
                    knownDate
                } else if let firstTs = pts.first?.timestamp, firstTs > 0 {
                    Self.utc8DateString(unixSec: Int(firstTs))
                } else {
                    ""
                }
                return TrackRasterStep(fogBytes: merged, headers: headers, date: date)
            }.value

            fogBytes = step.fogBytes
            let tileInputs = step.headers.map {
                RebuildTrackInput.TileHeader(tileKey: $0.tileKey, pointCount: $0.pointCount, firstTs: $0.firstTs, lastTs: $0.lastTs)
            }
            rebuildTracks.append(RebuildTrackInput(trackId: entry.trackId, date: step.date, tiles: tileInputs))
            for h in step.headers {
                allTileKeys.insert(h.tileKey)
            }
        }

        if fogBytes.count < 16 {
            fogBytes = Data([0x46, 0x47, 0x50, 0x31, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
        }
        return RasterizeAllOutput(fogBytes: fogBytes, tracks: rebuildTracks, allTileKeys: allTileKeys)
    }

    private func uploadRebuiltFog(baseUrl: String, fogBytes: Data) async throws {
        guard let url = URL(string: "\(baseUrl)/api/fog") else {
            throw CloudAuthError.invalidServerUrl
        }
        var req = URLRequest(url: url)
        req.httpMethod = "PUT"
        req.setValue("application/octet-stream", forHTTPHeaderField: "Content-Type")
        req.httpBody = fogBytes
        req.timeoutInterval = 120
        let (data, resp) = try await auth.authorizedData(for: req)
        guard (200 ..< 300).contains(resp.statusCode) else {
            let detail = String(bytes: data.prefix(200), encoding: .utf8) ?? "写回全局迷雾失败"
            throw CloudSyncError.httpError(resp.statusCode, detail)
        }
    }

    private func bestEffortRebuildRegions(
        baseUrl: String,
        fogBytes: Data,
        rebuildTracks: [RebuildTrackInput],
        allTileKeys: Set<UInt32>
    ) async -> [CloudVisitedRegion]? {
        guard !allTileKeys.isEmpty, let metaData = await fetchRegionsMetaData(baseUrl: baseUrl) else { return nil }
        rebuildStage = "正在读取全球区县空间索引…"

        var byZ10: [UInt32: [UInt32]] = [:]
        for key in allTileKeys {
            let tx = Int((key >> 16) & 0xFFFF)
            let ty = Int(key & 0xFFFF)
            let z10Key = (UInt32(tx >> 5) << 16) | UInt32(ty >> 5)
            byZ10[z10Key, default: []].append(key)
        }

        var tileKeyToRid: [UInt32: UInt32] = [:]
        for (z10Key, z15Keys) in byZ10 {
            let x10 = Int((z10Key >> 16) & 0xFFFF)
            let y10 = Int(z10Key & 0xFFFF)
            let mvtData = await fetchRegionMvtTile(z: 10, x: x10, y: y10)
            guard !mvtData.isEmpty else { continue }
            if let pairs = try? RustEtlBridge.classifyMvtTile(mvtData: mvtData, z15Keys: z15Keys) {
                for (k, rid) in pairs {
                    tileKeyToRid[k] = rid
                }
            }
        }
        guard !tileKeyToRid.isEmpty else { return nil }

        rebuildStage = "正在聚合省/市/区县层级热力…"
        let rebuiltJsonOpt = await Task.detached(priority: .userInitiated) {
            try? RustEtlBridge.rebuildVisitedRegionsRaw(
                tracks: rebuildTracks,
                tileKeyToRid: tileKeyToRid,
                metaFileData: metaData,
                fogData: fogBytes
            )
        }.value
        guard let rebuiltJson = rebuiltJsonOpt else { return nil }

        guard let url = URL(string: "\(baseUrl)/api/regions/visited") else { return nil }
        var req = URLRequest(url: url)
        req.httpMethod = "PUT"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = rebuiltJson
        req.timeoutInterval = 120
        guard let (_, resp) = try? await auth.authorizedData(for: req),
              (200 ..< 300).contains(resp.statusCode),
              let parsed = try? JSONDecoder().decode(RebuildRegionsResponseOnly.self, from: rebuiltJson) else {
            return nil
        }
        return parsed.visitedRegions
    }

    private nonisolated static func utc8DateString(unixSec: Int) -> String {
        let shifted = Date(timeIntervalSince1970: TimeInterval(unixSec) + 8 * 3600)
        let fmt = DateFormatter()
        fmt.calendar = Calendar(identifier: .gregorian)
        fmt.timeZone = TimeZone(secondsFromGMT: 0)
        fmt.dateFormat = "yyyy-MM-dd"
        return fmt.string(from: shifted)
    }
}
