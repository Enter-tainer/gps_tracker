import CoreLocation
import MapKit
import SwiftUI

enum ExploreMode: String, CaseIterable, Identifiable {
    case fog = "迷雾"
    case regions = "足迹"
    case tracks = "轨迹"

    var id: String { rawValue }

    var icon: String {
        switch self {
        case .fog: "cloud.fog.fill"
        case .regions: "globe.asia.australia.fill"
        case .tracks: "point.topleft.down.curvedto.point.bottomright.up.fill"
        }
    }
}

enum FogLodPreference: String, CaseIterable, Identifiable {
    case hybrid
    case fine

    var id: String { rawValue }

    var label: String {
        switch self {
        case .hybrid: "智能混合"
        case .fine: "全程精细"
        }
    }
}

enum DrawerDetent: CaseIterable {
    case mini
    case medium
    case expanded
}

struct ActiveExploreTrack: Equatable, Identifiable {
    let id: String
    let title: String
    let date: String
    let distanceM: Double
    let elevGainM: Double
    let minLat: Double
    let maxLat: Double
    let minLon: Double
    let maxLon: Double
    let isLocalOffline: Bool
    let localRecord: StoredTrackRecord?
    let cloudTrack: CloudTrackMetadata?

    static func fromCloud(_ tr: CloudTrackMetadata) -> ActiveExploreTrack {
        ActiveExploreTrack(
            id: tr.id,
            title: tr.title,
            date: tr.date,
            distanceM: tr.distance_m,
            elevGainM: tr.elev_gain_m,
            minLat: tr.min_lat,
            maxLat: tr.max_lat,
            minLon: tr.min_lon,
            maxLon: tr.max_lon,
            isLocalOffline: false,
            localRecord: nil,
            cloudTrack: tr
        )
    }

    static func fromLocal(_ rec: StoredTrackRecord) -> ActiveExploreTrack {
        let coords = rec.previewCoords
        let minLat = coords.map(\.lat).min() ?? 31.23
        let maxLat = coords.map(\.lat).max() ?? 31.23
        let minLon = coords.map(\.lon).min() ?? 121.47
        let maxLon = coords.map(\.lon).max() ?? 121.47
        let dateStr: String = {
            if let ts = rec.stats.startTimestamp, ts > 0 {
                let fmt = DateFormatter()
                fmt.dateFormat = "yyyy-MM-dd"
                return fmt.string(from: Date(timeIntervalSince1970: TimeInterval(ts)))
            }
            return rec.downloadedAt.formatted(date: .numeric, time: .omitted)
        }()
        return ActiveExploreTrack(
            id: "local-\(rec.id.uuidString)",
            title: rec.displayTitle,
            date: dateStr,
            distanceM: rec.stats.distanceMeters,
            elevGainM: rec.stats.elevationGainMeters,
            minLat: minLat,
            maxLat: maxLat,
            minLon: minLon,
            maxLon: maxLon,
            isLocalOffline: true,
            localRecord: rec,
            cloudTrack: nil
        )
    }
}

struct ExploreMapView: View {
    @EnvironmentObject var ble: BleManager
    @EnvironmentObject var trackStore: LocalTrackStore
    @EnvironmentObject var cloudAuth: CloudAuthManager
    @EnvironmentObject var cloudSync: CloudSyncStore

    @Binding var showDevicePicker: Bool
    @Binding var pendingLocalReplay: StoredTrackRecord?
    var onNavigateToCloudLogin: () -> Void

    @AppStorage("traceveil.map.gcjMode") var gcjModeRaw: String = GcjCorrectionMode.auto.rawValue
    @AppStorage("traceveil.map.style") var styleRaw: String = AppleMapStyleChoice.standard.rawValue
    @AppStorage("traceveil.fog.style") var fogStyleRaw: Int = .init(FogRenderStyle.dark.rawValue)
    @AppStorage("traceveil.fog.lodPref") var fogLodPrefRaw: String = FogLodPreference.hybrid.rawValue
    @AppStorage("traceveil.fog.opacity") var fogOpacityVal: Double = 215

    @State var mode: ExploreMode = .fog
    @State var detent: DrawerDetent = .mini
    @State var showFogPopover = false
    @State var showConfirmRebuild = false
    @State var rebuildMessage: String?
    @State var rebuildIsError = false
    @State var searchText = ""
    @State var currentMapZoom: Double = 5.0

    // Selected track & unified timeline playback (cloud or local offline)
    @State var selectedTrack: ActiveExploreTrack?
    @State var selectedTrackPoints: [GpsPoint]?
    @State var isLoadingTrackPoints = false
    @State var playbackIndex: Int = 0
    @State var isPlaying = false
    @State var isScrubbingPlayback = false
    @State var playbackSpeed: Int = 8
    @State var playbackTask: Task<Void, Never>?

    // Hierarchical regions drill-down & map highlight
    @State var regionParentStack: [CloudVisitedRegion] = []
    @State var selectedRegionRid: UInt32 = 0

    // Spatial query (point+radius & bbox)
    @State var spatialQueryPinWgs: (lat: Double, lon: Double)?
    @State var spatialQueryShape: SpatialQueryShape?
    @State var spatialPanelOpen = false
    @State var spatialTool: SpatialQueryTool = .point
    @State var spatialRadiusMeters: Int = 200
    @State var isDrawingBbox = false
    @State var spatialQueryMatches: [SpatialQueryMatch] = []
    @State var isQueryingSpatial = false
    @State var spatialQueryError: String?
    @State var spatialQueryTask: Task<Void, Never>?

    // Camera command
    @State var cameraRequest: MapCameraRequest?
    @State var didInitialAutoFit = false

    var gcjMode: GcjCorrectionMode {
        get { GcjCorrectionMode(rawValue: gcjModeRaw) ?? .auto }
        nonmutating set { gcjModeRaw = newValue.rawValue }
    }

    var mapStyleChoice: AppleMapStyleChoice {
        get { AppleMapStyleChoice(rawValue: styleRaw) ?? .standard }
        nonmutating set { styleRaw = newValue.rawValue }
    }

    var fogStyle: FogRenderStyle {
        get { FogRenderStyle(rawValue: UInt32(max(0, fogStyleRaw))) ?? .dark }
        nonmutating set { fogStyleRaw = Int(newValue.rawValue) }
    }

    var fogLodPref: FogLodPreference {
        get { FogLodPreference(rawValue: fogLodPrefRaw) ?? .hybrid }
        nonmutating set { fogLodPrefRaw = newValue.rawValue }
    }

    var activeOverlayStrategy: MapOverlayStrategy {
        switch mode {
        case .fog:
            fogLodPref == .hybrid ? .hybrid : .fineOnly
        case .regions:
            .regionsOnly
        case .tracks:
            .none
        }
    }

    var activeLodBadgeText: String? {
        switch activeOverlayStrategy {
        case .none:
            return nil
        case .fineOnly:
            return "精细街道迷雾"
        case .hybrid:
            if currentMapZoom >= 10.5 { return "精细街道迷雾" }
            if currentMapZoom < 3.5 { return "国家足迹" }
            if currentMapZoom < 5.5 { return "省级足迹" }
            if currentMapZoom < 7.5 { return "城市足迹" }
            return "区县足迹"
        case .regionsOnly:
            if currentMapZoom < 3.5 { return "国家足迹" }
            if currentMapZoom < 5.5 { return "省级足迹" }
            if currentMapZoom < 7.5 { return "城市足迹" }
            return "区县足迹"
        }
    }

    var liveCoord: (lat: Double, lon: Double)? {
        if let info = ble.sysInfo, info.locationValid {
            return (info.latitude, info.longitude)
        }
        if let last = ble.lastLiveTrailCoord {
            return (last.lat, last.lon)
        }
        return nil
    }

    var playbackPoint: GpsPoint? {
        guard let pts = selectedTrackPoints, !pts.isEmpty else { return nil }
        return pts[min(max(0, playbackIndex), pts.count - 1)]
    }

    var filteredTracks: [CloudTrackMetadata] {
        let q = searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return cloudSync.tracks }
        return cloudSync.tracks.filter {
            $0.title.lowercased().contains(q)
                || $0.date.lowercased().contains(q)
                || $0.id.lowercased().contains(q)
        }
    }

    var currentLevelRegions: [CloudVisitedRegion] {
        let all = cloudSync.visitedRegions
        let targetParentId = regionParentStack.last?.rid
        let list: [CloudVisitedRegion]
        if let pid = targetParentId {
            list = all.filter { $0.parentRid == pid }
        } else {
            let roots = all.filter { $0.level == 0 || $0.parentRid == nil }
            list = roots.isEmpty ? all : roots
        }
        let q = searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let filtered = q.isEmpty ? list : list.filter {
            $0.nameZh.lowercased().contains(q) || $0.nameEn.lowercased().contains(q)
        }
        return filtered.sorted { a, b in
            if a.heat != b.heat { return a.heat > b.heat }
            return a.exploredAreaKm2 > b.exploredAreaKm2
        }
    }

    var body: some View {
        GeometryReader { geo in
            ZStack {
                // Full-screen Apple MapKit + unified Rust Fog & Administrative Regions overlay
                FogMapViewRepresentable(
                    overlayStrategy: activeOverlayStrategy,
                    fogHandle: cloudSync.fogHandle,
                    fogRevision: cloudSync.fogRevision,
                    regionHandle: cloudSync.regionHandle,
                    regionRevision: cloudSync.regionRevision,
                    selectedRegionRid: mode == .regions ? selectedRegionRid : 0,
                    mvtSyncCache: { [cloudSync] z, x, y in
                        cloudSync.cachedRegionMvtTileSync(z: z, x: x, y: y)
                    },
                    mvtFetcher: { [cloudSync] z, x, y in
                        await cloudSync.fetchRegionMvtTile(z: z, x: x, y: y)
                    },
                    fogStyle: fogStyle,
                    fogOpacity: UInt8(min(250, max(40, Int(fogOpacityVal)))),
                    mapStyleChoice: mapStyleChoice,
                    gcjMode: gcjMode,
                    showAllTrackOverviews: mode == .tracks,
                    cloudTracks: cloudSync.tracks,
                    selectedTrackId: selectedTrack?.id,
                    selectedTrackFullPoints: selectedTrackPoints,
                    playbackPoint: playbackPoint,
                    liveCoordinate: liveCoord,
                    liveEpeMeters: ble.skyModel.lastEpe?.epe2dM,
                    liveTrailSegments: ble.liveTrailSegments,
                    spatialQueryPinWgs: spatialQueryPinWgs,
                    spatialQueryShape: spatialQueryShape,
                    isDrawingBbox: isDrawingBbox,
                    cameraRequest: cameraRequest,
                    onZoomChanged: { z in
                        if abs(z - currentMapZoom) >= 0.25 {
                            currentMapZoom = z
                        }
                    },
                    onLongPressWgs: { lat, lon in
                        runSpatialQuery(wgsLat: lat, wgsLon: lon)
                    },
                    onBboxDrawnWgs: { minLat, minLon, maxLat, maxLon in
                        runSpatialBboxQuery(minLat: minLat, minLon: minLon, maxLat: maxLat, maxLon: maxLon)
                    }
                )
                .ignoresSafeArea()

                // Top floating HUD + right map toolbar
                VStack(spacing: 10) {
                    topOverlayBar
                        .padding(.horizontal, 14)
                        .padding(.top, 8)

                    HStack(alignment: .top) {
                        VStack(alignment: .leading, spacing: 8) {
                            if let lodText = activeLodBadgeText {
                                HStack(spacing: 5) {
                                    Circle()
                                        .fill(lodText.contains("精细") ? TVTheme.sky : TVTheme.emerald)
                                        .frame(width: 6, height: 6)
                                    Text(lodText)
                                        .font(.caption2.weight(.semibold))
                                }
                                .padding(.horizontal, 10)
                                .padding(.vertical, 5)
                                .background(.ultraThinMaterial, in: Capsule())
                                .shadow(color: .black.opacity(0.1), radius: 6, y: 2)
                            }
                            if spatialPanelOpen || spatialQueryShape != nil || spatialQueryPinWgs != nil {
                                spatialQueryBanner
                                    .transition(.move(edge: .top).combined(with: .opacity))
                            }
                        }
                        Spacer()
                        rightFloatingControls
                    }
                    .padding(.horizontal, 14)

                    Spacer()
                }

                // Bottom 3-detent non-blocking drawer
                VStack {
                    Spacer()
                    bottomDrawer(totalHeight: geo.size.height)
                }
            }
        }
        .onAppear {
            if let pending = pendingLocalReplay {
                pendingLocalReplay = nil
                selectLocalTrack(pending)
            } else if !didInitialAutoFit {
                autoFitInitialCamera()
            }
        }
        .onChange(of: pendingLocalReplay) { _, newRec in
            if let rec = newRec {
                pendingLocalReplay = nil
                selectLocalTrack(rec)
            }
        }
        .onChange(of: cloudSync.tracks.count) { _, newCount in
            if !didInitialAutoFit, newCount > 0 {
                autoFitInitialCamera()
            }
        }
        .onDisappear {
            stopPlayback()
        }
        .alert("全量重刷全局迷雾？", isPresented: $showConfirmRebuild) {
            Button("取消", role: .cancel) {}
            Button("开始重刷") {
                rebuildMessage = nil
                rebuildIsError = false
                Task {
                    do {
                        let st = try await cloudSync.rebuildGlobalFog()
                        rebuildIsError = false
                        rebuildMessage = String(format: "全局迷雾重刷完成：%d 瓦片 · %.2f km²", st.tileCount, st.exploredAreaKm2)
                    } catch {
                        rebuildIsError = true
                        rebuildMessage = error.localizedDescription
                    }
                }
            }
        } message: {
            Text("将拉取云端全部 GPSL0 轨迹，在本机通过 Rust 重新光栅化迷雾与行政区划热力并写回云端。轨迹较多时可能需要数十秒。")
        }
    }
}

// MARK: - Isolated 120Hz GPU-Translated 3-Detent Drawer (Zero Relayout / Zero Release Jump)

struct ExploreDrawerShell<Header: View, PinnedControls: View, ExpandedBody: View>: View {
    @Binding var detent: DrawerDetent
    let miniHeight: CGFloat
    let mediumHeight: CGFloat
    let expandedHeight: CGFloat
    let maxHeight: CGFloat
    @ViewBuilder let header: () -> Header
    @ViewBuilder let pinnedControls: () -> PinnedControls
    @ViewBuilder let expandedBody: () -> ExpandedBody

    /// Non-nil only while finger is actively dragging; cleared atomically inside the snap spring.
    @State private var activeDragOffset: CGFloat?

    private var sheetHeight: CGFloat {
        min(maxHeight, expandedHeight)
    }

    private func targetOffset(for d: DrawerDetent) -> CGFloat {
        switch d {
        case .mini: max(0, sheetHeight - miniHeight)
        case .medium: max(0, sheetHeight - mediumHeight)
        case .expanded: 0
        }
    }

    private func rubberBand(_ value: CGFloat, min minVal: CGFloat, max maxVal: CGFloat) -> CGFloat {
        if value < minVal {
            return minVal + (value - minVal) * 0.22
        }
        if value > maxVal {
            return maxVal + (value - maxVal) * 0.22
        }
        return value
    }

    var body: some View {
        let maxOff = targetOffset(for: .mini)
        let currentOffset = activeDragOffset ?? targetOffset(for: detent)
        let visibleHeight = max(miniHeight * 0.85, min(sheetHeight + 24, sheetHeight - currentOffset))
        // Smoothly fade in expanded list as drawer rises above mini detent (never unmounts mid-drag)
        let expandProgress: Double = {
            guard maxOff > 1 else { return 1 }
            let lifted = maxOff - currentOffset
            return Double(min(1, max(0, (lifted - 12) / 56)))
        }()

        ZStack(alignment: .bottom) {
            VStack(spacing: 0) {
                // Drag Handle + Header
                VStack(spacing: 0) {
                    Capsule()
                        .fill(Color.secondary.opacity(0.38))
                        .frame(width: 38, height: 4.5)
                        .padding(.top, 9)
                        .padding(.bottom, 5)

                    header()
                }
                .frame(maxWidth: .infinity)
                .contentShape(Rectangle())
                .onTapGesture {
                    withAnimation(.spring(response: 0.34, dampingFraction: 0.86)) {
                        detent = detent == .mini ? .medium : (detent == .medium ? .expanded : .mini)
                    }
                }
                .highPriorityGesture(
                    DragGesture(minimumDistance: 4, coordinateSpace: .global)
                        .onChanged { val in
                            let raw = targetOffset(for: detent) + val.translation.height
                            activeDragOffset = rubberBand(raw, min: 0, max: maxOff)
                        }
                        .onEnded { val in
                            let baseOff = targetOffset(for: detent)
                            let projected = baseOff + val.predictedEndTranslation.height
                            let targets: [(DrawerDetent, CGFloat)] = [
                                (.expanded, targetOffset(for: .expanded)),
                                (.medium, targetOffset(for: .medium)),
                                (.mini, targetOffset(for: .mini))
                            ]
                            let nearest = targets.min { abs($0.1 - projected) < abs($1.1 - projected) }?.0 ?? .mini
                            withAnimation(.spring(response: 0.34, dampingFraction: 0.86)) {
                                detent = nearest
                                activeDragOffset = nil
                            }
                        }
                )

                // Always-visible interactive controls (e.g. playback scrubber) stay outside
                // the drawer header's highPriorityGesture(DragGesture) so horizontal Slider
                // scrubbing and button taps are never intercepted by drawer dragging.
                pinnedControls()

                expandedBody()
                    .opacity(expandProgress)
                    .allowsHitTesting(expandProgress > 0.5)

                Spacer(minLength: 0)
            }
            .frame(maxWidth: .infinity)
            .frame(height: sheetHeight, alignment: .top)
            .background(.regularMaterial)
            .offset(y: currentOffset)
            .mask(alignment: .bottom) {
                RoundedRectangle(cornerRadius: 22, style: .continuous)
                    .frame(height: visibleHeight)
            }
            .shadow(color: .black.opacity(0.15), radius: 14, y: 2)
        }
        .frame(height: sheetHeight, alignment: .bottom)
        .padding(.horizontal, 10)
        .padding(.bottom, 2)
    }
}
