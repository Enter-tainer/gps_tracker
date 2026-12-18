import CoreLocation
import Foundation

// MARK: - EPO Models & Offline Cache

enum EpoProfile: String, CaseIterable, Identifiable, Sendable {
    case threeDay = "3d"
    case fourteenDay = "14d"

    var id: String { rawValue }
    var profileCode: UInt8 { self == .threeDay ? 1 : 0 }
    var title: String { self == .threeDay ? "3 天精简 (快速)" : "长周期 (~9天)" }
    var subtitle: String { self == .threeDay ? "体积小，蓝牙推送约 5-10 秒" : "四星座共享芯片空间：GPS/GLO 约 9 天 · GAL 7 天 · BDS 3 天" }
}

struct EpoManifestSource: Codable, Sendable {
    let name: String
    let url: String?
    let etag: String?
    let offset: Int
    let bytes: Int
    let records: Int
    let sha256: String?
}

struct EpoManifest: Codable, Sendable {
    let generatedAt: String
    let bytes: Int
    let records: Int
    let files: Int
    let validUntil: String?
    let sources: [EpoManifestSource]

    var generatedAtDate: Date? {
        let isoFrac = ISO8601DateFormatter()
        isoFrac.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let d = isoFrac.date(from: generatedAt) { return d }
        let iso = ISO8601DateFormatter()
        iso.formatOptions = [.withInternetDateTime]
        return iso.date(from: generatedAt)
    }
}

struct CachedEpoBundle: Sendable {
    let data: Data
    let manifest: EpoManifest
    let fetchedAt: Date
}

struct PreparedEpoUpload: Sendable {
    let profile: EpoProfile
    let rawPayload: Data
    let recordCount: Int
    let setsBySystem: [String: Int]
    let manifest: EpoManifest
    let refUtcSec: UInt64
    let refLat: Double?
    let refLon: Double?
    let refAltM: Double?
}

enum EpoError: LocalizedError {
    case invalidLength(Int)
    case checksumMismatch(Int)
    case unknownSvid(UInt8)
    case emptySelection
    case networkError(String)
    case noCachedBundle

    var errorDescription: String? {
        switch self {
        case .invalidLength(let n): return "EPO 数据长度无效 (\(n) B)"
        case .checksumMismatch(let off): return "EPO 记录校验失败 (offset \(off))"
        case .unknownSvid(let s): return "未知 EPO SVID: \(s)"
        case .emptySelection: return "没有筛选出有效的 EPO 星历记录"
        case .networkError(let m): return "星历下载失败: \(m)"
        case .noCachedBundle: return "本机尚无离线星历缓存，请先在有网时更新"
        }
    }
}

// MARK: - EPO Validator, Profile Selector & EPOC v1 Compressor

enum EpoCodec {
    static let recordBytes = 72
    static let epocMagic = Data([0x45, 0x50, 0x43, 0x31]) // "EPC1"
    static let epocVersion: UInt8 = 1
    static let epocMaxBlockRecords = 64
    static let epocBufBytes = 4608
    static let blockFlagLz4: UInt8 = 0x01

    static let defaultDataURL = URL(string: "https://agnss.mgt.moe/api/epo")!
    static let defaultManifestURL = URL(string: "https://agnss.mgt.moe/api/epo/manifest")!

    private static let crc32Table: [UInt32] = {
        (0..<256).map { i -> UInt32 in
            var c = UInt32(i)
            for _ in 0..<8 {
                c = (c & 1) != 0 ? (0xEDB88320 ^ (c >> 1)) : (c >> 1)
            }
            return c
        }
    }()

    static func crc32Update(_ crc: UInt32, data: Data) -> UInt32 {
        var c = crc ^ 0xFFFF_FFFF
        for b in data {
            c = crc32Table[Int((c ^ UInt32(b)) & 0xFF)] ^ (c >> 8)
        }
        return c ^ 0xFFFF_FFFF
    }

    static func constellationOf(svid: UInt8) throws -> String? {
        if svid == 0 || svid == 254 || svid == 255 { return nil }
        if (1...32).contains(svid) { return "G" }
        if (65...88).contains(svid) { return "R" }
        if (101...136).contains(svid) { return "E" }
        if (190...253).contains(svid) { return "C" }
        throw EpoError.unknownSvid(svid)
    }

    static func sysId(for code: String) -> Int {
        switch code {
        case "G": return 0
        case "R": return 1
        case "E": return 2
        default: return 3
        }
    }

    static func slotOf(sysId: Int, svid: UInt8) throws -> Int {
        switch sysId {
        case 0 where (1...32).contains(svid): return Int(svid) - 1
        case 1 where (65...88).contains(svid): return Int(svid) - 65
        case 2 where (101...136).contains(svid): return Int(svid) - 101
        case 3 where (190...253).contains(svid): return Int(svid) - 190
        default: throw EpoError.unknownSvid(svid)
        }
    }

    static func validateRecord(_ data: Data, at offset: Int) throws -> (svid: UInt8, hour: UInt32, constellation: String?) {
        var xor: UInt32 = 0
        for w in 0..<17 {
            xor ^= data.readUInt32LE(at: offset + w * 4)
        }
        let stored = data.readUInt32LE(at: offset + 68)
        guard xor == stored else { throw EpoError.checksumMismatch(offset) }
        let w0 = data.readUInt32LE(at: offset)
        let svid = UInt8((w0 >> 24) & 0xFF)
        let hour = w0 & 0x00FF_FFFF
        let sys = try constellationOf(svid: svid)
        return (svid, hour, sys)
    }

    private static func collectValidSlices(
        rawData: Data,
        startOffset: Int,
        byteLength: Int,
        hourLimit: Int?
    ) throws -> [Data] {
        let end = min(rawData.count, startOffset + byteLength)
        var slices: [Data] = []
        var seenHours: [String: Set<UInt32>] = [:]

        var off = startOffset
        while off + recordBytes <= end {
            let rec = try validateRecord(rawData, at: off)
            guard let sys = rec.constellation else {
                off += recordBytes
                continue
            }
            if let limit = hourLimit {
                var set = seenHours[sys] ?? Set<UInt32>()
                if !set.contains(rec.hour) {
                    if set.count >= limit {
                        off += recordBytes
                        continue
                    }
                    set.insert(rec.hour)
                    seenHours[sys] = set
                }
            }
            slices.append(rawData.subdata(in: off..<(off + recordBytes)))
            off += recordBytes
        }
        return slices
    }

    static func selectProfile(rawData: Data, manifest: EpoManifest, profile: EpoProfile) throws -> (payload: Data, recordCount: Int, setsBySystem: [String: Int]) {
        guard !rawData.isEmpty, rawData.count % recordBytes == 0 else {
            throw EpoError.invalidLength(rawData.count)
        }

        var selected: [Data] = []
        let limit3d = 12 // 12 * 6h = 3 days

        if profile == .fourteenDay {
            selected = try collectValidSlices(rawData: rawData, startOffset: 0, byteLength: rawData.count, hourLimit: nil)
        } else {
            let gr31 = manifest.sources.first { $0.name == "EPO_GR_3_1.DAT" }
            let gal7 = manifest.sources.first { $0.name == "EPO_GAL_7.DAT" }
            let bds3 = manifest.sources.first { $0.name == "EPO_BDS_3.DAT" }
            if let gr31, let gal7, let bds3 {
                selected.append(contentsOf: try collectValidSlices(rawData: rawData, startOffset: gr31.offset, byteLength: gr31.bytes, hourLimit: nil))
                selected.append(contentsOf: try collectValidSlices(rawData: rawData, startOffset: gal7.offset, byteLength: gal7.bytes, hourLimit: limit3d))
                selected.append(contentsOf: try collectValidSlices(rawData: rawData, startOffset: bds3.offset, byteLength: bds3.bytes, hourLimit: nil))
            } else {
                selected = try collectValidSlices(rawData: rawData, startOffset: 0, byteLength: rawData.count, hourLimit: limit3d)
            }
        }

        guard !selected.isEmpty else { throw EpoError.emptySelection }

        var payload = Data(capacity: selected.count * recordBytes)
        var hourSets: [String: Set<UInt32>] = ["G": [], "R": [], "E": [], "C": []]
        for slice in selected {
            payload.append(slice)
            let w0 = slice.readUInt32LE(at: 0)
            if let sys = try constellationOf(svid: UInt8((w0 >> 24) & 0xFF)) {
                hourSets[sys, default: []].insert(w0 & 0x00FF_FFFF)
            }
        }

        let counts = hourSets.mapValues(\.count)
        return (payload, selected.count, counts)
    }

    // MARK: LZ4 Raw Block Compressor (matches frontend/src/modules/agnss/EpoCodec.ts)

    static func lz4CompressBlock(_ srcData: Data) -> Data {
        let src = [UInt8](srcData)
        let n = src.count
        var out: [UInt8] = []
        out.reserveCapacity(n + 16)

        func emitLen(_ len: Int) {
            var rem = len
            while rem >= 255 {
                out.append(255)
                rem -= 255
            }
            out.append(UInt8(rem))
        }

        if n <= 12 {
            out.append(UInt8(min(n, 15) << 4))
            if n >= 15 { emitLen(n - 15) }
            out.append(contentsOf: src)
            return Data(out)
        }

        let hashBits = 13
        let hashSize = 1 << hashBits
        var head = [Int](repeating: -1, count: hashSize)
        var prev = [Int](repeating: -1, count: n)

        @inline(__always)
        func hash4(_ idx: Int) -> Int {
            let v = UInt32(src[idx])
                | (UInt32(src[idx + 1]) << 8)
                | (UInt32(src[idx + 2]) << 16)
                | (UInt32(src[idx + 3]) << 24)
            return Int(((v &* 2_654_435_761) >> (32 - hashBits)) & UInt32(hashSize - 1))
        }

        @inline(__always)
        func insertAt(_ idx: Int) {
            let h = hash4(idx)
            prev[idx] = head[h]
            head[h] = idx
        }

        var anchor = 0
        var i = 0
        let mfLimit = n - 12
        let matchLimit = n - 5

        while i <= mfLimit {
            let h = hash4(i)
            var cand = head[h]
            prev[i] = cand
            head[h] = i

            var bestPos = -1
            var bestLen = 3
            var steps = 0

            while cand >= 0 && steps < 16 {
                let dist = i - cand
                if dist <= 0 || dist > 65535 { break }
                if src[cand] == src[i]
                    && src[cand + 1] == src[i + 1]
                    && src[cand + 2] == src[i + 2]
                    && src[cand + 3] == src[i + 3]
                {
                    var ml = 4
                    while i + ml < matchLimit && src[cand + ml] == src[i + ml] {
                        ml += 1
                    }
                    if ml > bestLen {
                        bestLen = ml
                        bestPos = cand
                    }
                }
                cand = prev[cand]
                steps += 1
            }

            if bestPos >= 0 {
                let litLen = i - anchor
                let mCode = bestLen - 4
                out.append(UInt8((min(litLen, 15) << 4) | min(mCode, 15)))
                if litLen >= 15 { emitLen(litLen - 15) }
                if anchor < i { out.append(contentsOf: src[anchor..<i]) }

                let off = i - bestPos
                out.append(UInt8(off & 0xFF))
                out.append(UInt8((off >> 8) & 0xFF))
                if mCode >= 15 { emitLen(mCode - 15) }

                let endMatch = i + bestLen
                if i + 1 < endMatch {
                    for k in (i + 1)..<min(endMatch, mfLimit + 1) {
                        insertAt(k)
                    }
                }
                i = endMatch
                anchor = i
            } else {
                i += 1
            }
        }

        let tailLit = n - anchor
        out.append(UInt8(min(tailLit, 15) << 4))
        if tailLit >= 15 { emitLen(tailLit - 15) }
        if anchor < n { out.append(contentsOf: src[anchor..<n]) }
        return Data(out)
    }

    static func compressToEpocV1(rawRecords: Data, maxBlockRecords: Int = epocMaxBlockRecords) throws -> Data {
        guard !rawRecords.isEmpty, rawRecords.count % recordBytes == 0 else {
            throw EpoError.invalidLength(rawRecords.count)
        }

        struct RecItem {
            let svid: UInt8
            let body: [UInt8] // 64 bytes
            let raw72: Data
        }
        struct SetGroup {
            let hour: UInt32
            var items: [RecItem]
        }

        var bySys: [[SetGroup]] = [[], [], [], []]
        var off = 0
        while off < rawRecords.count {
            let info = try validateRecord(rawRecords, at: off)
            guard let sysCode = info.constellation else {
                throw EpoError.unknownSvid(info.svid)
            }
            let sid = sysId(for: sysCode)
            let raw72 = rawRecords.subdata(in: off..<(off + recordBytes))
            let body = [UInt8](rawRecords.subdata(in: (off + 4)..<(off + 68)))
            let item = RecItem(svid: info.svid, body: body, raw72: raw72)
            if let last = bySys[sid].last, last.hour == info.hour {
                bySys[sid][bySys[sid].count - 1].items.append(item)
            } else {
                bySys[sid].append(SetGroup(hour: info.hour, items: [item]))
            }
            off += recordBytes
        }

        var out = Data()
        out.append(epocMagic)
        out.append(epocVersion)
        out.append(0)
        out.appendUInt16LE(UInt16(maxBlockRecords))
        out.appendUInt32LE(UInt32(rawRecords.count))

        var crc: UInt32 = 0

        for sid in 0..<4 {
            var sets = bySys[sid]
            if sets.isEmpty { continue }

            var prevValid = [Bool](repeating: false, count: 64)
            var prevBody = [[UInt8]](repeating: [UInt8](repeating: 0, count: 64), count: 64)

            var sIdx = 0
            while sIdx < sets.count {
                var blockSets: [SetGroup] = []
                var blockRecs = 0
                var headerBytes = 1

                while sIdx < sets.count && blockSets.count < 255 {
                    let candidate = sets[sIdx]
                    let candRecs = candidate.items.count
                    if candRecs > maxBlockRecords {
                        if !blockSets.isEmpty { break }
                        let take = min(maxBlockRecords, candRecs)
                        blockSets.append(SetGroup(hour: candidate.hour, items: Array(candidate.items.prefix(take))))
                        if take < candRecs {
                            sets[sIdx] = SetGroup(hour: candidate.hour, items: Array(candidate.items.dropFirst(take)))
                        } else {
                            sIdx += 1
                        }
                        blockRecs = take
                        headerBytes = 1 + 5 + take
                        break
                    }
                    let nextRecs = blockRecs + candRecs
                    let nextHeaderBytes = headerBytes + 5 + candRecs
                    let nextPlainBytes = nextHeaderBytes + nextRecs * 64
                    if !blockSets.isEmpty && (nextRecs > maxBlockRecords || nextPlainBytes > epocBufBytes) {
                        break
                    }
                    blockSets.append(candidate)
                    blockRecs = nextRecs
                    headerBytes = nextHeaderBytes
                    sIdx += 1
                }

                let plainLen = headerBytes + blockRecs * 64
                var plain = [UInt8](repeating: 0, count: plainLen)
                plain[0] = UInt8(blockSets.count)
                var cursor = 1
                var deltas: [[UInt8]] = []
                deltas.reserveCapacity(blockRecs)

                for grp in blockSets {
                    plain[cursor] = UInt8(grp.hour & 0xFF)
                    plain[cursor + 1] = UInt8((grp.hour >> 8) & 0xFF)
                    plain[cursor + 2] = UInt8((grp.hour >> 16) & 0xFF)
                    plain[cursor + 3] = UInt8((grp.hour >> 24) & 0xFF)
                    plain[cursor + 4] = UInt8(grp.items.count)
                    cursor += 5

                    for item in grp.items {
                        plain[cursor] = item.svid
                        cursor += 1
                        let slot = try slotOf(sysId: sid, svid: item.svid)
                        var d = [UInt8](repeating: 0, count: 64)
                        if prevValid[slot] {
                            let p = prevBody[slot]
                            for b in 0..<64 { d[b] = item.body[b] ^ p[b] }
                        } else {
                            d = item.body
                        }
                        prevBody[slot] = item.body
                        prevValid[slot] = true
                        deltas.append(d)
                        crc = crc32Update(crc, data: item.raw72)
                    }
                }

                for b in 0..<64 {
                    let laneOff = cursor + b * blockRecs
                    for r in 0..<blockRecs {
                        plain[laneOff + r] = deltas[r][b]
                    }
                }

                let plainData = Data(plain)
                let lz4 = lz4CompressBlock(plainData)
                let useLz4 = lz4.count < plainData.count
                let payload = useLz4 ? lz4 : plainData

                out.append(UInt8(sid))
                out.append(useLz4 ? blockFlagLz4 : 0)
                out.appendUInt16LE(UInt16(plainData.count))
                out.appendUInt16LE(UInt16(payload.count))
                out.append(payload)
            }
        }

        out.appendUInt32LE(crc)
        return out
    }
}

// MARK: - Offline EPO Cache & Downloader

final class EpoCacheManager {
    static let shared = EpoCacheManager()
    static let cacheDidUpdateNotification = Notification.Name("traceveil.epoCacheDidUpdate")

    enum RefreshOutcome: Sendable {
        case downloaded(CachedEpoBundle)
        case alreadyUpToDate(CachedEpoBundle)
        case skippedCooldown(CachedEpoBundle?)
        case failed(String)
    }

    private let fm = FileManager.default
    private let refreshLock = NSLock()
    private var isRefreshing = false
    private var lastCheckAttemptAt: Date?
    private var cacheDir: URL {
        let base = fm.urls(for: .applicationSupportDirectory, in: .userDomainMask).first!
        let dir = base.appendingPathComponent("EpoCache", isDirectory: true)
        try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private var dataFileURL: URL { cacheDir.appendingPathComponent("epo_bundle.bin") }
    private var manifestFileURL: URL { cacheDir.appendingPathComponent("epo_manifest.json") }
    private var metaFileURL: URL { cacheDir.appendingPathComponent("epo_meta.json") }

    private struct Meta: Codable {
        let fetchedAt: Date
    }

    func loadCached() -> CachedEpoBundle? {
        guard let data = try? Data(contentsOf: dataFileURL),
              let manifestData = try? Data(contentsOf: manifestFileURL),
              let manifest = try? JSONDecoder().decode(EpoManifest.self, from: manifestData) else {
            return nil
        }
        let fetchedAt = (try? Data(contentsOf: metaFileURL))
            .flatMap { try? JSONDecoder().decode(Meta.self, from: $0).fetchedAt }
            ?? manifest.generatedAtDate
            ?? .distantPast
        return CachedEpoBundle(data: data, manifest: manifest, fetchedAt: fetchedAt)
    }

    /// Lightweight check against `/api/epo/manifest` (~1 KB) on launch/foreground.
    /// Downloads the full ~310 KB EPO bundle whenever no local cache exists OR the server's
    /// `generatedAt` / byte length changed. Throttled by `checkCooldownSeconds` (default 15 min)
    /// when cache already exists so repeated app switches don't spam the network.
    @discardableResult
    func refreshIfStale(
        checkCooldownSeconds: TimeInterval = 15 * 60,
        forceCheck: Bool = false
    ) async -> RefreshOutcome {
        let existing = loadCached()
        let acquired = refreshLock.withLock { () -> Bool in
            if isRefreshing { return false }
            if !forceCheck,
               existing != nil,
               let last = lastCheckAttemptAt,
               Date().timeIntervalSince(last) < checkCooldownSeconds {
                return false
            }
            isRefreshing = true
            return true
        }
        guard acquired else { return .skippedCooldown(existing) }
        defer {
            refreshLock.withLock { isRefreshing = false }
        }

        do {
            let (mData, remoteManifest) = try await fetchRemoteManifest()
            refreshLock.withLock { lastCheckAttemptAt = Date() }

            if let existing,
               existing.manifest.generatedAt == remoteManifest.generatedAt,
               existing.data.count == remoteManifest.bytes,
               remoteManifest.bytes > 0 {
                // Server bundle unchanged — refresh local check timestamp without re-downloading 310 KB.
                let now = Date()
                if let metaData = try? JSONEncoder().encode(Meta(fetchedAt: now)) {
                    try? metaData.write(to: metaFileURL, options: .atomic)
                }
                let updated = CachedEpoBundle(data: existing.data, manifest: existing.manifest, fetchedAt: now)
                await MainActor.run {
                    NotificationCenter.default.post(name: Self.cacheDidUpdateNotification, object: nil)
                }
                return .alreadyUpToDate(updated)
            }

            let bundle = try await downloadAndStore(manifestData: mData, manifest: remoteManifest)
            return .downloaded(bundle)
        } catch {
            return .failed(error.localizedDescription)
        }
    }

    func fetchAndCache() async throws -> CachedEpoBundle {
        let (mData, manifest) = try await fetchRemoteManifest()
        let bundle = try await downloadAndStore(manifestData: mData, manifest: manifest)
        refreshLock.withLock { lastCheckAttemptAt = Date() }
        return bundle
    }

    private func makeUncachedRequest(url: URL, timeout: TimeInterval) -> URLRequest {
        var req = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: timeout)
        req.setValue("no-cache", forHTTPHeaderField: "Cache-Control")
        return req
    }

    private func fetchRemoteManifest() async throws -> (Data, EpoManifest) {
        let req = makeUncachedRequest(url: EpoCodec.defaultManifestURL, timeout: 10)
        let (mData, mResp) = try await URLSession.shared.data(for: req)
        if let http = mResp as? HTTPURLResponse, !(200...299).contains(http.statusCode) {
            throw EpoError.networkError("manifest HTTP \(http.statusCode)")
        }
        let manifest = try JSONDecoder().decode(EpoManifest.self, from: mData)
        return (mData, manifest)
    }

    private func downloadAndStore(manifestData mData: Data, manifest: EpoManifest) async throws -> CachedEpoBundle {
        let req = makeUncachedRequest(url: EpoCodec.defaultDataURL, timeout: 25)
        let (eData, eResp) = try await URLSession.shared.data(for: req)
        if let http = eResp as? HTTPURLResponse, !(200...299).contains(http.statusCode) {
            throw EpoError.networkError("epo HTTP \(http.statusCode)")
        }
        guard !eData.isEmpty, eData.count % EpoCodec.recordBytes == 0 else {
            throw EpoError.invalidLength(eData.count)
        }
        if manifest.bytes > 0 && manifest.bytes != eData.count {
            // Re-fetch manifest once in case server rolled over right between the two requests.
            let (mData2, manifest2) = try await fetchRemoteManifest()
            guard manifest2.bytes == 0 || manifest2.bytes == eData.count else {
                throw EpoError.invalidLength(eData.count)
            }
            return try await persistCache(eData: eData, mData: mData2, manifest: manifest2)
        }
        return try await persistCache(eData: eData, mData: mData, manifest: manifest)
    }

    private func persistCache(eData: Data, mData: Data, manifest: EpoManifest) async throws -> CachedEpoBundle {
        let now = Date()
        try eData.write(to: dataFileURL, options: .atomic)
        try mData.write(to: manifestFileURL, options: .atomic)
        let metaData = try JSONEncoder().encode(Meta(fetchedAt: now))
        try metaData.write(to: metaFileURL, options: .atomic)

        let bundle = CachedEpoBundle(data: eData, manifest: manifest, fetchedAt: now)
        await MainActor.run {
            NotificationCenter.default.post(name: Self.cacheDidUpdateNotification, object: nil)
        }
        return bundle
    }
}

// MARK: - One-Shot Phone Location Provider (for A-GNSS ref pos)

final class PhoneLocationHelper: NSObject, CLLocationManagerDelegate {
    private let manager = CLLocationManager()
    private var continuation: CheckedContinuation<CLLocation?, Never>?

    override init() {
        super.init()
        manager.delegate = self
        manager.desiredAccuracy = kCLLocationAccuracyHundredMeters
    }

    func requestOneShot(timeout: TimeInterval = 4.0) async -> CLLocation? {
        if let cached = manager.location, abs(cached.timestamp.timeIntervalSinceNow) < 300 {
            return cached
        }
        return await withCheckedContinuation { cont in
            self.continuation = cont
            let status = manager.authorizationStatus
            if status == .notDetermined {
                manager.requestWhenInUseAuthorization()
            } else if status == .authorizedWhenInUse || status == .authorizedAlways {
                manager.requestLocation()
            } else {
                self.finish(with: nil)
                return
            }

            DispatchQueue.main.asyncAfter(deadline: .now() + timeout) { [weak self] in
                self?.finish(with: nil)
            }
        }
    }

    /// Fetch a location fix ONLY if already authorized — never triggers a permission prompt.
    func requestSilentOneShot(timeout: TimeInterval = 2.0) async -> CLLocation? {
        if let cached = manager.location, abs(cached.timestamp.timeIntervalSinceNow) < 300 {
            return cached
        }
        let status = manager.authorizationStatus
        guard status == .authorizedWhenInUse || status == .authorizedAlways else {
            return nil
        }
        return await withCheckedContinuation { cont in
            self.continuation = cont
            manager.requestLocation()
            DispatchQueue.main.asyncAfter(deadline: .now() + timeout) { [weak self] in
                self?.finish(with: nil)
            }
        }
    }

    private func finish(with loc: CLLocation?) {
        guard let cont = continuation else { return }
        continuation = nil
        cont.resume(returning: loc)
    }

    func locationManagerDidChangeAuthorization(_ manager: CLLocationManager) {
        guard continuation != nil else { return }
        let s = manager.authorizationStatus
        if s == .authorizedWhenInUse || s == .authorizedAlways {
            manager.requestLocation()
        } else if s != .notDetermined {
            finish(with: nil)
        }
    }

    func locationManager(_ manager: CLLocationManager, didUpdateLocations locations: [CLLocation]) {
        finish(with: locations.last)
    }

    func locationManager(_ manager: CLLocationManager, didFailWithError error: Error) {
        finish(with: nil)
    }
}

// MARK: - L76K CASIC A-GNSS Codec & Fetcher (Board v1)

enum CasicAgnssError: LocalizedError {
    case httpError(Int)
    case emptyPayload
    case noValidPackets

    var errorDescription: String? {
        switch self {
        case .httpError(let code): return "CASIC 星历服务器返回 HTTP \(code)"
        case .emptyPayload: return "未获取到 CASIC 星历数据"
        case .noValidPackets: return "星历数据包校验失败，未解析到有效 CASIC 报文"
        }
    }
}

enum CasicAgnssCodec {
    static let endpointURL = URL(string: "https://agnss.mgt.moe/api/cached")!
    static let maxPackets = 70
    static let maxPacketBytes = 568
    private static let minPacketBytes = 10

    /// CASIC 32-bit additive word checksum (exact mirror of `CasicAgnssProcessor.ts`).
    static func calculateChecksum(classId: UInt8, messageId: UInt8, length: UInt16, payload: Data) -> UInt32 {
        var checksum: UInt32 = 0
        checksum = checksum &+ (UInt32(messageId) << 24)
        checksum = checksum &+ (UInt32(classId) << 16)
        checksum = checksum &+ UInt32(length)

        let wordCount = payload.count / 4
        for i in 0..<wordCount {
            let word = payload.readUInt32LE(at: i * 4)
            checksum = checksum &+ word
        }
        return checksum
    }

    static func buildPacket(classId: UInt8, messageId: UInt8, payload: Data) -> Data {
        let len = UInt16(payload.count)
        let checksum = calculateChecksum(classId: classId, messageId: messageId, length: len, payload: payload)
        var out = Data(capacity: 10 + payload.count)
        out.append(0xBA)
        out.append(0xCE)
        out.appendUInt16LE(len)
        out.append(classId)
        out.append(messageId)
        out.append(payload)
        out.appendUInt32LE(checksum)
        return out
    }

    /// Build CASIC `AID-INI` (class=0x0B, id=0x01, 56-byte payload) using BDS/CASIC 2006-01-01 epoch.
    static func createAidIniPacket(
        latitude: Double? = nil,
        longitude: Double? = nil,
        altitude: Double? = nil,
        now: Date = Date()
    ) -> Data {
        let hasPos = latitude != nil && longitude != nil
        let lat = latitude ?? 31.2304
        let lon = longitude ?? 121.4737
        let alt = altitude ?? 10.0

        // 2006-01-01T00:00:00Z = 1136073600
        let casicEpochSec: TimeInterval = 1_136_073_600
        let totalSec = max(0, now.timeIntervalSince1970 - casicEpochSec)
        let secPerWeek: TimeInterval = 7 * 24 * 3600
        let gpsWeek = UInt16(min(UInt64(UInt16.max), UInt64(floor(totalSec / secPerWeek))))
        let timeOfWeek = totalSec.truncatingRemainder(dividingBy: secPerWeek)

        let freqBias: Float = 0.0
        let posAcc: Float = hasPos ? 50.0 : 10_000.0
        let timeAcc: Float = 1.0
        let freqAcc: Float = 1.0
        let reserved: UInt32 = 0
        let timerSource: UInt8 = 1
        var flags: UInt8 = 0b0110_0010
        if hasPos { flags |= 0b0000_0001 }

        var payload = Data(capacity: 56)
        payload.appendUInt64LE(lat.bitPattern)
        payload.appendUInt64LE(lon.bitPattern)
        payload.appendUInt64LE(alt.bitPattern)
        payload.appendUInt64LE(timeOfWeek.bitPattern)
        payload.appendUInt32LE(freqBias.bitPattern)
        payload.appendUInt32LE(posAcc.bitPattern)
        payload.appendUInt32LE(timeAcc.bitPattern)
        payload.appendUInt32LE(freqAcc.bitPattern)
        payload.appendUInt32LE(reserved)
        payload.appendUInt16LE(gpsWeek)
        payload.append(timerSource)
        payload.append(flags)

        return buildPacket(classId: 0x0B, messageId: 0x01, payload: payload)
    }

    /// Scan and validate discrete `0xBA 0xCE` CASIC binary packets.
    static func parsePackets(_ data: Data) -> [Data] {
        var result: [Data] = []
        let bytes = [UInt8](data)
        var offset = 0

        while offset + minPacketBytes <= bytes.count {
            guard bytes[offset] == 0xBA && bytes[offset + 1] == 0xCE else {
                offset += 1
                continue
            }
            let payloadLen = Int(UInt16(bytes[offset + 2]) | (UInt16(bytes[offset + 3]) << 8))
            let totalLen = 6 + payloadLen + 4
            guard offset + totalLen <= bytes.count else {
                break
            }
            let classId = bytes[offset + 4]
            let msgId = bytes[offset + 5]
            let payload = Data(bytes[(offset + 6)..<(offset + 6 + payloadLen)])
            let chkOff = offset + 6 + payloadLen
            let expectedChk = UInt32(bytes[chkOff])
                | (UInt32(bytes[chkOff + 1]) << 8)
                | (UInt32(bytes[chkOff + 2]) << 16)
                | (UInt32(bytes[chkOff + 3]) << 24)
            let actualChk = calculateChecksum(
                classId: classId,
                messageId: msgId,
                length: UInt16(payloadLen),
                payload: payload
            )
            if actualChk == expectedChk && totalLen <= maxPacketBytes {
                result.append(Data(bytes[offset..<(offset + totalLen)]))
                offset += totalLen
            } else {
                offset += 2
            }
        }
        return result
    }

    /// Fetch fresh CASIC broadcast ephemeris from `agnss.mgt.moe/api/cached` and prepend `AID-INI`.
    static func fetchAndPrepare(location: CLLocation?) async throws -> [Data] {
        var req = URLRequest(url: endpointURL, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 20)
        req.setValue("Traceveil-iOS/1.0", forHTTPHeaderField: "User-Agent")
        let (rawData, resp) = try await URLSession.shared.data(for: req)
        if let http = resp as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
            throw CasicAgnssError.httpError(http.statusCode)
        }
        guard !rawData.isEmpty else {
            throw CasicAgnssError.emptyPayload
        }
        let parsed = parsePackets(rawData)
        guard !parsed.isEmpty else {
            throw CasicAgnssError.noValidPackets
        }
        let aidIni = createAidIniPacket(
            latitude: location?.coordinate.latitude,
            longitude: location?.coordinate.longitude,
            altitude: location?.altitude
        )
        var all: [Data] = [aidIni]
        all.append(contentsOf: parsed.prefix(maxPackets - 1))
        return all
    }
}
