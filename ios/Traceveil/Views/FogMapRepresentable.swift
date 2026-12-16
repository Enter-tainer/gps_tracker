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

enum MapOverlayStrategy: String, Equatable {
    case hybrid
    case fineOnly
    case regionsOnly
    case none
}

// MARK: - Unified Rust-Backed Fog + Administrative Regions Tile Overlay

final class RustFogTileOverlay: MKTileOverlay {
    private static let renderQueue = DispatchQueue(
        label: "moe.mgt.traceveil.fog.render",
        qos: .userInteractive,
        attributes: .concurrent
    )

    let strategy: MapOverlayStrategy
    let fogHandle: FogRendererHandle
    let regionHandle: RegionRendererHandle
    let mvtFetcher: @Sendable (Int, Int, Int) async -> Data
    let useGcj02: Bool
    let fogStyle: FogRenderStyle
    let fogOpacity: UInt8
    let selectedRegionRid: UInt32

    init(
        strategy: MapOverlayStrategy,
        fogHandle: FogRendererHandle,
        regionHandle: RegionRendererHandle,
        mvtFetcher: @escaping @Sendable (Int, Int, Int) async -> Data,
        useGcj02: Bool,
        style: FogRenderStyle,
        opacity: UInt8,
        selectedRegionRid: UInt32
    ) {
        self.strategy = strategy
        self.fogHandle = fogHandle
        self.regionHandle = regionHandle
        self.mvtFetcher = mvtFetcher
        self.useGcj02 = useGcj02
        self.fogStyle = style
        self.fogOpacity = opacity
        self.selectedRegionRid = selectedRegionRid
        super.init(urlTemplate: nil)
        self.tileSize = CGSize(width: 256, height: 256)
        self.canReplaceMapContent = false
        self.isGeometryFlipped = false
        self.minimumZ = 0
        self.maximumZ = 19
    }

    private static func regionLayerId(forZoom z: Int) -> UInt32 {
        if z <= 3 { return 0 }      // l0: country
        if z <= 5 { return 1 }      // l1: province / state
        if z <= 7 { return 2 }      // l2: city / prefecture
        return 3                    // l3: district / county
    }

    override func loadTile(at path: MKTileOverlayPath, result: @escaping (Data?, Error?) -> Void) {
        let z = path.z
        let x = path.x
        let y = path.y
        let useGcj = self.useGcj02
        let opacity = self.fogOpacity

        let shouldRenderRegion: Bool
        switch strategy {
        case .none:
            result(nil, nil)
            return
        case .fineOnly:
            shouldRenderRegion = false
        case .regionsOnly:
            shouldRenderRegion = true
        case .hybrid:
            // Web-aligned smart LOD: countries/provinces/cities/districts at z <= 10,
            // smooth bilinear Z21 street fog at z >= 11.
            shouldRenderRegion = (z <= 10)
        }

        if !shouldRenderRegion {
            let handle = self.fogHandle
            let style = self.fogStyle
            Self.renderQueue.async {
                let png = handle.renderTilePNG(
                    z: z,
                    x: x,
                    y: y,
                    useGcj02: useGcj,
                    style: style,
                    opacity: opacity
                )
                result(png, nil)
            }
            return
        }

        let regHandle = self.regionHandle
        let fetcher = self.mvtFetcher
        let selRid = self.selectedRegionRid
        let layerId = Self.regionLayerId(forZoom: z)
        let mvtZ = min(10, max(0, z))
        let shift = max(0, z - mvtZ)
        let mvtX = x >> shift
        let mvtY = y >> shift
        let shroudFactor: Double = (strategy == .regionsOnly) ? 0.68 : 0.86
        let shroudAlpha = UInt8(min(235, max(50, Int((Double(opacity) * shroudFactor).rounded()))))
        // Use 512px (@2x Retina) for crisp region borders; 256px at extreme zoom crops to stay snappy
        let outSize = z <= 12 ? 512 : 256

        Task.detached(priority: .userInitiated) {
            let mvtData = await fetcher(mvtZ, mvtX, mvtY)
            let png = regHandle.renderRegionTilePNG(
                mvtData: mvtData,
                layerId: layerId,
                tileZ: z,
                tileX: x,
                tileY: y,
                mvtZ: mvtZ,
                mvtX: mvtX,
                mvtY: mvtY,
                useGcj02: useGcj,
                shroudAlpha: shroudAlpha,
                selectedRid: selRid,
                outSize: outSize
            )
            result(png, nil)
        }
    }
}

// MARK: - UIViewRepresentable Apple MapKit Fog + Regions + Tracks + Live Tracker View

struct FogMapViewRepresentable: UIViewRepresentable {
    let overlayStrategy: MapOverlayStrategy
    let fogHandle: FogRendererHandle
    let fogRevision: Int
    let regionHandle: RegionRendererHandle
    let regionRevision: Int
    let selectedRegionRid: UInt32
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
    let liveTrail: [PreviewCoord]
    let spatialQueryPinWgs: (lat: Double, lon: Double)?

    let cameraRequest: MapCameraRequest?
    let onZoomChanged: (Double) -> Void
    let onLongPressWgs: (Double, Double) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(onZoomChanged: onZoomChanged, onLongPressWgs: onLongPressWgs)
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
        coord.gcjMode = gcjMode

        // 1. Update Map Style
        if coord.lastMapStyle != mapStyleChoice {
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

        // 2. Update Unified Rust Fog + Region Choropleth Tile Overlay
        let useGcjForOverlay = (gcjMode != .off)
        let overlaySig = "\(overlayStrategy.rawValue)|\(fogRevision)|\(regionRevision)|\(selectedRegionRid)|\(useGcjForOverlay)|\(fogStyle.rawValue)|\(fogOpacity)"
        if coord.lastFogSignature != overlaySig {
            coord.lastFogSignature = overlaySig
            if let oldFog = coord.fogOverlay {
                mapView.removeOverlay(oldFog)
                coord.fogOverlay = nil
            }
            if overlayStrategy != .none {
                let overlay = RustFogTileOverlay(
                    strategy: overlayStrategy,
                    fogHandle: fogHandle,
                    regionHandle: regionHandle,
                    mvtFetcher: mvtFetcher,
                    useGcj02: useGcjForOverlay,
                    style: fogStyle,
                    opacity: fogOpacity,
                    selectedRegionRid: selectedRegionRid
                )
                coord.fogOverlay = overlay
                mapView.addOverlay(overlay, level: .aboveRoads)
            }
        }

        // 3. Update All Track Overview Polylines
        let overviewSig = "\(showAllTrackOverviews)|\(cloudTracks.count)|\(cloudTracks.first?.id ?? "")|\(gcjMode.rawValue)"
        if coord.lastOverviewSignature != overviewSig {
            coord.lastOverviewSignature = overviewSig
            if !coord.overviewOverlays.isEmpty {
                mapView.removeOverlays(coord.overviewOverlays)
                coord.overviewOverlays.removeAll()
            }
            if showAllTrackOverviews {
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
        }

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
                    var prev: GpsPoint? = nil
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

        let liveTrailSig = "\(liveTrail.count)|\(gcjMode.rawValue)"
        if coord.lastLiveTrailSignature != liveTrailSig {
            coord.lastLiveTrailSignature = liveTrailSig
            if let old = coord.liveTrailOverlay {
                mapView.removeOverlay(old)
                coord.liveTrailOverlay = nil
            }
            if liveTrail.count >= 2 {
                let pts = liveTrail.map { CoordTransform.displayCoordinate(lat: $0.lat, lon: $0.lon, mode: gcjMode) }
                let poly = StyledPolyline(coordinates: pts, count: pts.count)
                poly.kind = .liveTrail
                coord.liveTrailOverlay = poly
                mapView.addOverlay(poly, level: .aboveLabels)
            }
        }

        // 7. Spatial Query Pin
        if let qp = spatialQueryPinWgs {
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

        // 8. One-shot Camera Animation
        if let req = cameraRequest, coord.lastCameraToken != req.token {
            coord.lastCameraToken = req.token
            mapView.setRegion(req.region, animated: true)
        }
    }

    final class Coordinator: NSObject, MKMapViewDelegate {
        var onZoomChanged: (Double) -> Void
        var onLongPressWgs: (Double, Double) -> Void
        var gcjMode: GcjCorrectionMode = .auto

        var lastMapStyle: AppleMapStyleChoice?
        var lastFogSignature: String = ""
        var lastOverviewSignature: String = ""
        var lastSelectedSignature: String = ""
        var lastLiveTrailSignature: String = ""
        var lastCameraToken: UUID?

        var fogOverlay: RustFogTileOverlay?
        var overviewOverlays: [MKOverlay] = []
        var selectedOverlays: [MKOverlay] = []
        var liveTrailOverlay: MKOverlay?
        var epeCircle: MKCircle?

        fileprivate var trackerAnnotation: TrackerLiveAnnotation?
        fileprivate var playbackAnnotation: PlaybackAnnotation?
        fileprivate var queryAnnotation: QueryPinAnnotation?
        fileprivate var startAnnotation: TrackStartAnnotation?
        fileprivate var endAnnotation: TrackEndAnnotation?

        init(onZoomChanged: @escaping (Double) -> Void, onLongPressWgs: @escaping (Double, Double) -> Void) {
            self.onZoomChanged = onZoomChanged
            self.onLongPressWgs = onLongPressWgs
        }

        func mapView(_ mapView: MKMapView, regionDidChangeAnimated animated: Bool) {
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
            let wgs: (lat: Double, lon: Double)
            if gcjMode != .off && !CoordTransform.outOfChina(lat: tapped.latitude, lon: tapped.longitude) {
                wgs = CoordTransform.gcj02ToWgs84(lat: tapped.latitude, lon: tapped.longitude)
            } else {
                wgs = (tapped.latitude, tapped.longitude)
            }
            TVTheme.hapticLight()
            onLongPressWgs(wgs.lat, wgs.lon)
        }

        func mapView(_ mapView: MKMapView, rendererFor overlay: MKOverlay) -> MKOverlayRenderer {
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
                    .foregroundColor: UIColor.white,
                ]
                let str = NSAttributedString(string: letter, attributes: attrs)
                let sz = str.size()
                str.draw(at: CGPoint(x: rect.midX - sz.width / 2, y: rect.midY - sz.height / 2))
            }
        }
    }
}
