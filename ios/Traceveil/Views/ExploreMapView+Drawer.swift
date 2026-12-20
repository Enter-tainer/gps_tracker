import CoreLocation
import MapKit
import SwiftUI

// MARK: - Drawer lists, actions and playback

extension ExploreMapView {
    // MARK: - Expanded Drawer Lists (Tracks / Regions)

    var drawerExpandedContent: some View {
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

    var trackListContent: some View {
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

    var regionBrowserList: some View {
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
                                        idx == regionParentStack.count - 1 ? TVTheme.sky.opacity(0.18) : Color.primary.opacity(0.08),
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

    func heatColor(_ heat: Double) -> Color {
        if heat >= 0.75 { return TVTheme.emerald }
        if heat >= 0.45 { return TVTheme.sky }
        if heat >= 0.2 { return TVTheme.amber }
        return TVTheme.indigo
    }

    // MARK: - Actions & Playback

    func autoFitInitialCamera() {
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

    func fitAllTracks() {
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

    func flyToRegion(_ reg: CloudVisitedRegion) {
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

    func selectCloudTrack(_ tr: CloudTrackMetadata) {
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

    func selectLocalTrack(_ rec: StoredTrackRecord) {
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

    func clearSelectedTrack() {
        stopPlayback()
        selectedTrack = nil
        selectedTrackPoints = nil
        playbackIndex = 0
    }

    func togglePlayback() {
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
            while !Task.isCancelled, isPlaying {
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

    func stopPlayback() {
        isPlaying = false
        isScrubbingPlayback = false
        playbackTask?.cancel()
        playbackTask = nil
    }

    func clearSpatialQuery() {
        spatialQueryTask?.cancel()
        spatialQueryTask = nil
        spatialPanelOpen = false
        isDrawingBbox = false
        spatialQueryPinWgs = nil
        spatialQueryShape = nil
        spatialQueryMatches = []
        spatialQueryError = nil
        isQueryingSpatial = false
    }

    func runSpatialQuery(wgsLat: Double, wgsLon: Double, radiusMeters: Int? = nil) {
        spatialQueryTask?.cancel()
        let rad = radiusMeters ?? spatialRadiusMeters
        spatialPanelOpen = true
        spatialTool = .point
        isDrawingBbox = false
        spatialQueryPinWgs = (wgsLat, wgsLon)
        spatialQueryShape = .point(lat: wgsLat, lon: wgsLon, radiusMeters: Double(rad))
        spatialQueryMatches = []
        spatialQueryError = nil
        guard cloudAuth.isSignedIn else {
            spatialQueryError = "请先登录云端账号再使用空间查询"
            isQueryingSpatial = false
            return
        }
        isQueryingSpatial = true
        spatialQueryTask = Task {
            do {
                let matches = try await cloudSync.querySpatialVerified(
                    wgsLat: wgsLat,
                    wgsLon: wgsLon,
                    radiusMeters: Double(rad)
                )
                guard !Task.isCancelled else { return }
                spatialQueryMatches = matches
            } catch {
                guard !Task.isCancelled else { return }
                spatialQueryError = error.localizedDescription
            }
            if !Task.isCancelled {
                isQueryingSpatial = false
            }
        }
    }

    func runSpatialBboxQuery(minLat: Double, minLon: Double, maxLat: Double, maxLon: Double) {
        spatialQueryTask?.cancel()
        spatialPanelOpen = true
        spatialTool = .bbox
        isDrawingBbox = false
        spatialQueryPinWgs = nil
        spatialQueryShape = .bbox(minLat: minLat, minLon: minLon, maxLat: maxLat, maxLon: maxLon)
        spatialQueryMatches = []
        spatialQueryError = nil
        guard cloudAuth.isSignedIn else {
            spatialQueryError = "请先登录云端账号再使用空间查询"
            isQueryingSpatial = false
            return
        }
        isQueryingSpatial = true
        spatialQueryTask = Task {
            do {
                let matches = try await cloudSync.querySpatialBboxVerified(
                    minLat: minLat,
                    minLon: minLon,
                    maxLat: maxLat,
                    maxLon: maxLon
                )
                guard !Task.isCancelled else { return }
                spatialQueryMatches = matches
            } catch {
                guard !Task.isCancelled else { return }
                spatialQueryError = error.localizedDescription
            }
            if !Task.isCancelled {
                isQueryingSpatial = false
            }
        }
    }
}
