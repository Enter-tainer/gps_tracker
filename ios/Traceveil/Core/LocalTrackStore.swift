import Foundation

// MARK: - Offline Downloaded Track Record

struct PreviewCoord: Codable, Hashable, Sendable {
    let lat: Double
    let lon: Double
}

struct StoredTrackRecord: Identifiable, Codable, Hashable, Sendable {
    let id: UUID
    let sourceName: String
    let rawFilename: String
    let gpxFilename: String?
    let downloadedAt: Date
    let rawByteCount: Int
    let isCompressedSource: Bool
    let stats: TrackStats
    let previewCoords: [PreviewCoord]
    var uploadedTrackId: String?
    var uploadedAt: Date?

    var displayTitle: String {
        (sourceName as NSString).deletingPathExtension
    }

    var isUploaded: Bool {
        uploadedTrackId != nil
    }
}

@MainActor
final class LocalTrackStore: ObservableObject {
    @Published private(set) var tracks: [StoredTrackRecord] = []

    private let fm = FileManager.default
    private var tracksDir: URL {
        let docs = fm.urls(for: .documentDirectory, in: .userDomainMask).first!
        let dir = docs.appendingPathComponent("Tracks", isDirectory: true)
        try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private var indexURL: URL {
        tracksDir.appendingPathComponent("index.json")
    }

    init() {
        loadIndex()
    }

    func loadIndex() {
        guard let data = try? Data(contentsOf: indexURL),
              let decoded = try? JSONDecoder().decode([StoredTrackRecord].self, from: data) else {
            tracks = []
            return
        }
        tracks = decoded.sorted { $0.downloadedAt > $1.downloadedAt }
    }

    private func persistIndex() {
        guard let data = try? JSONEncoder().encode(tracks) else { return }
        try? data.write(to: indexURL, options: .atomic)
    }

    func rawURL(for record: StoredTrackRecord) -> URL {
        tracksDir.appendingPathComponent(record.rawFilename)
    }

    func gpxURL(for record: StoredTrackRecord) -> URL? {
        record.gpxFilename.map { tracksDir.appendingPathComponent($0) }
    }

    /// Decode the full raw track (`.gpz` or `.gpsl0`) on demand for high-resolution map replay.
    func loadFullPoints(for record: StoredTrackRecord) -> [GpsPoint] {
        guard let data = try? Data(contentsOf: rawURL(for: record)),
              let points = try? TrackCodec.decodeTrack(data) else {
            return []
        }
        return points
    }

    /// Save a downloaded track from BLE Flash, decode (GPZ or GPSL0), compute stats, and emit an offline GPX file.
    @discardableResult
    func saveDownloaded(sourceName: String, rawData: Data) throws -> StoredTrackRecord {
        let baseName = (sourceName as NSString).deletingPathExtension
        let safeBase = baseName.replacingOccurrences(of: "/", with: "_")
        let isGpsl0 = TrackCodec.isGpsl0(rawData)
        let rawExt = isGpsl0 ? "gpsl0" : ((sourceName as NSString).pathExtension.isEmpty ? "gpz" : (sourceName as NSString).pathExtension)

        let stamp = Int(Date().timeIntervalSince1970)
        let rawFilename = "\(safeBase)_\(stamp).\(rawExt)"
        let rawFile = tracksDir.appendingPathComponent(rawFilename)
        try rawData.write(to: rawFile, options: .atomic)

        let points = try TrackCodec.decodeTrack(rawData)
        let stats = TrackCodec.computeStats(points)

        var gpxFilename: String? = nil
        if !points.isEmpty {
            let gpxName = "\(safeBase).gpx"
            let gpxFile = tracksDir.appendingPathComponent(gpxName)
            let gpxString = TrackCodec.toGpxString(points: points, title: safeBase)
            try gpxString.write(to: gpxFile, atomically: true, encoding: .utf8)
            gpxFilename = gpxName
        }

        let preview = Self.downsamplePreview(points, maxCount: 160)
        let record = StoredTrackRecord(
            id: UUID(),
            sourceName: sourceName,
            rawFilename: rawFilename,
            gpxFilename: gpxFilename,
            downloadedAt: Date(),
            rawByteCount: rawData.count,
            isCompressedSource: isGpsl0,
            stats: stats,
            previewCoords: preview,
            uploadedTrackId: nil,
            uploadedAt: nil
        )

        tracks.insert(record, at: 0)
        persistIndex()
        return record
    }

    func markUploaded(recordId: UUID, cloudTrackId: String) {
        guard let idx = tracks.firstIndex(where: { $0.id == recordId }) else { return }
        tracks[idx].uploadedTrackId = cloudTrackId
        tracks[idx].uploadedAt = Date()
        persistIndex()
    }

    /// Reconcile local records against cloud track metadata so already-ingested files display as uploaded.
    func reconcileWithCloudTracks(_ cloudTracks: [CloudTrackMetadata]) {
        guard !cloudTracks.isEmpty else { return }
        let byId = Dictionary(uniqueKeysWithValues: cloudTracks.map { ($0.id, $0) })
        let bySource = Dictionary(cloudTracks.map { ($0.source_file, $0) }, uniquingKeysWith: { a, _ in a })
        var changed = false
        for i in tracks.indices where tracks[i].uploadedTrackId == nil {
            let candidateId = tracks[i].displayTitle
                .replacingOccurrences(of: "[^a-zA-Z0-9_.-]", with: "_", options: .regularExpression)
            if let match = byId[candidateId] ?? bySource[tracks[i].sourceName] {
                tracks[i].uploadedTrackId = match.id
                tracks[i].uploadedAt = Date(timeIntervalSince1970: TimeInterval(match.created_at))
                changed = true
            }
        }
        if changed {
            persistIndex()
        }
    }

    func delete(_ record: StoredTrackRecord) {
        try? fm.removeItem(at: rawURL(for: record))
        if let gpx = gpxURL(for: record) {
            try? fm.removeItem(at: gpx)
        }
        tracks.removeAll { $0.id == record.id }
        persistIndex()
    }

    private static func downsamplePreview(_ points: [GpsPoint], maxCount: Int) -> [PreviewCoord] {
        guard !points.isEmpty else { return [] }
        if points.count <= maxCount {
            return points.map { PreviewCoord(lat: $0.latitude, lon: $0.longitude) }
        }
        let step = Double(points.count - 1) / Double(maxCount - 1)
        return (0..<maxCount).map { idx in
            let p = points[min(points.count - 1, Int((Double(idx) * step).rounded()))]
            return PreviewCoord(lat: p.latitude, lon: p.longitude)
        }
    }
}
