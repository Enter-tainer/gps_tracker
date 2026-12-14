import Foundation
import Gpsl0FFI

// MARK: - Track Point & Summary

struct GpsPoint: Codable, Hashable, Sendable {
    let timestamp: UInt32
    let lat1e7: Int32
    let lon1e7: Int32
    let alt1e1: Int32

    var latitude: Double { Double(lat1e7) / 1e7 }
    var longitude: Double { Double(lon1e7) / 1e7 }
    var altitudeM: Double { Double(alt1e1) / 10.0 }
}

struct TrackStats: Codable, Hashable, Sendable {
    let pointCount: Int
    let distanceMeters: Double
    let durationSeconds: UInt32
    let elevationGainMeters: Double
    let startTimestamp: UInt32?
    let endTimestamp: UInt32?
}

enum TrackCodecError: LocalizedError {
    case emptyInput
    case gpsl0DecodeFailed(String)

    var errorDescription: String? {
        switch self {
        case .emptyInput: return "轨迹文件为空"
        case .gpsl0DecodeFailed(let msg): return "GPSL0 解码失败: \(msg)"
        }
    }
}

// MARK: - Unified GPZ + GPSL0 Decoder & GPX 1.1 Exporter

enum TrackCodec {
    private static let gpsl0Magic = Data([0x47, 0x50, 0x53, 0x4C, 0x30]) // "GPSL0"

    static func isGpsl0(_ data: Data) -> Bool {
        data.count >= 5 && data.prefix(5) == gpsl0Magic
    }

    /// Decode either GPSL0 (via native Rust `gpsl0-core` FFI) or GPZ V1/V2 binary format.
    static func decodeTrack(_ data: Data) throws -> [GpsPoint] {
        guard !data.isEmpty else { throw TrackCodecError.emptyInput }
        if isGpsl0(data) {
            return try decodeGpsl0(data)
        }
        return decodeGpz(data)
    }

    static func decodeGpsl0(_ data: Data) throws -> [GpsPoint] {
        let ptr: UnsafeMutablePointer<UInt8>? = data.withUnsafeBytes { raw in
            guard let base = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else { return nil }
            return gpsl0_decode(base, UInt32(data.count))
        }
        guard let resultPtr = ptr else {
            throw TrackCodecError.gpsl0DecodeFailed("FFI returned null")
        }
        defer { gpsl0_free_result(resultPtr) }

        let totalLen = Int(Data(bytes: resultPtr, count: 4).readUInt32LE(at: 0))
        guard totalLen >= 8 else {
            throw TrackCodecError.gpsl0DecodeFailed("Truncated result buffer")
        }
        let body = Data(bytes: resultPtr.advanced(by: 4), count: totalLen - 4)
        let status = body.readUInt32LE(at: 0)
        if status != 0 {
            let msgLen = Int(body.readUInt32LE(at: 4))
            let msgData = body.subdata(in: 8..<min(body.count, 8 + msgLen))
            let msg = String(data: msgData, encoding: .utf8) ?? "Unknown GPSL0 error"
            throw TrackCodecError.gpsl0DecodeFailed(msg)
        }

        guard body.count >= 56 else {
            throw TrackCodecError.gpsl0DecodeFailed("Truncated GPSL0 header")
        }
        let nBlocks = Int(body.readUInt32LE(at: 32))
        let outPoints = Int(body.readUInt32LE(at: 52))
        let arraysStart = 56 + nBlocks * 24
        guard body.count >= arraysStart + outPoints * 16 else {
            throw TrackCodecError.gpsl0DecodeFailed("Truncated point arrays")
        }

        var points: [GpsPoint] = []
        points.reserveCapacity(outPoints)
        let tOff = arraysStart
        let latOff = tOff + outPoints * 4
        let lonOff = latOff + outPoints * 4
        let altOff = lonOff + outPoints * 4

        for i in 0..<outPoints {
            let ts = body.readUInt32LE(at: tOff + i * 4)
            let lat = body.readInt32LE(at: latOff + i * 4)
            let lon = body.readInt32LE(at: lonOff + i * 4)
            let alt = body.readInt32LE(at: altOff + i * 4)
            points.append(GpsPoint(timestamp: ts, lat1e7: lat, lon1e7: lon, alt1e1: alt))
        }
        return points
    }

    static func decodeGpz(_ data: Data) -> [GpsPoint] {
        var points: [GpsPoint] = []
        var offset = 0
        var prevV1: GpsPoint?
        var prevV2: GpsPoint?
        var version: Int = 0

        func readVarintS32() -> Int32? {
            var unsignedVal: UInt32 = 0
            var shift: UInt32 = 0
            for _ in 0..<5 {
                guard offset < data.count else { return nil }
                let byte = data[data.startIndex + offset]
                offset += 1
                unsignedVal |= UInt32(byte & 0x7F) << shift
                shift += 7
                if (byte & 0x80) == 0 {
                    let zigzag = (unsignedVal >> 1) ^ (0 &- (unsignedVal & 1))
                    return Int32(bitPattern: zigzag)
                }
            }
            return nil
        }

        while offset < data.count {
            let start = offset
            let header = data[data.startIndex + offset]
            offset += 1

            if header == 0xFF {
                guard offset + 16 <= data.count else { break }
                let pt = GpsPoint(
                    timestamp: data.readUInt32LE(at: offset),
                    lat1e7: data.readInt32LE(at: offset + 4) &* 100,
                    lon1e7: data.readInt32LE(at: offset + 8) &* 100,
                    alt1e1: data.readInt32LE(at: offset + 12)
                )
                offset += 16
                version = 1
                prevV1 = pt
                points.append(pt)
            } else if header == 0xFE {
                guard offset + 16 <= data.count else { break }
                let pt = GpsPoint(
                    timestamp: data.readUInt32LE(at: offset),
                    lat1e7: data.readInt32LE(at: offset + 4),
                    lon1e7: data.readInt32LE(at: offset + 8),
                    alt1e1: data.readInt32LE(at: offset + 12)
                )
                offset += 16
                version = 2
                prevV2 = pt
                points.append(pt)
            } else if (header & 0xF0) == 0x00, version == 1, var cur = prevV1 {
                let flags = header & 0x0F
                var ok = true
                if (flags & 0x08) != 0 {
                    if let d = readVarintS32() { cur = GpsPoint(timestamp: cur.timestamp &+ UInt32(bitPattern: d), lat1e7: cur.lat1e7, lon1e7: cur.lon1e7, alt1e1: cur.alt1e1) } else { ok = false }
                }
                if ok && (flags & 0x04) != 0 {
                    if let d = readVarintS32() { cur = GpsPoint(timestamp: cur.timestamp, lat1e7: cur.lat1e7 &+ (d &* 100), lon1e7: cur.lon1e7, alt1e1: cur.alt1e1) } else { ok = false }
                }
                if ok && (flags & 0x02) != 0 {
                    if let d = readVarintS32() { cur = GpsPoint(timestamp: cur.timestamp, lat1e7: cur.lat1e7, lon1e7: cur.lon1e7 &+ (d &* 100), alt1e1: cur.alt1e1) } else { ok = false }
                }
                if ok && (flags & 0x01) != 0 {
                    if let d = readVarintS32() { cur = GpsPoint(timestamp: cur.timestamp, lat1e7: cur.lat1e7, lon1e7: cur.lon1e7, alt1e1: cur.alt1e1 &+ d) } else { ok = false }
                }
                if !ok { break }
                prevV1 = cur
                points.append(cur)
            } else if (header & 0xF0) == 0x10, version == 2, var cur = prevV2 {
                let flags = header & 0x0F
                var ok = true
                if (flags & 0x08) != 0 {
                    if let d = readVarintS32() { cur = GpsPoint(timestamp: cur.timestamp &+ UInt32(bitPattern: d), lat1e7: cur.lat1e7, lon1e7: cur.lon1e7, alt1e1: cur.alt1e1) } else { ok = false }
                }
                if ok && (flags & 0x04) != 0 {
                    if let d = readVarintS32() { cur = GpsPoint(timestamp: cur.timestamp, lat1e7: cur.lat1e7 &+ d, lon1e7: cur.lon1e7, alt1e1: cur.alt1e1) } else { ok = false }
                }
                if ok && (flags & 0x02) != 0 {
                    if let d = readVarintS32() { cur = GpsPoint(timestamp: cur.timestamp, lat1e7: cur.lat1e7, lon1e7: cur.lon1e7 &+ d, alt1e1: cur.alt1e1) } else { ok = false }
                }
                if ok && (flags & 0x01) != 0 {
                    if let d = readVarintS32() { cur = GpsPoint(timestamp: cur.timestamp, lat1e7: cur.lat1e7, lon1e7: cur.lon1e7, alt1e1: cur.alt1e1 &+ d) } else { ok = false }
                }
                if !ok { break }
                prevV2 = cur
                points.append(cur)
            } else {
                offset = start + 1
            }
        }
        return points
    }

    static func computeStats(_ points: [GpsPoint]) -> TrackStats {
        guard let first = points.first, let last = points.last else {
            return TrackStats(pointCount: 0, distanceMeters: 0, durationSeconds: 0, elevationGainMeters: 0, startTimestamp: nil, endTimestamp: nil)
        }
        var dist = 0.0
        var elevGain = 0.0
        for i in 1..<points.count {
            let a = points[i - 1]
            let b = points[i]
            let seg = haversineMeters(lat1: a.latitude, lon1: a.longitude, lat2: b.latitude, lon2: b.longitude)
            if seg < 50_000 {
                dist += seg
            }
            let dAlt = b.altitudeM - a.altitudeM
            if dAlt > 0.5 && dAlt < 500 {
                elevGain += dAlt
            }
        }
        let duration = last.timestamp >= first.timestamp ? (last.timestamp - first.timestamp) : 0
        return TrackStats(
            pointCount: points.count,
            distanceMeters: dist,
            durationSeconds: duration,
            elevationGainMeters: elevGain,
            startTimestamp: first.timestamp,
            endTimestamp: last.timestamp
        )
    }

    static func toGpxString(points: [GpsPoint], title: String) -> String {
        let iso = ISO8601DateFormatter()
        iso.formatOptions = [.withInternetDateTime]

        let cleanTitle = title.replacingOccurrences(of: "&", with: "&amp;")
            .replacingOccurrences(of: "<", with: "&lt;")
            .replacingOccurrences(of: ">", with: "&gt;")
        let startIso = points.first.map { iso.string(from: Date(timeIntervalSince1970: TimeInterval($0.timestamp))) } ?? iso.string(from: Date())

        var out = ""
        out.reserveCapacity(points.count * 120 + 512)
        out += "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"no\" ?>\n"
        out += "<gpx xmlns=\"http://www.topografix.com/GPX/1/1\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"\n"
        out += "  xsi:schemaLocation=\"http://www.topografix.com/GPX/1/1 http://www.topografix.com/GPX/1/1/gpx.xsd\"\n"
        out += "  version=\"1.1\" creator=\"Traceveil iOS\">\n"
        out += "  <metadata>\n"
        out += "    <name>\(cleanTitle)</name>\n"
        out += "    <time>\(startIso)</time>\n"
        out += "  </metadata>\n"
        out += "  <trk>\n"
        out += "    <name>\(cleanTitle)</name>\n"
        out += "    <trkseg>\n"

        for pt in points {
            let lat = pt.latitude
            let lon = pt.longitude
            guard lat >= -90, lat <= 90, lon >= -180, lon <= 180 else { continue }
            let ts = iso.string(from: Date(timeIntervalSince1970: TimeInterval(pt.timestamp)))
            out += String(format: "      <trkpt lat=\"%.7f\" lon=\"%.7f\">\n", lat, lon)
            out += String(format: "        <ele>%.1f</ele>\n", pt.altitudeM)
            out += "        <time>\(ts)</time>\n"
            out += "      </trkpt>\n"
        }

        out += "    </trkseg>\n"
        out += "  </trk>\n"
        out += "</gpx>\n"
        return out
    }

    private static func haversineMeters(lat1: Double, lon1: Double, lat2: Double, lon2: Double) -> Double {
        let r = 6_371_000.0
        let dLat = (lat2 - lat1) * .pi / 180.0
        let dLon = (lon2 - lon1) * .pi / 180.0
        let a = sin(dLat / 2) * sin(dLat / 2)
            + cos(lat1 * .pi / 180.0) * cos(lat2 * .pi / 180.0) * sin(dLon / 2) * sin(dLon / 2)
        return 2 * r * asin(min(1, sqrt(a)))
    }
}
