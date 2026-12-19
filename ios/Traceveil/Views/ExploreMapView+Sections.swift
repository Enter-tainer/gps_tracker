import CoreLocation
import MapKit
import SwiftUI

// MARK: - Map overlays, controls and drawer

extension ExploreMapView {
    // MARK: - Top Floating Overlay Bar

    var topOverlayBar: some View {
        HStack(spacing: 8) {
            // Mode capsule
            HStack(spacing: 2) {
                ForEach(ExploreMode.allCases) { m in
                    Button {
                        TVTheme.hapticLight()
                        withAnimation(.spring(response: 0.28, dampingFraction: 0.82)) {
                            mode = m
                            if m == .regions, detent == .mini {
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

    var rightFloatingControls: some View {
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

    func mapControlIcon(_ systemName: String, active: Bool = false) -> some View {
        Image(systemName: systemName)
            .font(.system(size: 14, weight: .semibold))
            .foregroundStyle(active ? TVTheme.sky : .primary)
            .frame(width: 38, height: 38)
            .background(.ultraThinMaterial, in: Circle())
            .shadow(color: .black.opacity(0.14), radius: 6, y: 2)
    }

    var fogSettingsPopover: some View {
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
                Slider(value: $fogOpacityVal, in: 80 ... 245, step: 5)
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

    var spatialQueryBanner: some View {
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

    func bottomDrawer(totalHeight: CGFloat) -> some View {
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
            if !hasCloudStats, selectedTrack == nil {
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

    var unsignedHeroPrompt: some View {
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

    var drawerHeaderStats: some View {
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

    func miniHeroStat(value: String, label: String, color: Color) -> some View {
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

    func selectedTrackPlaybackBar(_ track: ActiveExploreTrack) -> some View {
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
                        in: 0 ... Double(pts.count - 1),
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
}
