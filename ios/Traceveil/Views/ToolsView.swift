import SwiftUI

struct ToolsView: View {
    @EnvironmentObject private var ble: BleManager
    @EnvironmentObject private var trackStore: LocalTrackStore
    @EnvironmentObject private var cloudAuth: CloudAuthManager
    @EnvironmentObject private var cloudSync: CloudSyncStore
    @Binding var showDevicePicker: Bool

    @State private var selectedProfile: EpoProfile = .threeDay
    @State private var cachedEpo: CachedEpoBundle? = EpoCacheManager.shared.loadCached()
    @State private var agnssInfo: AgnssInfo?
    @State private var epoBusy = false
    @State private var epoMessage: String?

    @State private var findMyEnabled: Bool?
    @State private var findMyBundle: FindMyKeyBundle?
    @State private var findMyBusy = false
    @State private var findMyMessage: String?
    @State private var showConfirmProvision = false

    private let locationHelper = PhoneLocationHelper()

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 14) {
                    if let up = ble.activeUploadProgress {
                        TransferProgressBanner(progress: up)
                    }

                    cloudSyncCard
                    agnssCard
                    findMyCard
                    consoleLogsCard
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
            }
            .background(TVTheme.groupedBg)
            .navigationTitle("工具与云端")
            .sheet(item: $cloudAuth.activeSafariAuth) { authItem in
                SafariAuthSheet(url: authItem.url) {
                    cloudAuth.cancelLogin()
                }
                .ignoresSafeArea()
            }
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    ConnectionPillButton(phase: ble.phase) {
                        showDevicePicker = true
                    }
                }
            }
            .onAppear {
                cachedEpo = EpoCacheManager.shared.loadCached()
                if ble.phase.isConnected {
                    refreshDeviceToolStates()
                }
            }
            .onChange(of: ble.phase) { _, newPhase in
                if newPhase.isConnected {
                    refreshDeviceToolStates()
                }
            }
            .alert("写入新的 Find My 密钥？", isPresented: $showConfirmProvision) {
                Button("取消", role: .cancel) {}
                Button("写入设备", role: .destructive) {
                    if let bundle = findMyBundle {
                        provisionFindMy(bundle)
                    }
                }
            } message: {
                Text("将覆盖设备上的 Find My 密钥。请务必先导出 JSON 备份，否则将无法解密历史位置报告。")
            }
        }
    }

    // MARK: - Cloud Sync / Cloudflare Access OAuth Card

    private var cloudSyncCard: some View {
        TVCard {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    Label("Traceveil 云端同步", systemImage: "icloud.and.arrow.up.fill")
                        .font(.headline)
                        .foregroundStyle(TVTheme.sky)
                    Spacer()
                    if cloudAuth.isSignedIn {
                        Text("已登录")
                            .font(.caption.weight(.semibold))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(Capsule().fill(TVTheme.emerald.opacity(0.16)))
                            .foregroundStyle(TVTheme.emerald)
                    } else {
                        Text("未登录")
                            .font(.caption.weight(.semibold))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(Capsule().fill(Color.secondary.opacity(0.14)))
                            .foregroundStyle(.secondary)
                    }
                }

                if let creds = cloudAuth.credentials {
                    VStack(alignment: .leading, spacing: 6) {
                        HStack(spacing: 8) {
                            Image(systemName: "person.crop.circle.badge.checkmark")
                                .foregroundStyle(TVTheme.emerald)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(creds.email ?? (creds.localDev ? "本地开发模式" : "Cloudflare Access 已授权"))
                                    .font(.subheadline.weight(.semibold))
                                    .lineLimit(1)
                                Text(creds.url)
                                    .font(.caption2.monospaced())
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                            }
                            Spacer()
                        }

                        if let stats = cloudSync.stats {
                            HStack(spacing: 12) {
                                Label("\(stats.trackCount) 条轨迹", systemImage: "point.topleft.down.curvedto.point.bottomright.up")
                                Label(String(format: "%.1f km² 迷雾", stats.exploredAreaKm2), systemImage: "cloud.fog.fill")
                                Label("\(cloudSync.visitedRegions.count) 区域", systemImage: "globe.asia.australia.fill")
                            }
                            .font(.caption2.monospacedDigit())
                            .foregroundStyle(.secondary)
                        }

                        if let synced = cloudSync.lastSyncedAt {
                            Text("上次同步：\(synced.formatted(date: .abbreviated, time: .shortened))")
                                .font(.caption2)
                                .foregroundStyle(.tertiary)
                        }
                    }
                    .padding(10)
                    .background(RoundedRectangle(cornerRadius: 12).fill(Color.primary.opacity(0.04)))

                    HStack(spacing: 10) {
                        Button {
                            TVTheme.hapticLight()
                            Task { await cloudSync.refreshFromCloud(trackStore: trackStore) }
                        } label: {
                            HStack(spacing: 6) {
                                if cloudSync.isRefreshing { ProgressView().controlSize(.small) }
                                Label("刷新云端数据", systemImage: "arrow.triangle.2.circlepath")
                                    .font(.subheadline.weight(.semibold))
                                    .lineLimit(1)
                            }
                            .frame(maxWidth: .infinity)
                            .frame(height: 32)
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(TVTheme.sky)
                        .disabled(cloudSync.isRefreshing)

                        Button(role: .destructive) {
                            TVTheme.hapticLight()
                            Task {
                                await cloudAuth.logout()
                                cloudSync.clearOfflineCache()
                            }
                        } label: {
                            Text("退出")
                                .font(.subheadline.weight(.semibold))
                                .frame(height: 32)
                                .padding(.horizontal, 6)
                        }
                        .buttonStyle(.bordered)
                    }
                } else {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("服务器地址")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(.secondary)
                        TextField("https://your-traceveil.example.com", text: $cloudAuth.serverUrlInput)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .keyboardType(.URL)
                            .font(.subheadline.monospaced())
                            .padding(.horizontal, 12)
                            .padding(.vertical, 10)
                            .background(RoundedRectangle(cornerRadius: 10).fill(Color.primary.opacity(0.05)))

                        Text("通过 Cloudflare Access Managed OAuth 登录（与 CLI 相同机制，Token 安全存于系统钥匙串）")
                            .font(.caption2)
                            .foregroundStyle(.secondary)

                        Button {
                            TVTheme.hapticLight()
                            Task {
                                do {
                                    _ = try await cloudAuth.startLogin()
                                    TVTheme.hapticSuccess()
                                    await cloudSync.refreshFromCloud(trackStore: trackStore)
                                } catch CloudAuthError.cancelled {
                                    cloudAuth.authStatusMessage = nil
                                } catch {
                                    TVTheme.hapticError()
                                    cloudAuth.authError = error.localizedDescription
                                }
                            }
                        } label: {
                            HStack(spacing: 6) {
                                if cloudAuth.isAuthenticating { ProgressView().controlSize(.small) }
                                Label(cloudAuth.isAuthenticating ? "正在授权…" : "Cloudflare Access 登录", systemImage: "lock.shield.fill")
                                    .font(.subheadline.weight(.semibold))
                            }
                            .frame(maxWidth: .infinity)
                            .frame(height: 34)
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(TVTheme.sky)
                        .disabled(cloudAuth.isAuthenticating || cloudAuth.serverUrlInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                }

                if let msg = cloudAuth.authStatusMessage {
                    Text(msg)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                if let err = cloudAuth.authError ?? cloudSync.syncError {
                    Text(err)
                        .font(.caption)
                        .foregroundStyle(TVTheme.rose)
                }
            }
        }
    }

    // MARK: - A-GNSS / LC76G EPO Card

    private var agnssCard: some View {
        TVCard {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    Label("A-GNSS 星历加速 (EPO)", systemImage: "sparkles.tv.fill")
                        .font(.headline)
                        .foregroundStyle(TVTheme.indigo)
                    Spacer()
                    if let info = agnssInfo {
                        Text(info.state.label)
                            .font(.caption.weight(.semibold))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(Capsule().fill(TVTheme.indigo.opacity(0.15)))
                            .foregroundStyle(TVTheme.indigo)
                    }
                }

                // Offline cache status
                HStack(spacing: 10) {
                    Image(systemName: cachedEpo != nil ? "checkmark.icloud.fill" : "icloud.slash")
                        .foregroundStyle(cachedEpo != nil ? TVTheme.emerald : .secondary)
                    VStack(alignment: .leading, spacing: 2) {
                        if let cache = cachedEpo {
                            Text("离线星历已缓存 · \(Formatters.bytes(cache.data.count))")
                                .font(.caption.weight(.semibold))
                            Text("缓存时间: \(cache.fetchedAt.formatted(date: .abbreviated, time: .shortened))")
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                        } else {
                            Text("本机暂无离线星历缓存")
                                .font(.caption.weight(.semibold))
                            Text("有网时点「更新星历」缓存到本地，断网也能推给设备")
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                        }
                    }
                    Spacer()
                    Button {
                        fetchEpoToCache()
                    } label: {
                        Text("更新星历")
                            .font(.caption.weight(.semibold))
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(epoBusy)
                }
                .padding(10)
                .background(RoundedRectangle(cornerRadius: 12).fill(Color.primary.opacity(0.04)))

                Picker("推送周期", selection: $selectedProfile) {
                    ForEach(EpoProfile.allCases) { p in
                        Text(p.title).tag(p)
                    }
                }
                .pickerStyle(.segmented)

                HStack(spacing: 10) {
                    Button {
                        pushEpoToDevice()
                    } label: {
                        HStack(spacing: 6) {
                            if epoBusy { ProgressView().controlSize(.small) }
                            Label("推送星历到设备", systemImage: "arrow.up.circle.fill")
                                .font(.subheadline.weight(.semibold))
                                .lineLimit(1)
                        }
                        .frame(maxWidth: .infinity)
                        .frame(height: 32)
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(TVTheme.indigo)
                    .disabled(!ble.phase.isConnected || epoBusy || cachedEpo == nil)

                    Button {
                        refreshAgnssStatus()
                    } label: {
                        Image(systemName: "arrow.clockwise")
                            .font(.subheadline.weight(.semibold))
                            .frame(width: 32, height: 32)
                    }
                    .buttonStyle(.bordered)
                    .disabled(!ble.phase.isConnected || epoBusy)
                }

                if let info = agnssInfo, (info.verifiedGps + info.verifiedGlonass + info.verifiedGalileo + info.verifiedBds) > 0 {
                    HStack(spacing: 8) {
                        verifiedBadge("GPS", info.verifiedGps, ConstellationId.gp.color)
                        verifiedBadge("BDS", info.verifiedBds, ConstellationId.gb.color)
                        verifiedBadge("GAL", info.verifiedGalileo, ConstellationId.ga.color)
                        verifiedBadge("GLO", info.verifiedGlonass, ConstellationId.gl.color)
                    }
                }

                if let epoMessage {
                    Text(epoMessage)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
    }

    private func verifiedBadge(_ label: String, _ sets: UInt16, _ color: Color) -> some View {
        VStack(spacing: 2) {
            Text(label).font(.system(size: 10, weight: .bold)).foregroundStyle(color)
            Text("\(sets) 组").font(.caption2.monospacedDigit())
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 6)
        .background(RoundedRectangle(cornerRadius: 8).fill(color.opacity(0.1)))
    }

    // MARK: - Find My Card

    private var findMyCard: some View {
        TVCard {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    Label("Apple Find My 离线定位", systemImage: "airtag.radiowaves.forward.fill")
                        .font(.headline)
                        .foregroundStyle(TVTheme.sky)
                    Spacer()
                    if let enabled = findMyEnabled {
                        Text(enabled ? "已启用" : "未配置")
                            .font(.caption.weight(.semibold))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(Capsule().fill((enabled ? TVTheme.emerald : .secondary).opacity(0.15)))
                            .foregroundStyle(enabled ? TVTheme.emerald : .secondary)
                    }
                }

                if let bundle = findMyBundle {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("公钥: \(bundle.publicKey.hexString.prefix(24))…")
                            .font(.caption.monospaced())
                        Text("Epoch: \(bundle.epochDate.formatted(date: .abbreviated, time: .shortened))")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: 10).fill(Color.primary.opacity(0.04)))
                }

                HStack(spacing: 8) {
                    Button {
                        readFindMyFromDevice()
                    } label: {
                        Label("读取", systemImage: "arrow.down.doc")
                            .font(.caption.weight(.semibold))
                            .lineLimit(1)
                            .frame(maxWidth: .infinity)
                            .frame(height: 26)
                    }
                    .buttonStyle(.bordered)
                    .disabled(!ble.phase.isConnected || findMyBusy)

                    Button {
                        TVTheme.hapticLight()
                        findMyBundle = FindMyKeyCodec.generate()
                        findMyMessage = "已生成新的 P-224 密钥对，建议先导出备份再写入设备"
                    } label: {
                        Label("新密钥", systemImage: "key.fill")
                            .font(.caption.weight(.semibold))
                            .lineLimit(1)
                            .frame(maxWidth: .infinity)
                            .frame(height: 26)
                    }
                    .buttonStyle(.bordered)
                    .disabled(findMyBusy)

                    Button {
                        showConfirmProvision = true
                    } label: {
                        Label("写入", systemImage: "arrow.up.doc")
                            .font(.caption.weight(.semibold))
                            .lineLimit(1)
                            .frame(maxWidth: .infinity)
                            .frame(height: 26)
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(TVTheme.sky)
                    .disabled(!ble.phase.isConnected || findMyBundle == nil || findMyBusy)
                }

                if let bundle = findMyBundle {
                    ShareLink(
                        item: bundle.exportJson(),
                        subject: Text("Traceveil Find My Keys"),
                        preview: SharePreview("findmy_keys.json")
                    ) {
                        Label("导出 JSON 密钥备份", systemImage: "square.and.arrow.up")
                            .font(.caption.weight(.semibold))
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.bordered)
                    .tint(TVTheme.emerald)
                }

                if let findMyMessage {
                    Text(findMyMessage)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
    }

    // MARK: - Console Logs

    private var consoleLogsCard: some View {
        TVCard {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Label("蓝牙通信日志 (\(ble.logs.count))", systemImage: "terminal.fill")
                        .font(.subheadline.weight(.semibold))
                    Spacer()
                    Button("清空") { ble.clearLogs() }
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }

                if ble.logs.isEmpty {
                    Text("暂无日志")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                } else {
                    VStack(alignment: .leading, spacing: 4) {
                        ForEach(ble.logs.suffix(30).reversed()) { item in
                            HStack(alignment: .top, spacing: 6) {
                                Text(item.time.formatted(date: .omitted, time: .standard))
                                    .font(.system(size: 10, design: .monospaced))
                                    .foregroundStyle(.tertiary)
                                Text(item.message)
                                    .font(.system(size: 11, design: .monospaced))
                                    .foregroundStyle(colorForLog(item.level))
                                    .frame(maxWidth: .infinity, alignment: .leading)
                            }
                        }
                    }
                }
            }
        }
    }

    private func colorForLog(_ level: BleLogEntry.Level) -> Color {
        switch level {
        case .info: return .primary
        case .ok: return TVTheme.emerald
        case .warn: return TVTheme.amber
        case .error: return TVTheme.rose
        }
    }

    // MARK: - Actions

    private func refreshDeviceToolStates() {
        refreshAgnssStatus()
        Task {
            if let enabled = try? await ble.getFindMyStatus() {
                findMyEnabled = enabled
            }
        }
    }

    private func refreshAgnssStatus() {
        Task {
            if let info = try? await ble.getAgnssInfo() {
                agnssInfo = info
            }
        }
    }

    private func fetchEpoToCache() {
        TVTheme.hapticLight()
        epoBusy = true
        epoMessage = "正在从 agnss.mgt.moe 下载星历包…"
        Task {
            do {
                let bundle = try await EpoCacheManager.shared.fetchAndCache()
                cachedEpo = bundle
                TVTheme.hapticSuccess()
                epoMessage = "星历已缓存 (\(bundle.manifest.records) 条记录)，后续可完全离线推送"
            } catch {
                TVTheme.hapticError()
                epoMessage = "下载失败: \(error.localizedDescription)"
            }
            epoBusy = false
        }
    }

    private func pushEpoToDevice() {
        guard let cache = cachedEpo else { return }
        TVTheme.hapticLight()
        epoBusy = true
        epoMessage = "正在准备 \(selectedProfile.title) 星历与参考时间/位置…"
        Task {
            do {
                let sel = try EpoCodec.selectProfile(rawData: cache.data, manifest: cache.manifest, profile: selectedProfile)
                let loc = await locationHelper.requestOneShot(timeout: 3.0)
                let prepared = PreparedEpoUpload(
                    profile: selectedProfile,
                    rawPayload: sel.payload,
                    recordCount: sel.recordCount,
                    setsBySystem: sel.setsBySystem,
                    manifest: cache.manifest,
                    refUtcSec: UInt64(Date().timeIntervalSince1970),
                    refLat: loc?.coordinate.latitude,
                    refLon: loc?.coordinate.longitude,
                    refAltM: loc?.altitude
                )
                try await ble.uploadEpo(prepared)
                epoMessage = "已推送 \(sel.recordCount) 条记录，等待 LC76G 校验…"
                try? await Task.sleep(nanoseconds: 2_000_000_000)
                agnssInfo = try? await ble.getAgnssInfo()
                TVTheme.hapticSuccess()
            } catch {
                TVTheme.hapticError()
                epoMessage = "推送失败: \(error.localizedDescription)"
            }
            epoBusy = false
        }
    }

    private func readFindMyFromDevice() {
        TVTheme.hapticLight()
        findMyBusy = true
        Task {
            do {
                findMyEnabled = try await ble.getFindMyStatus()
                if let bundle = try await ble.readFindMyKeys() {
                    findMyBundle = bundle
                    findMyMessage = "已从设备读取 Find My 密钥"
                    TVTheme.hapticSuccess()
                } else {
                    findMyMessage = "设备尚未写入有效的 Find My 密钥"
                }
            } catch {
                TVTheme.hapticError()
                findMyMessage = "读取失败: \(error.localizedDescription)"
            }
            findMyBusy = false
        }
    }

    private func provisionFindMy(_ bundle: FindMyKeyBundle) {
        findMyBusy = true
        Task {
            do {
                try await ble.writeFindMyKeys(bundle)
                findMyEnabled = try? await ble.getFindMyStatus()
                findMyMessage = "密钥写入成功！"
                TVTheme.hapticSuccess()
            } catch {
                TVTheme.hapticError()
                findMyMessage = "写入失败: \(error.localizedDescription)"
            }
            findMyBusy = false
        }
    }
}
