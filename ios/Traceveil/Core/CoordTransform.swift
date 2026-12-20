import CoreLocation
import Foundation
import MapKit
import SwiftUI

/// Coordinate display correction mode for Apple MapKit (China mainland uses AMap / GCJ-02).
/// Stored GPZ/GPSL0/GPX files always remain pure WGS-84; conversion is view-layer only.
enum GcjCorrectionMode: String, CaseIterable, Identifiable {
    case auto
    case forceOn = "on"
    case off

    var id: String { rawValue }

    var label: String {
        switch self {
        case .auto: "火星纠偏：自动"
        case .forceOn: "火星纠偏：开启"
        case .off: "原始 WGS-84"
        }
    }

    var shortLabel: String {
        switch self {
        case .auto: "纠偏:自动"
        case .forceOn: "纠偏:开"
        case .off: "WGS-84"
        }
    }
}

enum AppleMapStyleChoice: String, CaseIterable, Identifiable {
    case standard
    case hybrid
    case imagery

    var id: String { rawValue }

    var label: String {
        switch self {
        case .standard: "标准"
        case .hybrid: "卫星混合"
        case .imagery: "纯卫星"
        }
    }

    var mapStyle: MapStyle {
        switch self {
        case .standard: .standard(elevation: .realistic)
        case .hybrid: .hybrid(elevation: .realistic)
        case .imagery: .imagery(elevation: .realistic)
        }
    }
}

enum CoordTransform {
    private static let pi = Double.pi
    private static let a = 6_378_245.0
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
        if !ignoreBounds, outOfChina(lat: lat, lon: lon) {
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
        case .auto: !outOfChina(lat: lat, lon: lon)
        case .forceOn: true
        case .off: false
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

    static func wgs84FromDisplay(_ coord: CLLocationCoordinate2D, mode: GcjCorrectionMode) -> (lat: Double, lon: Double) {
        if mode != .off, !outOfChina(lat: coord.latitude, lon: coord.longitude) {
            return gcj02ToWgs84(lat: coord.latitude, lon: coord.longitude)
        }
        return (coord.latitude, coord.longitude)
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

    static func pointToSegmentDistanceMeters(
        point: (lat: Double, lon: Double),
        segStart: (lat: Double, lon: Double),
        segEnd: (lat: Double, lon: Double)
    ) -> Double {
        let cosLat = cos(point.lat * pi / 180.0)
        let mPerDegLat = 111_319.9
        let mPerDegLon = 111_319.9 * cosLat

        let x1 = (segStart.lon - point.lon) * mPerDegLon
        let y1 = (segStart.lat - point.lat) * mPerDegLat
        let x2 = (segEnd.lon - point.lon) * mPerDegLon
        let y2 = (segEnd.lat - point.lat) * mPerDegLat

        let dx = x2 - x1
        let dy = y2 - y1
        let lenSq = dx * dx + dy * dy
        if lenSq <= 1e-9 {
            return hypot(x1, y1)
        }
        let t = max(0.0, min(1.0, -(x1 * dx + y1 * dy) / lenSq))
        return hypot(x1 + t * dx, y1 + t * dy)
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
