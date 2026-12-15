import CoreLocation
import Foundation
import MapKit
import SwiftUI

/// Coordinate display correction mode for Apple MapKit (China mainland uses AMap / GCJ-02).
/// Stored GPZ/GPSL0/GPX files always remain pure WGS-84; conversion is view-layer only.
enum GcjCorrectionMode: String, CaseIterable, Identifiable {
    case auto = "auto"
    case forceOn = "on"
    case off = "off"

    var id: String { rawValue }

    var label: String {
        switch self {
        case .auto: return "火星纠偏：自动"
        case .forceOn: return "火星纠偏：开启"
        case .off: return "原始 WGS-84"
        }
    }

    var shortLabel: String {
        switch self {
        case .auto: return "纠偏:自动"
        case .forceOn: return "纠偏:开"
        case .off: return "WGS-84"
        }
    }
}

enum AppleMapStyleChoice: String, CaseIterable, Identifiable {
    case standard = "standard"
    case hybrid = "hybrid"
    case imagery = "imagery"

    var id: String { rawValue }

    var label: String {
        switch self {
        case .standard: return "标准"
        case .hybrid: return "卫星混合"
        case .imagery: return "纯卫星"
        }
    }

    var mapStyle: MapStyle {
        switch self {
        case .standard: return .standard(elevation: .realistic)
        case .hybrid: return .hybrid(elevation: .realistic)
        case .imagery: return .imagery(elevation: .realistic)
        }
    }
}

enum CoordTransform {
    private static let pi = Double.pi
    private static let a = 6378245.0
    private static let ee = 0.00669342162296594323

    /// Rough bounding box check matching `frontend/src/utils/coordTransform.ts`.
    static func outOfChina(lat: Double, lon: Double) -> Bool {
        lon < 72.004 || lon > 137.8347 || lat < 0.8293 || lat > 55.8271
    }

    private static func transformLat(_ x: Double, _ y: Double) -> Double {
        var ret = -100.0 + 2.0 * x + 3.0 * y + 0.2 * y * y + 0.1 * x * y + 0.2 * sqrt(abs(x))
        ret += ((20.0 * sin(6.0 * x * pi) + 20.0 * sin(2.0 * x * pi)) * 2.0) / 3.0
        ret += ((20.0 * sin(y * pi) + 40.0 * sin((y / 3.0) * pi)) * 2.0) / 3.0
        ret += ((160.0 * sin((y / 12.0) * pi) + 320.0 * sin((y * pi) / 30.0)) * 2.0) / 3.0
        return ret
    }

    private static func transformLon(_ x: Double, _ y: Double) -> Double {
        var ret = 300.0 + x + 2.0 * y + 0.1 * x * x + 0.1 * x * y + 0.1 * sqrt(abs(x))
        ret += ((20.0 * sin(6.0 * x * pi) + 20.0 * sin(2.0 * x * pi)) * 2.0) / 3.0
        ret += ((20.0 * sin(x * pi) + 40.0 * sin((x / 3.0) * pi)) * 2.0) / 3.0
        ret += ((150.0 * sin((x / 12.0) * pi) + 300.0 * sin((x / 30.0) * pi)) * 2.0) / 3.0
        return ret
    }

    static func wgs84ToGcj02(lat: Double, lon: Double, ignoreBounds: Bool = false) -> (lat: Double, lon: Double) {
        if !ignoreBounds && outOfChina(lat: lat, lon: lon) {
            return (lat, lon)
        }
        var dLat = transformLat(lon - 105.0, lat - 35.0)
        var dLon = transformLon(lon - 105.0, lat - 35.0)
        let radLat = (lat / 180.0) * pi
        var magic = sin(radLat)
        magic = 1.0 - ee * magic * magic
        let sqrtMagic = sqrt(magic)
        dLat = (dLat * 180.0) / (((a * (1.0 - ee)) / (magic * sqrtMagic)) * pi)
        dLon = (dLon * 180.0) / ((a / sqrtMagic) * cos(radLat) * pi)
        return (lat + dLat, lon + dLon)
    }

    static func gcj02ToWgs84(lat: Double, lon: Double) -> (lat: Double, lon: Double) {
        if outOfChina(lat: lat, lon: lon) {
            return (lat, lon)
        }
        let g = wgs84ToGcj02(lat: lat, lon: lon)
        return (lat * 2.0 - g.lat, lon * 2.0 - g.lon)
    }

    static func shouldApplyGcj(lat: Double, lon: Double, mode: GcjCorrectionMode) -> Bool {
        switch mode {
        case .auto: return !outOfChina(lat: lat, lon: lon)
        case .forceOn: return true
        case .off: return false
        }
    }

    static func displayCoordinate(lat: Double, lon: Double, mode: GcjCorrectionMode) -> CLLocationCoordinate2D {
        switch mode {
        case .auto:
            let c = wgs84ToGcj02(lat: lat, lon: lon, ignoreBounds: false)
            return CLLocationCoordinate2D(latitude: c.lat, longitude: c.lon)
        case .forceOn:
            let c = wgs84ToGcj02(lat: lat, lon: lon, ignoreBounds: true)
            return CLLocationCoordinate2D(latitude: c.lat, longitude: c.lon)
        case .off:
            return CLLocationCoordinate2D(latitude: lat, longitude: lon)
        }
    }

    static func haversineMeters(lat1: Double, lon1: Double, lat2: Double, lon2: Double) -> Double {
        let r = 6_371_000.0
        let dLat = (lat2 - lat1) * pi / 180.0
        let dLon = (lon2 - lon1) * pi / 180.0
        let s1 = sin(dLat / 2.0)
        let s2 = sin(dLon / 2.0)
        let h = s1 * s1 + cos(lat1 * pi / 180.0) * cos(lat2 * pi / 180.0) * s2 * s2
        return 2.0 * r * atan2(sqrt(h), sqrt(max(0.0, 1.0 - h)))
    }

    static func boundingRegion(for coordinates: [CLLocationCoordinate2D], paddingFactor: Double = 1.35) -> MKCoordinateRegion? {
        guard let first = coordinates.first else { return nil }
        var minLat = first.latitude
        var maxLat = first.latitude
        var minLon = first.longitude
        var maxLon = first.longitude
        for c in coordinates {
            minLat = min(minLat, c.latitude)
            maxLat = max(maxLat, c.latitude)
            minLon = min(minLon, c.longitude)
            maxLon = max(maxLon, c.longitude)
        }
        let center = CLLocationCoordinate2D(
            latitude: (minLat + maxLat) / 2.0,
            longitude: (minLon + maxLon) / 2.0
        )
        let latSpan = max((maxLat - minLat) * paddingFactor, 0.004)
        let lonSpan = max((maxLon - minLon) * paddingFactor, 0.004)
        return MKCoordinateRegion(
            center: center,
            span: MKCoordinateSpan(latitudeDelta: min(latSpan, 140.0), longitudeDelta: min(lonSpan, 300.0))
        )
    }
}
