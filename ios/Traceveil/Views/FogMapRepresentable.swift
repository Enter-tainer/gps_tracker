import CoreLocation
import MapKit
import SwiftUI

// MARK: - Camera Command & Overlay Tags

struct MapCameraRequest: Equatable {
    let token: UUID
    let region: MKCoordinateRegion

    static func == (lhs: MapCameraRequest, rhs: MapCameraRequest) -> Bool {
        lhs.token == rhs.token
    }

    static func fitting(
        minLat: Double,
        maxLat: Double,
        minLon: Double,
        maxLon: Double,
        gcjMode: GcjCorrectionMode,
        paddingFactor: Double = 1.45,
        minSpan: Double = 0.008
    ) -> MapCameraRequest {
        let c1 = CoordTransform.displayCoordinate(lat: minLat, lon: minLon, mode: gcjMode)
        let c2 = CoordTransform.displayCoordinate(lat: maxLat, lon: maxLon, mode: gcjMode)
        let centerLat = (c1.latitude + c2.latitude) * 0.5
        let centerLon = (c1.longitude + c2.longitude) * 0.5
        let dLat = max(minSpan, abs(c2.latitude - c1.latitude) * paddingFactor)
        let dLon = max(minSpan, abs(c2.longitude - c1.longitude) * paddingFactor)
        return MapCameraRequest(
            token: UUID(),
            region: MKCoordinateRegion(
                center: CLLocationCoordinate2D(latitude: centerLat, longitude: centerLon),
                span: MKCoordinateSpan(latitudeDelta: min(140, dLat), longitudeDelta: min(170, dLon))
            )
        )
    }

    static func centered(
        lat: Double,
        lon: Double,
        gcjMode: GcjCorrectionMode,
        span: Double = 0.012
    ) -> MapCameraRequest {
        let c = CoordTransform.displayCoordinate(lat: lat, lon: lon, mode: gcjMode)
        return MapCameraRequest(
            token: UUID(),
            region: MKCoordinateRegion(
                center: c,
                span: MKCoordinateSpan(latitudeDelta: span, longitudeDelta: span)
            )
        )
    }
}

private final class StyledPolyline: MKPolyline {
    enum Kind {
        case overview
        case selected
        case liveTrail
    }

    var kind: Kind = .overview
}

private final class TrackerLiveAnnotation: MKPointAnnotation {}
private final class PlaybackAnnotation: MKPointAnnotation {}
private final class QueryPinAnnotation: MKPointAnnotation {}
private final class TrackStartAnnotation: MKPointAnnotation {}
private final class TrackEndAnnotation: MKPointAnnotation {}
private final class SpatialRadiusCircle: MKCircle {}
private final class SpatialBboxPolygon: MKPolygon {}

enum SpatialQueryTool: String, CaseIterable, Identifiable {
    case point = "点查"
    case bbox = "框选"

    var id: String { rawValue }
}

enum SpatialQueryShape: Equatable {
    case point(lat: Double, lon: Double, radiusMeters: Double)
    case bbox(minLat: Double, minLon: Double, maxLat: Double, maxLon: Double)
}

enum MapOverlayStrategy: String, Equatable {
    case hybrid
    case fineOnly
    case regionsOnly
    case none
}

// MARK: - Smooth Flicker-Free Rust Fog + Administrative Regions Overlay & Renderer

struct SmoothFogRenderConfig: @unchecked Sendable {
    let strategy: MapOverlayStrategy
    let fogHandle: FogRendererHandle
    let regionHandle: RegionRendererHandle
    let mvtSyncCache: @Sendable (Int, Int, Int) -> Data?
    let mvtFetcher: @Sendable (Int, Int, Int) async -> Data
    let useGcj02: Bool
    let fogStyle: FogRenderStyle
    let fogOpacity: UInt8
    let selectedRegionRid: UInt32

    func shouldRenderRegion(atZoom z: Int) -> Bool {
        switch strategy {
        case .none: false
        case .fineOnly: false
        case .regionsOnly: true
        case .hybrid:
            // Web-aligned smart LOD: countries/provinces/cities/districts at z <= 10,
            // smooth bilinear Z21 street fog at z >= 11.
            z <= 10
        }
    }

    static func regionLayerId(forZoom z: Int) -> UInt32 {
        if z <= 3 { return 0 } // l0: country
        if z <= 5 { return 1 } // l1: province / state
        if z <= 7 { return 2 } // l2: city / prefecture
        return 3 // l3: district / county
    }

    func fallbackShroudColor(atZoom z: Int) -> CGColor {
        let isRegion = shouldRenderRegion(atZoom: z)
        if !isRegion {
            let alpha = CGFloat(fogOpacity) / 255.0
            switch fogStyle {
            case .dark:
                return UIColor(red: 15.0 / 255.0, green: 23.0 / 255.0, blue: 42.0 / 255.0, alpha: alpha).cgColor
            case .midnight:
                return UIColor(red: 10.0 / 255.0, green: 25.0 / 255.0, blue: 55.0 / 255.0, alpha: alpha).cgColor
            case .paper:
                return UIColor(red: 238.0 / 255.0, green: 232.0 / 255.0, blue: 218.0 / 255.0, alpha: alpha).cgColor
            }
        }
        let factor: Double = (strategy == .regionsOnly) ? 0.68 : 0.86
        let alpha = CGFloat(min(235.0, max(40.0, Double(fogOpacity) * factor))) / 255.0
        return UIColor(red: 15.0 / 255.0, green: 23.0 / 255.0, blue: 42.0 / 255.0, alpha: alpha).cgColor
    }
}

final class SmoothFogOverlay: NSObject, MKOverlay {
    let coordinate = CLLocationCoordinate2D(latitude: 0, longitude: 0)
    let boundingMapRect = MKMapRect.world

    private let lock = NSLock()
    private var _config: SmoothFogRenderConfig

    init(config: SmoothFogRenderConfig) {
        _config = config
        super.init()
    }

    var config: SmoothFogRenderConfig {
        lock.lock()
        defer { lock.unlock() }
        return _config
    }

    func setConfig(_ newConfig: SmoothFogRenderConfig) {
        lock.lock()
        _config = newConfig
        lock.unlock()
    }
}

// One fog tile being drawn: its identity, destination rect and rendering context.

// MARK: - UIViewRepresentable Apple MapKit Fog + Regions + Tracks + Live Tracker View

struct FogMapViewRepresentable: UIViewRepresentable {
    let overlayStrategy: MapOverlayStrategy
    let fogHandle: FogRendererHandle
    let fogRevision: Int
    let regionHandle: RegionRendererHandle
    let regionRevision: Int
    let selectedRegionRid: UInt32
    let mvtSyncCache: @Sendable (Int, Int, Int) -> Data?
    let mvtFetcher: @Sendable (Int, Int, Int) async -> Data
    let fogStyle: FogRenderStyle
    let fogOpacity: UInt8
    let mapStyleChoice: AppleMapStyleChoice
    let gcjMode: GcjCorrectionMode

    let showAllTrackOverviews: Bool
    let cloudTracks: [CloudTrackMetadata]
    let selectedTrackId: String?
    let selectedTrackFullPoints: [GpsPoint]?
    let playbackPoint: GpsPoint?

    let liveCoordinate: (lat: Double, lon: Double)?
    let liveEpeMeters: Double?
    let liveTrailSegments: [[PreviewCoord]]
    let spatialQueryPinWgs: (lat: Double, lon: Double)?
    let spatialQueryShape: SpatialQueryShape?
    let isDrawingBbox: Bool

    let cameraRequest: MapCameraRequest?
    let onZoomChanged: (Double) -> Void
    let onLongPressWgs: (Double, Double) -> Void
    let onBboxDrawnWgs: (Double, Double, Double, Double) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(
            onZoomChanged: onZoomChanged,
            onLongPressWgs: onLongPressWgs,
            onBboxDrawnWgs: onBboxDrawnWgs
        )
    }

    func makeUIView(context: Context) -> MKMapView {
        let mapView = MKMapView(frame: .zero)
        mapView.delegate = context.coordinator
        mapView.showsCompass = true
        mapView.showsScale = true
        mapView.showsUserLocation = false
        mapView.isPitchEnabled = false
        mapView.isRotateEnabled = true
        mapView.pointOfInterestFilter = .includingAll

        let longPress = UILongPressGestureRecognizer(
            target: context.coordinator,
            action: #selector(Coordinator.handleLongPress(_:))
        )
        longPress.minimumPressDuration = 0.55
        mapView.addGestureRecognizer(longPress)

        let bboxPan = UIPanGestureRecognizer(
            target: context.coordinator,
            action: #selector(Coordinator.handleBboxPan(_:))
        )
        bboxPan.maximumNumberOfTouches = 1
        bboxPan.isEnabled = isDrawingBbox
        mapView.addGestureRecognizer(bboxPan)
        context.coordinator.bboxPanGesture = bboxPan

        // Default initial view over China / East Asia if no tracks yet
        let initRegion = MKCoordinateRegion(
            center: CLLocationCoordinate2D(latitude: 31.23, longitude: 121.47),
            span: MKCoordinateSpan(latitudeDelta: 12.0, longitudeDelta: 12.0)
        )
        mapView.setRegion(initRegion, animated: false)
        return mapView
    }

    func updateUIView(_ mapView: MKMapView, context: Context) {
        let coord = context.coordinator
        coord.onZoomChanged = onZoomChanged
        coord.onLongPressWgs = onLongPressWgs
        coord.onBboxDrawnWgs = onBboxDrawnWgs
        coord.gcjMode = gcjMode
        coord.bboxPanGesture?.isEnabled = isDrawingBbox
        mapView.isScrollEnabled = !isDrawingBbox

        // 1. Update Map Style
        updateMapStyle(mapView, coord)

        // 2. Update Unified Smooth Rust Fog + Region Choropleth Overlay (in-place, zero flicker)
        updateFogOverlay(mapView, coord)

        // 3. Update All Track Overview Polylines
        updateTrackOverviews(mapView, coord)

        // 4. Update Selected Track Highlight Polyline (full points preferred, fallback to overview)
        updateSelectedTrack(mapView, coord)

        // 4b. Selected Track Start ("S") and End ("E") Endpoint Markers
        updateSelectedTrackEndpoints(mapView, coord)

        // 5. Update Playback Scrubber Pin
        updatePlaybackPin(mapView, coord)

        // 6. Update Live BLE Tracker Position + EPE Circle + Live Trail
        updateLiveTracker(mapView, coord)
        updateLiveTrail(mapView, coord)

        // 7. Spatial Query Pin
        updateSpatialQueryPin(mapView, coord)

        // 8. One-shot Camera Animation
        if let req = cameraRequest, coord.lastCameraToken != req.token {
            coord.lastCameraToken = req.token
            mapView.setRegion(req.region, animated: true)
        }
    }

    // MARK: - Incremental map content updates

    private func updateMapStyle(_ mapView: MKMapView, _ coord: Coordinator) {
        guard coord.lastMapStyle != mapStyleChoice else { return }
        coord.lastMapStyle = mapStyleChoice
        switch mapStyleChoice {
        case .standard:
            let cfg = MKStandardMapConfiguration(elevationStyle: .flat)
            cfg.showsTraffic = false
            mapView.preferredConfiguration = cfg
        case .hybrid:
            mapView.preferredConfiguration = MKHybridMapConfiguration(elevationStyle: .flat)
        case .imagery:
            mapView.preferredConfiguration = MKImageryMapConfiguration(elevationStyle: .flat)
        }
    }

    private func updateFogOverlay(_ mapView: MKMapView, _ coord: Coordinator) {
        let useGcjForOverlay = (gcjMode != .off)
        let overlaySig = "\(overlayStrategy.rawValue)|\(fogRevision)|\(regionRevision)|\(selectedRegionRid)"
            + "|\(useGcjForOverlay)|\(fogStyle.rawValue)|\(fogOpacity)"
        guard coord.lastFogSignature != overlaySig else { return }
        coord.lastFogSignature = overlaySig
        if overlayStrategy == .none {
            if let oldFog = coord.fogOverlay {
                mapView.removeOverlay(oldFog)
                coord.fogOverlay = nil
                coord.fogRenderer = nil
            }
        } else {
            let cfg = SmoothFogRenderConfig(
                strategy: overlayStrategy,
                fogHandle: fogHandle,
                regionHandle: regionHandle,
                mvtSyncCache: mvtSyncCache,
                mvtFetcher: mvtFetcher,
                useGcj02: useGcjForOverlay,
                fogStyle: fogStyle,
                fogOpacity: fogOpacity,
                selectedRegionRid: selectedRegionRid
            )
            if let existingOverlay = coord.fogOverlay {
                existingOverlay.setConfig(cfg)
                if let renderer = coord.fogRenderer ?? (mapView.renderer(for: existingOverlay) as? SmoothFogOverlayRenderer) {
                    coord.fogRenderer = renderer
                    renderer.updateConfig(cfg)
                }
            } else {
                let overlay = SmoothFogOverlay(config: cfg)
                coord.fogOverlay = overlay
                mapView.addOverlay(overlay, level: .aboveRoads)
            }
        }
    }

    private func updateTrackOverviews(_ mapView: MKMapView, _ coord: Coordinator) {
        let overviewSig = "\(showAllTrackOverviews)|\(cloudTracks.count)|\(cloudTracks.first?.id ?? "")|\(gcjMode.rawValue)"
        guard coord.lastOverviewSignature != overviewSig else { return }
        coord.lastOverviewSignature = overviewSig
        if !coord.overviewOverlays.isEmpty {
            mapView.removeOverlays(coord.overviewOverlays)
            coord.overviewOverlays.removeAll()
        }
        guard showAllTrackOverviews else { return }
        var added: [MKOverlay] = []
        for tr in cloudTracks {
            for seg in tr.overview_coords where seg.count >= 2 {
                let pts = seg.map { pair in
                    CoordTransform.displayCoordinate(lat: pair[1], lon: pair[0], mode: gcjMode)
                }
                let poly = StyledPolyline(coordinates: pts, count: pts.count)
                poly.kind = .overview
                added.append(poly)
            }
        }
        coord.overviewOverlays = added
        mapView.addOverlays(added, level: .aboveLabels)
    }

    private func updateSelectedTrack(_ mapView: MKMapView, _ coord: Coordinator) {
        // 4. Update Selected Track Highlight Polyline (full points preferred, fallback to overview)
        let selFullCount = selectedTrackFullPoints?.count ?? 0
        let selSig = "\(selectedTrackId ?? "")|\(selFullCount)|\(gcjMode.rawValue)"
        if coord.lastSelectedSignature != selSig {
            coord.lastSelectedSignature = selSig
            if !coord.selectedOverlays.isEmpty {
                mapView.removeOverlays(coord.selectedOverlays)
                coord.selectedOverlays.removeAll()
            }
            if let selId = selectedTrackId {
                var added: [MKOverlay] = []
                if let pts = selectedTrackFullPoints, pts.count >= 2 {
                    // Split polyline on >2km jumps so straight lines never cut across flights
                    var currentSeg: [CLLocationCoordinate2D] = []
                    var prev: GpsPoint?
                    let strideStep = max(1, pts.count / 4500)
                    for idx in Swift.stride(from: 0, to: pts.count, by: strideStep) {
                        let p = pts[idx]
                        if let pr = prev {
                            let dLat = abs(p.latitude - pr.latitude)
                            let dLon = abs(p.longitude - pr.longitude)
                            if dLat > 0.025 || dLon > 0.025 {
                                if currentSeg.count >= 2 {
                                    let poly = StyledPolyline(coordinates: currentSeg, count: currentSeg.count)
                                    poly.kind = .selected
                                    added.append(poly)
                                }
                                currentSeg.removeAll(keepingCapacity: true)
                            }
                        }
                        currentSeg.append(CoordTransform.displayCoordinate(lat: p.latitude, lon: p.longitude, mode: gcjMode))
                        prev = p
                    }
                    if currentSeg.count >= 2 {
                        let poly = StyledPolyline(coordinates: currentSeg, count: currentSeg.count)
                        poly.kind = .selected
                        added.append(poly)
                    }
                } else if let tr = cloudTracks.first(where: { $0.id == selId }) {
                    for seg in tr.overview_coords where seg.count >= 2 {
                        let pts = seg.map { pair in
                            CoordTransform.displayCoordinate(lat: pair[1], lon: pair[0], mode: gcjMode)
                        }
                        let poly = StyledPolyline(coordinates: pts, count: pts.count)
                        poly.kind = .selected
                        added.append(poly)
                    }
                }
                coord.selectedOverlays = added
                mapView.addOverlays(added, level: .aboveLabels)
            }
        }
    }

    private func updateSelectedTrackEndpoints(_ mapView: MKMapView, _ coord: Coordinator) {
        // 4b. Selected Track Start ("S") and End ("E") Endpoint Markers
        if let pts = selectedTrackFullPoints, pts.count >= 2, let first = pts.first, let last = pts.last {
            let sCoord = CoordTransform.displayCoordinate(lat: first.latitude, lon: first.longitude, mode: gcjMode)
            let eCoord = CoordTransform.displayCoordinate(lat: last.latitude, lon: last.longitude, mode: gcjMode)
            if let sAnn = coord.startAnnotation {
                sAnn.coordinate = sCoord
            } else {
                let sAnn = TrackStartAnnotation()
                sAnn.coordinate = sCoord
                sAnn.title = "起点"
                coord.startAnnotation = sAnn
                mapView.addAnnotation(sAnn)
            }
            if let eAnn = coord.endAnnotation {
                eAnn.coordinate = eCoord
            } else {
                let eAnn = TrackEndAnnotation()
                eAnn.coordinate = eCoord
                eAnn.title = "终点"
                coord.endAnnotation = eAnn
                mapView.addAnnotation(eAnn)
            }
        } else {
            if let sAnn = coord.startAnnotation {
                mapView.removeAnnotation(sAnn)
                coord.startAnnotation = nil
            }
            if let eAnn = coord.endAnnotation {
                mapView.removeAnnotation(eAnn)
                coord.endAnnotation = nil
            }
        }
    }

    private func updatePlaybackPin(_ mapView: MKMapView, _ coord: Coordinator) {
        // 5. Update Playback Scrubber Pin
        if let pb = playbackPoint {
            let c = CoordTransform.displayCoordinate(lat: pb.latitude, lon: pb.longitude, mode: gcjMode)
            if let ann = coord.playbackAnnotation {
                ann.coordinate = c
            } else {
                let ann = PlaybackAnnotation()
                ann.coordinate = c
                ann.title = "回放位置"
                coord.playbackAnnotation = ann
                mapView.addAnnotation(ann)
            }
        } else if let ann = coord.playbackAnnotation {
            mapView.removeAnnotation(ann)
            coord.playbackAnnotation = nil
        }
    }

    private func updateLiveTracker(_ mapView: MKMapView, _ coord: Coordinator) {
        // 6. Update Live BLE Tracker Position + EPE Circle + Live Trail
        if let live = liveCoordinate {
            let c = CoordTransform.displayCoordinate(lat: live.lat, lon: live.lon, mode: gcjMode)
            if let ann = coord.trackerAnnotation {
                ann.coordinate = c
            } else {
                let ann = TrackerLiveAnnotation()
                ann.coordinate = c
                ann.title = "追踪器"
                coord.trackerAnnotation = ann
                mapView.addAnnotation(ann)
            }
            if let oldCircle = coord.epeCircle {
                mapView.removeOverlay(oldCircle)
                coord.epeCircle = nil
            }
            if let epe = liveEpeMeters, epe > 1.0, epe < 1000.0 {
                let circle = MKCircle(center: c, radius: epe)
                coord.epeCircle = circle
                mapView.addOverlay(circle, level: .aboveLabels)
            }
        } else {
            if let ann = coord.trackerAnnotation {
                mapView.removeAnnotation(ann)
                coord.trackerAnnotation = nil
            }
            if let oldCircle = coord.epeCircle {
                mapView.removeOverlay(oldCircle)
                coord.epeCircle = nil
            }
        }
    }

    private func updateLiveTrail(_ mapView: MKMapView, _ coord: Coordinator) {
        let liveTotal = liveTrailSegments.reduce(0) { $0 + $1.count }
        let lastPt = liveTrailSegments.last?.last
        let liveTrailSig = "\(liveTrailSegments.count)|\(liveTotal)|\(lastPt?.lat ?? 0)|\(lastPt?.lon ?? 0)|\(gcjMode.rawValue)"
        if coord.lastLiveTrailSignature != liveTrailSig {
            coord.lastLiveTrailSignature = liveTrailSig
            if !coord.liveTrailOverlays.isEmpty {
                mapView.removeOverlays(coord.liveTrailOverlays)
                coord.liveTrailOverlays.removeAll()
            }
            var added: [MKOverlay] = []
            for seg in liveTrailSegments where seg.count >= 2 {
                let pts = seg.map { CoordTransform.displayCoordinate(lat: $0.lat, lon: $0.lon, mode: gcjMode) }
                let poly = StyledPolyline(coordinates: pts, count: pts.count)
                poly.kind = .liveTrail
                added.append(poly)
            }
            if !added.isEmpty {
                coord.liveTrailOverlays = added
                mapView.addOverlays(added, level: .aboveLabels)
            }
        }
    }

    private func updateSpatialQueryPin(_ mapView: MKMapView, _ coord: Coordinator) {
        // 7. Spatial Query Pin + Radius Circle / Bbox Polygon
        let effectivePin: (lat: Double, lon: Double)? = switch spatialQueryShape {
        case let .point(lat, lon, _):
            (lat, lon)
        case .bbox:
            nil
        case nil:
            spatialQueryPinWgs
        }
        if let qp = effectivePin {
            let c = CoordTransform.displayCoordinate(lat: qp.lat, lon: qp.lon, mode: gcjMode)
            if let ann = coord.queryAnnotation {
                ann.coordinate = c
            } else {
                let ann = QueryPinAnnotation()
                ann.coordinate = c
                ann.title = "空间查询点"
                coord.queryAnnotation = ann
                mapView.addAnnotation(ann)
            }
        } else if let ann = coord.queryAnnotation {
            mapView.removeAnnotation(ann)
            coord.queryAnnotation = nil
        }

        let shapeSig = "\(String(describing: spatialQueryShape))|\(gcjMode.rawValue)"
        if coord.lastSpatialShapeSignature != shapeSig {
            coord.lastSpatialShapeSignature = shapeSig
            if let old = coord.spatialAreaOverlay {
                mapView.removeOverlay(old)
                coord.spatialAreaOverlay = nil
            }
            switch spatialQueryShape {
            case let .point(lat, lon, radiusMeters):
                let c = CoordTransform.displayCoordinate(lat: lat, lon: lon, mode: gcjMode)
                let circle = SpatialRadiusCircle(center: c, radius: max(10.0, min(50_000.0, radiusMeters)))
                coord.spatialAreaOverlay = circle
                mapView.addOverlay(circle, level: .aboveLabels)
            case let .bbox(minLat, minLon, maxLat, maxLon):
                let loLat = min(minLat, maxLat)
                let hiLat = max(minLat, maxLat)
                let loLon = min(minLon, maxLon)
                let hiLon = max(minLon, maxLon)
                var corners = [
                    CoordTransform.displayCoordinate(lat: loLat, lon: loLon, mode: gcjMode),
                    CoordTransform.displayCoordinate(lat: loLat, lon: hiLon, mode: gcjMode),
                    CoordTransform.displayCoordinate(lat: hiLat, lon: hiLon, mode: gcjMode),
                    CoordTransform.displayCoordinate(lat: hiLat, lon: loLon, mode: gcjMode)
                ]
                let poly = SpatialBboxPolygon(coordinates: &corners, count: corners.count)
                coord.spatialAreaOverlay = poly
                mapView.addOverlay(poly, level: .aboveLabels)
            case nil:
                break
            }
        }
    }
}

extension FogMapViewRepresentable {
    final class Coordinator: NSObject, MKMapViewDelegate {
        var onZoomChanged: (Double) -> Void
        var onLongPressWgs: (Double, Double) -> Void
        var onBboxDrawnWgs: (Double, Double, Double, Double) -> Void
        var gcjMode: GcjCorrectionMode = .auto

        var lastMapStyle: AppleMapStyleChoice?
        var lastFogSignature: String = ""
        var lastOverviewSignature: String = ""
        var lastSelectedSignature: String = ""
        var lastLiveTrailSignature: String = ""
        var lastSpatialShapeSignature: String = ""
        var lastCameraToken: UUID?

        var fogOverlay: SmoothFogOverlay?
        weak var fogRenderer: SmoothFogOverlayRenderer?
        var overviewOverlays: [MKOverlay] = []
        var selectedOverlays: [MKOverlay] = []
        var liveTrailOverlays: [MKOverlay] = []
        var epeCircle: MKCircle?
        var spatialAreaOverlay: MKOverlay?
        weak var bboxPanGesture: UIPanGestureRecognizer?
        private var dragStartPt: CGPoint?
        private var dragLayer: CAShapeLayer?

        fileprivate var trackerAnnotation: TrackerLiveAnnotation?
        fileprivate var playbackAnnotation: PlaybackAnnotation?
        fileprivate var queryAnnotation: QueryPinAnnotation?
        fileprivate var startAnnotation: TrackStartAnnotation?
        fileprivate var endAnnotation: TrackEndAnnotation?

        init(
            onZoomChanged: @escaping (Double) -> Void,
            onLongPressWgs: @escaping (Double, Double) -> Void,
            onBboxDrawnWgs: @escaping (Double, Double, Double, Double) -> Void
        ) {
            self.onZoomChanged = onZoomChanged
            self.onLongPressWgs = onLongPressWgs
            self.onBboxDrawnWgs = onBboxDrawnWgs
        }

        func mapView(_ mapView: MKMapView, regionDidChangeAnimated _: Bool) {
            let widthPt = max(1.0, Double(mapView.bounds.width))
            let lonDelta = max(1e-5, mapView.region.span.longitudeDelta)
            let zoom = log2(360.0 * (widthPt / 256.0) / lonDelta)
            if zoom.isFinite {
                DispatchQueue.main.async {
                    self.onZoomChanged(max(0, min(20, zoom)))
                }
            }
        }

        @objc func handleLongPress(_ gesture: UILongPressGestureRecognizer) {
            guard gesture.state == .began, let mapView = gesture.view as? MKMapView else { return }
            let pt = gesture.location(in: mapView)
            let tapped = mapView.convert(pt, toCoordinateFrom: mapView)
            let wgs = CoordTransform.wgs84FromDisplay(tapped, mode: gcjMode)
            TVTheme.hapticLight()
            onLongPressWgs(wgs.lat, wgs.lon)
        }

        @objc func handleBboxPan(_ gesture: UIPanGestureRecognizer) {
            guard let mapView = gesture.view as? MKMapView else { return }
            let pt = gesture.location(in: mapView)
            switch gesture.state {
            case .began:
                dragStartPt = pt
                let layer = dragLayer ?? {
                    let s = CAShapeLayer()
                    s.fillColor = UIColor.systemIndigo.withAlphaComponent(0.18).cgColor
                    s.strokeColor = UIColor.systemIndigo.cgColor
                    s.lineWidth = 2.0
                    s.lineDashPattern = [6, 4]
                    mapView.layer.addSublayer(s)
                    dragLayer = s
                    return s
                }()
                layer.path = UIBezierPath(rect: CGRect(origin: pt, size: .zero)).cgPath
            case .changed:
                guard let start = dragStartPt else { return }
                let rect = CGRect(
                    x: min(start.x, pt.x),
                    y: min(start.y, pt.y),
                    width: abs(pt.x - start.x),
                    height: abs(pt.y - start.y)
                )
                dragLayer?.path = UIBezierPath(rect: rect).cgPath
            case .ended, .cancelled:
                let start = dragStartPt
                dragStartPt = nil
                dragLayer?.path = nil
                guard gesture.state == .ended, let start, abs(pt.x - start.x) >= 12, abs(pt.y - start.y) >= 12 else { return }
                let p1 = mapView.convert(CGPoint(x: min(start.x, pt.x), y: min(start.y, pt.y)), toCoordinateFrom: mapView)
                let p2 = mapView.convert(CGPoint(x: max(start.x, pt.x), y: max(start.y, pt.y)), toCoordinateFrom: mapView)
                let w1 = CoordTransform.wgs84FromDisplay(p1, mode: gcjMode)
                let w2 = CoordTransform.wgs84FromDisplay(p2, mode: gcjMode)
                TVTheme.hapticLight()
                onBboxDrawnWgs(min(w1.lat, w2.lat), min(w1.lon, w2.lon), max(w1.lat, w2.lat), max(w1.lon, w2.lon))
            default:
                break
            }
        }

        func mapView(_: MKMapView, rendererFor overlay: MKOverlay) -> MKOverlayRenderer {
            if let smoothFog = overlay as? SmoothFogOverlay {
                let r = SmoothFogOverlayRenderer(overlay: smoothFog)
                fogRenderer = r
                return r
            }
            if let tileOverlay = overlay as? MKTileOverlay {
                return MKTileOverlayRenderer(tileOverlay: tileOverlay)
            }
            if let poly = overlay as? StyledPolyline {
                let r = MKPolylineRenderer(polyline: poly)
                r.lineCap = .round
                r.lineJoin = .round
                switch poly.kind {
                case .overview:
                    r.strokeColor = UIColor.systemCyan.withAlphaComponent(0.62)
                    r.lineWidth = 2.2
                case .selected:
                    r.strokeColor = UIColor.systemOrange
                    r.lineWidth = 4.2
                case .liveTrail:
                    r.strokeColor = UIColor.systemBlue
                    r.lineWidth = 3.5
                }
                return r
            }
            if let circle = overlay as? SpatialRadiusCircle {
                let r = MKCircleRenderer(circle: circle)
                r.fillColor = UIColor.systemIndigo.withAlphaComponent(0.16)
                r.strokeColor = UIColor.systemIndigo.withAlphaComponent(0.9)
                r.lineWidth = 2.0
                return r
            }
            if let poly = overlay as? SpatialBboxPolygon {
                let r = MKPolygonRenderer(polygon: poly)
                r.fillColor = UIColor.systemIndigo.withAlphaComponent(0.16)
                r.strokeColor = UIColor.systemIndigo.withAlphaComponent(0.9)
                r.lineWidth = 2.0
                return r
            }
            if let circle = overlay as? MKCircle {
                let r = MKCircleRenderer(circle: circle)
                r.fillColor = UIColor.systemBlue.withAlphaComponent(0.14)
                r.strokeColor = UIColor.systemBlue.withAlphaComponent(0.5)
                r.lineWidth = 1.2
                return r
            }
            return MKOverlayRenderer(overlay: overlay)
        }

        func mapView(_ mapView: MKMapView, viewFor annotation: MKAnnotation) -> MKAnnotationView? {
            if annotation is TrackerLiveAnnotation {
                let id = "tracker_live"
                let v = mapView.dequeueReusableAnnotationView(withIdentifier: id)
                    ?? MKAnnotationView(annotation: annotation, reuseIdentifier: id)
                v.annotation = annotation
                v.canShowCallout = true
                v.image = Self.makeDotImage(fill: .systemBlue, border: .white, size: 18)
                return v
            }
            if annotation is PlaybackAnnotation {
                let id = "playback_dot"
                let v = mapView.dequeueReusableAnnotationView(withIdentifier: id)
                    ?? MKAnnotationView(annotation: annotation, reuseIdentifier: id)
                v.annotation = annotation
                v.canShowCallout = false
                v.image = Self.makeDotImage(fill: .systemOrange, border: .white, size: 16)
                return v
            }
            if annotation is TrackStartAnnotation {
                let id = "track_start"
                let v = mapView.dequeueReusableAnnotationView(withIdentifier: id)
                    ?? MKAnnotationView(annotation: annotation, reuseIdentifier: id)
                v.annotation = annotation
                v.canShowCallout = false
                v.image = Self.makeLetterBadgeImage(letter: "S", fill: .systemGreen, size: 22)
                return v
            }
            if annotation is TrackEndAnnotation {
                let id = "track_end"
                let v = mapView.dequeueReusableAnnotationView(withIdentifier: id)
                    ?? MKAnnotationView(annotation: annotation, reuseIdentifier: id)
                v.annotation = annotation
                v.canShowCallout = false
                v.image = Self.makeLetterBadgeImage(letter: "E", fill: .systemRed, size: 22)
                return v
            }
            if annotation is QueryPinAnnotation {
                let id = "query_pin"
                let v = (mapView.dequeueReusableAnnotationView(withIdentifier: id) as? MKMarkerAnnotationView)
                    ?? MKMarkerAnnotationView(annotation: annotation, reuseIdentifier: id)
                v.annotation = annotation
                v.markerTintColor = .systemIndigo
                v.glyphImage = UIImage(systemName: "magnifyingglass")
                return v
            }
            return nil
        }

        private static func makeDotImage(fill: UIColor, border: UIColor, size: CGFloat) -> UIImage {
            let renderer = UIGraphicsImageRenderer(size: CGSize(width: size + 6, height: size + 6))
            return renderer.image { ctx in
                let rect = CGRect(x: 3, y: 3, width: size, height: size)
                ctx.cgContext.setShadow(offset: CGSize(width: 0, height: 1), blur: 3, color: UIColor.black.withAlphaComponent(0.35).cgColor)
                border.setFill()
                UIBezierPath(ovalIn: rect).fill()
                let inner = rect.insetBy(dx: 3, dy: 3)
                fill.setFill()
                UIBezierPath(ovalIn: inner).fill()
            }
        }

        private static func makeLetterBadgeImage(letter: String, fill: UIColor, size: CGFloat) -> UIImage {
            let renderer = UIGraphicsImageRenderer(size: CGSize(width: size + 6, height: size + 6))
            return renderer.image { ctx in
                let rect = CGRect(x: 3, y: 3, width: size, height: size)
                ctx.cgContext.setShadow(offset: CGSize(width: 0, height: 1), blur: 3, color: UIColor.black.withAlphaComponent(0.3).cgColor)
                UIColor.white.setFill()
                UIBezierPath(ovalIn: rect).fill()
                fill.setFill()
                UIBezierPath(ovalIn: rect.insetBy(dx: 2, dy: 2)).fill()
                let attrs: [NSAttributedString.Key: Any] = [
                    .font: UIFont.systemFont(ofSize: 11, weight: .black),
                    .foregroundColor: UIColor.white
                ]
                let str = NSAttributedString(string: letter, attributes: attrs)
                let sz = str.size()
                str.draw(at: CGPoint(x: rect.midX - sz.width / 2, y: rect.midY - sz.height / 2))
            }
        }
    }
}
