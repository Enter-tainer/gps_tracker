import Foundation
import MapKit
import UIKit

private struct FogTileDrawRequest {
    let z: Int
    let tx: Int
    let ty: Int
    let drawRect: CGRect
    let cfg: SmoothFogRenderConfig
    let context: CGContext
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
        config = overlay.config
        currentCache = Self.makeCache()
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

    override func canDraw(_: MKMapRect, zoomScale _: MKZoomScale) -> Bool {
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

        while z > 0, (maxX - minX + 1) * (maxY - minY + 1) > 64 {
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

        for ty in minY ... maxY {
            for tx in minX ... maxX {
                let tileRect = MKMapRect(
                    x: Double(tx) * tileSize,
                    y: Double(ty) * tileSize,
                    width: tileSize,
                    height: tileSize
                )
                let drawRect = rect(for: tileRect)
                let key = "\(z)_\(tx)_\(ty)" as NSString

                if let cached = curCache.object(forKey: key) {
                    drawTileImage(cached.image, in: drawRect, context: context)
                } else {
                    // Draw immediate cross-zoom / previous-generation fallback so the overlay never blanks out
                    drawFallback(
                        FogTileDrawRequest(z: z, tx: tx, ty: ty, drawRect: drawRect, cfg: cfg, context: context),
                        curCache: curCache,
                        prevCache: prevCache
                    )
                    scheduleTileRender(
                        TileRenderJob(gen: gen, z: z, x: tx, y: ty, tileRect: tileRect, cfg: cfg)
                    )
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
        _ tile: FogTileDrawRequest,
        curCache: NSCache<NSString, TileImageBox>,
        prevCache: NSCache<NSString, TileImageBox>?
    ) {
        // 1. Zooming OUT: check if direct children at (z + 1) are already in current cache
        if tile.z < 19, drawChildrenFallback(tile, cache: curCache, fallbackCache: prevCache) {
            return
        }

        // 2. Zooming IN: stretch nearest cached ancestor in current cache (up to 8 levels up)
        if drawAncestorFallback(tile, cache: curCache) {
            return
        }

        // 3. Config update bridge (e.g. opacity/highlight/mode change): check previous generation cache
        if let prevCache {
            let exactKey = "\(tile.z)_\(tile.tx)_\(tile.ty)" as NSString
            if let prevExact = prevCache.object(forKey: exactKey) {
                drawTileImage(prevExact.image, in: tile.drawRect, context: tile.context)
                return
            }
            if tile.z < 19, drawChildrenFallback(tile, cache: prevCache, fallbackCache: nil) {
                return
            }
            if drawAncestorFallback(tile, cache: prevCache) {
                return
            }
        }

        // 4. Cold-start first frame before any tile exists: subtle matching shroud fill
        tile.context.saveGState()
        tile.context.setFillColor(tile.cfg.fallbackShroudColor(atZoom: tile.z))
        tile.context.fill(tile.drawRect)
        tile.context.restoreGState()
    }

    private func drawChildrenFallback(
        _ tile: FogTileDrawRequest,
        cache: NSCache<NSString, TileImageBox>,
        fallbackCache: NSCache<NSString, TileImageBox>?
    ) -> Bool {
        let z = tile.z, tx = tile.tx, ty = tile.ty, drawRect = tile.drawRect, cfg = tile.cfg, context = tile.context
        let cz = z + 1
        var hits = [TileImageBox?](repeating: nil, count: 4)
        var hitCount = 0
        for dy in 0 ... 1 {
            for dx in 0 ... 1 {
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
        for dy in 0 ... 1 {
            for dx in 0 ... 1 {
                let quadRect = CGRect(
                    x: drawRect.minX + CGFloat(dx) * halfW,
                    y: drawRect.minY + CGFloat(dy) * halfH,
                    width: halfW,
                    height: halfH
                )
                let childTile = FogTileDrawRequest(z: cz, tx: tx * 2 + dx, ty: ty * 2 + dy, drawRect: quadRect, cfg: cfg, context: context)
                if let box = hits[dy * 2 + dx] {
                    drawTileImage(box.image, in: quadRect, context: context)
                } else if !drawAncestorFallback(childTile, cache: cache) {
                    if let fallbackCache,
                       drawAncestorFallback(childTile, cache: fallbackCache) {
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
        _ tile: FogTileDrawRequest,
        cache: NSCache<NSString, TileImageBox>
    ) -> Bool {
        let z = tile.z, tx = tile.tx, ty = tile.ty, drawRect = tile.drawRect, context = tile.context
        guard z > 0 else { return false }
        let maxDelta = min(8, z)
        for dz in 1 ... maxDelta {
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

    /// One asynchronous fog tile render: identity, destination rect and config snapshot.
    private struct TileRenderJob {
        let gen: UInt64
        let z: Int
        let x: Int
        let y: Int
        let tileRect: MKMapRect
        let cfg: SmoothFogRenderConfig
    }

    private func scheduleTileRender(_ job: TileRenderJob) {
        let flightKey = "\(job.gen)_\(job.z)_\(job.x)_\(job.y)"
        lock.lock()
        guard generation == job.gen, !inFlight.contains(flightKey) else {
            lock.unlock()
            return
        }
        inFlight.insert(flightKey)
        lock.unlock()

        let finish: @Sendable (CGImage?) -> Void = { [weak self] image in
            guard let self else { return }
            lock.lock()
            inFlight.remove(flightKey)
            let isCurrent = (generation == job.gen)
            if isCurrent, let image {
                let cost = image.width * image.height * 4
                currentCache.setObject(TileImageBox(image), forKey: "\(job.z)_\(job.x)_\(job.y)" as NSString, cost: cost)
            }
            lock.unlock()

            if isCurrent, image != nil {
                setNeedsDisplay(job.tileRect)
            }
        }

        if !job.cfg.shouldRenderRegion(atZoom: job.z) {
            Self.renderQueue.async {
                let img = job.cfg.fogHandle.renderTileCGImage(
                    FogTileRenderRequest(
                        z: job.z,
                        x: job.x,
                        y: job.y,
                        useGcj02: job.cfg.useGcj02,
                        style: job.cfg.fogStyle,
                        opacity: job.cfg.fogOpacity
                    )
                )
                finish(img)
            }
            return
        }

        let layerId = SmoothFogRenderConfig.regionLayerId(forZoom: job.z)
        let mvtZ = min(10, max(0, job.z))
        let shift = max(0, job.z - mvtZ)
        let mvtX = job.x >> shift
        let mvtY = job.y >> shift
        let shroudFactor: Double = (job.cfg.strategy == .regionsOnly) ? 0.68 : 0.86
        let shroudAlpha = UInt8(min(235, max(50, Int((Double(job.cfg.fogOpacity) * shroudFactor).rounded()))))
        let outSize = job.z <= 12 ? 512 : 256

        // Fast path: if MVT is already in thread-safe memory cache, render directly on renderQueue with zero MainActor hop!
        if let cachedMvt = job.cfg.mvtSyncCache(mvtZ, mvtX, mvtY) {
            Self.renderQueue.async {
                let img = job.cfg.regionHandle.renderRegionTileCGImage(
                    RegionTileRenderRequest(
                        mvtData: cachedMvt,
                        layerId: layerId,
                        tileZ: job.z,
                        tileX: job.x,
                        tileY: job.y,
                        mvtZ: mvtZ,
                        mvtX: mvtX,
                        mvtY: mvtY,
                        useGcj02: job.cfg.useGcj02,
                        shroudAlpha: shroudAlpha,
                        selectedRid: job.cfg.selectedRegionRid,
                        outSize: outSize
                    )
                )
                finish(img)
            }
            return
        }

        // Slow path: fetch MVT asynchronously (disk cache or network), then rasterize on renderQueue
        Task.detached(priority: .userInitiated) {
            let mvtData = await job.cfg.mvtFetcher(mvtZ, mvtX, mvtY)
            Self.renderQueue.async {
                let img = job.cfg.regionHandle.renderRegionTileCGImage(
                    RegionTileRenderRequest(
                        mvtData: mvtData,
                        layerId: layerId,
                        tileZ: job.z,
                        tileX: job.x,
                        tileY: job.y,
                        mvtZ: mvtZ,
                        mvtX: mvtX,
                        mvtY: mvtY,
                        useGcj02: job.cfg.useGcj02,
                        shroudAlpha: shroudAlpha,
                        selectedRid: job.cfg.selectedRegionRid,
                        outSize: outSize
                    )
                )
                finish(img)
            }
        }
    }
}
