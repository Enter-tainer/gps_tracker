import Foundation

private struct UploadBatchTrackBody: Encodable {
    let track: CloudTrackMetadata
    let tiles: [[Int]]
    let trackRegions: [[Int]]?
}

private struct UploadBatchMetaBody: Encodable {
    let tracks: [UploadBatchTrackBody]
    let visitedRegions: [CloudVisitedRegion]?
}

private struct UploadBatchResponse: Decodable {
    let ok: Bool?
    let count: Int?
    let tracks: [CloudTrackMetadata]?
    let error: String?
}

private struct PreparedBatchUpload {
    let record: StoredTrackRecord
    let gpsl0Bytes: Data
    let trackTilesBin: Data
    let tileHeaders: [RasterizedTileHeader]
    let trackId: String
    let trackMeta: CloudTrackMetadata
    var trackRegions: [[Int]]?
}

extension CloudSyncStore {
    private static let batchUploadLimit = 100

    private func prepareBatchUpload(
        _ record: StoredTrackRecord,
        trackStore: LocalTrackStore
    ) async throws -> PreparedBatchUpload {
        let rawData = try Data(contentsOf: trackStore.rawURL(for: record))
        let fileName = record.sourceName
        let nowSec = Int(Date().timeIntervalSince1970)
        setBatchIngestStage("Rust 正在批量解析、压缩并光栅化轨迹…")

        struct BatchEtlOutput: Sendable {
            let gpsl0Bytes: Data
            let summary: RustTrackSummary
            let trackTilesBin: Data
            let tileHeaders: [RasterizedTileHeader]
            let trackId: String
            let date: String
            let title: String
        }

        let etl: BatchEtlOutput = try await Task.detached(priority: .userInitiated) {
            let isGpsl0 = TrackCodec.isGpsl0(rawData)
            let points = try TrackCodec.decodeTrack(rawData)
            guard !points.isEmpty else { throw CloudSyncError.emptyTrack }
            let gpsl0Bytes = isGpsl0 ? rawData : try RustEtlBridge.encodeGpsl0V3(points)
            let summary = try RustEtlBridge.computeSummary(points)
            let trackTilesBin = try RustEtlBridge.rasterizeTrackFogBin(points)
            let tileHeaders = RustEtlBridge.parseTrackTileHeaders(trackTilesBin)
            let inferred = Self.inferTrackIdentity(fileName: fileName, points: points)
            return BatchEtlOutput(
                gpsl0Bytes: gpsl0Bytes,
                summary: summary,
                trackTilesBin: trackTilesBin,
                tileHeaders: tileHeaders,
                trackId: inferred.id,
                date: inferred.date,
                title: inferred.title
            )
        }.value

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
        return PreparedBatchUpload(
            record: record,
            gpsl0Bytes: etl.gpsl0Bytes,
            trackTilesBin: etl.trackTilesBin,
            tileHeaders: etl.tileHeaders,
            trackId: etl.trackId,
            trackMeta: trackMeta,
            trackRegions: nil
        )
    }

    private func uploadPreparedBatch(
        _ input: [PreparedBatchUpload],
        trackStore: LocalTrackStore
    ) async throws -> [CloudTrackMetadata] {
        var prepared = input
        setBatchIngestStage("正在拉取最新云端迷雾…")
        let (baseUrl, _) = try await auth.validAccessToken()
        var mergedFog = try await fetchFreshFogBytes(baseUrl: baseUrl)

        var knownTrackIds = Set(tracks.map(\.id))
        setBatchIngestStage("正在合并 Z15/Z21 全局迷雾…")
        for item in prepared {
            let incrementVisitCount = knownTrackIds.insert(item.trackId).inserted
            let baseFog = mergedFog
            let trackTilesBin = item.trackTilesBin
            mergedFog = try await Task.detached(priority: .userInitiated) {
                try RustEtlBridge.mergeFogPack(
                    baseFog: baseFog,
                    trackTilesBin: trackTilesBin,
                    incrementVisitCount: incrementVisitCount
                )
            }.value
        }

        var workingVisited = visitedRegions
        var anyRegions = false
        for i in prepared.indices where !prepared[i].tileHeaders.isEmpty {
            setBatchIngestStage("正在批量匹配全球行政区划…")
            if let classified = await bestEffortClassifyRegions(
                RegionClassificationJob(
                    baseUrl: baseUrl,
                    trackStartTime: prepared[i].trackMeta.start_time,
                    trackEndTime: prepared[i].trackMeta.end_time,
                    trackTilesBin: prepared[i].trackTilesBin,
                    tileHeaders: prepared[i].tileHeaders,
                    existingVisited: workingVisited
                )
            ) {
                prepared[i].trackRegions = classified.trackRegions
                workingVisited = classified.visitedRegions
                anyRegions = true
            }
        }
        let visitedOut: [CloudVisitedRegion]? = anyRegions ? workingVisited : nil

        setBatchIngestStage("正在批量上传至云端…")
        let metaBody = UploadBatchMetaBody(
            tracks: prepared.map { item in
                UploadBatchTrackBody(
                    track: item.trackMeta,
                    tiles: item.tileHeaders.map(\.compactTuple),
                    trackRegions: item.trackRegions
                )
            },
            visitedRegions: visitedOut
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

        for item in prepared {
            appendField(
                name: "gpsl0",
                filename: "\(item.trackId).gpsl0",
                contentType: "application/octet-stream",
                data: item.gpsl0Bytes
            )
        }
        appendField(name: "meta", data: metaJson)
        if mergedFog.count >= 16 {
            appendField(name: "fog", filename: "global-fog.bin", contentType: "application/octet-stream", data: mergedFog)
        }
        body.append(Data("--\(boundary)--\r\n".utf8))

        guard let uploadUrl = URL(string: "\(baseUrl)/api/tracks/batch-upload") else {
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
        let parsed = try JSONDecoder().decode(UploadBatchResponse.self, from: respData)
        guard let finalTracks = parsed.tracks, finalTracks.count == prepared.count else {
            throw CloudSyncError.invalidResponse
        }

        for i in prepared.indices {
            try? prepared[i].gpsl0Bytes.write(
                to: tracksCacheDir.appendingPathComponent("\(finalTracks[i].id).gpsl0"),
                options: .atomic
            )
        }
        saveFogCache(mergedFog, etag: nil)
        for i in prepared.indices {
            upsertTrackLocally(finalTracks[i], updatedRegions: visitedOut)
            trackStore.markUploaded(recordId: prepared[i].record.id, cloudTrackId: finalTracks[i].id)
        }
        markBatchSynced()
        return finalTracks
    }

    private func ingestPendingBatchChunk(
        _ records: [StoredTrackRecord],
        trackStore: LocalTrackStore
    ) async -> (succeeded: Int, failed: Int, lastError: String?) {
        var prepared: [PreparedBatchUpload] = []
        var seenIds = Set<String>()
        var failed = 0
        var lastErr: String?

        for record in records {
            do {
                let item = try await prepareBatchUpload(record, trackStore: trackStore)
                guard seenIds.insert(item.trackId).inserted else {
                    throw NSError(
                        domain: "Traceveil.BatchUpload",
                        code: 1,
                        userInfo: [NSLocalizedDescriptionKey: "同一批中存在重复轨迹 ID: \(item.trackId)"]
                    )
                }
                prepared.append(item)
            } catch {
                failed += 1
                lastErr = error.localizedDescription
            }
        }

        guard !prepared.isEmpty else {
            return (0, failed, lastErr)
        }
        do {
            let uploaded = try await uploadPreparedBatch(prepared, trackStore: trackStore)
            return (uploaded.count, failed, lastErr)
        } catch {
            return (0, failed + prepared.count, error.localizedDescription)
        }
    }

    /// Uploads all pending local tracks via the dedicated batch endpoint. UI semantics are unchanged.
    func ingestAllPending(trackStore: LocalTrackStore) async -> (succeeded: Int, failed: Int, lastError: String?) {
        let pending = trackStore.tracks.filter { !$0.isUploaded }
        if pending.isEmpty { return (0, 0, nil) }
        guard auth.isSignedIn else {
            return (0, pending.count, CloudAuthError.notSignedIn.localizedDescription)
        }

        var succeeded = 0
        var failed = 0
        var lastErr: String?
        var offset = 0
        while offset < pending.count {
            let end = min(offset + Self.batchUploadLimit, pending.count)
            let chunk = Array(pending[offset ..< end])
            let ids = chunk.map(\.id)
            beginBatchIngest(ids)

            let result = await ingestPendingBatchChunk(chunk, trackStore: trackStore)
            succeeded += result.succeeded
            failed += result.failed
            if let err = result.lastError { lastErr = err }

            endBatchIngest(ids)
            offset = end
        }
        return (succeeded, failed, lastErr)
    }
}
