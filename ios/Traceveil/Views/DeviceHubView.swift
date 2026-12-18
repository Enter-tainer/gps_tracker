import SwiftUI

struct DeviceHubView: View {
    @EnvironmentObject private var ble: BleManager
    @Binding var showDevicePicker: Bool

    enum SubTab: String, CaseIterable {
        case overview = "概览"
        case signal = "GNSS 信号"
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

                if subTab == .overview {
                    DashboardView(showDevicePicker: $showDevicePicker, embeddedInHub: true)
                } else {
                    GnssSignalView(sky: ble.skyModel, showDevicePicker: $showDevicePicker, embeddedInHub: true)
                }
            }
            .background(TVTheme.groupedBg)
            .navigationTitle(subTab == .overview ? "追踪器" : "GNSS 信号")
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    ConnectionPillButton(phase: ble.phase) {
                        showDevicePicker = true
                    }
                }
            }
        }
    }
}

// MARK: - Device A-GNSS (EPO) Card (Embedded at Bottom of Overview)

struct DeviceAgnssCard: View {
    @EnvironmentObject private var ble: BleManager

    @AppStorage(BleManager.agnssProfileKey) private var selectedProfileRaw: String = EpoProfile.threeDay.rawValue
    @State private var cachedEpo: CachedEpoBundle? = EpoCacheManager.shared.loadCached()
    @State private var fetchingCache = false
    @State private var pushingEpo = false
    @State private var isRefreshingStatus = false
    @State private var epoMessage: String?

    private let locationHelper = PhoneLocationHelper()

    private var selectedProfile: Binding<EpoProfile> {
        Binding(
            get: { EpoProfile(rawValue: selectedProfileRaw) ?? .threeDay },
            set: { selectedProfileRaw = $0.rawValue }
        )
    }

    private var isPushing: Bool {
        pushingEpo || ble.agnssAutoRenewing || ble.agnssTransferPhase.isActive
    }

    private var isBusy: Bool {
        fetchingCache || isPushing
    }

    private var isConnectedCasicV1: Bool {
        ble.phase.isConnected && !ble.isLc76gEpoSupported
    }

    var body: some View {
        TVCard {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Label("A-GNSS 星历加速", systemImage: "sparkles.tv.fill")
                            .font(.headline)
                            .foregroundStyle(TVTheme.indigo)
                        if ble.phase.isConnected {
                            Text(isConnectedCasicV1 ? "L76K · CASIC 实时星历" : "LC76G · Flash EPO 星历")
                                .font(.caption2.weight(.medium))
                                .foregroundStyle(.secondary)
                        }
                    }
                    Spacer()
                    if ble.agnssTransferPhase.isActive {
                        Text(ble.agnssAutoRenewing ? "自动续期中" : "推送中")
                            .font(.caption.weight(.semibold))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(Capsule().fill(TVTheme.indigo.opacity(0.15)))
                            .foregroundStyle(TVTheme.indigo)
                    } else if isConnectedCasicV1 {
                        let injecting = ble.agnssInfo?.state == .injecting || ble.agnssInfo?.state == .uploading
                        Text(injecting ? "注入中" : "实时按需")
                            .font(.caption.weight(.semibold))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(Capsule().fill((injecting ? TVTheme.indigo : TVTheme.sky).opacity(0.15)))
                            .foregroundStyle(injecting ? TVTheme.indigo : TVTheme.sky)
                    } else if let info = ble.agnssInfo {
                        let pill = statusPill(for: info)
                        Text(pill.text)
                            .font(.caption.weight(.semibold))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(Capsule().fill(pill.color.opacity(0.15)))
                            .foregroundStyle(pill.color)
                    }
                }

                // Single unified 2-stage transfer progress panel (replaces conflicting banners/spinners during push)
                if ble.agnssTransferPhase.isActive {
                    agnssTransferProgressPanel(ble.agnssTransferPhase)
                } else if isConnectedCasicV1 {
                    casicStatusBanner
                } else if ble.phase.isConnected, let info = ble.agnssInfo {
                    validityBanner(for: info)
                }

                if isConnectedCasicV1 {
                    HStack(spacing: 10) {
                        Button {
                            fetchAndPushCasic()
                        } label: {
                            HStack(spacing: 6) {
                                if isPushing {
                                    ProgressView().controlSize(.small).tint(.white)
                                    Text("CASIC 星历注入中…")
                                        .font(.subheadline.weight(.semibold))
                                        .lineLimit(1)
                                } else {
                                    Label("拉取并注入 CASIC 星历", systemImage: "bolt.horizontal.circle.fill")
                                        .font(.subheadline.weight(.semibold))
                                        .lineLimit(1)
                                }
                            }
                            .frame(maxWidth: .infinity)
                            .frame(height: 32)
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(TVTheme.indigo)
                        .disabled(!ble.phase.isConnected || isBusy)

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
                        .disabled(!ble.phase.isConnected || isBusy || isRefreshingStatus)
                        .accessibilityLabel("查询设备星历状态")
                    }
                } else {
                    // Auto-renew toggle (LC76G Flash EPO only)
                    HStack(spacing: 10) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("自动续期星历")
                                .font(.subheadline.weight(.medium))
                            Text("连上设备且任一星座剩余不足 24 小时、电量 ≥ 20% 时静默推送")
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                        Toggle("", isOn: $ble.autoRenewAgnss)
                            .labelsHidden()
                            .tint(TVTheme.indigo)
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .background(RoundedRectangle(cornerRadius: 12).fill(Color.primary.opacity(0.04)))

                    // Local offline EPO cache (LC76G Flash EPO only)
                    HStack(spacing: 10) {
                        Image(systemName: cachedEpo != nil ? "checkmark.icloud.fill" : "icloud.slash")
                            .foregroundStyle(cachedEpo != nil ? TVTheme.emerald : .secondary)
                        VStack(alignment: .leading, spacing: 2) {
                            if let cache = cachedEpo {
                                Text("离线星历已缓存 · \(Formatters.bytes(cache.data.count))")
                                    .font(.caption.weight(.semibold))
                                if let genDate = cache.manifest.generatedAtDate {
                                    Text("星历版本: \(genDate.formatted(date: .abbreviated, time: .shortened))")
                                        .font(.caption2)
                                        .foregroundStyle(.secondary)
                                } else {
                                    Text("缓存时间: \(cache.fetchedAt.formatted(date: .abbreviated, time: .shortened))")
                                        .font(.caption2)
                                        .foregroundStyle(.secondary)
                                }
                            } else {
                                Text("本机暂无离线星历缓存")
                                    .font(.caption.weight(.semibold))
                                Text("有网时自动或手动更新到本地，断网也能推给设备")
                                    .font(.caption2)
                                    .foregroundStyle(.secondary)
                            }
                        }
                        Spacer()
                        Button {
                            fetchEpoToCache()
                        } label: {
                            HStack(spacing: 4) {
                                if fetchingCache { ProgressView().controlSize(.mini) }
                                Text(fetchingCache ? "更新中" : "更新星历")
                                    .font(.caption.weight(.semibold))
                            }
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                        .disabled(isBusy)
                    }
                    .padding(10)
                    .background(RoundedRectangle(cornerRadius: 12).fill(Color.primary.opacity(0.04)))

                    Picker("推送周期", selection: selectedProfile) {
                        ForEach(EpoProfile.allCases) { p in
                            Text(p.title).tag(p)
                        }
                    }
                    .pickerStyle(.segmented)
                    .disabled(isBusy)

                    HStack(spacing: 10) {
                        Button {
                            pushEpoToDevice()
                        } label: {
                            HStack(spacing: 6) {
                                if isPushing {
                                    ProgressView().controlSize(.small).tint(.white)
                                    Text(ble.agnssAutoRenewing ? "自动续期中…" : "星历推送中…")
                                        .font(.subheadline.weight(.semibold))
                                        .lineLimit(1)
                                } else {
                                    Label("推送星历到设备", systemImage: "arrow.up.circle.fill")
                                        .font(.subheadline.weight(.semibold))
                                        .lineLimit(1)
                                }
                            }
                            .frame(maxWidth: .infinity)
                            .frame(height: 32)
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(TVTheme.indigo)
                        .disabled(!ble.phase.isConnected || isBusy || cachedEpo == nil)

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
                        .disabled(!ble.phase.isConnected || isBusy || isRefreshingStatus)
                        .accessibilityLabel("查询设备星历状态")
                    }
                }

                if !ble.agnssTransferPhase.isActive, let note = epoMessage ?? ble.agnssStatusNote {
                    Text(note)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
        .onAppear {
            cachedEpo = EpoCacheManager.shared.loadCached()
            if ble.phase.isConnected && ble.agnssInfo == nil {
                refreshAgnssStatus()
            }
            Task { await ble.refreshEpoCacheIfNeeded() }
        }
        .onChange(of: ble.phase) { _, newPhase in
            epoMessage = nil
            if newPhase.isConnected && ble.agnssInfo == nil {
                refreshAgnssStatus()
            }
        }
        .onChange(of: ble.agnssAutoRenewing) { _, renewing in
            if !renewing {
                cachedEpo = EpoCacheManager.shared.loadCached()
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: EpoCacheManager.cacheDidUpdateNotification)) { _ in
            cachedEpo = EpoCacheManager.shared.loadCached()
        }
    }

    private func statusPill(for info: AgnssInfo) -> (text: String, color: Color) {
        switch info.validityStatus() {
        case .injecting:
            return ("写入中", TVTheme.indigo)
        case .failed:
            return ("写入失败", TVTheme.rose)
        case .empty:
            return ("未注入", .secondary)
        case .expired:
            return ("已过期", TVTheme.rose)
        case .partialExpired:
            return ("需续期", TVTheme.amber)
        case .expiringSoon:
            return ("即将过期", TVTheme.amber)
        case .valid:
            return ("有效", TVTheme.emerald)
        case .verifiedNoTimestamp:
            return ("已生效", TVTheme.emerald)
        }
    }

    @ViewBuilder
    private func validityBanner(for info: AgnssInfo) -> some View {
        let status = info.validityStatus()
        let accent: Color = {
            switch status {
            case .valid, .verifiedNoTimestamp: return TVTheme.emerald
            case .expiringSoon, .partialExpired: return TVTheme.amber
            case .expired, .failed: return TVTheme.rose
            case .injecting: return TVTheme.indigo
            case .empty: return .secondary
            }
        }()
        let icon: String = {
            switch status {
            case .valid, .verifiedNoTimestamp: return "checkmark.seal.fill"
            case .expiringSoon, .partialExpired: return "clock.badge.exclamationmark"
            case .expired, .failed: return "exclamationmark.triangle.fill"
            case .injecting: return "arrow.triangle.2.circlepath"
            case .empty: return "moon.zzz"
            }
        }()

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                if status == .injecting {
                    ProgressView().controlSize(.small).tint(accent)
                } else {
                    Image(systemName: icon)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(accent)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text(info.headlineSummary())
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(status == .empty ? .secondary : .primary)
                    if let sub = info.sublineSummary() {
                        Text(sub)
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                }
                Spacer()
            }

            if info.hasVerifiedSets {
                let items = info.constellationValidities()
                HStack(spacing: 6) {
                    ForEach(items) { item in
                        constellationBadge(item, baseColor: constellationColor(item.label))
                    }
                }
            }
        }
        .padding(10)
        .background(
            RoundedRectangle(cornerRadius: 12)
                .fill(accent.opacity(status == .empty ? 0.05 : 0.09))
                .overlay(
                    RoundedRectangle(cornerRadius: 12)
                        .strokeBorder(accent.opacity(status == .empty ? 0.12 : 0.22), lineWidth: 1)
                )
        )
    }

    private func constellationColor(_ label: String) -> Color {
        switch label {
        case "GPS": return ConstellationId.gp.color
        case "BDS": return ConstellationId.gb.color
        case "GAL": return ConstellationId.ga.color
        default: return ConstellationId.gl.color
        }
    }

    private func constellationBadge(_ item: AgnssInfo.ConstellationValidity, baseColor: Color) -> some View {
        let tint: Color = item.isExpired ? TVTheme.rose : (item.isExpiringSoon ? TVTheme.amber : baseColor)
        return VStack(spacing: 2) {
            Text(item.label)
                .font(.system(size: 10, weight: .bold))
                .foregroundStyle(tint)
            Text(item.displayText)
                .font(.caption2.monospacedDigit())
                .foregroundStyle(item.isExpired ? TVTheme.rose : (item.sets == 0 ? .secondary : .primary))
                .lineLimit(1)
                .minimumScaleFactor(0.8)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 5)
        .padding(.horizontal, 2)
        .background(RoundedRectangle(cornerRadius: 8).fill(tint.opacity(0.11)))
    }

    private var casicStatusBanner: some View {
        let injecting = ble.agnssInfo?.state == .injecting || ble.agnssInfo?.state == .uploading
        let accent: Color = injecting ? TVTheme.indigo : TVTheme.sky
        return HStack(spacing: 8) {
            if injecting {
                ProgressView().controlSize(.small).tint(accent)
            } else {
                Image(systemName: "antenna.radiowaves.left.and.right")
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(accent)
            }
            VStack(alignment: .leading, spacing: 2) {
                if injecting, let info = ble.agnssInfo, info.totalRecords > 0 {
                    Text("正在注入 L76K (\(info.sentRecords)/\(info.totalRecords))")
                        .font(.subheadline.weight(.semibold))
                } else {
                    Text("V1 (L76K) 使用实时 CASIC 广播星历")
                        .font(.subheadline.weight(.semibold))
                }
                Text("写入模块 RAM（有效约 2–4 小时，不支持 Flash 持久存储或余量查询），出发前联网一键注入即可加速冷启动")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
            Spacer()
        }
        .padding(10)
        .background(
            RoundedRectangle(cornerRadius: 12)
                .fill(accent.opacity(0.08))
                .overlay(
                    RoundedRectangle(cornerRadius: 12)
                        .strokeBorder(accent.opacity(0.20), lineWidth: 1)
                )
        )
    }

    private func refreshAgnssStatus(userInitiated: Bool = false) {
        if userInitiated {
            TVTheme.hapticLight()
        }
        isRefreshingStatus = true
        Task {
            do {
                let info = try await ble.getAgnssInfo()
                if userInitiated {
                    TVTheme.hapticSuccess()
                    if info.isCasic {
                        epoMessage = info.state == .injecting
                            ? "L76K 正在注入 CASIC 星历 (\(info.sentRecords)/\(info.totalRecords))"
                            : "L76K 就绪（CASIC 实时模式，不支持剩余时长查询）"
                    } else {
                        epoMessage = "已刷新：\(info.headlineSummary())"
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

    @ViewBuilder
    private func agnssTransferProgressPanel(_ phase: AgnssTransferPhase) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            switch phase {
            case .idle:
                EmptyView()
            case .preparing(let msg):
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small).tint(TVTheme.indigo)
                    Text(msg)
                        .font(.subheadline.weight(.semibold))
                    Spacer()
                }
                ProgressView()
                    .progressViewStyle(.linear)
                    .tint(TVTheme.indigo)

            case .uploadingBle(let done, let total, let speed):
                let frac = total > 0 ? min(1.0, Double(done) / Double(total)) : 0
                HStack {
                    Text("阶段 1/2 · 蓝牙传输")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(TVTheme.indigo)
                    Spacer()
                    Text("\(Int((frac * 100).rounded()))%")
                        .font(.caption.weight(.bold).monospacedDigit())
                        .foregroundStyle(TVTheme.indigo)
                }
                ProgressView(value: frac)
                    .tint(TVTheme.indigo)
                HStack {
                    Text("\(Formatters.bytes(done)) / \(Formatters.bytes(total))")
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(.secondary)
                    Spacer()
                    if speed > 0 {
                        Text(Formatters.speedRate(speed))
                            .font(.caption2.monospacedDigit())
                            .foregroundStyle(.secondary)
                    }
                }

            case .writingFlash(let sent, let total):
                let hasProgress = total > 0 && sent > 0
                let frac = hasProgress ? min(1.0, Double(sent) / Double(total)) : 0
                HStack {
                    Text("阶段 2/2 · 写入芯片 Flash")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(TVTheme.indigo)
                    Spacer()
                    if hasProgress {
                        Text("\(Int((frac * 100).rounded()))%")
                            .font(.caption.weight(.bold).monospacedDigit())
                            .foregroundStyle(TVTheme.indigo)
                    } else {
                        ProgressView().controlSize(.mini).tint(TVTheme.indigo)
                    }
                }
                if hasProgress {
                    ProgressView(value: frac)
                        .tint(TVTheme.indigo)
                } else {
                    ProgressView()
                        .progressViewStyle(.linear)
                        .tint(TVTheme.indigo)
                }
                HStack {
                    Text(hasProgress ? "已写入 \(sent) / \(total) 条星历记录" : "正在擦除旧星历并准备写入…")
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(.secondary)
                    Spacer()
                }

            case .injectingCasic(let sent, let total):
                let hasProgress = total > 0 && sent > 0
                let frac = hasProgress ? min(1.0, Double(sent) / Double(total)) : 0
                HStack {
                    Text("阶段 2/2 · 注入 L76K 模块")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(TVTheme.indigo)
                    Spacer()
                    if hasProgress {
                        Text("\(Int((frac * 100).rounded()))%")
                            .font(.caption.weight(.bold).monospacedDigit())
                            .foregroundStyle(TVTheme.indigo)
                    } else {
                        ProgressView().controlSize(.mini).tint(TVTheme.indigo)
                    }
                }
                if hasProgress {
                    ProgressView(value: frac)
                        .tint(TVTheme.indigo)
                } else {
                    ProgressView()
                        .progressViewStyle(.linear)
                        .tint(TVTheme.indigo)
                }
                HStack {
                    Text(hasProgress ? "已发送 \(sent) / \(total) 条 CASIC 报文" : "正在唤醒 L76K 并注入星历…")
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(.secondary)
                    Spacer()
                }
            }
        }
        .padding(10)
        .background(
            RoundedRectangle(cornerRadius: 12)
                .fill(TVTheme.indigo.opacity(0.08))
                .overlay(
                    RoundedRectangle(cornerRadius: 12)
                        .strokeBorder(TVTheme.indigo.opacity(0.24), lineWidth: 1)
                )
        )
    }

    private func fetchEpoToCache() {
        TVTheme.hapticLight()
        fetchingCache = true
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
            fetchingCache = false
        }
    }

    private func pushEpoToDevice() {
        guard let cache = cachedEpo else { return }
        let profile = selectedProfile.wrappedValue
        TVTheme.hapticLight()
        pushingEpo = true
        epoMessage = nil
        ble.setAgnssPreparing("正在准备 \(profile.title) 星历与参考时间/位置…")
        Task {
            do {
                let sel = try EpoCodec.selectProfile(rawData: cache.data, manifest: cache.manifest, profile: profile)
                let loc = await locationHelper.requestOneShot(timeout: 3.0)
                let prepared = PreparedEpoUpload(
                    profile: profile,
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
                let settled = await ble.pollAgnssUntilSettled(timeoutSeconds: 60.0)
                if let settled, settled.state == .verifiedOk {
                    TVTheme.hapticSuccess()
                    epoMessage = "写入校验完成 · \(settled.headlineSummary())"
                } else if let settled, settled.state == .failed {
                    TVTheme.hapticError()
                    epoMessage = "LC76G 写入校验失败 (错误码 \(settled.lastError))"
                } else {
                    TVTheme.hapticSuccess()
                    epoMessage = "已下发至设备，请稍后点刷新确认结果"
                }
            } catch {
                ble.clearAgnssTransferPhase()
                TVTheme.hapticError()
                epoMessage = "推送失败: \(error.localizedDescription)"
            }
            pushingEpo = false
        }
    }

    private func fetchAndPushCasic() {
        TVTheme.hapticLight()
        pushingEpo = true
        epoMessage = nil
        ble.setAgnssPreparing("正在拉取 CASIC 实时星历与手机定位…")
        Task {
            do {
                let loc = await locationHelper.requestOneShot(timeout: 3.0)
                let packets = try await CasicAgnssCodec.fetchAndPrepare(location: loc)
                try await ble.uploadCasicAgnss(packets)
                _ = await ble.pollCasicAgnssUntilDone(totalPackets: packets.count, timeoutSeconds: 25.0)
                TVTheme.hapticSuccess()
                let posTag = loc != nil ? "（含参考位置）" : "（无定位，仅时间+星历）"
                epoMessage = "已注入 \(packets.count) 条 CASIC 星历报文\(posTag)"
            } catch {
                ble.clearAgnssTransferPhase()
                TVTheme.hapticError()
                epoMessage = "CASIC 注入失败: \(error.localizedDescription)"
            }
            pushingEpo = false
        }
    }
}
