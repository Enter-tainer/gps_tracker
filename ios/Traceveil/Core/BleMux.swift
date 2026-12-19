import Foundation

// MARK: - BLE Constants & Mux v2 Wire Definitions

enum BleConstants {
    static let uartServiceUUID = "6E400001-B5A3-F393-E0A9-E50E24DCCA9E"
    static let uartTxCharUUID  = "6E400002-B5A3-F393-E0A9-E50E24DCCA9E"
    static let uartRxCharUUID  = "6E400003-B5A3-F393-E0A9-E50E24DCCA9E"

    static let protoVersion: UInt8 = 2
    static let muxHeaderLen = 3
    static let maxGattPayload = 244
    static let sysInfoPayloadLen = 63
    static let findMyKeySize = 68

    static let defaultDownCreditBytes: UInt32 = 16_384
    static let downCreditRefillThreshold: UInt32 = 8_192

    enum NmeaMask {
        static let gsv: UInt8 = 0x01
        static let gga: UInt8 = 0x02
        static let rmc: UInt8 = 0x04
        static let gsa: UInt8 = 0x08
        static let pqtmepe: UInt8 = 0x10
        static let `default`: UInt8 = 0x1F
    }
}

enum MuxChannel: UInt8 {
    case rpc = 0
    case bulkDown = 1
    case bulkUp = 2
    case telem = 3
}

struct MuxFlags: OptionSet {
    let rawValue: UInt8
    static let fin  = MuxFlags(rawValue: 0x01)
    static let err  = MuxFlags(rawValue: 0x02)
    static let more = MuxFlags(rawValue: 0x04)
    static let resp = MuxFlags(rawValue: 0x08)
}

struct DeviceCapabilities: OptionSet, Sendable {
    let rawValue: UInt32
    static let boardV2    = DeviceCapabilities(rawValue: 1 << 0)
    static let lc76gEpo   = DeviceCapabilities(rawValue: 1 << 1)
    static let epocV1     = DeviceCapabilities(rawValue: 1 << 2)
    static let findMy     = DeviceCapabilities(rawValue: 1 << 3)
    static let nmeaTap    = DeviceCapabilities(rawValue: 1 << 4)
    static let gpsl0Dl    = DeviceCapabilities(rawValue: 1 << 5)
    static let trackProfile = DeviceCapabilities(rawValue: 1 << 6)
    static let displayBrightness = DeviceCapabilities(rawValue: 1 << 7)

    var labels: [String] {
        var list: [String] = []
        list.append(contains(.boardV2) ? "Board v2" : "Board v1")
        list.append(contains(.lc76gEpo) ? "LC76G EPO" : "L76K CASIC")
        if contains(.epocV1) { list.append("EPOC v1") }
        if contains(.findMy) { list.append("Find My") }
        if contains(.nmeaTap) { list.append("NMEA Tap") }
        if contains(.gpsl0Dl) { list.append("GPSL0") }
        if contains(.trackProfile) { list.append("Profile") }
        if contains(.displayBrightness) { list.append("OLED 调光") }
        return list
    }
}

enum TrackProfile: UInt8, CaseIterable, Identifiable, Sendable {
    case auto = 0
    case walk = 1
    case flight = 2

    var id: UInt8 { rawValue }

    var title: String {
        switch self {
        case .auto: return "驾车 / 高铁"
        case .walk: return "步行"
        case .flight: return "飞行"
        }
    }

    var shortTitle: String {
        switch self {
        case .auto: return "驾车·高铁"
        case .walk: return "步行"
        case .flight: return "飞行"
        }
    }

    var icon: String {
        switch self {
        case .auto: return "car.fill"
        case .walk: return "figure.walk"
        case .flight: return "airplane"
        }
    }

    var hint: String {
        switch self {
        case .auto: return "通用/高铁模式 · 支持最高 400 km/h，静止 60s 休眠"
        case .walk: return "步行/徒步模式 · 严格精度门限，适合慢速移动"
        case .flight: return "航空高动态模式 · 支持 1200 km/h，放宽窗边精度且禁 ALP"
        }
    }
}

enum DisplayBrightnessMode: UInt8, CaseIterable, Identifiable, Sendable {
    case auto = 0
    case dim = 1
    case normal = 2
    case bright = 3

    var id: UInt8 { rawValue }

    var title: String {
        switch self {
        case .auto: return "自动调光"
        case .dim: return "低亮 (Dim)"
        case .normal: return "标准 (Normal)"
        case .bright: return "高亮 (Bright)"
        }
    }

    var shortTitle: String {
        switch self {
        case .auto: return "自动"
        case .dim: return "低"
        case .normal: return "中"
        case .bright: return "高"
        }
    }

    var icon: String {
        switch self {
        case .auto: return "sun.horizon.fill"
        case .dim: return "moon.fill"
        case .normal: return "sun.min.fill"
        case .bright: return "sun.max.fill"
        }
    }

    var hint: String {
        switch self {
        case .auto: return "依日出日落与室外星况自动切换低/中/高亮 · 息屏前 10 秒渐暗"
        case .dim: return "固定低亮（夜间不刺眼） · 息屏前 10 秒渐暗"
        case .normal: return "固定标准亮度（室内省电均衡） · 息屏前 10 秒渐暗"
        case .bright: return "固定最高亮度（户外强光可视） · 息屏前 10 秒渐暗"
        }
    }
}

enum RpcOp: UInt8 {
    case hello = 0x01
    case setTelemetry = 0x02
    case getSysInfo = 0x03
    case listDir = 0x04
    case deleteFile = 0x05
    case gpsWakeup = 0x06
    case gpsKeepAlive = 0x07
    case getAgnssInfo = 0x08
    case writeFindMyKeys = 0x09
    case readFindMyKeys = 0x0A
    case getFindMyStatus = 0x0B
    case getProfile = 0x0C
    case setProfile = 0x0D
    case getBrightness = 0x0E
    case setBrightness = 0x0F
}

enum BulkDownOp: UInt8 {
    case open = 0x01
    case credit = 0x02
    case data = 0x03
    case abort = 0x04
}

enum BulkUpOp: UInt8 {
    case start = 0x01
    case data = 0x02
    case credit = 0x03
    case finish = 0x04
    case abort = 0x05
}

enum TelemOp: UInt8 {
    case sysInfo = 0x01
    case nmea = 0x02
}

enum MuxErrorCode: UInt8 {
    case invalidArg = 1
    case notFound = 2
    case busy = 3
    case storage = 4
    case lowBattery = 5
    case offsetMismatch = 6
    case aborted = 7
    case unsupported = 8
    case `internal` = 9

    var name: String {
        switch self {
        case .invalidArg: return "INVALID_ARG"
        case .notFound: return "NOT_FOUND"
        case .busy: return "BUSY"
        case .storage: return "STORAGE"
        case .lowBattery: return "LOW_BATTERY"
        case .offsetMismatch: return "OFFSET_MISMATCH"
        case .aborted: return "ABORTED"
        case .unsupported: return "UNSUPPORTED"
        case .internal: return "INTERNAL"
        }
    }

    static func describe(_ raw: UInt8) -> String {
        MuxErrorCode(rawValue: raw)?.name ?? "ERR_\(raw)"
    }
}

// MARK: - Domain Models

struct DecodedMuxFrame {
    let channel: MuxChannel
    let flags: MuxFlags
    let op: UInt8
    let seq: UInt8
    let payload: Data
}

struct HelloInfo: Sendable {
    let protoVersion: UInt8
    let attMtu: UInt16
    let maxPayload: UInt16
    let capabilities: DeviceCapabilities
}

struct TelemetryConfig: Sendable {
    let sysinfoIntervalDs: UInt8
    let nmeaMask: UInt8
    let nmeaWakeS: UInt16
}

struct TelemetryStatus: Sendable {
    let sysinfoIntervalDs: UInt8
    let nmeaMask: UInt8
    let wakeActive: Bool
}

enum GpsStateKind: UInt8, Sendable {
    case initializing = 0
    case searching = 1
    case idleOff = 2
    case trackingFixed = 3
    case analyzingStillness = 4
    case agnssProcessing = 5

    var label: String {
        switch self {
        case .initializing: return "初始化"
        case .searching: return "搜星中"
        case .idleOff: return "休眠待机"
        case .trackingFixed: return "定位追踪"
        case .analyzingStillness: return "静止检测"
        case .agnssProcessing: return "星历注入"
        }
    }

    var shortBadge: String {
        switch self {
        case .initializing: return "INIT"
        case .searching: return "SRCH"
        case .idleOff: return "SLEEP"
        case .trackingFixed: return "FIX"
        case .analyzingStillness: return "STILL"
        case .agnssProcessing: return "AGNSS"
        }
    }
}

struct SysInfo: Sendable {
    let version: UInt8
    let latitude: Double
    let longitude: Double
    let altitude: Float
    let satellites: UInt32
    let hdop: Float
    let speed: Float
    let course: Float
    let year: UInt16
    let month: UInt8
    let day: UInt8
    let hour: UInt8
    let minute: UInt8
    let second: UInt8
    let locationValid: Bool
    let dateTimeValid: Bool
    let batteryVoltage: Float
    let gpsState: GpsStateKind
    let keepAliveRemainingS: UInt16
    let batteryPercent: UInt8
    let isStationary: Bool
    let temperatureC: Float
    let pressurePa: Float

    var utcDate: Date? {
        guard dateTimeValid, year >= 2020 else { return nil }
        var comps = DateComponents()
        comps.calendar = Calendar(identifier: .gregorian)
        comps.timeZone = TimeZone(secondsFromGMT: 0)
        comps.year = Int(year)
        comps.month = Int(month)
        comps.day = Int(day)
        comps.hour = Int(hour)
        comps.minute = Int(minute)
        comps.second = Int(second)
        return comps.date
    }

    var formattedLocalTime: String {
        guard let date = utcDate else { return "--:--:--" }
        let df = DateFormatter()
        df.dateFormat = "HH:mm:ss"
        df.timeZone = .current
        return df.string(from: date)
    }

    var formattedLocalDate: String {
        guard let date = utcDate else { return "----/--/--" }
        let df = DateFormatter()
        df.dateFormat = "yyyy-MM-dd"
        df.timeZone = .current
        return df.string(from: date)
    }
}

enum AgnssStateKind: UInt8, Sendable {
    case idle = 0
    case uploading = 1
    case injecting = 2
    case verifiedOk = 3
    case failed = 4

    var label: String {
        switch self {
        case .idle: return "空闲"
        case .uploading: return "上传中"
        case .injecting: return "写入模块中"
        case .verifiedOk: return "已验证生效"
        case .failed: return "注入失败"
        }
    }
}

struct AgnssInfo: Sendable, Equatable {
    let version: UInt8
    let protocolId: UInt8
    let state: AgnssStateKind
    let lastError: UInt8
    let totalRecords: UInt16
    let sentRecords: UInt16
    let verifiedGps: UInt16
    let verifiedGlonass: UInt16
    let verifiedGalileo: UInt16
    let verifiedBds: UInt16
    /// Start of LC76G `$PAIR470` Flash EPO validity window (Unix UTC seconds, 0 = unknown / v1 firmware).
    let startUtc: UInt32
    /// End of LC76G `$PAIR470` Flash EPO validity window (Unix UTC seconds, 0 = unknown / v1 firmware).
    let expiresUtc: UInt32

    enum ValidityStatus: Equatable, Sendable {
        case injecting
        case failed
        case empty
        case expired
        case partialExpired(maxRemaining: TimeInterval)
        case expiringSoon(minRemaining: TimeInterval, maxRemaining: TimeInterval)
        case valid(minRemaining: TimeInterval, maxRemaining: TimeInterval)
        case verifiedNoTimestamp
    }

    struct ConstellationValidity: Sendable, Equatable, Identifiable {
        let id: String
        let label: String
        let sets: UInt16
        let expiresDate: Date?
        let remainingSeconds: TimeInterval?

        var isExpired: Bool {
            if let rem = remainingSeconds { return rem <= 0 }
            return false
        }

        var isExpiringSoon: Bool {
            if let rem = remainingSeconds { return rem > 0 && rem < 24 * 3600 }
            return false
        }

        var displayText: String {
            guard sets > 0 else { return "无" }
            if let rem = remainingSeconds {
                return AgnssInfo.formatCompactRemaining(rem)
            }
            // Fallback for older v1 firmware without timestamps: 1 set = 6 hours.
            return sets % 4 == 0 ? "\(sets / 4) 天" : String(format: "%.1f 天", Double(sets) / 4.0)
        }
    }

    var isCasic: Bool {
        protocolId == 0
    }

    var isLc76gEpo: Bool {
        protocolId == 1
    }

    var protocolName: String {
        protocolId == 1 ? "LC76G Flash EPO" : "L76K CASIC"
    }

    var totalVerifiedSets: Int {
        Int(verifiedGps) + Int(verifiedGlonass) + Int(verifiedGalileo) + Int(verifiedBds)
    }

    var hasVerifiedSets: Bool {
        totalVerifiedSets > 0
    }

    var startDate: Date? {
        startUtc > 0 ? Date(timeIntervalSince1970: TimeInterval(startUtc)) : nil
    }

    var expiresDate: Date? {
        expiresUtc > 0 ? Date(timeIntervalSince1970: TimeInterval(expiresUtc)) : nil
    }

    func remainingSeconds(now: Date = Date()) -> TimeInterval? {
        expiresDate.map { $0.timeIntervalSince(now) }
    }

    /// Compute per-constellation validity from `startUtc` + `sets * 6h` (exact `expiresUtc` for GPS).
    func constellationValidities(now: Date = Date()) -> [ConstellationValidity] {
        let items: [(String, UInt16)] = [
            ("GPS", verifiedGps),
            ("BDS", verifiedBds),
            ("GAL", verifiedGalileo),
            ("GLO", verifiedGlonass),
        ]
        return items.map { (label, sets) in
            guard sets > 0 else {
                return ConstellationValidity(id: label, label: label, sets: 0, expiresDate: nil, remainingSeconds: nil)
            }
            let expUtc: UInt32
            if label == "GPS" && expiresUtc > 0 {
                expUtc = expiresUtc
            } else if sets == verifiedGps && expiresUtc > 0 {
                expUtc = expiresUtc
            } else if startUtc > 0 {
                expUtc = startUtc &+ UInt32(sets) &* 21_600
            } else {
                expUtc = 0
            }
            let expDate = expUtc > 0 ? Date(timeIntervalSince1970: TimeInterval(expUtc)) : nil
            let rem = expDate.map { $0.timeIntervalSince(now) }
            return ConstellationValidity(id: label, label: label, sets: sets, expiresDate: expDate, remainingSeconds: rem)
        }
    }

    func validityStatus(now: Date = Date(), soonThresholdSeconds: TimeInterval = 24 * 3600) -> ValidityStatus {
        if state == .uploading || state == .injecting {
            return .injecting
        }
        if state == .failed && !hasVerifiedSets {
            return .failed
        }
        guard hasVerifiedSets else {
            return .empty
        }
        let activeRems = constellationValidities(now: now).compactMap(\.remainingSeconds)
        guard let minRem = activeRems.min(), let maxRem = activeRems.max() else {
            return .verifiedNoTimestamp
        }
        if maxRem <= 0 {
            return .expired
        }
        if minRem <= 0 {
            return .partialExpired(maxRemaining: maxRem)
        }
        if minRem < soonThresholdSeconds {
            return .expiringSoon(minRemaining: minRem, maxRemaining: maxRem)
        }
        return .valid(minRemaining: minRem, maxRemaining: maxRem)
    }

    /// Auto-renew whenever EPO is missing or ANY active constellation (e.g. BDS) has < 24h left.
    func needsAutoRenew(now: Date = Date(), thresholdSeconds: TimeInterval = 24 * 3600) -> Bool {
        switch validityStatus(now: now, soonThresholdSeconds: thresholdSeconds) {
        case .empty, .expired, .partialExpired, .expiringSoon:
            return true
        case .injecting, .failed, .valid, .verifiedNoTimestamp:
            return false
        }
    }

    func headlineSummary(now: Date = Date()) -> String {
        switch validityStatus(now: now) {
        case .injecting:
            if totalRecords > 0 {
                return "正在写入模块 (\(sentRecords)/\(totalRecords))"
            }
            return "正在写入星历…"
        case .failed:
            return "星历写入失败 (错误码 \(lastError))"
        case .empty:
            return "未注入星历"
        case .expired:
            return "星历已全部过期"
        case .partialExpired(let maxRem):
            return "部分星座已过期 · 最长剩 \(Self.formatRemainingDuration(maxRem))"
        case .expiringSoon(let minRem, let maxRem):
            if maxRem < 24 * 3600 {
                return "即将过期 · 剩余 \(Self.formatRemainingDuration(maxRem))"
            }
            return "部分星座即将过期 · 最短剩 \(Self.formatRemainingDuration(minRem))"
        case .valid(let minRem, let maxRem):
            if maxRem - minRem > 12 * 3600 {
                return "全星座有效 · 最长剩 \(Self.formatRemainingDuration(maxRem))"
            }
            return "全星座有效 · 剩余 \(Self.formatRemainingDuration(maxRem))"
        case .verifiedNoTimestamp:
            return "星历已生效（旧版固件无到期时间）"
        }
    }

    func sublineSummary(now: Date = Date()) -> String? {
        switch validityStatus(now: now) {
        case .empty:
            return "推送 EPO 星历后，冷启动定位可从 30+ 秒缩短至数秒"
        case .valid(let minRem, let maxRem):
            if let exp = expiresDate {
                if maxRem - minRem > 12 * 3600 {
                    let shortest = constellationValidities(now: now)
                        .filter { $0.remainingSeconds != nil }
                        .min { ($0.remainingSeconds ?? .infinity) < ($1.remainingSeconds ?? .infinity) }
                    if let shortest {
                        return "最短(\(shortest.label))剩 \(Self.formatRemainingDuration(minRem)) · 最长至 \(Self.formatExpiryDate(exp))"
                    }
                }
                return "有效期至 \(Self.formatExpiryDate(exp)) · 芯片 Flash 已校验"
            }
            return nil
        case .expiringSoon(_, let maxRem), .partialExpired(let maxRem):
            if let exp = expiresDate, maxRem > 0 {
                return "GPS/GLO 最长有效至 \(Self.formatExpiryDate(exp)) · 建议及时续期"
            }
            return nil
        case .expired:
            if let exp = expiresDate {
                return "已于 \(Self.formatExpiryDate(exp)) 到期 · 请重新推送"
            }
            return nil
        case .injecting, .failed, .verifiedNoTimestamp:
            return expiresDate.map { "有效期至 \(Self.formatExpiryDate($0))" }
        }
    }

    static func formatCompactRemaining(_ seconds: TimeInterval) -> String {
        if seconds <= 0 { return "已过期" }
        if seconds >= 24 * 3600 {
            let days = seconds / 86_400
            return String(format: "剩 %.1f 天", days)
        }
        let hours = Int(seconds / 3600)
        if hours > 0 {
            return "剩 \(hours) 小时"
        }
        let minutes = max(1, Int(seconds / 60))
        return "剩 \(minutes) 分"
    }

    static func formatRemainingDuration(_ seconds: TimeInterval) -> String {
        let totalMinutes = max(0, Int(seconds / 60))
        let days = totalMinutes / (24 * 60)
        let hours = (totalMinutes % (24 * 60)) / 60
        let minutes = totalMinutes % 60
        if days > 0 {
            return hours > 0 ? "\(days) 天 \(hours) 小时" : "\(days) 天"
        }
        if hours > 0 {
            return minutes > 0 ? "\(hours) 小时 \(minutes) 分" : "\(hours) 小时"
        }
        if minutes > 0 {
            return "\(minutes) 分钟"
        }
        return "< 1 分钟"
    }

    static func formatExpiryDate(_ date: Date) -> String {
        let df = DateFormatter()
        df.dateFormat = "MM/dd HH:mm"
        df.timeZone = .current
        return df.string(from: date)
    }
}

struct DeviceFileEntry: Identifiable, Hashable, Sendable {
    let name: String
    let isDirectory: Bool
    let size: UInt32?
    let path: String

    var id: String { path }
}

// MARK: - Little-Endian Binary Helpers

extension Data {
    func readUInt16LE(at offset: Int) -> UInt16 {
        guard offset + 2 <= count else { return 0 }
        return UInt16(self[startIndex + offset])
            | (UInt16(self[startIndex + offset + 1]) << 8)
    }

    func readUInt32LE(at offset: Int) -> UInt32 {
        guard offset + 4 <= count else { return 0 }
        let b0 = UInt32(self[startIndex + offset])
        let b1 = UInt32(self[startIndex + offset + 1]) << 8
        let b2 = UInt32(self[startIndex + offset + 2]) << 16
        let b3 = UInt32(self[startIndex + offset + 3]) << 24
        return b0 | b1 | b2 | b3
    }

    func readInt32LE(at offset: Int) -> Int32 {
        Int32(bitPattern: readUInt32LE(at: offset))
    }

    func readUInt64LE(at offset: Int) -> UInt64 {
        guard offset + 8 <= count else { return 0 }
        let lo = UInt64(readUInt32LE(at: offset))
        let hi = UInt64(readUInt32LE(at: offset + 4)) << 32
        return lo | hi
    }

    func readFloat32LE(at offset: Int) -> Float {
        Float(bitPattern: readUInt32LE(at: offset))
    }

    func readFloat64LE(at offset: Int) -> Double {
        Double(bitPattern: readUInt64LE(at: offset))
    }

    mutating func appendUInt16LE(_ v: UInt16) {
        append(UInt8(v & 0xFF))
        append(UInt8((v >> 8) & 0xFF))
    }

    mutating func appendUInt32LE(_ v: UInt32) {
        append(UInt8(v & 0xFF))
        append(UInt8((v >> 8) & 0xFF))
        append(UInt8((v >> 16) & 0xFF))
        append(UInt8((v >> 24) & 0xFF))
    }

    mutating func appendInt32LE(_ v: Int32) {
        appendUInt32LE(UInt32(bitPattern: v))
    }

    mutating func appendUInt64LE(_ v: UInt64) {
        appendUInt32LE(UInt32(v & 0xFFFF_FFFF))
        appendUInt32LE(UInt32((v >> 32) & 0xFFFF_FFFF))
    }
}

// MARK: - Codec Functions

enum BleMuxError: LocalizedError {
    case malformedFrame(String)
    case rpcFailed(op: UInt8, code: UInt8)
    case disconnected
    case timeout(String)
    case busy(String)
    case offsetMismatch(expected: UInt32, got: UInt32)
    case aborted

    var errorDescription: String? {
        switch self {
        case .malformedFrame(let msg): return "协议帧异常: \(msg)"
        case .rpcFailed(let op, let code):
            return "RPC 0x\(String(format: "%02X", op)) 失败: \(MuxErrorCode.describe(code))"
        case .disconnected: return "设备已断开连接"
        case .timeout(let msg): return "操作超时: \(msg)"
        case .busy(let msg): return msg
        case .offsetMismatch(let exp, let got): return "偏移校验不匹配 (期望 \(exp), 实际 \(got))"
        case .aborted: return "传输已中止"
        }
    }
}

enum BleMuxCodec {
    static func encodeFrame(
        channel: MuxChannel,
        flags: MuxFlags = [],
        op: UInt8,
        seq: UInt8,
        payload: Data = Data()
    ) -> Data {
        var out = Data(capacity: BleConstants.muxHeaderLen + payload.count)
        out.append(((channel.rawValue & 0x0F) << 4) | (flags.rawValue & 0x0F))
        out.append(op)
        out.append(seq)
        out.append(payload)
        return out
    }

    static func decodeFrame(_ data: Data) -> DecodedMuxFrame? {
        guard data.count >= BleConstants.muxHeaderLen else { return nil }
        let b0 = data[data.startIndex]
        guard let ch = MuxChannel(rawValue: (b0 >> 4) & 0x0F) else { return nil }
        let flags = MuxFlags(rawValue: b0 & 0x0F)
        let op = data[data.startIndex + 1]
        let seq = data[data.startIndex + 2]
        let payload = Data(data.dropFirst(BleConstants.muxHeaderLen))
        return DecodedMuxFrame(channel: ch, flags: flags, op: op, seq: seq, payload: payload)
    }

    static func encodeRpcFrames(
        op: RpcOp,
        seq: UInt8,
        payload: Data,
        maxPayload: Int
    ) -> [Data] {
        let chunkCap = max(1, min(maxPayload, BleConstants.maxGattPayload) - BleConstants.muxHeaderLen)
        if payload.count <= chunkCap {
            return [encodeFrame(channel: .rpc, flags: [], op: op.rawValue, seq: seq, payload: payload)]
        }
        var frames: [Data] = []
        var offset = 0
        while offset < payload.count {
            let end = min(offset + chunkCap, payload.count)
            let flags: MuxFlags = end < payload.count ? .more : []
            let slice = payload.subdata(in: offset..<end)
            frames.append(encodeFrame(channel: .rpc, flags: flags, op: op.rawValue, seq: seq, payload: slice))
            offset = end
        }
        return frames
    }

    static func encodeTelemetryPayload(_ cfg: TelemetryConfig) -> Data {
        var out = Data(capacity: 4)
        out.append(cfg.sysinfoIntervalDs)
        out.append(cfg.nmeaMask)
        out.appendUInt16LE(cfg.nmeaWakeS)
        return out
    }

    static func parseTelemetryStatus(_ payload: Data) throws -> TelemetryStatus {
        guard payload.count >= 3 else {
            throw BleMuxError.malformedFrame("SET_TELEMETRY length \(payload.count)")
        }
        return TelemetryStatus(
            sysinfoIntervalDs: payload[payload.startIndex],
            nmeaMask: payload[payload.startIndex + 1],
            wakeActive: payload[payload.startIndex + 2] != 0
        )
    }

    static func parseHelloPayload(_ payload: Data) throws -> HelloInfo {
        guard payload.count >= 9 else {
            throw BleMuxError.malformedFrame("HELLO length \(payload.count)")
        }
        return HelloInfo(
            protoVersion: payload[payload.startIndex],
            attMtu: payload.readUInt16LE(at: 1),
            maxPayload: payload.readUInt16LE(at: 3),
            capabilities: DeviceCapabilities(rawValue: payload.readUInt32LE(at: 5))
        )
    }

    static func parseSysInfoPayload(_ payload: Data) throws -> SysInfo {
        guard payload.count >= BleConstants.sysInfoPayloadLen else {
            throw BleMuxError.malformedFrame("SysInfo length \(payload.count)")
        }
        let version = payload[payload.startIndex]
        let lat = payload.readFloat64LE(at: 1)
        let lon = payload.readFloat64LE(at: 9)
        let alt = payload.readFloat32LE(at: 17)
        let sats = payload.readUInt32LE(at: 21)
        let hdop = payload.readFloat32LE(at: 25)
        let speed = payload.readFloat32LE(at: 29)
        let course = payload.readFloat32LE(at: 33)
        let year = payload.readUInt16LE(at: 37)
        let month = payload[payload.startIndex + 39]
        let day = payload[payload.startIndex + 40]
        let hour = payload[payload.startIndex + 41]
        let minute = payload[payload.startIndex + 42]
        let second = payload[payload.startIndex + 43]
        let locationValid = payload[payload.startIndex + 44] != 0
        let dateTimeValid = payload[payload.startIndex + 45] != 0
        let batteryVoltage = payload.readFloat32LE(at: 46)
        let gpsState = GpsStateKind(rawValue: payload[payload.startIndex + 50]) ?? .initializing
        let keepAliveRemainingS = payload.readUInt16LE(at: 51)
        let batteryPercent = payload[payload.startIndex + 53]
        let isStationary = payload[payload.startIndex + 54] != 0
        let temperatureC = payload.readFloat32LE(at: 55)
        let pressurePa = payload.readFloat32LE(at: 59)

        return SysInfo(
            version: version,
            latitude: lat,
            longitude: lon,
            altitude: alt,
            satellites: sats,
            hdop: hdop,
            speed: speed,
            course: course,
            year: year,
            month: month,
            day: day,
            hour: hour,
            minute: minute,
            second: second,
            locationValid: locationValid,
            dateTimeValid: dateTimeValid,
            batteryVoltage: batteryVoltage,
            gpsState: gpsState,
            keepAliveRemainingS: keepAliveRemainingS,
            batteryPercent: batteryPercent,
            isStationary: isStationary,
            temperatureC: temperatureC,
            pressurePa: pressurePa
        )
    }

    static func parseAgnssInfoPayload(_ payload: Data) throws -> AgnssInfo {
        guard payload.count >= 16 else {
            throw BleMuxError.malformedFrame("AGNSS info length \(payload.count)")
        }
        let startUtc: UInt32 = payload.count >= 24 ? payload.readUInt32LE(at: 16) : 0
        let expiresUtc: UInt32 = payload.count >= 24 ? payload.readUInt32LE(at: 20) : 0
        return AgnssInfo(
            version: payload[payload.startIndex],
            protocolId: payload[payload.startIndex + 1],
            state: AgnssStateKind(rawValue: payload[payload.startIndex + 2]) ?? .idle,
            lastError: payload[payload.startIndex + 3],
            totalRecords: payload.readUInt16LE(at: 4),
            sentRecords: payload.readUInt16LE(at: 6),
            verifiedGps: payload.readUInt16LE(at: 8),
            verifiedGlonass: payload.readUInt16LE(at: 10),
            verifiedGalileo: payload.readUInt16LE(at: 12),
            verifiedBds: payload.readUInt16LE(at: 14),
            startUtc: startUtc,
            expiresUtc: expiresUtc
        )
    }

    static func parseDirEntries(_ payload: Data, dirPath: String) -> [DeviceFileEntry] {
        var entries: [DeviceFileEntry] = []
        var offset = 0
        while offset + 2 <= payload.count {
            let isDir = payload[payload.startIndex + offset] != 0
            let nameLen = Int(payload[payload.startIndex + offset + 1])
            offset += 2
            guard offset + nameLen <= payload.count else { break }
            let nameSlice = payload.subdata(in: offset..<(offset + nameLen))
            let name = String(data: nameSlice, encoding: .utf8) ?? ""
            offset += nameLen

            var size: UInt32? = nil
            if !isDir {
                guard offset + 4 <= payload.count else { break }
                size = payload.readUInt32LE(at: offset)
                offset += 4
            }

            let prefix = dirPath == "/" ? "/" : (dirPath.hasSuffix("/") ? dirPath : "\(dirPath)/")
            let fullPath = (prefix + name).replacingOccurrences(of: "//", with: "/")
            entries.append(DeviceFileEntry(name: name, isDirectory: isDir, size: size, path: fullPath))
        }
        return entries.sorted { lhs, rhs in
            if lhs.isDirectory != rhs.isDirectory { return lhs.isDirectory }
            return lhs.name > rhs.name
        }
    }

    static func encodeDownOpenPayload(
        path: String,
        preferCompressed: Bool,
        startOffset: UInt32,
        initialCredit: UInt32
    ) -> Data {
        let pathBytes = Data(path.utf8)
        var out = Data(capacity: 9 + pathBytes.count)
        out.append(preferCompressed ? 0x01 : 0x00)
        out.appendUInt32LE(startOffset)
        out.appendUInt32LE(initialCredit)
        out.append(pathBytes)
        return out
    }

    static func encodeDownCreditPayload(addBytes: UInt32) -> Data {
        var out = Data(capacity: 4)
        out.appendUInt32LE(addBytes)
        return out
    }

    static func parseDownOpenResp(_ payload: Data) throws -> (totalSize: UInt32, actualFlags: UInt8) {
        guard payload.count >= 5 else {
            throw BleMuxError.malformedFrame("DOWN_OPEN resp length \(payload.count)")
        }
        return (payload.readUInt32LE(at: 0), payload[payload.startIndex + 4])
    }

    static func parseDownDataPayload(_ payload: Data) -> (offset: UInt32, data: Data)? {
        guard payload.count >= 4 else { return nil }
        return (payload.readUInt32LE(at: 0), Data(payload.dropFirst(4)))
    }

    static func encodeUpStartPayload(
        profileCode: UInt8,
        totalBytes: UInt32,
        compressed: Bool,
        refUtcSec: UInt64?,
        refLat: Double?,
        refLon: Double?,
        refAltM: Double?
    ) -> Data {
        var out = Data(capacity: 26)
        let hasUtc = (refUtcSec ?? 0) > 0
        let hasPos = refLat != nil && refLon != nil
        var flags: UInt8 = 0
        if hasUtc { flags |= 0x01 }
        if hasPos { flags |= 0x02 }
        if compressed { flags |= 0x04 }

        out.append(profileCode)
        out.append(flags)
        out.appendUInt32LE(totalBytes)
        out.appendUInt64LE(hasUtc ? (refUtcSec ?? 0) : 0)
        out.appendInt32LE(hasPos ? Int32((refLat! * 1e7).rounded()) : 0)
        out.appendInt32LE(hasPos ? Int32((refLon! * 1e7).rounded()) : 0)
        let altScaled: Int32 = (hasPos && refAltM != nil) ? Int32((refAltM! * 10.0).rounded()) : 0
        out.appendInt32LE(altScaled)
        return out
    }

    static func parseUpStartResp(_ payload: Data) throws -> (initialCredit: UInt32, maxChunkBytes: UInt16, compressed: Bool) {
        guard payload.count >= 7 else {
            throw BleMuxError.malformedFrame("UP_START resp length \(payload.count)")
        }
        return (
            payload.readUInt32LE(at: 0),
            payload.readUInt16LE(at: 4),
            payload[payload.startIndex + 6] != 0
        )
    }

    static func encodeUpDataPayload(offset: UInt32, chunk: Data) -> Data {
        var out = Data(capacity: 4 + chunk.count)
        out.appendUInt32LE(offset)
        out.append(chunk)
        return out
    }

    static func parseUpCreditPayload(_ payload: Data) -> (ackedOffset: UInt32, addCredit: UInt32)? {
        guard payload.count >= 8 else { return nil }
        return (payload.readUInt32LE(at: 0), payload.readUInt32LE(at: 4))
    }
}
