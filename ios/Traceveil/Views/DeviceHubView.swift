import SwiftUI

struct DeviceHubView: View {
    @EnvironmentObject private var ble: BleManager
    @Binding var showDevicePicker: Bool

    enum SubTab: String, CaseIterable {
        case overview = "概览"
        case signal = "GNSS 信号"
        case agnss = "A-GNSS"
    }

    @State private var subTab: SubTab = .overview

    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                Picker("设备视图", selection: $subTab) {
                    ForEach(SubTab.allCases, id: \.self) { t in
                        Text(t.rawValue).tag(t)
                    }
                }
                .pickerStyle(.segmented)
                .padding(.horizontal, 16)
                .padding(.vertical, 10)
                .background(TVTheme.groupedBg)

                switch subTab {
                case .overview:
                    DashboardView(showDevicePicker: $showDevicePicker, embeddedInHub: true)
                case .signal:
                    GnssSignalView(sky: ble.skyModel, showDevicePicker: $showDevicePicker, embeddedInHub: true)
                case .agnss:
                    DeviceAgnssPanelView()
                }
            }
            .background(TVTheme.groupedBg)
            .navigationTitle(navigationTitle)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    ConnectionPillButton(phase: ble.phase) {
                        showDevicePicker = true
                    }
                }
            }
        }
    }

    private var navigationTitle: String {
        switch subTab {
        case .overview: return "追踪器"
        case .signal: return "GNSS 信号"
        case .agnss: return "A-GNSS 星历"
        }
    }
}

// MARK: - Device A-GNSS (EPO) Panel

struct DeviceAgnssPanelView: View {
    @EnvironmentObject private var ble: BleManager

    @State private var selectedProfile: EpoProfile = .threeDay
    @State private var cachedEpo: CachedEpoBundle? = EpoCacheManager.shared.loadCached()
    @State private var agnssInfo: AgnssInfo?
    @State private var epoBusy = false
    @State private var isRefreshingStatus = false
    @State private var epoMessage: String?

    private let locationHelper = PhoneLocationHelper()

    var body: some View {
        ScrollView {
            VStack(spacing: 14) {
                if let up = ble.activeUploadProgress {
                    TransferProgressBanner(progress: up)
                }

                agnssCard
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 12)
        }
        .background(TVTheme.groupedBg)
        .onAppear {
            cachedEpo = EpoCacheManager.shared.loadCached()
            if ble.phase.isConnected {
                refreshAgnssStatus()
            }
        }
        .onChange(of: ble.phase) { _, newPhase in
            if newPhase.isConnected {
                refreshAgnssStatus()
            }
        }
    }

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
                        refreshAgnssStatus(userInitiated: true)
                    } label: {
                        Group {
                            if isRefreshingStatus {
                                ProgressView().controlSize(.small)
                            } else {
                                Image(systemName: "arrow.clockwise")
                                    .font(.subheadline.weight(.semibold))
                            }
                        }
                        .frame(width: 32, height: 32)
                    }
                    .buttonStyle(.bordered)
                    .disabled(!ble.phase.isConnected || epoBusy || isRefreshingStatus)
                    .accessibilityLabel("查询设备星历状态")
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

    private func refreshAgnssStatus(userInitiated: Bool = false) {
        if userInitiated {
            TVTheme.hapticLight()
        }
        isRefreshingStatus = true
        Task {
            do {
                let info = try await ble.getAgnssInfo()
                agnssInfo = info
                if userInitiated {
                    TVTheme.hapticSuccess()
                    let total = Int(info.verifiedGps) + Int(info.verifiedBds) + Int(info.verifiedGalileo) + Int(info.verifiedGlonass)
                    if total > 0 {
                        epoMessage = "设备星历状态：\(info.state.label)（GPS \(info.verifiedGps) / BDS \(info.verifiedBds) / GAL \(info.verifiedGalileo) / GLO \(info.verifiedGlonass) 组）"
                    } else {
                        epoMessage = "设备星历状态：\(info.state.label)（当前暂无已校验星历组）"
                    }
                }
            } catch {
                if userInitiated {
                    TVTheme.hapticError()
                    epoMessage = "查询设备星历状态失败: \(error.localizedDescription)"
                }
            }
            isRefreshingStatus = false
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
}
