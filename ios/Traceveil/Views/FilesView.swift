import SwiftUI

struct FilesView: View {
    @EnvironmentObject private var ble: BleManager
    @EnvironmentObject private var trackStore: LocalTrackStore
    @EnvironmentObject private var cloudAuth: CloudAuthManager
    @EnvironmentObject private var cloudSync: CloudSyncStore
    @Binding var showDevicePicker: Bool

    enum SourceTab: String, CaseIterable {
        case device = "设备 Flash"
        case local = "本机离线"
    }

    @State private var selectedTab: SourceTab = .device
    @State private var currentPath: String = "/"
    @State private var entries: [DeviceFileEntry] = []
    @State private var isLoadingDir = false
    @State private var statusBanner: String?
    @State private var errorMessage: String?
    @State private var mapTrack: StoredTrackRecord?

    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                Picker("来源", selection: $selectedTab) {
                    ForEach(SourceTab.allCases, id: \.self) { tab in
                        Text(tab == .local ? "\(tab.rawValue) (\(trackStore.tracks.count))" : tab.rawValue)
                            .tag(tab)
                    }
                }
                .pickerStyle(.segmented)
                .padding(.horizontal, 16)
                .padding(.vertical, 10)

                if let dl = ble.activeDownloadProgress {
                    TransferProgressBanner(progress: dl) {
                        Task { await ble.abortDownload() }
                    }
                    .padding(.horizontal, 16)
                    .padding(.bottom, 8)
                }

                if let stage = cloudSync.activeIngestStage {
                    HStack(spacing: 8) {
                        ProgressView().controlSize(.small)
                        Text(stage)
                            .font(.caption.weight(.medium))
                            .lineLimit(2)
                        Spacer()
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, 9)
                    .background(TVTheme.sky.opacity(0.12))
                    .clipShape(RoundedRectangle(cornerRadius: 10))
                    .padding(.horizontal, 16)
                    .padding(.bottom, 8)
                }

                if let statusBanner {
                    HStack(spacing: 6) {
                        Image(systemName: "checkmark.circle.fill").foregroundStyle(TVTheme.emerald)
                        Text(statusBanner).font(.caption)
                        Spacer()
                        Button { self.statusBanner = nil } label: {
                            Image(systemName: "xmark").font(.caption2)
                        }
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .background(TVTheme.emerald.opacity(0.12))
                    .clipShape(RoundedRectangle(cornerRadius: 10))
                    .padding(.horizontal, 16)
                    .padding(.bottom, 8)
                }

                if let errorMessage {
                    HStack(spacing: 6) {
                        Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(TVTheme.rose)
                        Text(errorMessage).font(.caption)
                        Spacer()
                        Button { self.errorMessage = nil } label: {
                            Image(systemName: "xmark").font(.caption2)
                        }
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .background(TVTheme.rose.opacity(0.12))
                    .clipShape(RoundedRectangle(cornerRadius: 10))
                    .padding(.horizontal, 16)
                    .padding(.bottom, 8)
                }

                if selectedTab == .device {
                    deviceFlashList
                } else {
                    localOfflineList
                }
            }
            .background(TVTheme.groupedBg)
            .navigationTitle("同步与轨迹")
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    ConnectionPillButton(phase: ble.phase) {
                        showDevicePicker = true
                    }
                }
            }
            .onChange(of: ble.phase) { _, newPhase in
                if newPhase.isConnected && entries.isEmpty {
                    refreshDirectory(path: currentPath)
                }
            }
            .onAppear {
                if ble.phase.isConnected && entries.isEmpty {
                    refreshDirectory(path: currentPath)
                }
            }
            .sheet(item: $mapTrack) { rec in
                TrackReplayMapSheet(record: rec)
            }
        }
    }

    // MARK: - Device Flash Browser

    private var deviceFlashList: some View {
        Group {
            if !ble.phase.isConnected {
                ContentUnavailableView {
                    Label("未连接追踪器", systemImage: "externaldrive.badge.wifi")
                } description: {
                    Text("连接设备后即可浏览 Flash 轨迹并高速下载到本机离线保存")
                } actions: {
                    Button("连接设备") { showDevicePicker = true }
                        .buttonStyle(.borderedProminent)
                        .tint(TVTheme.sky)
                }
            } else {
                List {
                    Section {
                        HStack {
                            if currentPath != "/" {
                                Button {
                                    refreshDirectory(path: parentPath(of: currentPath))
                                } label: {
                                    Label("返回上级", systemImage: "arrow.uturn.left")
                                        .font(.caption.weight(.semibold))
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                            }
                            Text(currentPath)
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                            Spacer()
                            Button {
                                refreshDirectory(path: currentPath)
                            } label: {
                                if isLoadingDir {
                                    ProgressView().controlSize(.small)
                                } else {
                                    Image(systemName: "arrow.clockwise")
                                }
                            }
                            .disabled(isLoadingDir)
                        }
                    }

                    if entries.isEmpty && !isLoadingDir {
                        Text("目录为空")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(entries) { entry in
                            if entry.isDirectory {
                                Button {
                                    refreshDirectory(path: entry.path)
                                } label: {
                                    HStack(spacing: 12) {
                                        Image(systemName: "folder.fill")
                                            .foregroundStyle(TVTheme.amber)
                                        Text(entry.name)
                                            .font(.body.weight(.medium))
                                            .foregroundStyle(.primary)
                                        Spacer()
                                        Image(systemName: "chevron.right")
                                            .font(.caption)
                                            .foregroundStyle(.tertiary)
                                    }
                                }
                            } else {
                                HStack(spacing: 12) {
                                    Image(systemName: entry.name.lowercased().hasSuffix(".gpz") || entry.name.lowercased().hasSuffix(".gpsl0") ? "point.topleft.down.curvedto.point.bottomright.up.fill" : "doc.fill")
                                        .foregroundStyle(TVTheme.sky)
                                        .frame(width: 22)
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(entry.name)
                                            .font(.subheadline.weight(.semibold).monospaced())
                                            .lineLimit(1)
                                            .truncationMode(.middle)
                                        if let sz = entry.size {
                                            Text(Formatters.bytes(Int(sz)))
                                                .font(.caption2.monospacedDigit())
                                                .foregroundStyle(.secondary)
                                        }
                                    }
                                    .layoutPriority(1)
                                    Spacer(minLength: 8)
                                    Button {
                                        downloadEntry(entry)
                                    } label: {
                                        HStack(spacing: 4) {
                                            Image(systemName: "arrow.down.circle.fill")
                                            Text("下载")
                                        }
                                        .font(.caption.weight(.semibold))
                                        .fixedSize()
                                    }
                                    .buttonStyle(.borderedProminent)
                                    .buttonBorderShape(.capsule)
                                    .tint(TVTheme.sky)
                                    .controlSize(.small)
                                    .fixedSize()
                                    .disabled(ble.activeDownloadProgress != nil)
                                }
                                .swipeActions(edge: .trailing) {
                                    Button(role: .destructive) {
                                        deleteDeviceEntry(entry)
                                    } label: {
                                        Label("删除", systemImage: "trash")
                                    }
                                }
                            }
                        }
                    }
                }
                .listStyle(.insetGrouped)
            }
        }
    }

    // MARK: - Local Offline Tracks

    private var localOfflineList: some View {
        Group {
            if trackStore.tracks.isEmpty {
                ContentUnavailableView(
                    "暂无本机离线轨迹",
                    systemImage: "tray",
                    description: Text("从「设备 Flash」下载轨迹后，会自动解码并生成 GPX 保存在本机（亦可在系统「文件」App 中访问）")
                )
            } else {
                let pendingCount = trackStore.tracks.filter { !$0.isUploaded }.count
                ScrollView {
                    LazyVStack(spacing: 12) {
                        if pendingCount > 0 {
                            cloudBatchBar(pendingCount: pendingCount)
                        }
                        ForEach(trackStore.tracks) { rec in
                            TVCard {
                                VStack(alignment: .leading, spacing: 10) {
                                    HStack(alignment: .top) {
                                        VStack(alignment: .leading, spacing: 3) {
                                            HStack(spacing: 6) {
                                                Text(rec.displayTitle)
                                                    .font(.headline.monospaced())
                                                    .lineLimit(1)
                                                    .truncationMode(.middle)
                                                if rec.isCompressedSource {
                                                    Text("GPSL0")
                                                        .font(.system(size: 10, weight: .bold))
                                                        .padding(.horizontal, 5)
                                                        .padding(.vertical, 2)
                                                        .background(TVTheme.indigo.opacity(0.16))
                                                        .foregroundStyle(TVTheme.indigo)
                                                        .clipShape(Capsule())
                                                        .fixedSize()
                                                }
                                                if rec.isUploaded {
                                                    Label("已入库", systemImage: "checkmark.icloud.fill")
                                                        .font(.system(size: 10, weight: .semibold))
                                                        .padding(.horizontal, 6)
                                                        .padding(.vertical, 2)
                                                        .background(TVTheme.emerald.opacity(0.16))
                                                        .foregroundStyle(TVTheme.emerald)
                                                        .clipShape(Capsule())
                                                        .fixedSize()
                                                }
                                            }
                                            Text("下载于 \(rec.downloadedAt.formatted(date: .abbreviated, time: .shortened)) · \(Formatters.bytes(rec.rawByteCount))")
                                                .font(.caption2)
                                                .foregroundStyle(.secondary)
                                                .lineLimit(1)
                                        }
                                        Spacer()
                                        Menu {
                                            if let gpxURL = trackStore.gpxURL(for: rec) {
                                                ShareLink(item: gpxURL) {
                                                    Label("导出 / 分享 GPX", systemImage: "square.and.arrow.up")
                                                }
                                            }
                                            ShareLink(item: trackStore.rawURL(for: rec)) {
                                                Label("导出原始文件", systemImage: "doc")
                                            }
                                            Button(role: .destructive) {
                                                trackStore.delete(rec)
                                            } label: {
                                                Label("删除本机缓存", systemImage: "trash")
                                            }
                                        } label: {
                                            Image(systemName: "ellipsis.circle.fill")
                                                .font(.title3)
                                                .foregroundStyle(.secondary)
                                        }
                                    }

                                    if rec.previewCoords.count >= 2 {
                                        Button {
                                            TVTheme.hapticLight()
                                            mapTrack = rec
                                        } label: {
                                            ZStack(alignment: .topTrailing) {
                                                TrackMiniCanvas(coords: rec.previewCoords)
                                                    .frame(height: 82)
                                                Label("查看地图", systemImage: "map.fill")
                                                    .font(.system(size: 10, weight: .semibold))
                                                    .foregroundStyle(TVTheme.sky)
                                                    .padding(.horizontal, 7)
                                                    .padding(.vertical, 3)
                                                    .background(.ultraThinMaterial, in: Capsule())
                                                    .padding(6)
                                            }
                                        }
                                        .buttonStyle(.plain)
                                    }

                                    HStack(spacing: 0) {
                                        statPill(icon: "point.3.connected.trianglepath.dotted", text: "\(rec.stats.pointCount) 点")
                                            .frame(maxWidth: .infinity, alignment: .leading)
                                        statPill(icon: "road.lanes", text: Formatters.distance(rec.stats.distanceMeters))
                                            .frame(maxWidth: .infinity, alignment: .center)
                                        statPill(icon: "clock", text: Formatters.duration(rec.stats.durationSeconds))
                                            .frame(maxWidth: .infinity, alignment: .trailing)
                                    }
                                    .padding(.horizontal, 10)
                                    .padding(.vertical, 7)
                                    .background(
                                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                                            .fill(Color.primary.opacity(0.04))
                                    )

                                    HStack(spacing: 8) {
                                        let isUploading = cloudSync.ingestingRecordIds.contains(rec.id)
                                        Button {
                                            ingestRecord(rec)
                                        } label: {
                                            HStack(spacing: 4) {
                                                if isUploading {
                                                    ProgressView().controlSize(.mini)
                                                } else {
                                                    Image(systemName: rec.isUploaded ? "arrow.clockwise.icloud" : "icloud.and.arrow.up.fill")
                                                }
                                                Text(isUploading ? "入库中" : (rec.isUploaded ? "重新入库" : "云端入库"))
                                            }
                                            .font(.caption.weight(.semibold))
                                            .lineLimit(1)
                                            .frame(maxWidth: .infinity)
                                            .frame(height: 24)
                                        }
                                        .buttonStyle(.borderedProminent)
                                        .tint(rec.isUploaded ? TVTheme.indigo : TVTheme.sky)
                                        .controlSize(.small)
                                        .disabled(isUploading || !cloudSync.ingestingRecordIds.isEmpty)

                                        if rec.previewCoords.count >= 2 {
                                            Button {
                                                TVTheme.hapticLight()
                                                mapTrack = rec
                                            } label: {
                                                Label("回放", systemImage: "map.fill")
                                                    .font(.caption.weight(.semibold))
                                                    .lineLimit(1)
                                                    .frame(maxWidth: .infinity)
                                                    .frame(height: 24)
                                            }
                                            .buttonStyle(.bordered)
                                            .tint(TVTheme.sky)
                                            .controlSize(.small)
                                        }
                                        if let gpxURL = trackStore.gpxURL(for: rec) {
                                            ShareLink(item: gpxURL) {
                                                Label("GPX", systemImage: "square.and.arrow.up")
                                                    .font(.caption.weight(.semibold))
                                                    .lineLimit(1)
                                                    .frame(maxWidth: .infinity)
                                                    .frame(height: 24)
                                            }
                                            .buttonStyle(.bordered)
                                            .tint(TVTheme.emerald)
                                            .controlSize(.small)
                                        }
                                    }
                                }
                            }
                        }
                    }
                    .padding(.horizontal, 16)
                    .padding(.vertical, 8)
                }
            }
        }
    }

    private func statPill(icon: String, text: String) -> some View {
        HStack(spacing: 4) {
            Image(systemName: icon)
                .font(.caption2)
                .foregroundStyle(.secondary)
            Text(text)
                .font(.caption.weight(.medium).monospacedDigit())
                .lineLimit(1)
                .minimumScaleFactor(0.8)
        }
    }

    // MARK: - Actions

    private func parentPath(of path: String) -> String {
        let trimmed = path.hasSuffix("/") && path.count > 1 ? String(path.dropLast()) : path
        let parent = (trimmed as NSString).deletingLastPathComponent
        return parent.isEmpty ? "/" : parent
    }

    private func refreshDirectory(path: String) {
        isLoadingDir = true
        errorMessage = nil
        Task {
            do {
                let list = try await ble.listDirectory(path: path)
                currentPath = path
                entries = list
            } catch {
                errorMessage = error.localizedDescription
            }
            isLoadingDir = false
        }
    }

    private func downloadEntry(_ entry: DeviceFileEntry) {
        TVTheme.hapticLight()
        errorMessage = nil
        statusBanner = nil
        Task {
            do {
                let data = try await ble.downloadFile(path: entry.path)
                let saved = try trackStore.saveDownloaded(sourceName: entry.name, rawData: data)
                TVTheme.hapticSuccess()
                statusBanner = "已保存 \(saved.displayTitle)（\(saved.stats.pointCount) 点 · \(Formatters.distance(saved.stats.distanceMeters))）"
                selectedTab = .local
            } catch {
                TVTheme.hapticError()
                errorMessage = "下载失败: \(error.localizedDescription)"
            }
        }
    }

    private func cloudBatchBar(pendingCount: Int) -> some View {
        TVCard {
            HStack(spacing: 10) {
                Image(systemName: cloudAuth.isSignedIn ? "icloud.and.arrow.up.fill" : "icloud.slash")
                    .font(.title3)
                    .foregroundStyle(cloudAuth.isSignedIn ? TVTheme.sky : .secondary)
                VStack(alignment: .leading, spacing: 2) {
                    Text(cloudAuth.isSignedIn ? "有 \(pendingCount) 条本地轨迹尚未入库" : "登录云端即可一键入库")
                        .font(.subheadline.weight(.semibold))
                    Text(cloudAuth.isSignedIn ? "本机 Rust 自动完成 GPSL0 压缩、迷雾合并与行政区匹配" : "请前往「工具」页使用 Cloudflare Access 登录")
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                if cloudAuth.isSignedIn {
                    Button {
                        ingestAllPending()
                    } label: {
                        Text("全部入库")
                            .font(.caption.weight(.semibold))
                            .fixedSize()
                    }
                    .buttonStyle(.borderedProminent)
                    .buttonBorderShape(.capsule)
                    .tint(TVTheme.sky)
                    .controlSize(.small)
                    .disabled(!cloudSync.ingestingRecordIds.isEmpty)
                }
            }
        }
    }

    private func ingestRecord(_ rec: StoredTrackRecord) {
        guard cloudAuth.isSignedIn else {
            errorMessage = "尚未登录云端账号，请先前往「工具」页完成 Cloudflare Access 登录"
            TVTheme.hapticError()
            return
        }
        TVTheme.hapticLight()
        errorMessage = nil
        statusBanner = nil
        Task {
            do {
                let uploaded = try await cloudSync.ingestLocalTrack(rec, trackStore: trackStore)
                TVTheme.hapticSuccess()
                statusBanner = "已入库 \(uploaded.title)（\(uploaded.point_count) 点 · \(Formatters.distance(uploaded.distance_m))）"
            } catch {
                TVTheme.hapticError()
                errorMessage = "入库失败: \(error.localizedDescription)"
            }
        }
    }

    private func ingestAllPending() {
        TVTheme.hapticLight()
        errorMessage = nil
        statusBanner = nil
        Task {
            let res = await cloudSync.ingestAllPending(trackStore: trackStore)
            if res.failed == 0 {
                TVTheme.hapticSuccess()
                statusBanner = "全部入库完成：成功 \(res.succeeded) 条轨迹"
            } else {
                TVTheme.hapticError()
                errorMessage = "入库完成：成功 \(res.succeeded) 条，失败 \(res.failed) 条（\(res.lastError ?? "")）"
            }
        }
    }

    private func deleteDeviceEntry(_ entry: DeviceFileEntry) {
        Task {
            do {
                try await ble.deleteFile(path: entry.path)
                entries.removeAll { $0.id == entry.id }
                TVTheme.hapticSuccess()
            } catch {
                errorMessage = error.localizedDescription
                TVTheme.hapticError()
            }
        }
    }
}
