import Foundation

enum BleConstants {
    static let uartServiceUUID = "6E400001-B5A3-F393-E0A9-E50E24DCCA9E"
    static let uartTxCharUUID = "6E400002-B5A3-F393-E0A9-E50E24DCCA9E"
    static let uartRxCharUUID = "6E400003-B5A3-F393-E0A9-E50E24DCCA9E"

    static let protoVersion: UInt8 = 2
    static let muxHeaderLen = 3
    static let maxGattPayload = 244
    static let sysInfoPayloadLen = 63
    static let findMyKeySize = 68

    static let defaultDownCreditBytes: UInt32 = 16384
    static let downCreditRefillThreshold: UInt32 = 8192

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
    static let fin = MuxFlags(rawValue: 0x01)
    static let err = MuxFlags(rawValue: 0x02)
    static let more = MuxFlags(rawValue: 0x04)
    static let resp = MuxFlags(rawValue: 0x08)
}

struct DeviceCapabilities: OptionSet, Sendable {
    let rawValue: UInt32
    static let boardV2 = DeviceCapabilities(rawValue: 1 << 0)
    static let lc76gEpo = DeviceCapabilities(rawValue: 1 << 1)
    static let epocV1 = DeviceCapabilities(rawValue: 1 << 2)
    static let findMy = DeviceCapabilities(rawValue: 1 << 3)
    static let nmeaTap = DeviceCapabilities(rawValue: 1 << 4)
    static let gpsl0Dl = DeviceCapabilities(rawValue: 1 << 5)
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
        case .auto: "驾车 / 高铁"
        case .walk: "步行"
        case .flight: "飞行"
        }
    }

    var shortTitle: String {
        switch self {
        case .auto: "驾车·高铁"
        case .walk: "步行"
        case .flight: "飞行"
        }
    }

    var icon: String {
        switch self {
        case .auto: "car.fill"
        case .walk: "figure.walk"
        case .flight: "airplane"
        }
    }

    var hint: String {
        switch self {
        case .auto: "通用/高铁模式 · 支持最高 400 km/h，静止 60s 休眠"
        case .walk: "步行/徒步模式 · 严格精度门限，适合慢速移动"
        case .flight: "航空高动态模式 · 支持 1200 km/h，放宽窗边精度且禁 ALP"
        }
    }
}
