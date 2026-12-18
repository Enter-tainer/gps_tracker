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
        case .none: return false
        case .fineOnly: return false
        case .regionsOnly: return true
        case .hybrid:
            // Web-aligned smart LOD: countries/provinces/cities/districts at z <= 10,
            // smooth bilinear Z21 street fog at z >= 11.
            return z <= 10
        }
    }

    static func regionLayerId(forZoom z: Int) -> UInt32 {
        if z <= 3 { return 0 }      // l0: country
        if z <= 5 { return 1 }      // l1: province / state
        if z <= 7 { return 2 }      // l2: city / prefecture
        return 3                    // l3: district / county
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
        self._config = config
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

/// Custom `MKOverlayRenderer` with in-memory `CGImage` LRU caching (zero PNG encode/decode)
/// and automatic parent/child cross-zoom fallback drawing so zooming never blanks out the overlay.
final class SmoothFogOverlayRenderer: MKOverlayRenderer {
    private static let renderQueue = DispatchQueue(
        label: "moe.mgt.traceveil.fog.render",
        qos: .userInteractive,
        attributes: .concurrent
    )

    private final class TileImageBox: NSObject {
        let image: CGImage
        init(_ image: CGImage) { self.image = image }
    }

    private let lock = NSLock()
    private var generation: UInt64 = 1
    private var config: SmoothFogRenderConfig
    private var currentCache: NSCache<NSString, TileImageBox>
    private var previousCache: NSCache<NSString, TileImageBox>?
    private var inFlight = Set<String>()

    init(overlay: SmoothFogOverlay) {
        self.config = overlay.config
        self.currentCache = Self.makeCache()
        super.init(overlay: overlay)
    }

    private static func makeCache() -> NSCache<NSString, TileImageBox> {
        let cache = NSCache<NSString, TileImageBox>()
        cache.countLimit = 320
        cache.totalCostLimit = 80 * 1024 * 1024 // 80 MB raw CGImage budget
        return cache
    }

    func updateConfig(_ newConfig: SmoothFogRenderConfig) {
        lock.lock()
        generation &+= 1
        config = newConfig
        // Keep previous generation's rendered tiles as seamless bridge while new config renders
        previousCache = currentCache
        currentCache = Self.makeCache()
        inFlight.removeAll()
        lock.unlock()
        setNeedsDisplay()
    }

    override func canDraw(_ mapRect: MKMapRect, zoomScale: MKZoomScale) -> Bool {
        true
    }

    override func draw(_ mapRect: MKMapRect, zoomScale: MKZoomScale, in context: CGContext) {
        lock.lock()
        let gen = generation
        let cfg = config
        let curCache = currentCache
        let prevCache = previousCache
        lock.unlock()

        guard cfg.strategy != .none, zoomScale > 0 else { return }

        let worldSize = MKMapSize.world.width // 2^28 = 268,435,456 map points
        var z = max(0, min(19, Int(round(20.0 + log2(Double(zoomScale))))))

        var n = 1 << z
        var tileSize = worldSize / Double(n)
        var minX = max(0, Int(floor(mapRect.minX / tileSize)))
        var maxX = min(n - 1, Int(floor((mapRect.maxX - 1e-6) / tileSize)))
        var minY = max(0, Int(floor(mapRect.minY / tileSize)))
        var maxY = min(n - 1, Int(floor((mapRect.maxY - 1e-6) / tileSize)))

        while z > 0 && (maxX - minX + 1) * (maxY - minY + 1) > 64 {
            z -= 1
            n = 1 << z
            tileSize = worldSize / Double(n)
            minX = max(0, Int(floor(mapRect.minX / tileSize)))
            maxX = min(n - 1, Int(floor((mapRect.maxX - 1e-6) / tileSize)))
            minY = max(0, Int(floor(mapRect.minY / tileSize)))
            maxY = min(n - 1, Int(floor((mapRect.maxY - 1e-6) / tileSize)))
        }

        guard minX <= maxX, minY <= maxY else { return }

        context.interpolationQuality = .medium

        for ty in minY...maxY {
            for tx in minX...maxX {
                let tileRect = MKMapRect(
                    x: Double(tx) * tileSize,
                    y: Double(ty) * tileSize,
                    width: tileSize,
                    height: tileSize
                )
                let drawRect = self.rect(for: tileRect)
                let key = "\(z)_\(tx)_\(ty)" as NSString

                if let cached = curCache.object(forKey: key) {
                    drawTileImage(cached.image, in: drawRect, context: context)
                } else {
                    // Draw immediate cross-zoom / previous-generation fallback so the overlay never blanks out
                    drawFallback(
                        z: z,
                        tx: tx,
                        ty: ty,
                        drawRect: drawRect,
                        curCache: curCache,
                        prevCache: prevCache,
                        cfg: cfg,
                        context: context
                    )
                    scheduleTileRender(gen: gen, z: z, x: tx, y: ty, tileRect: tileRect, cfg: cfg)
                }
            }
        }
    }

    private func drawTileImage(_ image: CGImage, in drawRect: CGRect, context: CGContext) {
        context.saveGState()
        // MapKit's CGContext has top-left origin (+Y down), whereas CGContext.draw uses bottom-left origin.
        context.translateBy(x: drawRect.minX, y: drawRect.maxY)
        context.scaleBy(x: 1.0, y: -1.0)
        context.draw(image, in: CGRect(x: 0, y: 0, width: drawRect.width, height: drawRect.height))
        context.restoreGState()
    }

    private func drawFallback(
        z: Int,
        tx: Int,
        ty: Int,
        drawRect: CGRect,
        curCache: NSCache<NSString, TileImageBox>,
        prevCache: NSCache<NSString, TileImageBox>?,
        cfg: SmoothFogRenderConfig,
        context: CGContext
    ) {
        // 1. Zooming OUT: check if direct children at (z + 1) are already in current cache
        if z < 19, drawChildrenFallback(z: z, tx: tx, ty: ty, drawRect: drawRect, cache: curCache, fallbackCache: prevCache, cfg: cfg, context: context) {
            return
        }

        // 2. Zooming IN: stretch nearest cached ancestor in current cache (up to 8 levels up)
        if drawAncestorFallback(z: z, tx: tx, ty: ty, drawRect: drawRect, cache: curCache, context: context) {
            return
        }

        // 3. Config update bridge (e.g. opacity/highlight/mode change): check previous generation cache
        if let prevCache {
            let exactKey = "\(z)_\(tx)_\(ty)" as NSString
            if let prevExact = prevCache.object(forKey: exactKey) {
                drawTileImage(prevExact.image, in: drawRect, context: context)
                return
            }
            if z < 19, drawChildrenFallback(z: z, tx: tx, ty: ty, drawRect: drawRect, cache: prevCache, fallbackCache: nil, cfg: cfg, context: context) {
                return
            }
            if drawAncestorFallback(z: z, tx: tx, ty: ty, drawRect: drawRect, cache: prevCache, context: context) {
                return
            }
        }

        // 4. Cold-start first frame before any tile exists: subtle matching shroud fill
        context.saveGState()
        context.setFillColor(cfg.fallbackShroudColor(atZoom: z))
        context.fill(drawRect)
        context.restoreGState()
    }

    private func drawChildrenFallback(
        z: Int,
        tx: Int,
        ty: Int,
        drawRect: CGRect,
        cache: NSCache<NSString, TileImageBox>,
        fallbackCache: NSCache<NSString, TileImageBox>?,
        cfg: SmoothFogRenderConfig,
        context: CGContext
    ) -> Bool {
        let cz = z + 1
        var hits = [TileImageBox?](repeating: nil, count: 4)
        var hitCount = 0
        for dy in 0...1 {
            for dx in 0...1 {
                let key = "\(cz)_\(tx * 2 + dx)_\(ty * 2 + dy)" as NSString
                if let box = cache.object(forKey: key) {
                    hits[dy * 2 + dx] = box
                    hitCount += 1
                }
            }
        }
        guard hitCount > 0 else { return false }

        let halfW = drawRect.width * 0.5
        let halfH = drawRect.height * 0.5
        for dy in 0...1 {
            for dx in 0...1 {
                let quadRect = CGRect(
                    x: drawRect.minX + CGFloat(dx) * halfW,
                    y: drawRect.minY + CGFloat(dy) * halfH,
                    width: halfW,
                    height: halfH
                )
                if let box = hits[dy * 2 + dx] {
                    drawTileImage(box.image, in: quadRect, context: context)
                } else if !drawAncestorFallback(z: cz, tx: tx * 2 + dx, ty: ty * 2 + dy, drawRect: quadRect, cache: cache, context: context) {
                    if let fallbackCache,
                       drawAncestorFallback(z: cz, tx: tx * 2 + dx, ty: ty * 2 + dy, drawRect: quadRect, cache: fallbackCache, context: context) {
                        continue
                    }
                    context.saveGState()
                    context.setFillColor(cfg.fallbackShroudColor(atZoom: z))
                    context.fill(quadRect)
                    context.restoreGState()
                }
            }
        }
        return true
    }

    private func drawAncestorFallback(
        z: Int,
        tx: Int,
        ty: Int,
        drawRect: CGRect,
        cache: NSCache<NSString, TileImageBox>,
        context: CGContext
    ) -> Bool {
        guard z > 0 else { return false }
        let maxDelta = min(8, z)
        for dz in 1...maxDelta {
            let pz = z - dz
            let px = tx >> dz
            let py = ty >> dz
            let pKey = "\(pz)_\(px)_\(py)" as NSString
            guard let parentBox = cache.object(forKey: pKey) else { continue }

            let parentImg = parentBox.image
            let scale = Double(1 << dz)
            let subX = Double(tx - (px << dz))
            let subY = Double(ty - (py << dz))
            let cropW = Double(parentImg.width) / scale
            let cropH = Double(parentImg.height) / scale
            guard cropW >= 1.0, cropH >= 1.0 else { continue }

            let cropRect = CGRect(
                x: subX * cropW,
                y: subY * cropH,
                width: cropW,
                height: cropH
            )
            if let cropped = parentImg.cropping(to: cropRect) {
                drawTileImage(cropped, in: drawRect, context: context)
                return true
            }
        }
        return false
    }

    private func scheduleTileRender(
        gen: UInt64,
        z: Int,
        x: Int,
        y: Int,
        tileRect: MKMapRect,
        cfg: SmoothFogRenderConfig
    ) {
        let flightKey = "\(gen)_\(z)_\(x)_\(y)"
        lock.lock()
        guard generation == gen, !inFlight.contains(flightKey) else {
            lock.unlock()
            return
        }
        inFlight.insert(flightKey)
        lock.unlock()

        let finish: @Sendable (CGImage?) -> Void = { [weak self] image in
            guard let self else { return }
            self.lock.lock()
            self.inFlight.remove(flightKey)
            let isCurrent = (self.generation == gen)
            if isCurrent, let image {
                let cost = image.width * image.height * 4
                self.currentCache.setObject(TileImageBox(image), forKey: "\(z)_\(x)_\(y)" as NSString, cost: cost)
            }
            self.lock.unlock()

            if isCurrent, image != nil {
                self.setNeedsDisplay(tileRect)
            }
        }

        if !cfg.shouldRenderRegion(atZoom: z) {
            Self.renderQueue.async {
                let img = cfg.fogHandle.renderTileCGImage(
                    z: z,
                    x: x,
                    y: y,
                    useGcj02: cfg.useGcj02,
                    style: cfg.fogStyle,
                    opacity: cfg.fogOpacity
                )
                finish(img)
            }
            return
        }

        let layerId = SmoothFogRenderConfig.regionLayerId(forZoom: z)
        let mvtZ = min(10, max(0, z))
        let shift = max(0, z - mvtZ)
        let mvtX = x >> shift
        let mvtY = y >> shift
        let shroudFactor: Double = (cfg.strategy == .regionsOnly) ? 0.68 : 0.86
        let shroudAlpha = UInt8(min(235, max(50, Int((Double(cfg.fogOpacity) * shroudFactor).rounded()))))
        let outSize = z <= 12 ? 512 : 256

        // Fast path: if MVT is already in thread-safe memory cache, render directly on renderQueue with zero MainActor hop!
        if let cachedMvt = cfg.mvtSyncCache(mvtZ, mvtX, mvtY) {
            Self.renderQueue.async {
                let img = cfg.regionHandle.renderRegionTileCGImage(
                    mvtData: cachedMvt,
                    layerId: layerId,
                    tileZ: z,
                    tileX: x,
                    tileY: y,
                    mvtZ: mvtZ,
                    mvtX: mvtX,
                    mvtY: mvtY,
                    useGcj02: cfg.useGcj02,
                    shroudAlpha: shroudAlpha,
                    selectedRid: cfg.selectedRegionRid,
                    outSize: outSize
                )
                finish(img)
            }
            return
        }

        // Slow path: fetch MVT asynchronously (disk cache or network), then rasterize on renderQueue
        Task.detached(priority: .userInitiated) {
            let mvtData = await cfg.mvtFetcher(mvtZ, mvtX, mvtY)
            Self.renderQueue.async {
                let img = cfg.regionHandle.renderRegionTileCGImage(
                    mvtData: mvtData,
                    layerId: layerId,
                    tileZ: z,
                    tileX: x,
                    tileY: y,
                    mvtZ: mvtZ,
                    mvtX: mvtX,
                    mvtY: mvtY,
                    useGcj02: cfg.useGcj02,
                    shroudAlpha: shroudAlpha,
                    selectedRid: cfg.selectedRegionRid,
                    outSize: outSize
                )
                finish(img)
            }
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

        // 2. Update Unified Smooth Rust Fog + Region Choropleth Overlay (in-place, zero flicker)
        let useGcjForOverlay = (gcjMode != .off)
        let overlaySig = "\(overlayStrategy.rawValue)|\(fogRevision)|\(regionRevision)|\(selectedRegionRid)|\(useGcjForOverlay)|\(fogStyle.rawValue)|\(fogOpacity)"
        if coord.lastFogSignature != overlaySig {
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

        var fogOverlay: SmoothFogOverlay?
        weak var fogRenderer: SmoothFogOverlayRenderer?
        var overviewOverlays: [MKOverlay] = []
        var selectedOverlays: [MKOverlay] = []
        var liveTrailOverlays: [MKOverlay] = []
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
            if let smoothFog = overlay as? SmoothFogOverlay {
                let r = SmoothFogOverlayRenderer(overlay: smoothFog)
                self.fogRenderer = r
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
