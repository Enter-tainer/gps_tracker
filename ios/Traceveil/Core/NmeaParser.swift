import Foundation
import SwiftUI

// MARK: - Constellations & NMEA Models

enum ConstellationId: String, CaseIterable, Identifiable, Sendable {
    case gp = "GP"
    case gb = "GB"
    case ga = "GA"
    case gl = "GL"
    case gq = "GQ"
    case sb = "SB"

    var id: String { rawValue }

    var shortName: String {
        switch self {
        case .gp: return "GPS"
        case .gb: return "BDS"
        case .ga: return "GAL"
        case .gl: return "GLO"
        case .gq: return "QZS"
        case .sb: return "SBAS"
        }
    }

    var displayName: String {
        switch self {
        case .gp: return "GPS"
        case .gb: return "北斗"
        case .ga: return "Galileo"
        case .gl: return "GLONASS"
        case .gq: return "QZSS"
        case .sb: return "SBAS"
        }
    }

    var color: Color {
        switch self {
        case .gp: return Color(red: 0.23, green: 0.51, blue: 0.96)
        case .gb: return Color(red: 0.96, green: 0.25, blue: 0.37)
        case .ga: return Color(red: 0.96, green: 0.62, blue: 0.04)
        case .gl: return Color(red: 0.06, green: 0.73, blue: 0.51)
        case .gq: return Color(red: 0.55, green: 0.36, blue: 0.96)
        case .sb: return Color(red: 0.02, green: 0.71, blue: 0.83)
        }
    }
}

struct SatRecord: Identifiable, Sendable {
    let key: String
    let constellation: ConstellationId
    let prn: Int
    let elevation: Double?
    let azimuth: Double?
    let cn0: Int?
    let signalId: String?
    let signalLabel: String?
    var inUse: Bool
    var seenAt: Date

    var id: String { key }
}

struct GgaFix: Sendable {
    let utcTime: String
    let latitude: Double?
    let longitude: Double?
    /// 0=No Fix, 1=SPS, 2=DGPS/SBAS, 4=RTK Fixed, 5=RTK Float, 6=DR
    let fixQuality: Int
    let usedSats: Int
    let hdop: Double?
    let altitudeM: Double?
    let seenAt: Date

    var qualityLabel: String {
        NmeaParser.fixQualityLabel(fixQuality)
    }
}

struct RmcFix: Sendable {
    let utcTime: String
    let utcDate: String
    let active: Bool
    let latitude: Double?
    let longitude: Double?
    let speedKmh: Double?
    let courseDeg: Double?
    let mode: String?
    let seenAt: Date
}

struct GsaDop: Sendable {
    let constellation: ConstellationId?
    /// 1=No Fix, 2=2D, 3=3D
    let fixType: Int
    let activePrns: [Int]
    let pdop: Double?
    let hdop: Double?
    let vdop: Double?
    let seenAt: Date
}

struct PqtmEpe: Sendable {
    let version: Int
    let northM: Double
    let eastM: Double
    let downM: Double
    let epe2dM: Double
    let epe3dM: Double
    let seenAt: Date
}

struct Cn0TrendSample: Identifiable, Sendable {
    let id = UUID()
    let timestamp: Date
    let maxCn0: Int
    let top4MeanCn0: Double
    let meanCn0: Double
    let trackedCount: Int
    let epe2dM: Double?
}

struct PositionSample: Sendable {
    let lat: Double
    let lon: Double
    let altM: Double?
    let epe2dM: Double?
    let time: Date
}

struct DriftPoint: Sendable {
    let eastM: Double
    let northM: Double
    let ageRatio: Double
}

struct DriftStats: Sendable {
    let originLat: Double
    let originLon: Double
    let points: [DriftPoint]
    let cep50M: Double
    let cep95M: Double
    let maxM: Double
    let lastRadiusM: Double
    let scaleM: Double
}

struct SectorSignal: Sendable {
    let sectorIdx: Int
    let startDeg: Double
    let endDeg: Double
    let avgCn0: Double?
    let trackedCount: Int
    let visibleCount: Int
}

struct BaselineSnapshot: Sendable {
    let savedAt: Date
    let highCn0: Double
    let meanCn0: Double
    let trackedCount: Int
    let epe2dM: Double?
}

enum ParsedNmeaEvent: Sendable {
    case gsv(sats: [SatRecord])
    case gga(GgaFix)
    case rmc(RmcFix)
    case gsa(GsaDop)
    case pqtmepe(PqtmEpe)
}

// MARK: - Pure NMEA 0183 + $PQTMEPE Parser & Analytics

enum NmeaParser {
    static func fixQualityLabel(_ quality: Int) -> String {
        switch quality {
        case 0: return "无定位"
        case 1: return "SPS 定位"
        case 2: return "DGPS / SBAS"
        case 4: return "RTK 固定"
        case 5: return "RTK 浮点"
        case 6: return "航位推算"
        default: return "Fix(\(quality))"
        }
    }

    static func constellationOf(talker: String, prn: Int) -> ConstellationId {
        let t = talker.uppercased()
        if t == "BD" || t == "GB" { return .gb }
        if t == "GA" { return .ga }
        if t == "GL" { return .gl }
        if t == "GQ" { return .gq }
        if (193...200).contains(prn) { return .gq }
        if (65...96).contains(prn) { return .gl }
        if (t == "GP" || t == "GN") && ((33...64).contains(prn) || (120...158).contains(prn)) {
            return .sb
        }
        return .gp
    }

    static func decodeSignalName(_ constellation: ConstellationId, signalId: String?) -> String? {
        guard let raw = signalId?.trimmingCharacters(in: .whitespaces).uppercased(),
              !raw.isEmpty, raw != "0" else { return nil }
        switch constellation {
        case .gp:
            if raw == "1" { return "L1 C/A" }
            if raw == "6" { return "L2C" }
            if raw == "7" || raw == "8" { return "L5" }
            return "S\(raw)"
        case .gb:
            if raw == "1" { return "B1I" }
            if raw == "3" { return "B1C" }
            if raw == "5" { return "B2a" }
            if raw == "B" { return "B2I" }
            return "S\(raw)"
        case .ga:
            if raw == "7" { return "E1" }
            if raw == "1" { return "E5a" }
            if raw == "2" { return "E5b" }
            return "S\(raw)"
        case .gl:
            if raw == "1" { return "L1OF" }
            if raw == "3" { return "L2OF" }
            return "S\(raw)"
        case .gq:
            if raw == "1" { return "L1 C/A" }
            if raw == "4" { return "L1S" }
            if raw == "7" || raw == "8" { return "L5" }
            return "S\(raw)"
        case .sb:
            return "L1"
        }
    }

    static func parseLine(_ line: String, now: Date = Date()) -> ParsedNmeaEvent? {
        let trimmed = line.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.hasPrefix("$") else { return nil }
        let body = trimmed.dropFirst().split(separator: "*", maxSplits: 1).first.map(String.init) ?? ""
        guard !body.isEmpty else { return nil }
        let fields = body.split(separator: ",", omittingEmptySubsequences: false).map(String.init)
        guard !fields.isEmpty else { return nil }

        let head = fields[0].uppercased()
        if head.hasSuffix("GSV") {
            return parseGsv(fields: fields, now: now)
        } else if head.hasSuffix("GGA") {
            return parseGga(fields: fields, now: now).map(ParsedNmeaEvent.gga)
        } else if head.hasSuffix("RMC") {
            return parseRmc(fields: fields, now: now).map(ParsedNmeaEvent.rmc)
        } else if head.hasSuffix("GSA") {
            return parseGsa(fields: fields, now: now).map(ParsedNmeaEvent.gsa)
        } else if head == "PQTMEPE" {
            return parsePqtmEpe(fields: fields, now: now).map(ParsedNmeaEvent.pqtmepe)
        }
        return nil
    }

    static func computeDriftStats(
        samples: [PositionSample],
        lockedOrigin: (lat: Double, lon: Double)? = nil
    ) -> DriftStats? {
        guard !samples.isEmpty else { return nil }
        let n = samples.count
        let originLat = lockedOrigin?.lat ?? (samples.reduce(0.0) { $0 + $1.lat } / Double(n))
        let originLon = lockedOrigin?.lon ?? (samples.reduce(0.0) { $0 + $1.lon } / Double(n))
        let cosLat = max(0.01, cos(originLat * .pi / 180.0))
        let metersPerDegLat = 111_320.0

        var points: [DriftPoint] = []
        var radii: [Double] = []
        points.reserveCapacity(n)
        radii.reserveCapacity(n)

        for (i, s) in samples.enumerated() {
            let northM = (s.lat - originLat) * metersPerDegLat
            let eastM = (s.lon - originLon) * metersPerDegLat * cosLat
            let r = hypot(eastM, northM)
            radii.append(r)
            points.append(DriftPoint(
                eastM: eastM,
                northM: northM,
                ageRatio: n == 1 ? 1.0 : Double(i) / Double(n - 1)
            ))
        }

        let sorted = radii.sorted()
        func pct(_ p: Double) -> Double {
            sorted[min(sorted.count - 1, Int(Double(sorted.count) * p))]
        }
        let cep50 = pct(0.5)
        let cep95 = pct(0.95)
        let maxM = sorted.last ?? 0
        let lastRadius = radii.last ?? 0

        let needed = max(maxM * 1.25, 0.5)
        let scales = [0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 250.0]
        let scaleM = scales.first(where: { $0 >= needed }) ?? (ceil(needed / 50.0) * 50.0)

        return DriftStats(
            originLat: originLat,
            originLon: originLon,
            points: points,
            cep50M: cep50,
            cep95M: cep95,
            maxM: maxM,
            lastRadiusM: lastRadius,
            scaleM: scaleM
        )
    }

    static func computeSectorSignals(_ sats: [SatRecord], sectorCount: Int = 12) -> [SectorSignal] {
        let step = 360.0 / Double(sectorCount)
        var sums = [Double](repeating: 0, count: sectorCount)
        var tracked = [Int](repeating: 0, count: sectorCount)
        var visible = [Int](repeating: 0, count: sectorCount)

        for sat in sats {
            guard let az = sat.azimuth else { continue }
            let norm = (az.truncatingRemainder(dividingBy: 360.0) + 360.0).truncatingRemainder(dividingBy: 360.0)
            let idx = min(sectorCount - 1, Int(norm / step))
            visible[idx] += 1
            if let cn0 = sat.cn0, cn0 > 0 {
                sums[idx] += Double(cn0)
                tracked[idx] += 1
            }
        }

        return (0..<sectorCount).map { idx in
            SectorSignal(
                sectorIdx: idx,
                startDeg: Double(idx) * step,
                endDeg: Double(idx + 1) * step,
                avgCn0: tracked[idx] > 0 ? sums[idx] / Double(tracked[idx]) : nil,
                trackedCount: tracked[idx],
                visibleCount: visible[idx]
            )
        }
    }

    private static func parseDouble(_ raw: String?) -> Double? {
        guard let s = raw?.trimmingCharacters(in: .whitespaces), !s.isEmpty else { return nil }
        guard let v = Double(s), v.isFinite else { return nil }
        return v
    }

    private static func parseCoord(_ raw: String?, hemi: String?) -> Double? {
        guard let val = parseDouble(raw), let h = hemi?.trimmingCharacters(in: .whitespaces).uppercased() else {
            return nil
        }
        let deg = floor(val / 100.0)
        let min = val - deg * 100.0
        var dec = deg + min / 60.0
        if h == "S" || h == "W" { dec = -dec }
        else if h != "N" && h != "E" { return nil }
        return dec.isFinite ? dec : nil
    }

    private static func parseGsv(fields: [String], now: Date) -> ParsedNmeaEvent? {
        guard fields.count >= 4 else { return nil }
        let talker = String(fields[0].prefix(2)).uppercased()
        let satFieldCount = fields.count - 4
        let hasSignalId = satFieldCount > 0 && satFieldCount % 4 == 1
        let signalId = hasSignalId ? (fields.last?.trimmingCharacters(in: .whitespaces).isEmpty == false ? fields.last?.trimmingCharacters(in: .whitespaces) : nil) : nil
        let tupleEnd = hasSignalId ? fields.count - 1 : fields.count

        var sats: [SatRecord] = []
        var i = 4
        while i + 3 < tupleEnd {
            if let prnD = parseDouble(fields[i]), prnD > 0 {
                let prn = Int(prnD)
                let el = parseDouble(fields[i + 1]).map { max(0, min(90, $0)) }
                let az = parseDouble(fields[i + 2]).map { (($0.truncatingRemainder(dividingBy: 360)) + 360).truncatingRemainder(dividingBy: 360) }
                let rawCn0 = parseDouble(fields[i + 3])
                let cn0 = (rawCn0 != nil && rawCn0! > 0) ? Int(rawCn0!.rounded()) : nil
                let const = constellationOf(talker: talker, prn: prn)
                let sigLabel = decodeSignalName(const, signalId: signalId)
                let key = signalId != nil ? "\(const.rawValue)\(prn)#\(signalId!)" : "\(const.rawValue)\(prn)"
                sats.append(SatRecord(
                    key: key,
                    constellation: const,
                    prn: prn,
                    elevation: el,
                    azimuth: az,
                    cn0: cn0,
                    signalId: signalId,
                    signalLabel: sigLabel,
                    inUse: false,
                    seenAt: now
                ))
            }
            i += 4
        }
        return .gsv(sats: sats)
    }

    private static func parseGga(fields: [String], now: Date) -> GgaFix? {
        guard fields.count >= 13 else { return nil }
        return GgaFix(
            utcTime: fields[1],
            latitude: parseCoord(fields[2], hemi: fields[3]),
            longitude: parseCoord(fields[4], hemi: fields[5]),
            fixQuality: Int(parseDouble(fields[6]) ?? 0),
            usedSats: Int(parseDouble(fields[7]) ?? 0),
            hdop: parseDouble(fields[8]),
            altitudeM: parseDouble(fields[9]),
            seenAt: now
        )
    }

    private static func parseRmc(fields: [String], now: Date) -> RmcFix? {
        guard fields.count >= 10 else { return nil }
        let knots = parseDouble(fields[7])
        return RmcFix(
            utcTime: fields[1],
            utcDate: fields[9],
            active: fields[2].trimmingCharacters(in: .whitespaces).uppercased() == "A",
            latitude: parseCoord(fields[3], hemi: fields[4]),
            longitude: parseCoord(fields[5], hemi: fields[6]),
            speedKmh: knots.map { $0 * 1.852 },
            courseDeg: parseDouble(fields[8]),
            mode: fields.count > 12 ? fields[12].trimmingCharacters(in: .whitespaces) : nil,
            seenAt: now
        )
    }

    private static func systemIdToConstellation(_ sysId: Int?, talker: String) -> ConstellationId? {
        switch sysId {
        case 1: return .gp
        case 2: return .gl
        case 3: return .ga
        case 4: return .gb
        case 5: return .gq
        default: break
        }
        let t = talker.uppercased()
        if t == "GP" { return .gp }
        if t == "GL" { return .gl }
        if t == "GA" { return .ga }
        if t == "GB" || t == "BD" { return .gb }
        if t == "GQ" { return .gq }
        return nil
    }

    private static func parseGsa(fields: [String], now: Date) -> GsaDop? {
        guard fields.count >= 18 else { return nil }
        let talker = String(fields[0].prefix(2)).uppercased()
        let fixType = Int(parseDouble(fields[2]) ?? 1)
        var prns: [Int] = []
        for idx in 3...14 {
            if let p = parseDouble(fields[idx]), p > 0 {
                prns.append(Int(p))
            }
        }
        let sysId = fields.count >= 19 ? parseDouble(fields[18]).map(Int.init) : nil
        return GsaDop(
            constellation: systemIdToConstellation(sysId, talker: talker),
            fixType: fixType,
            activePrns: prns,
            pdop: parseDouble(fields[15]),
            hdop: parseDouble(fields[16]),
            vdop: parseDouble(fields[17]),
            seenAt: now
        )
    }

    private static func parsePqtmEpe(fields: [String], now: Date) -> PqtmEpe? {
        guard fields.count >= 7,
              let ver = parseDouble(fields[1]),
              let n = parseDouble(fields[2]),
              let e = parseDouble(fields[3]),
              let d = parseDouble(fields[4]),
              let e2d = parseDouble(fields[5]),
              let e3d = parseDouble(fields[6]) else { return nil }
        return PqtmEpe(
            version: Int(ver),
            northM: n,
            eastM: e,
            downM: d,
            epe2dM: e2d,
            epe3dM: e3d,
            seenAt: now
        )
    }
}

// MARK: - Live GNSS Telemetry Aggregator

@MainActor
final class GnssSkyModel: ObservableObject {
    @Published private(set) var satellites: [SatRecord] = []
    @Published private(set) var lastGga: GgaFix?
    @Published private(set) var lastRmc: RmcFix?
    @Published private(set) var lastEpe: PqtmEpe?
    @Published private(set) var pdop: Double?
    @Published private(set) var hdop: Double?
    @Published private(set) var vdop: Double?
    @Published private(set) var fixType: Int = 1
    @Published private(set) var trend: [Cn0TrendSample] = []
    @Published private(set) var positionHistory: [PositionSample] = []
    @Published private(set) var rawNmeaLines: [String] = []
    @Published var baseline: BaselineSnapshot? = nil
    @Published var lockedOrigin: (lat: Double, lon: Double)? = nil
    @Published var ttffStartAt: Date? = nil
    @Published private(set) var ttffCompletedS: Double? = nil
    @Published var isPaused: Bool = false

    private var satMap: [String: SatRecord] = [:]
    private var activePrnsByConst: [ConstellationId: Set<Int>] = [:]
    private var lastTrendAt: Date = .distantPast
    private let staleInterval: TimeInterval = 6.5

    func reset() {
        satMap.removeAll()
        activePrnsByConst.removeAll()
        satellites = []
        lastGga = nil
        lastRmc = nil
        lastEpe = nil
        pdop = nil
        hdop = nil
        vdop = nil
        fixType = 1
        trend = []
        positionHistory = []
        rawNmeaLines = []
        lockedOrigin = nil
        ttffStartAt = nil
        ttffCompletedS = nil
    }

    func resetDrift() {
        positionHistory.removeAll()
        lockedOrigin = nil
    }

    func toggleLockOrigin() {
        if lockedOrigin != nil {
            lockedOrigin = nil
        } else if let lat = lastGga?.latitude, let lon = lastGga?.longitude {
            lockedOrigin = (lat, lon)
        }
    }

    func startTtffIfUnfixed() {
        if (lastGga?.fixQuality ?? 0) == 0 {
            ttffStartAt = Date()
            ttffCompletedS = nil
        }
    }

    func toggleBaseline() {
        if baseline != nil {
            baseline = nil
            return
        }
        guard let top4 = top4MeanCn0, let mean = meanCn0 else { return }
        baseline = BaselineSnapshot(
            savedAt: Date(),
            highCn0: top4,
            meanCn0: mean,
            trackedCount: trackedCount,
            epe2dM: lastEpe?.epe2dM
        )
    }

    func feed(line: String) {
        guard !isPaused else { return }
        let now = Date()

        rawNmeaLines.append(line)
        if rawNmeaLines.count > 120 {
            rawNmeaLines.removeFirst(rawNmeaLines.count - 120)
        }

        guard let event = NmeaParser.parseLine(line, now: now) else { return }
        switch event {
        case .gsv(let recs):
            for var sat in recs {
                if let set = activePrnsByConst[sat.constellation], set.contains(sat.prn) {
                    sat.inUse = true
                }
                satMap[sat.key] = sat
            }
            pruneAndPublish(now: now)
        case .gga(let gga):
            lastGga = gga
            if let h = gga.hdop { hdop = h }
            if gga.fixQuality > 0 {
                if let start = ttffStartAt, ttffCompletedS == nil {
                    ttffCompletedS = now.timeIntervalSince(start)
                }
                if let lat = gga.latitude, let lon = gga.longitude {
                    positionHistory.append(PositionSample(
                        lat: lat,
                        lon: lon,
                        altM: gga.altitudeM,
                        epe2dM: lastEpe?.epe2dM,
                        time: now
                    ))
                    if positionHistory.count > 120 {
                        positionHistory.removeFirst(positionHistory.count - 120)
                    }
                }
            }
            maybeAppendTrend(now: now)
        case .rmc(let rmc):
            lastRmc = rmc
        case .gsa(let gsa):
            if let c = gsa.constellation {
                activePrnsByConst[c] = Set(gsa.activePrns)
            }
            if gsa.fixType > 0 {
                fixType = gsa.fixType
            }
            if let p = gsa.pdop { pdop = p }
            if let h = gsa.hdop { hdop = h }
            if let v = gsa.vdop { vdop = v }
            for (k, var sat) in satMap {
                sat.inUse = activePrnsByConst[sat.constellation]?.contains(sat.prn) ?? false
                satMap[k] = sat
            }
            pruneAndPublish(now: now)
        case .pqtmepe(let epe):
            lastEpe = epe
        }
    }

    private func pruneAndPublish(now: Date) {
        satMap = satMap.filter { now.timeIntervalSince($0.value.seenAt) <= staleInterval }
        satellites = satMap.values.sorted { lhs, rhs in
            let lc = lhs.cn0 ?? -1
            let rc = rhs.cn0 ?? -1
            if lc != rc { return lc > rc }
            if lhs.constellation.rawValue != rhs.constellation.rawValue {
                return lhs.constellation.rawValue < rhs.constellation.rawValue
            }
            return lhs.prn < rhs.prn
        }
        maybeAppendTrend(now: now)
    }

    private func maybeAppendTrend(now: Date) {
        guard now.timeIntervalSince(lastTrendAt) >= 1.0 else { return }
        let tracked = satellites.compactMap(\.cn0)
        guard !tracked.isEmpty else { return }
        lastTrendAt = now
        let maxC = tracked.max() ?? 0
        let meanC = Double(tracked.reduce(0, +)) / Double(tracked.count)
        let top4 = tracked.sorted(by: >).prefix(4)
        let top4Mean = Double(top4.reduce(0, +)) / Double(top4.count)
        trend.append(Cn0TrendSample(
            timestamp: now,
            maxCn0: maxC,
            top4MeanCn0: top4Mean,
            meanCn0: meanC,
            trackedCount: tracked.count,
            epe2dM: lastEpe?.epe2dM
        ))
        if trend.count > 90 {
            trend.removeFirst(trend.count - 90)
        }
    }

    var fixDimensionAndQualityLabel: String {
        let q = lastGga?.fixQuality ?? 0
        let qText = NmeaParser.fixQualityLabel(q)
        if q == 0 { return qText }
        if fixType == 3 { return "3D · \(qText)" }
        if fixType == 2 { return "2D · \(qText)" }
        return qText
    }

    var trackedCount: Int {
        satellites.filter { ($0.cn0 ?? 0) > 0 }.count
    }

    var maxCn0: Int? {
        satellites.compactMap(\.cn0).max()
    }

    var meanCn0: Double? {
        let vals = satellites.compactMap(\.cn0)
        guard !vals.isEmpty else { return nil }
        return Double(vals.reduce(0, +)) / Double(vals.count)
    }

    var top4MeanCn0: Double? {
        let vals = satellites.compactMap(\.cn0).sorted(by: >).prefix(4)
        guard !vals.isEmpty else { return nil }
        return Double(vals.reduce(0, +)) / Double(vals.count)
    }
}
