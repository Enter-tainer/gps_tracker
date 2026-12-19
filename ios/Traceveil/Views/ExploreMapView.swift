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
        case .fog: return "cloud.fog.fill"
        case .regions: return "globe.asia.australia.fill"
        case .tracks: return "point.topleft.down.curvedto.point.bottomright.up.fill"
        }
    }
}

enum FogLodPreference: String, CaseIterable, Identifiable {
    case hybrid = "hybrid"
    case fine = "fine"

    var id: String { rawValue }

    var label: String {
        switch self {
        case .hybrid: return "智能混合"
        case .fine: return "全程精细"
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
    @EnvironmentObject private var ble: BleManager
    @EnvironmentObject private var trackStore: LocalTrackStore
    @EnvironmentObject private var cloudAuth: CloudAuthManager
    @EnvironmentObject private var cloudSync: CloudSyncStore

    @Binding var showDevicePicker: Bool
    @Binding var pendingLocalReplay: StoredTrackRecord?
    var onNavigateToCloudLogin: () -> Void

    @AppStorage("traceveil.map.gcjMode") private var gcjModeRaw: String = GcjCorrectionMode.auto.rawValue
    @AppStorage("traceveil.map.style") private var styleRaw: String = AppleMapStyleChoice.standard.rawValue
    @AppStorage("traceveil.fog.style") private var fogStyleRaw: Int = Int(FogRenderStyle.dark.rawValue)
    @AppStorage("traceveil.fog.lodPref") private var fogLodPrefRaw: String = FogLodPreference.hybrid.rawValue
    @AppStorage("traceveil.fog.opacity") private var fogOpacityVal: Double = 215

    @State private var mode: ExploreMode = .fog
    @State private var detent: DrawerDetent = .mini
    @State private var showFogPopover = false
    @State private var searchText = ""
    @State private var currentMapZoom: Double = 5.0

    // Selected track & unified timeline playback (cloud or local offline)
    @State private var selectedTrack: ActiveExploreTrack?
    @State private var selectedTrackPoints: [GpsPoint]?
    @State private var isLoadingTrackPoints = false
    @State private var playbackIndex: Int = 0
    @State private var isPlaying = false
    @State private var isScrubbingPlayback = false
    @State private var playbackSpeed: Int = 8
    @State private var playbackTask: Task<Void, Never>?

    // Hierarchical regions drill-down & map highlight
    @State private var regionParentStack: [CloudVisitedRegion] = []
    @State private var selectedRegionRid: UInt32 = 0

    // Long-press spatial query
    @State private var spatialQueryPinWgs: (lat: Double, lon: Double)?
    @State private var spatialQueryMatches: [SpatialQueryMatch] = []
    @State private var isQueryingSpatial = false
    @State private var spatialQueryError: String?

    // Camera command
    @State private var cameraRequest: MapCameraRequest?
    @State private var didInitialAutoFit = false

    private var gcjMode: GcjCorrectionMode {
        get { GcjCorrectionMode(rawValue: gcjModeRaw) ?? .auto }
        nonmutating set { gcjModeRaw = newValue.rawValue }
    }

    private var mapStyleChoice: AppleMapStyleChoice {
        get { AppleMapStyleChoice(rawValue: styleRaw) ?? .standard }
        nonmutating set { styleRaw = newValue.rawValue }
    }

    private var fogStyle: FogRenderStyle {
        get { FogRenderStyle(rawValue: UInt32(max(0, fogStyleRaw))) ?? .dark }
        nonmutating set { fogStyleRaw = Int(newValue.rawValue) }
    }

    private var fogLodPref: FogLodPreference {
        get { FogLodPreference(rawValue: fogLodPrefRaw) ?? .hybrid }
        nonmutating set { fogLodPrefRaw = newValue.rawValue }
    }

    private var activeOverlayStrategy: MapOverlayStrategy {
        switch mode {
        case .fog:
            return fogLodPref == .hybrid ? .hybrid : .fineOnly
        case .regions:
            return .regionsOnly
        case .tracks:
            return .none
        }
    }

    private var activeLodBadgeText: String? {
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

    private var liveCoord: (lat: Double, lon: Double)? {
        if let info = ble.sysInfo, info.locationValid {
            return (info.latitude, info.longitude)
        }
        if let last = ble.lastLiveTrailCoord {
            return (last.lat, last.lon)
        }
        return nil
    }

    private var playbackPoint: GpsPoint? {
        guard let pts = selectedTrackPoints, !pts.isEmpty else { return nil }
        return pts[min(max(0, playbackIndex), pts.count - 1)]
    }

    private var filteredTracks: [CloudTrackMetadata] {
        let q = searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return cloudSync.tracks }
        return cloudSync.tracks.filter {
            $0.title.lowercased().contains(q)
                || $0.date.lowercased().contains(q)
                || $0.id.lowercased().contains(q)
        }
    }

    private var currentLevelRegions: [CloudVisitedRegion] {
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
                    cameraRequest: cameraRequest,
                    onZoomChanged: { z in
                        if abs(z - currentMapZoom) >= 0.25 {
                            currentMapZoom = z
                        }
                    },
                    onLongPressWgs: { lat, lon in
                        runSpatialQuery(wgsLat: lat, wgsLon: lon)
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
                            if spatialQueryPinWgs != nil {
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
            if !didInitialAutoFit && newCount > 0 {
                autoFitInitialCamera()
            }
        }
        .onDisappear {
            stopPlayback()
        }
    }

    // MARK: - Top Floating Overlay Bar

    private var topOverlayBar: some View {
        HStack(spacing: 8) {
            // Mode capsule
            HStack(spacing: 2) {
                ForEach(ExploreMode.allCases) { m in
                    Button {
                        TVTheme.hapticLight()
                        withAnimation(.spring(response: 0.28, dampingFraction: 0.82)) {
                            mode = m
                            if m == .regions && detent == .mini {
                                detent = .medium
                            }
                        }
                    } label: {
                        HStack(spacing: 4) {
                            Image(systemName: m.icon)
                                .font(.caption2.weight(.semibold))
                            Text(m.rawValue)
                                .font(.caption.weight(.semibold))
                        }
                        .padding(.horizontal, 11)
                        .padding(.vertical, 7)
                        .background(
                            Capsule().fill(mode == m ? TVTheme.sky : Color.clear)
                        )
                        .foregroundStyle(mode == m ? Color.white : Color.primary)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(3)
            .background(.ultraThinMaterial, in: Capsule())
            .shadow(color: .black.opacity(0.12), radius: 8, y: 3)

            Spacer()

            // Compact BLE connection pill
            Button {
                TVTheme.hapticLight()
                showDevicePicker = true
            } label: {
                HStack(spacing: 5) {
                    Circle()
                        .fill(ble.phase.isConnected ? TVTheme.emerald : (ble.phase == .disconnected ? Color.secondary : TVTheme.amber))
                        .frame(width: 7, height: 7)
                    Image(systemName: "antenna.radiowaves.left.and.right")
                        .font(.caption.weight(.semibold))
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 9)
                .background(.ultraThinMaterial, in: Capsule())
                .shadow(color: .black.opacity(0.12), radius: 8, y: 3)
            }
            .buttonStyle(.plain)

            // Cloud refresh button
            if cloudAuth.isSignedIn {
                Button {
                    TVTheme.hapticLight()
                    Task { await cloudSync.refreshFromCloud(trackStore: trackStore) }
                } label: {
                    Group {
                        if cloudSync.isRefreshing {
                            ProgressView().controlSize(.small)
                        } else {
                            Image(systemName: "arrow.triangle.2.circlepath")
                                .font(.caption.weight(.semibold))
                        }
                    }
                    .frame(width: 34, height: 34)
                    .background(.ultraThinMaterial, in: Circle())
                    .shadow(color: .black.opacity(0.12), radius: 8, y: 3)
                }
                .buttonStyle(.plain)
                .disabled(cloudSync.isRefreshing)
            }
        }
    }

    // MARK: - Right Floating Map Controls

    private var rightFloatingControls: some View {
        VStack(spacing: 8) {
            // Map Style Menu
            Menu {
                ForEach(AppleMapStyleChoice.allCases) { st in
                    Button {
                        mapStyleChoice = st
                    } label: {
                        if mapStyleChoice == st {
                            Label(st.label, systemImage: "checkmark")
                        } else {
                            Text(st.label)
                        }
                    }
                }
            } label: {
                mapControlIcon("map.fill")
            }

            // Fog & Coordinate Correction Popover
            Button {
                TVTheme.hapticLight()
                showFogPopover.toggle()
            } label: {
                mapControlIcon("slider.horizontal.3", active: activeOverlayStrategy != .none)
            }
            .popover(isPresented: $showFogPopover, arrowEdge: .trailing) {
                fogSettingsPopover
                    .presentationCompactAdaptation(.popover)
            }

            // Fit all tracks
            if !cloudSync.tracks.isEmpty {
                Button {
                    TVTheme.hapticLight()
                    fitAllTracks()
                } label: {
                    mapControlIcon("arrow.up.left.and.arrow.down.right")
                }
            }

            // Center on live BLE tracker
            if let live = liveCoord {
                Button {
                    TVTheme.hapticLight()
                    cameraRequest = .centered(lat: live.lat, lon: live.lon, gcjMode: gcjMode, span: 0.008)
                } label: {
                    mapControlIcon("location.fill", active: true)
                }
            }
        }
    }

    private func mapControlIcon(_ systemName: String, active: Bool = false) -> some View {
        Image(systemName: systemName)
            .font(.system(size: 14, weight: .semibold))
            .foregroundStyle(active ? TVTheme.sky : .primary)
            .frame(width: 38, height: 38)
            .background(.ultraThinMaterial, in: Circle())
            .shadow(color: .black.opacity(0.14), radius: 6, y: 2)
    }

    private var fogSettingsPopover: some View {
        VStack(alignment: .leading, spacing: 12) {
            VStack(alignment: .leading, spacing: 6) {
                Text("迷雾分级模式")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)
                Picker("迷雾分级模式", selection: Binding(
                    get: { fogLodPref },
                    set: { fogLodPref = $0 }
                )) {
                    ForEach(FogLodPreference.allCases) { p in
                        Text(p.label).tag(p)
                    }
                }
                .pickerStyle(.segmented)
                Text(fogLodPref == .hybrid ? "远看行政区划点亮，拉近自动切精细街道迷雾" : "全缩放级别仅显示 Z15/Z21 精细街道迷雾")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("精细迷雾主题")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)
                Picker("迷雾主题", selection: Binding(
                    get: { fogStyle },
                    set: { fogStyle = $0 }
                )) {
                    ForEach(FogRenderStyle.allCases) { s in
                        Text(s.label).tag(s)
                    }
                }
                .pickerStyle(.segmented)
            }

            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Text("迷雾 / 暗幕浓度")
                        .font(.caption.weight(.medium))
                        .foregroundStyle(.secondary)
                    Spacer()
                    Text("\(Int((fogOpacityVal / 255.0) * 100))%")
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
                Slider(value: $fogOpacityVal, in: 80...245, step: 5)
                    .tint(TVTheme.sky)
            }

            Divider()

            VStack(alignment: .leading, spacing: 6) {
                Text("坐标纠偏（仅影响显示）")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)
                Picker("坐标纠偏", selection: Binding(
                    get: { gcjMode },
                    set: { gcjMode = $0 }
                )) {
                    ForEach(GcjCorrectionMode.allCases) { m in
                        Text(m.shortLabel).tag(m)
                    }
                }
                .pickerStyle(.segmented)
            }
        }
        .padding(16)
        .frame(width: 272)
    }

    // MARK: - Long-Press Spatial Query Banner

    private var spatialQueryBanner: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Label("何时来过这里", systemImage: "magnifyingglass.circle.fill")
                    .font(.caption.weight(.bold))
                    .foregroundStyle(TVTheme.indigo)
                Spacer()
                Button {
                    withAnimation {
                        spatialQueryPinWgs = nil
                        spatialQueryMatches = []
                        spatialQueryError = nil
                    }
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
            }

            if isQueryingSpatial {
                HStack(spacing: 6) {
                    ProgressView().controlSize(.mini)
                    Text("正在查询经过此处的历史轨迹…")
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                }
            } else if let err = spatialQueryError {
                Text(err)
                    .font(.caption2)
                    .foregroundStyle(TVTheme.rose)
            } else if spatialQueryMatches.isEmpty {
                Text("附近暂无已入库的历史轨迹记录")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            } else {
                Text("找到 \(spatialQueryMatches.count) 条经过轨迹：")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                ForEach(spatialQueryMatches.prefix(4)) { m in
                    let tr = cloudSync.tracks.first { $0.id == m.trackId }
                    Button {
                        if let tr {
                            selectCloudTrack(tr)
                        }
                    } label: {
                        HStack(spacing: 6) {
                            Text(tr?.date ?? m.trackId)
                                .font(.caption2.weight(.semibold).monospacedDigit())
                            Text(tr?.title ?? "")
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                            Spacer()
                            Text("\(m.matchedPoints) 点")
                                .font(.caption2.monospacedDigit())
                                .foregroundStyle(TVTheme.sky)
                        }
                        .padding(.vertical, 3)
                    }
                    .buttonStyle(.plain)
                }
            }
        }
        .padding(12)
        .frame(maxWidth: 260, alignment: .leading)
        .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .shadow(color: .black.opacity(0.15), radius: 10, y: 4)
    }

    // MARK: - 3-Detent Draggable Bottom Drawer

    private func bottomDrawer(totalHeight: CGFloat) -> some View {
        let hasCloudStats = cloudAuth.isSignedIn || !cloudSync.tracks.isEmpty
        let miniH: CGFloat = selectedTrack != nil ? (hasCloudStats ? 184 : 132) : 78
        let mediumH: CGFloat = max(290, min(380, totalHeight * 0.44))
        let expandedH: CGFloat = max(440, totalHeight * 0.78)

        return ExploreDrawerShell(
            detent: $detent,
            miniHeight: miniH,
            mediumHeight: mediumH,
            expandedHeight: expandedH,
            maxHeight: totalHeight * 0.84
        ) {
            if !hasCloudStats && selectedTrack == nil {
                unsignedHeroPrompt
                    .padding(.horizontal, 16)
                    .padding(.vertical, 10)
            } else if hasCloudStats {
                drawerHeaderStats
                    .padding(.horizontal, 16)
                    .padding(.top, 4)
                    .padding(.bottom, 8)
            }
        } pinnedControls: {
            if let sel = selectedTrack {
                selectedTrackPlaybackBar(sel)
                    .padding(.horizontal, 14)
                    .padding(.bottom, 8)
            }
        } expandedBody: {
            if hasCloudStats {
                Divider()
                drawerExpandedContent
            }
        }
    }

    private var unsignedHeroPrompt: some View {
        HStack(spacing: 12) {
            Image(systemName: "cloud.fog.fill")
                .font(.title2)
                .foregroundStyle(TVTheme.sky)
                .frame(width: 40, height: 40)
                .background(TVTheme.sky.opacity(0.14), in: RoundedRectangle(cornerRadius: 12))
            VStack(alignment: .leading, spacing: 2) {
                Text("登录云端同步探索迷雾")
                    .font(.subheadline.weight(.semibold))
                Text("支持 Cloudflare Access OAuth，离线缓存随时查看")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer()
            Button("去登录") {
                TVTheme.hapticLight()
                onNavigateToCloudLogin()
            }
            .buttonStyle(.borderedProminent)
            .buttonBorderShape(.capsule)
            .tint(TVTheme.sky)
            .controlSize(.small)
        }
    }

    private var drawerHeaderStats: some View {
        let fogStats = cloudSync.fogHandle.stats
        let areaKm2 = fogStats.tileCount > 0 ? fogStats.exploredAreaKm2 : (cloudSync.stats?.exploredAreaKm2 ?? 0)
        let trackCount = cloudSync.tracks.count
        let leafRegions = cloudSync.visitedRegions.filter { $0.level == 3 }.count
        let regionDisplay = leafRegions > 0 ? leafRegions : cloudSync.visitedRegions.count

        return HStack(spacing: 0) {
            miniHeroStat(
                value: areaKm2 >= 100 ? String(format: "%.0f km²", areaKm2) : String(format: "%.1f km²", areaKm2),
                label: "已探索面积",
                color: TVTheme.sky
            )
            Divider().frame(height: 26)
            miniHeroStat(
                value: "\(trackCount)",
                label: "云端轨迹",
                color: TVTheme.emerald
            )
            Divider().frame(height: 26)
            miniHeroStat(
                value: "\(regionDisplay)",
                label: "点亮区域",
                color: TVTheme.amber
            )
        }
    }

    private func miniHeroStat(value: String, label: String, color: Color) -> some View {
        VStack(spacing: 2) {
            Text(value)
                .font(.headline.weight(.bold).monospacedDigit())
                .foregroundStyle(color)
                .lineLimit(1)
                .minimumScaleFactor(0.75)
            Text(label)
                .font(.caption2)
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity)
    }

    private func selectedTrackPlaybackBar(_ track: ActiveExploreTrack) -> some View {
        VStack(spacing: 6) {
            HStack(spacing: 8) {
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 6) {
                        Text(track.title)
                            .font(.caption.weight(.bold))
                            .lineLimit(1)
                        if track.isLocalOffline {
                            Text("本机预览")
                                .font(.system(size: 9, weight: .bold))
                                .padding(.horizontal, 5)
                                .padding(.vertical, 1.5)
                                .background(TVTheme.indigo.opacity(0.18), in: Capsule())
                                .foregroundStyle(TVTheme.indigo)
                        }
                    }
                    Text("\(track.date) · \(Formatters.distance(track.distanceM)) · 爬升 \(Int(track.elevGainM))m")
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                Spacer()
                if isLoadingTrackPoints {
                    ProgressView().controlSize(.mini)
                } else if let pts = selectedTrackPoints, pts.count >= 2 {
                    Button {
                        togglePlayback()
                    } label: {
                        Image(systemName: isPlaying ? "pause.fill" : "play.fill")
                            .font(.caption.weight(.bold))
                            .frame(width: 28, height: 28)
                            .background(TVTheme.sky, in: Circle())
                            .foregroundStyle(.white)
                    }
                    .buttonStyle(.plain)

                    Button {
                        playbackSpeed = playbackSpeed == 1 ? 8 : (playbackSpeed == 8 ? 32 : 1)
                    } label: {
                        Text("\(playbackSpeed)×")
                            .font(.caption2.weight(.bold).monospacedDigit())
                            .padding(.horizontal, 7)
                            .padding(.vertical, 4)
                            .background(Color.primary.opacity(0.08), in: Capsule())
                    }
                    .buttonStyle(.plain)
                }

                Button {
                    clearSelectedTrack()
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
            }

            if let pts = selectedTrackPoints, pts.count >= 2 {
                let idx = min(max(0, playbackIndex), pts.count - 1)
                let cur = pts[idx]
                let speedKmh: Double = {
                    guard idx > 0 else { return 0 }
                    let prev = pts[idx - 1]
                    let dt = Double(cur.timestamp > prev.timestamp ? (cur.timestamp - prev.timestamp) : 0)
                    guard dt > 0 else { return 0 }
                    let d = CLLocation(latitude: prev.latitude, longitude: prev.longitude)
                        .distance(from: CLLocation(latitude: cur.latitude, longitude: cur.longitude))
                    let v = (d / dt) * 3.6
                    return v <= 350 ? v : 0
                }()
                VStack(spacing: 4) {
                    Slider(
                        value: Binding(
                            get: { Double(playbackIndex) },
                            set: { playbackIndex = min(max(0, Int($0.rounded())), pts.count - 1) }
                        ),
                        in: 0...Double(pts.count - 1),
                        onEditingChanged: { editing in
                            isScrubbingPlayback = editing
                        }
                    )
                    .tint(.orange)

                    HStack(spacing: 12) {
                        Label(Date(timeIntervalSince1970: TimeInterval(cur.timestamp)).formatted(date: .omitted, time: .standard), systemImage: "clock")
                        Label(String(format: "%.1f km/h", speedKmh), systemImage: "speedometer")
                        Label(String(format: "%.0f m", cur.altitudeM), systemImage: "mountain.2")
                        Spacer()
                        Text("\(idx + 1)/\(pts.count)")
                            .foregroundStyle(.tertiary)
                    }
                    .font(.system(size: 10, weight: .medium).monospacedDigit())
                    .foregroundStyle(.secondary)
                }
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(Color.primary.opacity(0.05), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    // MARK: - Expanded Drawer Lists (Tracks / Regions)

    private var drawerExpandedContent: some View {
        VStack(spacing: 0) {
            // Search & Breadcrumb Bar
            HStack(spacing: 8) {
                HStack(spacing: 6) {
                    Image(systemName: "magnifyingglass")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    TextField(mode == .regions ? "搜索国家、省份、城市…" : "搜索日期或轨迹名称…", text: $searchText)
                        .font(.subheadline)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                    if !searchText.isEmpty {
                        Button { searchText = "" } label: {
                            Image(systemName: "xmark.circle.fill")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 7)
                .background(Color.primary.opacity(0.06), in: RoundedRectangle(cornerRadius: 10))
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 8)

            if mode == .regions {
                regionBrowserList
            } else {
                trackListContent
            }
        }
    }

    private var trackListContent: some View {
        ScrollView {
            LazyVStack(spacing: 8) {
                if filteredTracks.isEmpty {
                    Text(cloudSync.tracks.isEmpty ? "暂无云端轨迹，可在「同步」页上传" : "无匹配轨迹")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .padding(.top, 24)
                } else {
                    ForEach(filteredTracks) { tr in
                        let isSel = selectedTrack?.id == tr.id
                        Button {
                            TVTheme.hapticLight()
                            selectCloudTrack(tr)
                        } label: {
                            HStack(spacing: 10) {
                                VStack(alignment: .leading, spacing: 3) {
                                    HStack(spacing: 6) {
                                        Text(tr.title)
                                            .font(.subheadline.weight(.semibold))
                                            .foregroundStyle(.primary)
                                            .lineLimit(1)
                                        Text(tr.date)
                                            .font(.caption2.monospacedDigit())
                                            .foregroundStyle(.secondary)
                                    }
                                    HStack(spacing: 10) {
                                        Label(Formatters.distance(tr.distance_m), systemImage: "road.lanes")
                                        Label(Formatters.duration(UInt32(max(0, tr.duration_s))), systemImage: "clock")
                                        Label("↑\(Int(tr.elev_gain_m))m", systemImage: "mountain.2")
                                    }
                                    .font(.caption2.monospacedDigit())
                                    .foregroundStyle(.secondary)
                                }
                                Spacer()
                                Image(systemName: isSel ? "checkmark.circle.fill" : "chevron.right")
                                    .font(.caption.weight(.semibold))
                                    .foregroundStyle(isSel ? TVTheme.sky : Color.secondary.opacity(0.5))
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 9)
                            .background(
                                RoundedRectangle(cornerRadius: 12, style: .continuous)
                                    .fill(isSel ? TVTheme.sky.opacity(0.14) : Color.primary.opacity(0.04))
                            )
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
            .padding(.horizontal, 14)
            .padding(.bottom, 16)
        }
    }

    private var regionBrowserList: some View {
        VStack(spacing: 0) {
            if !regionParentStack.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        Button {
                            regionParentStack.removeAll()
                            selectedRegionRid = 0
                        } label: {
                            Text("全球")
                                .font(.caption.weight(.semibold))
                                .padding(.horizontal, 8)
                                .padding(.vertical, 4)
                                .background(Color.primary.opacity(0.08), in: Capsule())
                        }
                        .buttonStyle(.plain)

                        ForEach(Array(regionParentStack.enumerated()), id: \.element.id) { idx, reg in
                            Image(systemName: "chevron.right")
                                .font(.system(size: 9))
                                .foregroundStyle(.tertiary)
                            Button {
                                regionParentStack = Array(regionParentStack.prefix(idx + 1))
                                flyToRegion(reg)
                            } label: {
                                Text(reg.displayName)
                                    .font(.caption.weight(.semibold))
                                    .padding(.horizontal, 8)
                                    .padding(.vertical, 4)
                                    .background(
                                        (idx == regionParentStack.count - 1 ? TVTheme.sky.opacity(0.18) : Color.primary.opacity(0.08)),
                                        in: Capsule()
                                    )
                                    .foregroundStyle(idx == regionParentStack.count - 1 ? TVTheme.sky : .primary)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    .padding(.horizontal, 14)
                    .padding(.bottom, 6)
                }
            }

            ScrollView {
                LazyVStack(spacing: 8) {
                    if currentLevelRegions.isEmpty {
                        Text(cloudSync.visitedRegions.isEmpty ? "暂无足迹行政区划数据" : "该层级无子区域记录")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                            .padding(.top, 24)
                    } else {
                        ForEach(currentLevelRegions) { reg in
                            let hasChildren = cloudSync.visitedRegions.contains { $0.parentRid == reg.rid }
                            Button {
                                TVTheme.hapticLight()
                                selectedRegionRid = UInt32(max(0, reg.rid))
                                flyToRegion(reg)
                                if hasChildren {
                                    regionParentStack.append(reg)
                                }
                            } label: {
                                VStack(alignment: .leading, spacing: 6) {
                                    HStack {
                                        Text(reg.displayName)
                                            .font(.subheadline.weight(.semibold))
                                            .foregroundStyle(.primary)
                                        Text(reg.levelLabel)
                                            .font(.system(size: 10, weight: .medium))
                                            .padding(.horizontal, 6)
                                            .padding(.vertical, 2)
                                            .background(Color.primary.opacity(0.06), in: Capsule())
                                            .foregroundStyle(.secondary)
                                        Spacer()
                                        Text(String(format: "%.0f%%", min(100, max(0, reg.heat * 100))))
                                            .font(.caption.weight(.bold).monospacedDigit())
                                            .foregroundStyle(heatColor(reg.heat))
                                        if hasChildren {
                                            Image(systemName: "chevron.right")
                                                .font(.caption2)
                                                .foregroundStyle(.tertiary)
                                        }
                                    }

                                    GeometryReader { barGeo in
                                        ZStack(alignment: .leading) {
                                            Capsule().fill(Color.primary.opacity(0.08))
                                            Capsule()
                                                .fill(heatColor(reg.heat))
                                                .frame(width: max(6, barGeo.size.width * CGFloat(min(1, max(0, reg.heat)))))
                                        }
                                    }
                                    .frame(height: 5)

                                    HStack(spacing: 10) {
                                        Text(String(format: "探索 %.2f km²", reg.exploredAreaKm2))
                                        if reg.directChildCount > 0 {
                                            Text("子区 \(reg.litDirectChildren)/\(reg.directChildCount)")
                                        }
                                        Text("\(reg.trackCount) 条轨迹")
                                        Spacer()
                                    }
                                    .font(.caption2.monospacedDigit())
                                    .foregroundStyle(.secondary)
                                }
                                .padding(.horizontal, 12)
                                .padding(.vertical, 10)
                                .background(
                                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                                        .fill(Color.primary.opacity(0.04))
                                )
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
                .padding(.horizontal, 14)
                .padding(.bottom, 16)
            }
        }
    }

    private func heatColor(_ heat: Double) -> Color {
        if heat >= 0.75 { return TVTheme.emerald }
        if heat >= 0.45 { return TVTheme.sky }
        if heat >= 0.2 { return TVTheme.amber }
        return TVTheme.indigo
    }

    // MARK: - Actions & Playback

    private func autoFitInitialCamera() {
        if let first = cloudSync.tracks.first {
            didInitialAutoFit = true
            cameraRequest = .fitting(
                minLat: first.min_lat,
                maxLat: first.max_lat,
                minLon: first.min_lon,
                maxLon: first.max_lon,
                gcjMode: gcjMode,
                paddingFactor: 1.8,
                minSpan: 0.05
            )
        } else if let live = liveCoord {
            didInitialAutoFit = true
            cameraRequest = .centered(lat: live.lat, lon: live.lon, gcjMode: gcjMode, span: 0.01)
        }
    }

    private func fitAllTracks() {
        guard !cloudSync.tracks.isEmpty else { return }
        var minLat = 90.0, maxLat = -90.0, minLon = 180.0, maxLon = -180.0
        for tr in cloudSync.tracks {
            minLat = min(minLat, tr.min_lat)
            maxLat = max(maxLat, tr.max_lat)
            minLon = min(minLon, tr.min_lon)
            maxLon = max(maxLon, tr.max_lon)
        }
        guard minLat <= maxLat, minLon <= maxLon else { return }
        cameraRequest = .fitting(minLat: minLat, maxLat: maxLat, minLon: minLon, maxLon: maxLon, gcjMode: gcjMode, paddingFactor: 1.25, minSpan: 0.02)
    }

    private func flyToRegion(_ reg: CloudVisitedRegion) {
        selectedRegionRid = UInt32(max(0, reg.rid))
        guard reg.bbox.count == 4 else { return }
        cameraRequest = .fitting(
            minLat: reg.bbox[1],
            maxLat: reg.bbox[3],
            minLon: reg.bbox[0],
            maxLon: reg.bbox[2],
            gcjMode: gcjMode,
            paddingFactor: 1.3,
            minSpan: 0.04
        )
    }

    private func selectCloudTrack(_ tr: CloudTrackMetadata) {
        stopPlayback()
        let active = ActiveExploreTrack.fromCloud(tr)
        selectedTrack = active
        selectedTrackPoints = nil
        playbackIndex = 0
        isLoadingTrackPoints = true
        didInitialAutoFit = true

        cameraRequest = .fitting(
            minLat: tr.min_lat,
            maxLat: tr.max_lat,
            minLon: tr.min_lon,
            maxLon: tr.max_lon,
            gcjMode: gcjMode,
            paddingFactor: 1.45,
            minSpan: 0.01
        )
        if detent == .expanded {
            withAnimation(.spring(response: 0.3, dampingFraction: 0.85)) {
                detent = .mini
            }
        }

        let targetId = active.id
        Task {
            do {
                let pts = try await cloudSync.loadCloudTrackPoints(trackId: tr.id)
                if selectedTrack?.id == targetId {
                    selectedTrackPoints = pts
                    playbackIndex = 0
                }
            } catch {
                // Keep overview polyline visible even when offline
            }
            if selectedTrack?.id == targetId {
                isLoadingTrackPoints = false
            }
        }
    }

    private func selectLocalTrack(_ rec: StoredTrackRecord) {
        stopPlayback()
        let active = ActiveExploreTrack.fromLocal(rec)
        selectedTrack = active
        selectedTrackPoints = nil
        playbackIndex = 0
        isLoadingTrackPoints = true
        didInitialAutoFit = true

        cameraRequest = .fitting(
            minLat: active.minLat,
            maxLat: active.maxLat,
            minLon: active.minLon,
            maxLon: active.maxLon,
            gcjMode: gcjMode,
            paddingFactor: 1.45,
            minSpan: 0.01
        )
        withAnimation(.spring(response: 0.3, dampingFraction: 0.86)) {
            detent = .mini
        }

        let targetId = active.id
        let rawURL = trackStore.rawURL(for: rec)
        Task {
            let pts: [GpsPoint] = await Task.detached(priority: .userInitiated) {
                guard let data = try? Data(contentsOf: rawURL),
                      let decoded = try? TrackCodec.decodeTrack(data) else {
                    return []
                }
                return decoded
            }.value
            if selectedTrack?.id == targetId {
                selectedTrackPoints = pts
                playbackIndex = 0
                if let first = pts.first {
                    var minLat = first.latitude, maxLat = first.latitude
                    var minLon = first.longitude, maxLon = first.longitude
                    for p in pts {
                        minLat = min(minLat, p.latitude)
                        maxLat = max(maxLat, p.latitude)
                        minLon = min(minLon, p.longitude)
                        maxLon = max(maxLon, p.longitude)
                    }
                    cameraRequest = .fitting(
                        minLat: minLat,
                        maxLat: maxLat,
                        minLon: minLon,
                        maxLon: maxLon,
                        gcjMode: gcjMode,
                        paddingFactor: 1.45,
                        minSpan: 0.01
                    )
                }
                isLoadingTrackPoints = false
            }
        }
    }

    private func clearSelectedTrack() {
        stopPlayback()
        selectedTrack = nil
        selectedTrackPoints = nil
        playbackIndex = 0
    }

    private func togglePlayback() {
        if isPlaying {
            stopPlayback()
            return
        }
        guard let pts = selectedTrackPoints, pts.count >= 2 else { return }
        if playbackIndex >= pts.count - 1 {
            playbackIndex = 0
        }
        isPlaying = true
        playbackTask = Task {
            while !Task.isCancelled && isPlaying {
                try? await Task.sleep(nanoseconds: 50_000_000)
                await MainActor.run {
                    if isScrubbingPlayback { return }
                    guard let currentPts = selectedTrackPoints, currentPts.count >= 2 else {
                        stopPlayback()
                        return
                    }
                    let next = playbackIndex + max(1, playbackSpeed)
                    if next >= currentPts.count - 1 {
                        playbackIndex = currentPts.count - 1
                        stopPlayback()
                    } else {
                        playbackIndex = next
                    }
                }
            }
        }
    }

    private func stopPlayback() {
        isPlaying = false
        isScrubbingPlayback = false
        playbackTask?.cancel()
        playbackTask = nil
    }

    private func runSpatialQuery(wgsLat: Double, wgsLon: Double) {
        spatialQueryPinWgs = (wgsLat, wgsLon)
        spatialQueryMatches = []
        spatialQueryError = nil
        guard cloudAuth.isSignedIn else {
            spatialQueryError = "请先登录云端账号再使用空间查询"
            return
        }
        isQueryingSpatial = true
        Task {
            do {
                let matches = try await cloudSync.querySpatial(wgsLat: wgsLat, wgsLon: wgsLon, radiusTiles: 1)
                spatialQueryMatches = matches
            } catch {
                spatialQueryError = error.localizedDescription
            }
            isQueryingSpatial = false
        }
    }
}

// MARK: - Isolated 120Hz GPU-Translated 3-Detent Drawer (Zero Relayout / Zero Release Jump)

private struct ExploreDrawerShell<Header: View, PinnedControls: View, ExpandedBody: View>: View {
    @Binding var detent: DrawerDetent
    let miniHeight: CGFloat
    let mediumHeight: CGFloat
    let expandedHeight: CGFloat
    let maxHeight: CGFloat
    @ViewBuilder let header: () -> Header
    @ViewBuilder let pinnedControls: () -> PinnedControls
    @ViewBuilder let expandedBody: () -> ExpandedBody

    /// Non-nil only while finger is actively dragging; cleared atomically inside the snap spring.
    @State private var activeDragOffset: CGFloat? = nil

    private var sheetHeight: CGFloat {
        min(maxHeight, expandedHeight)
    }

    private func targetOffset(for d: DrawerDetent) -> CGFloat {
        switch d {
        case .mini: return max(0, sheetHeight - miniHeight)
        case .medium: return max(0, sheetHeight - mediumHeight)
        case .expanded: return 0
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
                                (.mini, targetOffset(for: .mini)),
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
