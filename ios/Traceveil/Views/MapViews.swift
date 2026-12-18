import MapKit
import SwiftUI

// MARK: - Embedded Live Mini Map (Dashboard Coordinates Card)

struct LiveMiniMapPreview: View {
    let latitude: Double
    let longitude: Double
    let course: Float
    let speedKmh: Float
    let epeMeters: Double?
    let trailSegments: [[PreviewCoord]]

    @AppStorage("traceveil.map.gcjMode") private var gcjModeRaw: String = GcjCorrectionMode.auto.rawValue
    @AppStorage("traceveil.map.style") private var styleRaw: String = AppleMapStyleChoice.standard.rawValue

    private var gcjMode: GcjCorrectionMode { GcjCorrectionMode(rawValue: gcjModeRaw) ?? .auto }
    private var mapStyleChoice: AppleMapStyleChoice { AppleMapStyleChoice(rawValue: styleRaw) ?? .standard }

    private var centerCoord: CLLocationCoordinate2D {
        CoordTransform.displayCoordinate(lat: latitude, lon: longitude, mode: gcjMode)
    }

    private var displaySegments: [[CLLocationCoordinate2D]] {
        trailSegments.compactMap { seg in
            guard seg.count >= 2 else { return nil }
            return seg.map { CoordTransform.displayCoordinate(lat: $0.lat, lon: $0.lon, mode: gcjMode) }
        }
    }

    var body: some View {
        let region = MKCoordinateRegion(
            center: centerCoord,
            span: MKCoordinateSpan(latitudeDelta: 0.0045, longitudeDelta: 0.0045)
        )
        let corrected = CoordTransform.shouldApplyGcj(lat: latitude, lon: longitude, mode: gcjMode)

        ZStack(alignment: .bottomLeading) {
            Map(position: .constant(.region(region)), interactionModes: []) {
                ForEach(Array(displaySegments.enumerated()), id: \.offset) { _, coords in
                    MapPolyline(coordinates: coords)
                        .stroke(TVTheme.sky, style: StrokeStyle(lineWidth: 3.5, lineCap: .round, lineJoin: .round))
                }
                if let epe = epeMeters, epe > 1.0, epe < 500.0 {
                    MapCircle(center: centerCoord, radius: epe)
                        .foregroundStyle(TVTheme.sky.opacity(0.16))
                        .stroke(TVTheme.sky.opacity(0.55), lineWidth: 1)
                }
                Annotation("追踪器", coordinate: centerCoord, anchor: .center) {
                    TrackerPinView(course: course, isMoving: speedKmh >= 1.5)
                }
            }
            .mapStyle(mapStyleChoice.mapStyle)
            .allowsHitTesting(false)

            HStack(spacing: 6) {
                Text(corrected ? "Apple 地图 · GCJ-02" : "Apple 地图 · WGS-84")
                    .font(.system(size: 10, weight: .semibold))
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(.ultraThinMaterial, in: Capsule())
                Spacer()
                Label("全屏地图", systemImage: "arrow.up.left.and.arrow.down.right")
                    .font(.system(size: 10, weight: .semibold))
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(.ultraThinMaterial, in: Capsule())
            }
            .padding(8)
        }
        .frame(height: 172)
        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .strokeBorder(Color.primary.opacity(0.08), lineWidth: 1)
        )
    }
}

// MARK: - Full-Screen Live Tracker Map Sheet

struct LiveTrackerMapSheet: View {
    @EnvironmentObject private var ble: BleManager
    @Environment(\.dismiss) private var dismiss

    @AppStorage("traceveil.map.gcjMode") private var gcjModeRaw: String = GcjCorrectionMode.auto.rawValue
    @AppStorage("traceveil.map.style") private var styleRaw: String = AppleMapStyleChoice.standard.rawValue

    @State private var cameraPosition: MapCameraPosition = .automatic
    @State private var followTracker = true

    private var gcjMode: GcjCorrectionMode {
        get { GcjCorrectionMode(rawValue: gcjModeRaw) ?? .auto }
        nonmutating set { gcjModeRaw = newValue.rawValue }
    }

    private var styleChoice: AppleMapStyleChoice {
        get { AppleMapStyleChoice(rawValue: styleRaw) ?? .standard }
        nonmutating set { styleRaw = newValue.rawValue }
    }

    private var currentRawCoord: (lat: Double, lon: Double)? {
        if let info = ble.sysInfo, info.locationValid {
            return (info.latitude, info.longitude)
        }
        if let last = ble.lastLiveTrailCoord {
            return (last.lat, last.lon)
        }
        if let gga = ble.skyModel.lastGga, let lat = gga.latitude, let lon = gga.longitude {
            return (lat, lon)
        }
        return nil
    }

    private var trailDisplaySegments: [[CLLocationCoordinate2D]] {
        ble.liveTrailSegments.compactMap { seg in
            guard seg.count >= 2 else { return nil }
            return seg.map { CoordTransform.displayCoordinate(lat: $0.lat, lon: $0.lon, mode: gcjMode) }
        }
    }

    var body: some View {
        NavigationStack {
            ZStack(alignment: .bottom) {
                Map(position: $cameraPosition) {
                    ForEach(Array(trailDisplaySegments.enumerated()), id: \.offset) { _, coords in
                        MapPolyline(coordinates: coords)
                            .stroke(TVTheme.sky, style: StrokeStyle(lineWidth: 4, lineCap: .round, lineJoin: .round))
                    }

                    if let start = trailDisplaySegments.first?.first {
                        Annotation("起点", coordinate: start, anchor: .center) {
                            TrackEndpointDot(letter: "S", color: TVTheme.emerald)
                        }
                    }

                    if let raw = currentRawCoord {
                        let coord = CoordTransform.displayCoordinate(lat: raw.lat, lon: raw.lon, mode: gcjMode)
                        if let epe = ble.skyModel.lastEpe?.epe2dM, epe > 1.0, epe < 1000.0 {
                            MapCircle(center: coord, radius: epe)
                                .foregroundStyle(TVTheme.sky.opacity(0.15))
                                .stroke(TVTheme.sky.opacity(0.55), lineWidth: 1.2)
                        }
                        Annotation("Traceveil", coordinate: coord, anchor: .center) {
                            TrackerPinView(
                                course: ble.sysInfo?.course ?? 0,
                                isMoving: (ble.sysInfo?.speed ?? 0) >= 1.5
                            )
                        }
                    }
                }
                .mapStyle(styleChoice.mapStyle)
                .mapControls {
                    MapCompass()
                    MapScaleView()
                }
                .simultaneousGesture(
                    DragGesture(minimumDistance: 8).onChanged { _ in
                        if followTracker { followTracker = false }
                    }
                )
                .ignoresSafeArea(edges: .bottom)

                VStack(spacing: 10) {
                    // Floating action buttons on the right
                    HStack {
                        Spacer()
                        VStack(spacing: 8) {
                            mapControlMenu
                            Button {
                                TVTheme.hapticLight()
                                followTracker = true
                                recenter(animated: true)
                            } label: {
                                Image(systemName: followTracker ? "location.fill" : "location")
                                    .font(.system(size: 16, weight: .semibold))
                                    .foregroundStyle(followTracker ? TVTheme.sky : .primary)
                                    .frame(width: 40, height: 40)
                                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                            }
                            if ble.liveTrailPointCount >= 2 {
                                Button {
                                    TVTheme.hapticLight()
                                    ble.clearLiveTrail()
                                } label: {
                                    Image(systemName: "eraser.line.dashed")
                                        .font(.system(size: 15, weight: .semibold))
                                        .foregroundStyle(.primary)
                                        .frame(width: 40, height: 40)
                                        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                                }
                            }
                        }
                    }

                    liveTelemetryHUD
                }
                .padding(.horizontal, 14)
                .padding(.bottom, 16)
            }
            .navigationTitle("实时地图")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Button("完成") { dismiss() }
                        .fontWeight(.semibold)
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Menu {
                        ForEach(GcjCorrectionMode.allCases) { mode in
                            Button {
                                TVTheme.hapticLight()
                                gcjModeRaw = mode.rawValue
                                recenter(animated: false)
                            } label: {
                                HStack {
                                    Text(mode.label)
                                    if gcjMode == mode { Image(systemName: "checkmark") }
                                }
                            }
                        }
                    } label: {
                        Text(gcjMode.shortLabel)
                            .font(.caption.weight(.semibold))
                    }
                }
            }
            .onAppear {
                recenter(animated: false)
            }
            .onChange(of: ble.lastSysInfoAt) { _, _ in
                if followTracker {
                    recenter(animated: true)
                }
            }
        }
    }

    private var mapControlMenu: some View {
        Menu {
            ForEach(AppleMapStyleChoice.allCases) { choice in
                Button {
                    TVTheme.hapticLight()
                    styleRaw = choice.rawValue
                } label: {
                    HStack {
                        Text(choice.label)
                        if styleChoice == choice { Image(systemName: "checkmark") }
                    }
                }
            }
        } label: {
            Image(systemName: "map.fill")
                .font(.system(size: 16, weight: .semibold))
                .foregroundStyle(.primary)
                .frame(width: 40, height: 40)
                .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        }
    }

    private var liveTelemetryHUD: some View {
        let info = ble.sysInfo
        let raw = currentRawCoord
        let corrected = raw.map { CoordTransform.shouldApplyGcj(lat: $0.lat, lon: $0.lon, mode: gcjMode) } ?? false

        return VStack(spacing: 8) {
            HStack(spacing: 12) {
                hudMetric(
                    label: "速度",
                    value: info?.locationValid == true ? String(format: "%.1f km/h", max(0, info!.speed)) : "--"
                )
                Divider().frame(height: 24)
                hudMetric(
                    label: "海拔",
                    value: info?.locationValid == true ? String(format: "%.0f m", info!.altitude) : "--"
                )
                Divider().frame(height: 24)
                hudMetric(
                    label: "卫星 / EPE",
                    value: {
                        let sats = info.map { "\($0.satellites)星" } ?? "--"
                        if let epe = ble.skyModel.lastEpe?.epe2dM {
                            return String(format: "%@ ±%.1fm", sats, epe)
                        }
                        return sats
                    }()
                )
                Divider().frame(height: 24)
                hudMetric(label: "轨迹点", value: "\(ble.liveTrailPointCount)")
            }

            if let raw {
                HStack(spacing: 6) {
                    Text(String(format: "WGS-84  %.6f, %.6f", raw.lat, raw.lon))
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(.secondary)
                    Spacer()
                    Text(corrected ? "显示已纠偏 GCJ-02" : "显示原始 WGS-84")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(corrected ? TVTheme.emerald : TVTheme.sky)
                }
            } else {
                Text("等待追踪器定位…")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 18, style: .continuous)
                .strokeBorder(Color.primary.opacity(0.08), lineWidth: 1)
        )
    }

    private func hudMetric(label: String, value: String) -> some View {
        VStack(spacing: 2) {
            Text(label)
                .font(.system(size: 10))
                .foregroundStyle(.secondary)
            Text(value)
                .font(.caption.weight(.bold).monospacedDigit())
                .lineLimit(1)
                .minimumScaleFactor(0.8)
        }
        .frame(maxWidth: .infinity)
    }

    private func recenter(animated: Bool) {
        guard let raw = currentRawCoord else { return }
        let coord = CoordTransform.displayCoordinate(lat: raw.lat, lon: raw.lon, mode: gcjMode)
        let target = MapCameraPosition.region(
            MKCoordinateRegion(
                center: coord,
                span: MKCoordinateSpan(latitudeDelta: 0.005, longitudeDelta: 0.005)
            )
        )
        if animated {
            withAnimation(.easeInOut(duration: 0.35)) { cameraPosition = target }
        } else {
            cameraPosition = target
        }
    }
}

// MARK: - Custom Map Markers

private struct TrackerPinView: View {
    let course: Float
    let isMoving: Bool

    var body: some View {
        ZStack {
            Circle()
                .fill(TVTheme.sky.opacity(0.24))
                .frame(width: 28, height: 28)
            Circle()
                .fill(TVTheme.sky)
                .frame(width: 14, height: 14)
                .overlay(Circle().strokeBorder(.white, lineWidth: 2.2))
                .shadow(color: .black.opacity(0.25), radius: 3, y: 1)
            if isMoving {
                Image(systemName: "arrowtriangle.up.fill")
                    .font(.system(size: 8, weight: .bold))
                    .foregroundStyle(TVTheme.sky)
                    .offset(y: -14)
                    .rotationEffect(.degrees(Double(course)))
                    .shadow(color: .black.opacity(0.25), radius: 1.5)
            }
        }
    }
}

private struct TrackEndpointDot: View {
    let letter: String
    let color: Color

    var body: some View {
        Text(letter)
            .font(.system(size: 10, weight: .black, design: .rounded))
            .foregroundStyle(.white)
            .frame(width: 20, height: 20)
            .background(Circle().fill(color))
            .overlay(Circle().strokeBorder(.white, lineWidth: 2))
            .shadow(color: .black.opacity(0.25), radius: 3, y: 1)
    }
}

// MARK: - Lightweight Cached Apple Map Snapshot Preview (for Sync / Local Track Cards)

private enum TrackSnapshotCache {
    static let shared: NSCache<NSString, UIImage> = {
        let c = NSCache<NSString, UIImage>()
        c.countLimit = 64
        return c
    }()
}

struct TrackMiniMapPreview: View {
    let cacheId: String
    let coords: [PreviewCoord]

    @Environment(\.colorScheme) private var colorScheme
    @AppStorage("traceveil.map.gcjMode") private var gcjModeRaw: String = GcjCorrectionMode.auto.rawValue
    @AppStorage("traceveil.map.style") private var styleRaw: String = AppleMapStyleChoice.standard.rawValue

    @State private var snapshotImage: UIImage?

    private var gcjMode: GcjCorrectionMode { GcjCorrectionMode(rawValue: gcjModeRaw) ?? .auto }
    private var styleChoice: AppleMapStyleChoice { AppleMapStyleChoice(rawValue: styleRaw) ?? .standard }

    private var cacheKey: String {
        "\(cacheId)_\(coords.count)_\(gcjMode.rawValue)_\(styleChoice.rawValue)_\(colorScheme == .dark ? "d" : "l")"
    }

    var body: some View {
        GeometryReader { geo in
            ZStack {
                if let img = snapshotImage {
                    Image(uiImage: img)
                        .resizable()
                        .scaledToFill()
                        .frame(width: geo.size.width, height: geo.size.height)
                        .clipped()
                } else {
                    TrackMiniCanvas(coords: coords)
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .strokeBorder(Color.primary.opacity(0.08), lineWidth: 1)
            )
            .task(id: "\(cacheKey)_\(Int(geo.size.width))x\(Int(geo.size.height))") {
                await loadSnapshot(size: geo.size)
            }
        }
    }

    private func loadSnapshot(size: CGSize) async {
        guard coords.count >= 2, size.width >= 40, size.height >= 40 else { return }
        if let cached = TrackSnapshotCache.shared.object(forKey: cacheKey as NSString) {
            snapshotImage = cached
            return
        }

        let displayCoords = coords.map {
            CoordTransform.displayCoordinate(lat: $0.lat, lon: $0.lon, mode: gcjMode)
        }
        guard var minLat = displayCoords.first?.latitude,
              var maxLat = displayCoords.first?.latitude,
              var minLon = displayCoords.first?.longitude,
              var maxLon = displayCoords.first?.longitude else { return }
        for c in displayCoords {
            minLat = min(minLat, c.latitude)
            maxLat = max(maxLat, c.latitude)
            minLon = min(minLon, c.longitude)
            maxLon = max(maxLon, c.longitude)
        }

        let center = CLLocationCoordinate2D(latitude: (minLat + maxLat) * 0.5, longitude: (minLon + maxLon) * 0.5)
        let span = MKCoordinateSpan(
            latitudeDelta: max(0.004, (maxLat - minLat) * 1.48),
            longitudeDelta: max(0.004, (maxLon - minLon) * 1.48)
        )

        let opts = MKMapSnapshotter.Options()
        opts.region = MKCoordinateRegion(center: center, span: span)
        opts.size = size
        opts.scale = UIScreen.main.scale
        opts.showsBuildings = false
        switch styleChoice {
        case .standard:
            opts.preferredConfiguration = MKStandardMapConfiguration(elevationStyle: .flat)
        case .hybrid:
            opts.preferredConfiguration = MKHybridMapConfiguration(elevationStyle: .flat)
        case .imagery:
            opts.preferredConfiguration = MKImageryMapConfiguration(elevationStyle: .flat)
        }
        opts.traitCollection = UITraitCollection(userInterfaceStyle: colorScheme == .dark ? .dark : .light)

        let snapshotter = MKMapSnapshotter(options: opts)
        guard let snap = try? await snapshotter.start() else { return }

        let rendered = UIGraphicsImageRenderer(size: size).image { ctx in
            snap.image.draw(at: .zero)
            let cg = ctx.cgContext

            // Soft white/dark outer halo for legibility on any map style
            let path = UIBezierPath()
            for (idx, c) in displayCoords.enumerated() {
                let pt = snap.point(for: c)
                if idx == 0 { path.move(to: pt) } else { path.addLine(to: pt) }
            }
            path.lineCapStyle = .round
            path.lineJoinStyle = .round

            cg.saveGState()
            UIColor.white.withAlphaComponent(0.75).setStroke()
            path.lineWidth = 5.0
            path.stroke()
            UIColor(TVTheme.sky).setStroke()
            path.lineWidth = 3.0
            path.stroke()
            cg.restoreGState()

            // Start (emerald) & End (rose) dots
            if let first = displayCoords.first {
                let p = snap.point(for: first)
                let r = CGRect(x: p.x - 4.5, y: p.y - 4.5, width: 9, height: 9)
                UIColor.white.setFill()
                UIBezierPath(ovalIn: r.insetBy(dx: -1.5, dy: -1.5)).fill()
                UIColor(TVTheme.emerald).setFill()
                UIBezierPath(ovalIn: r).fill()
            }
            if let last = displayCoords.last {
                let p = snap.point(for: last)
                let r = CGRect(x: p.x - 4.5, y: p.y - 4.5, width: 9, height: 9)
                UIColor.white.setFill()
                UIBezierPath(ovalIn: r.insetBy(dx: -1.5, dy: -1.5)).fill()
                UIColor(TVTheme.rose).setFill()
                UIBezierPath(ovalIn: r).fill()
            }
        }

        TrackSnapshotCache.shared.setObject(rendered, forKey: cacheKey as NSString)
        snapshotImage = rendered
    }
}
