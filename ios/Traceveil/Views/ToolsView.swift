import SwiftUI

struct ToolsView: View {
    @EnvironmentObject private var ble: BleManager
    @EnvironmentObject private var trackStore: LocalTrackStore
    @EnvironmentObject private var cloudAuth: CloudAuthManager
    @EnvironmentObject private var cloudSync: CloudSyncStore
    @Binding var showDevicePicker: Bool

    @State private var findMyEnabled: Bool?
    @State private var findMyBundle: FindMyKeyBundle?
    @State private var findMyBusy = false
    @State private var findMyMessage: String?
    @State private var showConfirmProvision = false

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 14) {
                    cloudSyncCard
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
        Task {
            if let enabled = try? await ble.getFindMyStatus() {
                findMyEnabled = enabled
            }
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
