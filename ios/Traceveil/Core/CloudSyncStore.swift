import Foundation
import SwiftUI

enum CloudSyncError: LocalizedError {
    case httpError(Int, String)
    case emptyTrack
    case invalidResponse

    var errorDescription: String? {
        switch self {
        case let .httpError(code, msg): "云端请求失败 (HTTP \(code)): \(msg)"
        case .emptyTrack: "轨迹中无有效坐标点"
        case .invalidResponse: "云端返回数据格式异常"
        }
    }
}

private struct UploadMetaBody: Encodable {
    let track: CloudTrackMetadata
    let tiles: [[Int]]
    let trackRegions: [[Int]]?
    let visitedRegions: [CloudVisitedRegion]?
}

private struct UploadTrackResponse: Decodable {
    let ok: Bool?
    let track: CloudTrackMetadata?
    let error: String?
}

private struct SpatialQueryResponse: Decodable {
    let matches: [SpatialQueryMatch]
}

private struct RegionTileVersionResponse: Decodable {
    let version: String?
}

private final class MvtTileMemoryCache: @unchecked Sendable {
    private let cache: NSCache<NSString, NSData> = {
        let c = NSCache<NSString, NSData>()
        c.countLimit = 256
        return c
    }()

    func get(_ key: String) -> Data? {
        cache.object(forKey: key as NSString) as Data?
    }

    func set(_ data: Data, forKey key: String) {
        cache.setObject(data as NSData, forKey: key as NSString)
    }

    func removeAll() {
        cache.removeAllObjects()
    }
}

/// Inputs of one best-effort administrative-region classification pass after a track upload.
private struct RegionClassificationJob {
    let baseUrl: String
    let trackStartTime: Int
    let trackEndTime: Int
    let trackTilesBin: Data
    let tileHeaders: [RasterizedTileHeader]
    let existingVisited: [CloudVisitedRegion]
}

@MainActor
final class CloudSyncStore: ObservableObject {
    @Published private(set) var stats: CloudBootstrapStats?
    @Published private(set) var tracks: [CloudTrackMetadata] = []
    @Published private(set) var visitedRegions: [CloudVisitedRegion] = []
    @Published private(set) var fogHandle: FogRendererHandle
    @Published private(set) var fogRevision: Int = 0
    @Published private(set) var regionHandle: RegionRendererHandle
    @Published private(set) var regionRevision: Int = 0

    @Published private(set) var isRefreshing = false
    @Published private(set) var lastSyncedAt: Date?
    @Published private(set) var activeIngestStage: String?
    @Published var rebuildStage: String?
    @Published private(set) var ingestingRecordIds: Set<UUID> = []
    @Published var syncError: String?

    let auth: CloudAuthManager
    private let fm = FileManager.default
    private var cachedFogBytes: Data = .init()
    private var cachedFogEtag: String?
    private var cachedMvtVersion: String?
    private nonisolated let mvtMemCache = MvtTileMemoryCache()
    private var inFlightMvtTasks: [String: Task<Data, Never>] = [:]

    private var cacheDir: URL {
        let docs = fm.urls(for: .documentDirectory, in: .userDomainMask).first!
        let dir = docs.appendingPathComponent("CloudCache", isDirectory: true)
        try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    var tracksCacheDir: URL {
        let dir = cacheDir.appendingPathComponent("tracks", isDirectory: true)
        try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private var mvtCacheDir: URL {
        let dir = cacheDir.appendingPathComponent("mvt", isDirectory: true)
        try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private var bootstrapFileURL: URL { cacheDir.appendingPathComponent("bootstrap.json") }
    private var fogFileURL: URL { cacheDir.appendingPathComponent("global-fog.bin") }
    private var fogEtagURL: URL { cacheDir.appendingPathComponent("fog.etag") }
    private var regionsMetaURL: URL { cacheDir.appendingPathComponent("regions-meta.json") }

    init(auth: CloudAuthManager) {
        self.auth = auth
        fogHandle = FogRendererHandle(fogPackData: Data())
        regionHandle = RegionRendererHandle(visitedRegions: [])
        loadOfflineCache()
    }

    func rebuildRegionHandle() {
        regionHandle = RegionRendererHandle(visitedRegions: visitedRegions)
        regionRevision &+= 1
    }
}

// MARK: - Sync operations

extension CloudSyncStore {
    // MARK: - Offline Cache Persistence

    func loadOfflineCache() {
        if let data = try? Data(contentsOf: bootstrapFileURL),
           let decoded = try? JSONDecoder().decode(CloudBootstrapResponse.self, from: data) {
            stats = decoded.stats
            tracks = decoded.tracks
            visitedRegions = decoded.regions
            rebuildRegionHandle()
        }
        if let fogData = try? Data(contentsOf: fogFileURL), !fogData.isEmpty {
            cachedFogBytes = fogData
            fogHandle = FogRendererHandle(fogPackData: fogData)
            fogRevision &+= 1
        }
        if let etag = try? String(contentsOf: fogEtagURL, encoding: .utf8) {
            cachedFogEtag = etag.trimmingCharacters(in: .whitespacesAndNewlines)
        }
        if let attrs = try? fm.attributesOfItem(atPath: bootstrapFileURL.path),
           let mdate = attrs[.modificationDate] as? Date {
            lastSyncedAt = mdate
        }
    }

    func clearOfflineCache() {
        try? fm.removeItem(at: cacheDir)
        stats = nil
        tracks = []
        visitedRegions = []
        cachedFogBytes = Data()
        cachedFogEtag = nil
        fogHandle = FogRendererHandle(fogPackData: Data())
        fogRevision &+= 1
        regionHandle = RegionRendererHandle(visitedRegions: [])
        regionRevision &+= 1
        mvtMemCache.removeAll()
        inFlightMvtTasks.values.forEach { $0.cancel() }
        inFlightMvtTasks.removeAll()
        lastSyncedAt = nil
        syncError = nil
    }

    func saveBootstrapCache(_ bootstrap: CloudBootstrapResponse) {
        if let data = try? JSONEncoder().encode(bootstrap) {
            try? data.write(to: bootstrapFileURL, options: .atomic)
        }
    }

    func saveFogCache(_ data: Data, etag: String?) {
        cachedFogBytes = data
        try? data.write(to: fogFileURL, options: .atomic)
        if let etag, !etag.isEmpty {
            cachedFogEtag = etag
            try? etag.write(to: fogEtagURL, atomically: true, encoding: .utf8)
        } else {
            cachedFogEtag = nil
            try? fm.removeItem(at: fogEtagURL)
        }
        fogHandle = FogRendererHandle(fogPackData: data)
        fogRevision &+= 1
    }

    // MARK: - Refresh Bootstrap + Global Fog

    func refreshFromCloud(trackStore: LocalTrackStore? = nil) async {
        guard auth.isSignedIn else { return }
        if isRefreshing { return }
        isRefreshing = true
        syncError = nil
        defer { isRefreshing = false }

        do {
            let (baseUrl, _) = try await auth.validAccessToken()
            guard let bootUrl = URL(string: "\(baseUrl)/api/bootstrap"),
                  let fogUrl = URL(string: "\(baseUrl)/api/fog") else {
                throw CloudAuthError.invalidServerUrl
            }

            // 1. Fetch /api/bootstrap
            var bootReq = URLRequest(url: bootUrl)
            bootReq.setValue("application/json", forHTTPHeaderField: "Accept")
            bootReq.timeoutInterval = 30
            let (bootData, bootResp) = try await auth.authorizedData(for: bootReq)
            guard (200 ..< 300).contains(bootResp.statusCode) else {
                throw CloudSyncError.httpError(bootResp.statusCode, String(bytes: bootData.prefix(200), encoding: .utf8) ?? "<non-UTF-8>")
            }
            let decoded = try JSONDecoder().decode(CloudBootstrapResponse.self, from: bootData)
            stats = decoded.stats
            tracks = decoded.tracks
            visitedRegions = decoded.regions
            rebuildRegionHandle()
            saveBootstrapCache(decoded)
            trackStore?.reconcileWithCloudTracks(decoded.tracks)

            // 2. Fetch /api/fog (ETag-aware)
            var fogReq = URLRequest(url: fogUrl)
            fogReq.timeoutInterval = 45
            if let etag = cachedFogEtag, !etag.isEmpty, !cachedFogBytes.isEmpty {
                fogReq.setValue(etag, forHTTPHeaderField: "If-None-Match")
            }
            let (fogData, fogResp) = try await auth.authorizedData(for: fogReq)
            if fogResp.statusCode == 304 {
                // Local fog cache is already up to date.
            } else if (200 ..< 300).contains(fogResp.statusCode) {
                let newEtag = fogResp.value(forHTTPHeaderField: "ETag")
                saveFogCache(fogData, etag: newEtag)
            } else {
                throw CloudSyncError.httpError(fogResp.statusCode, "获取迷雾数据失败")
            }

            lastSyncedAt = Date()
        } catch {
            syncError = error.localizedDescription
        }
    }

    // MARK: - Full Client-Side Rust ETL + Cloud Ingestion

    func ingestLocalTrack(_ record: StoredTrackRecord, trackStore: LocalTrackStore) async throws -> CloudTrackMetadata {
        guard auth.isSignedIn else { throw CloudAuthError.notSignedIn }
        ingestingRecordIds.insert(record.id)
        syncError = nil
        defer {
            ingestingRecordIds.remove(record.id)
            if ingestingRecordIds.isEmpty {
                activeIngestStage = nil
            }
        }

        let rawURL = trackStore.rawURL(for: record)
        let rawData = try Data(contentsOf: rawURL)
        let fileName = record.sourceName

        // Step 1: Rust decode + GPSL0 v3 encode + summary + Z15/Z21 fog rasterization off main thread
        activeIngestStage = "Rust 正在解析、压缩并光栅化轨迹…"
        struct EtlOutput: Sendable {
            let points: [GpsPoint]
            let gpsl0Bytes: Data
            let summary: RustTrackSummary
            let trackTilesBin: Data
            let tileHeaders: [RasterizedTileHeader]
            let trackId: String
            let date: String
            let title: String
        }

        let etl: EtlOutput = try await Task.detached(priority: .userInitiated) {
            let isGpsl0 = TrackCodec.isGpsl0(rawData)
            let points = try TrackCodec.decodeTrack(rawData)
            guard !points.isEmpty else { throw CloudSyncError.emptyTrack }
            let gpsl0Bytes = isGpsl0 ? rawData : try RustEtlBridge.encodeGpsl0V3(points)
            let summary = try RustEtlBridge.computeSummary(points)
            let trackTilesBin = try RustEtlBridge.rasterizeTrackFogBin(points)
            let tileHeaders = RustEtlBridge.parseTrackTileHeaders(trackTilesBin)
            let inferred = Self.inferTrackIdentity(fileName: fileName, points: points)
            return EtlOutput(
                points: points,
                gpsl0Bytes: gpsl0Bytes,
                summary: summary,
                trackTilesBin: trackTilesBin,
                tileHeaders: tileHeaders,
                trackId: inferred.id,
                date: inferred.date,
                title: inferred.title
            )
        }.value

        // Step 2: Fetch fresh latest global-fog.bin so we never overwrite another client's fog
        activeIngestStage = "正在拉取最新云端迷雾…"
        let (baseUrl, _) = try await auth.validAccessToken()
        let freshFog = try await fetchFreshFogBytes(baseUrl: baseUrl)
        let alreadyExistsInCloud = tracks.contains { $0.id == etl.trackId }

        activeIngestStage = "正在合并 Z15/Z21 全局迷雾…"
        let mergedFog: Data = try await Task.detached(priority: .userInitiated) {
            try RustEtlBridge.mergeFogPack(
                baseFog: freshFog,
                trackTilesBin: etl.trackTilesBin,
                incrementVisitCount: !alreadyExistsInCloud
            )
        }.value

        // Step 3: Best-effort global administrative region classification (MVT v2 + Rust PiP)
        var trackRegionsOut: [[Int]]?
        var visitedRegionsOut: [CloudVisitedRegion]?
        if !etl.tileHeaders.isEmpty {
            activeIngestStage = "正在匹配全球行政区划…"
            if let classified = await bestEffortClassifyRegions(
                RegionClassificationJob(
                    baseUrl: baseUrl,
                    trackStartTime: etl.summary.startTime,
                    trackEndTime: etl.summary.endTime,
                    trackTilesBin: etl.trackTilesBin,
                    tileHeaders: etl.tileHeaders,
                    existingVisited: visitedRegions
                )
            ) {
                trackRegionsOut = classified.trackRegions
                visitedRegionsOut = classified.visitedRegions
            }
        }

        // Step 4: Construct multipart/form-data and POST /api/tracks/upload
        activeIngestStage = "正在上传至云端…"
        let nowSec = Int(Date().timeIntervalSince1970)
        let trackMeta = CloudTrackMetadata(
            id: etl.trackId,
            date: etl.date,
            title: etl.title,
            source_file: fileName,
            point_count: etl.summary.pointCount,
            distance_m: etl.summary.distanceM,
            duration_s: etl.summary.durationS,
            elev_gain_m: etl.summary.elevGainM,
            min_ele: etl.summary.minEle,
            max_ele: etl.summary.maxEle,
            start_time: etl.summary.startTime,
            end_time: etl.summary.endTime,
            min_lat: etl.summary.minLat,
            max_lat: etl.summary.maxLat,
            min_lon: etl.summary.minLon,
            max_lon: etl.summary.maxLon,
            r2_key: "d1://track_blobs/\(etl.trackId)",
            overview_coords: etl.summary.overviewCoords,
            created_at: nowSec
        )

        let metaBody = UploadMetaBody(
            track: trackMeta,
            tiles: etl.tileHeaders.map(\.compactTuple),
            trackRegions: trackRegionsOut,
            visitedRegions: visitedRegionsOut
        )
        let metaJson = try JSONEncoder().encode(metaBody)

        let boundary = "----TraceveilIOS\(UUID().uuidString.replacingOccurrences(of: "-", with: ""))"
        var body = Data()
        func appendField(name: String, filename: String? = nil, contentType: String? = nil, data: Data) {
            body.append(Data("--\(boundary)\r\n".utf8))
            if let filename {
                body.append(Data("Content-Disposition: form-data; name=\"\(name)\"; filename=\"\(filename)\"\r\n".utf8))
            } else {
                body.append(Data("Content-Disposition: form-data; name=\"\(name)\"\r\n".utf8))
            }
            if let contentType {
                body.append(Data("Content-Type: \(contentType)\r\n".utf8))
            }
            body.append(Data("\r\n".utf8))
            body.append(data)
            body.append(Data("\r\n".utf8))
        }

        appendField(name: "gpsl0", filename: "\(etl.trackId).gpsl0", contentType: "application/octet-stream", data: etl.gpsl0Bytes)
        appendField(name: "meta", data: metaJson)
        if mergedFog.count >= 16 {
            appendField(name: "fog", filename: "global-fog.bin", contentType: "application/octet-stream", data: mergedFog)
        }
        body.append(Data("--\(boundary)--\r\n".utf8))

        guard let uploadUrl = URL(string: "\(baseUrl)/api/tracks/upload") else {
            throw CloudAuthError.invalidServerUrl
        }
        var req = URLRequest(url: uploadUrl)
        req.httpMethod = "POST"
        req.setValue("multipart/form-data; boundary=\(boundary)", forHTTPHeaderField: "Content-Type")
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        req.httpBody = body
        req.timeoutInterval = 120

        let (respData, resp) = try await auth.authorizedData(for: req)
        guard (200 ..< 300).contains(resp.statusCode) else {
            throw CloudSyncError.httpError(resp.statusCode, String(bytes: respData.prefix(240), encoding: .utf8) ?? "<non-UTF-8>")
        }
        let parsed = try JSONDecoder().decode(UploadTrackResponse.self, from: respData)
        let finalTrack = parsed.track ?? trackMeta

        // Step 5: Update local caches immediately so Explore map reflects the new track instantly
        try? etl.gpsl0Bytes.write(to: tracksCacheDir.appendingPathComponent("\(finalTrack.id).gpsl0"), options: .atomic)
        saveFogCache(mergedFog, etag: nil)
        upsertTrackLocally(finalTrack, updatedRegions: visitedRegionsOut)
        trackStore.markUploaded(recordId: record.id, cloudTrackId: finalTrack.id)
        lastSyncedAt = Date()
        return finalTrack
    }

    func ingestAllPending(trackStore: LocalTrackStore) async -> (succeeded: Int, failed: Int, lastError: String?) {
        let pending = trackStore.tracks.filter { !$0.isUploaded }
        var succeeded = 0
        var failed = 0
        var lastErr: String?
        for rec in pending {
            do {
                _ = try await ingestLocalTrack(rec, trackStore: trackStore)
                succeeded += 1
            } catch {
                failed += 1
                lastErr = error.localizedDescription
            }
        }
        return (succeeded, failed, lastErr)
    }

    // MARK: - On-Demand Cloud Track Points & Spatial Query

    func loadCloudTrackPoints(trackId: String) async throws -> [GpsPoint] {
        let safeId = trackId.replacingOccurrences(of: "[^a-zA-Z0-9_.-]", with: "", options: .regularExpression)
        let localFile = tracksCacheDir.appendingPathComponent("\(safeId).gpsl0")
        if let cached = try? Data(contentsOf: localFile), !cached.isEmpty {
            return try await Task.detached(priority: .userInitiated) {
                try TrackCodec.decodeTrack(cached)
            }.value
        }

        let (baseUrl, _) = try await auth.validAccessToken()
        let encodedId = safeId.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? safeId
        guard let url = URL(string: "\(baseUrl)/api/tracks/\(encodedId)/gpsl0") else {
            throw CloudAuthError.invalidServerUrl
        }
        var req = URLRequest(url: url)
        req.timeoutInterval = 30
        let (data, resp) = try await auth.authorizedData(for: req)
        guard (200 ..< 300).contains(resp.statusCode) else {
            throw CloudSyncError.httpError(resp.statusCode, "下载轨迹详情失败")
        }
        try? data.write(to: localFile, options: .atomic)
        return try await Task.detached(priority: .userInitiated) {
            try TrackCodec.decodeTrack(data)
        }.value
    }

    func querySpatial(wgsLat: Double, wgsLon: Double, radiusTiles: Int = 1) async throws -> [SpatialQueryMatch] {
        let keys = RustEtlBridge.z15TileKeysAround(lat: wgsLat, lon: wgsLon, radiusTiles: radiusTiles)
        return try await querySpatialByTileKeys(keys)
    }

    func querySpatialVerified(wgsLat: Double, wgsLon: Double, radiusMeters: Double = 200.0) async throws -> [SpatialQueryMatch] {
        let keys = RustEtlBridge.z15TileKeysForPointRadius(lat: wgsLat, lon: wgsLon, radiusMeters: radiusMeters)
        let candidates = try await querySpatialByTileKeys(keys)
        guard !candidates.isEmpty else { return [] }

        var verified: [SpatialQueryMatch] = []
        for cand in candidates {
            do {
                let pts = try await loadCloudTrackPoints(trackId: cand.trackId)
                let match = await Task.detached(priority: .userInitiated) {
                    RustEtlBridge.verifyPointSpatialMatch(
                        queryLat: wgsLat,
                        queryLon: wgsLon,
                        radiusMeters: radiusMeters,
                        candidate: cand,
                        points: pts
                    )
                }.value
                if let match { verified.append(match) }
            } catch {
                verified.append(cand)
            }
        }
        return verified.sorted { ($0.closestTs ?? $0.firstTs) > ($1.closestTs ?? $1.firstTs) }
    }

    func querySpatialBboxVerified(
        minLat: Double,
        minLon: Double,
        maxLat: Double,
        maxLon: Double
    ) async throws -> [SpatialQueryMatch] {
        let keys = RustEtlBridge.z15TileKeysForBbox(minLat: minLat, minLon: minLon, maxLat: maxLat, maxLon: maxLon)
        let candidates = try await querySpatialByTileKeys(keys)
        guard !candidates.isEmpty else { return [] }

        var verified: [SpatialQueryMatch] = []
        for cand in candidates {
            do {
                let pts = try await loadCloudTrackPoints(trackId: cand.trackId)
                let match = await Task.detached(priority: .userInitiated) {
                    RustEtlBridge.verifyBboxSpatialMatch(
                        minCorner: (minLat, minLon),
                        maxCorner: (maxLat, maxLon),
                        candidate: cand,
                        points: pts
                    )
                }.value
                if let match { verified.append(match) }
            } catch {
                verified.append(cand)
            }
        }
        return verified.sorted { $0.firstTs > $1.firstTs }
    }

    private func querySpatialByTileKeys(_ keys: [Int]) async throws -> [SpatialQueryMatch] {
        guard !keys.isEmpty else { return [] }

        let (baseUrl, _) = try await auth.validAccessToken()
        guard let url = URL(string: "\(baseUrl)/api/query-spatial") else {
            throw CloudAuthError.invalidServerUrl
        }
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        req.httpBody = try JSONSerialization.data(withJSONObject: ["tileKeys": keys])
        req.timeoutInterval = 20

        let (data, resp) = try await auth.authorizedData(for: req)
        guard (200 ..< 300).contains(resp.statusCode) else {
            throw CloudSyncError.httpError(resp.statusCode, "空间查询失败")
        }
        return try JSONDecoder().decode(SpatialQueryResponse.self, from: data).matches
    }

    // MARK: - Private Helpers

    private func fetchFreshFogBytes(baseUrl: String) async throws -> Data {
        guard let url = URL(string: "\(baseUrl)/api/fog") else {
            throw CloudAuthError.invalidServerUrl
        }
        var req = URLRequest(url: url)
        req.cachePolicy = .reloadIgnoringLocalCacheData
        req.timeoutInterval = 45
        let (data, resp) = try await auth.authorizedData(for: req)
        guard (200 ..< 300).contains(resp.statusCode) else {
            throw CloudSyncError.httpError(resp.statusCode, "拉取最新迷雾失败")
        }
        return data
    }

    func fetchRegionsMetaData(baseUrl: String) async -> Data? {
        if let cached = try? Data(contentsOf: regionsMetaURL), cached.count > 64 {
            return cached
        }
        guard let url = URL(string: "\(baseUrl)/api/regions/meta") else { return nil }
        var req = URLRequest(url: url)
        req.timeoutInterval = 30
        guard let (data, resp) = try? await auth.authorizedData(for: req),
              (200 ..< 300).contains(resp.statusCode),
              data.count > 64 else {
            return nil
        }
        try? data.write(to: regionsMetaURL, options: .atomic)
        return data
    }

    private func fetchMvtVersion(baseUrl: String) async -> String {
        if let cached = cachedMvtVersion { return cached }
        guard let url = URL(string: "\(baseUrl)/api/regions/tiles/version") else { return "v1" }
        var req = URLRequest(url: url)
        req.timeoutInterval = 10
        if let (data, resp) = try? await auth.authorizedData(for: req),
           (200 ..< 300).contains(resp.statusCode),
           let parsed = try? JSONDecoder().decode(RegionTileVersionResponse.self, from: data),
           let v = parsed.version, !v.isEmpty {
            cachedMvtVersion = v
            return v
        }
        return "v1"
    }

    /// Fast synchronous memory-cache lookup for region MVT tiles (safe from background render queues).
    nonisolated func cachedRegionMvtTileSync(z: Int, x: Int, y: Int) -> Data? {
        let clampedZ = max(0, min(10, z))
        let maxIdx = (1 << clampedZ) - 1
        guard x >= 0, x <= maxIdx, y >= 0, y <= maxIdx else { return Data() }
        return mvtMemCache.get("\(clampedZ)_\(x)_\(y)")
    }

    /// Fetch any administrative region MVT tile (`z = 0..10`) with memory cache, disk cache, and in-flight deduplication.
    /// Returns empty `Data()` for ocean/empty tiles or when offline without cache.
    func fetchRegionMvtTile(z: Int, x: Int, y: Int) async -> Data {
        let clampedZ = max(0, min(10, z))
        let maxIdx = (1 << clampedZ) - 1
        guard x >= 0, x <= maxIdx, y >= 0, y <= maxIdx else { return Data() }

        let key = "\(clampedZ)_\(x)_\(y)"
        if let mem = mvtMemCache.get(key) {
            return mem
        }
        if let existingTask = inFlightMvtTasks[key] {
            return await existingTask.value
        }

        let task = Task<Data, Never> {
            // Try disk cache first (even if offline or not signed in)
            let verPrefix = (cachedMvtVersion ?? "v1").replacingOccurrences(of: "[^a-zA-Z0-9._-]", with: "_", options: .regularExpression)
            let diskFile = mvtCacheDir.appendingPathComponent("\(verPrefix)_\(clampedZ)_\(x)_\(y).mvt")
            if let cached = try? Data(contentsOf: diskFile) {
                mvtMemCache.set(cached, forKey: key)
                return cached
            }

            guard auth.isSignedIn, let (baseUrl, _) = try? await auth.validAccessToken() else {
                return Data()
            }
            let version = await fetchMvtVersion(baseUrl: baseUrl)
            let safeVer = version.replacingOccurrences(of: "[^a-zA-Z0-9._-]", with: "_", options: .regularExpression)
            let verDiskFile = mvtCacheDir.appendingPathComponent("\(safeVer)_\(clampedZ)_\(x)_\(y).mvt")
            if let cached = try? Data(contentsOf: verDiskFile) {
                mvtMemCache.set(cached, forKey: key)
                return cached
            }

            guard let url = URL(string: "\(baseUrl)/api/regions/tiles/\(clampedZ)/\(x)/\(y).mvt") else {
                return Data()
            }
            var req = URLRequest(url: url)
            req.timeoutInterval = 20
            guard let (data, resp) = try? await auth.authorizedData(for: req) else {
                return Data()
            }
            if resp.statusCode == 204 || resp.statusCode == 404 {
                try? Data().write(to: verDiskFile, options: .atomic)
                mvtMemCache.set(Data(), forKey: key)
                return Data()
            }
            if (200 ..< 300).contains(resp.statusCode), !data.isEmpty {
                try? data.write(to: verDiskFile, options: .atomic)
                mvtMemCache.set(data, forKey: key)
                return data
            }
            return Data()
        }

        inFlightMvtTasks[key] = task
        let result = await task.value
        inFlightMvtTasks.removeValue(forKey: key)
        return result
    }

    private func fetchMvtTile(baseUrl _: String, version _: String, x10: Int, y10: Int) async -> Data? {
        let data = await fetchRegionMvtTile(z: 10, x: x10, y: y10)
        return data.isEmpty ? nil : data
    }

    private func bestEffortClassifyRegions(_ job: RegionClassificationJob) async -> TrackRegionClassificationResult? {
        guard let metaData = await fetchRegionsMetaData(baseUrl: job.baseUrl) else { return nil }
        let version = await fetchMvtVersion(baseUrl: job.baseUrl)

        // Group Z15 tile keys by parent Z10 tile (tx15 >> 5, ty15 >> 5)
        var byZ10: [UInt32: [UInt32]] = [:]
        for h in job.tileHeaders {
            let x10 = UInt32(h.tx >> 5)
            let y10 = UInt32(h.ty >> 5)
            let z10Key = (x10 << 16) | y10
            byZ10[z10Key, default: []].append(h.tileKey)
        }

        var tileKeyToRid: [UInt32: UInt32] = [:]
        for (z10Key, z15Keys) in byZ10 {
            let x10 = Int((z10Key >> 16) & 0xFFFF)
            let y10 = Int(z10Key & 0xFFFF)
            guard let mvtData = await fetchMvtTile(baseUrl: job.baseUrl, version: version, x10: x10, y10: y10) else {
                continue
            }
            if let pairs = try? RustEtlBridge.classifyMvtTile(mvtData: mvtData, z15Keys: z15Keys) {
                for (k, rid) in pairs {
                    tileKeyToRid[k] = rid
                }
            }
        }

        guard !tileKeyToRid.isEmpty else { return nil }
        return await Task.detached(priority: .userInitiated) {
            try? RustEtlBridge.classifyTrackRegions(
                TrackRegionClassificationRequest(
                    trackStartTime: job.trackStartTime,
                    trackEndTime: job.trackEndTime,
                    trackTilesBin: job.trackTilesBin,
                    tileKeyToRid: tileKeyToRid,
                    metaFileData: metaData,
                    existingVisited: job.existingVisited
                )
            )
        }.value
    }

    private func upsertTrackLocally(_ track: CloudTrackMetadata, updatedRegions: [CloudVisitedRegion]?) {
        var nextTracks = tracks.filter { $0.id != track.id }
        nextTracks.append(track)
        nextTracks.sort { a, b in
            if a.date != b.date { return a.date > b.date }
            return a.start_time > b.start_time
        }
        tracks = nextTracks

        if let updatedRegions, !updatedRegions.isEmpty {
            var regMap = Dictionary(uniqueKeysWithValues: visitedRegions.map { ($0.rid, $0) })
            for r in updatedRegions {
                regMap[r.rid] = r
            }
            visitedRegions = regMap.values.sorted { a, b in
                if a.level != b.level { return a.level < b.level }
                if a.heat != b.heat { return a.heat > b.heat }
                return a.exploredAreaKm2 > b.exploredAreaKm2
            }
            rebuildRegionHandle()
        }

        let dates = nextTracks.map(\.date).sorted()
        let nextStats = CloudBootstrapStats(
            trackCount: nextTracks.count,
            totalPoints: nextTracks.reduce(0) { $0 + $1.point_count },
            totalDistanceM: nextTracks.reduce(0) { $0 + $1.distance_m }.rounded(),
            totalDurationS: nextTracks.reduce(0) { $0 + $1.duration_s },
            totalElevGainM: nextTracks.reduce(0) { $0 + $1.elev_gain_m }.rounded(),
            firstDate: dates.first,
            lastDate: dates.last,
            visitedTilesZ15: Int(fogHandle.stats.tileCount),
            exploredCellsZ21: Int(fogHandle.stats.totalCells),
            exploredAreaKm2: fogHandle.stats.exploredAreaKm2
        )
        stats = nextStats
        saveBootstrapCache(CloudBootstrapResponse(stats: nextStats, tracks: nextTracks, regions: visitedRegions))
    }

    func applyRebuiltCloudState(visitedRegions nextRegions: [CloudVisitedRegion]?) {
        if let nextRegions {
            visitedRegions = nextRegions
            rebuildRegionHandle()
        }
        let dates = tracks.map(\.date).sorted()
        let nextStats = CloudBootstrapStats(
            trackCount: tracks.count,
            totalPoints: tracks.reduce(0) { $0 + $1.point_count },
            totalDistanceM: tracks.reduce(0) { $0 + $1.distance_m }.rounded(),
            totalDurationS: tracks.reduce(0) { $0 + $1.duration_s },
            totalElevGainM: tracks.reduce(0) { $0 + $1.elev_gain_m }.rounded(),
            firstDate: dates.first,
            lastDate: dates.last,
            visitedTilesZ15: Int(fogHandle.stats.tileCount),
            exploredCellsZ21: Int(fogHandle.stats.totalCells),
            exploredAreaKm2: fogHandle.stats.exploredAreaKm2
        )
        stats = nextStats
        lastSyncedAt = Date()
        saveBootstrapCache(CloudBootstrapResponse(stats: nextStats, tracks: tracks, regions: visitedRegions))
    }

    private nonisolated static func sanitizeTrackId(_ raw: String) -> String {
        let stripped = raw.replacingOccurrences(of: #"\.(gpx|gpz|gpsl0|gl0)$"#, with: "", options: [.regularExpression, .caseInsensitive])
        let lower = stripped.lowercased()
        let cleaned = lower
            .replacingOccurrences(of: #"[^a-z0-9_-]+"#, with: "-", options: .regularExpression)
            .trimmingCharacters(in: CharacterSet(charactersIn: "-"))
        return cleaned.isEmpty ? "track-\(Int(Date().timeIntervalSince1970))" : cleaned
    }

    private nonisolated static func inferTrackIdentity(fileName: String, points: [GpsPoint]) -> (id: String, date: String, title: String) {
        let base = fileName.replacingOccurrences(of: #"\.(gpx|gpz|gpsl0|gl0)$"#, with: "", options: [.regularExpression, .caseInsensitive])
        var date = ""
        if let regex = try? NSRegularExpression(pattern: #"(\d{4})[-_]?(\d{2})[-_]?(\d{2})"#),
           let match = regex.firstMatch(in: fileName, range: NSRange(fileName.startIndex..., in: fileName)),
           let r1 = Range(match.range(at: 1), in: fileName),
           let r2 = Range(match.range(at: 2), in: fileName),
           let r3 = Range(match.range(at: 3), in: fileName) {
            date = "\(fileName[r1])-\(fileName[r2])-\(fileName[r3])"
        }
        if date.isEmpty, let firstTs = points.first?.timestamp, firstTs > 0 {
            let shifted = Date(timeIntervalSince1970: TimeInterval(firstTs) + 8 * 3600)
            let fmt = DateFormatter()
            fmt.calendar = Calendar(identifier: .gregorian)
            fmt.timeZone = TimeZone(secondsFromGMT: 0)
            fmt.dateFormat = "yyyy-MM-dd"
            date = fmt.string(from: shifted)
        }
        if date.isEmpty {
            let fmt = DateFormatter()
            fmt.calendar = Calendar(identifier: .gregorian)
            fmt.dateFormat = "yyyy-MM-dd"
            date = fmt.string(from: Date())
        }
        let title = !date.isEmpty && base.contains(date.replacingOccurrences(of: "-", with: "")) ? date : base
        return (sanitizeTrackId(base), date, title)
    }
}
