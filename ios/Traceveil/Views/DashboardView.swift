import SwiftUI

struct DashboardView: View {
    @EnvironmentObject private var ble: BleManager
    @Binding var showDevicePicker: Bool
    var embeddedInHub: Bool = false

    @State private var busyAction: String?
    @State private var actionFeedback: String?
    @State private var actionIsError = false
    @State private var showLiveMap = false
    @AppStorage("traceveil.keepAlive.customMin") private var customKeepAliveMinutes: Int = 180

    var body: some View {
        if embeddedInHub {
            dashboardScrollContent
                .sheet(isPresented: $showLiveMap) {
                    LiveTrackerMapSheet()
                }
        } else {
            NavigationStack {
                dashboardScrollContent
                    .navigationTitle("Traceveil")
                    .toolbar {
                        ToolbarItem(placement: .topBarTrailing) {
                            ConnectionPillButton(phase: ble.phase) {
                                showDevicePicker = true
                            }
                        }
                    }
                    .sheet(isPresented: $showLiveMap) {
                        LiveTrackerMapSheet()
                    }
            }
        }
    }

    private var dashboardScrollContent: some View {
        ScrollView {
            VStack(spacing: 14) {
                if let dl = ble.activeDownloadProgress {
                    TransferProgressBanner(progress: dl) {
                        Task { await ble.abortDownload() }
                    }
                }

                if !ble.phase.isConnected {
                    disconnectedHero
                    DeviceAgnssCard()
                } else {
                    connectedHeroCard
                    telemetryGrid
                    coordinatesCard
                    quickControlsCard
                    DeviceAgnssCard()
                    if let hello = ble.helloInfo {
                        capabilitiesFooter(hello)
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 12)
        }
        .background(TVTheme.groupedBg)
    }
}

// MARK: - Dashboard sections

extension DashboardView {
    // MARK: - Disconnected State

    private var disconnectedHero: some View {
        TVCard {
            VStack(spacing: 18) {
                ZStack {
                    Circle()
                        .fill(TVTheme.sky.opacity(0.12))
                        .frame(width: 78, height: 78)
                    Circle()
                        .strokeBorder(TVTheme.sky.opacity(0.28), lineWidth: 1.5)
                        .frame(width: 78, height: 78)
                    Image(systemName: "dot.radiowaves.left.and.right")
                        .font(.system(size: 32, weight: .medium))
                        .foregroundStyle(TVTheme.sky)
                }
                .padding(.top, 6)

                VStack(spacing: 6) {
                    Text(ble.phase == .disconnected ? "未连接到追踪器" : ble.phase.displayText)
                        .font(.title3.weight(.bold))
                    Text("纯本地离线控制台 · 直接通过 CoreBluetooth 连接设备，无需网络即可查看状态、诊断信号与导出 GPX")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                }

                HStack(spacing: 10) {
                    if ble.hasRememberedDevice {
                        Button {
                            TVTheme.hapticLight()
                            ble.reconnectLastDevice()
                        } label: {
                            Label("重连", systemImage: "bolt.fill")
                                .font(.subheadline.weight(.semibold))
                                .lineLimit(1)
                                .frame(maxWidth: .infinity)
                                .padding(.vertical, 12)
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(TVTheme.sky)
                    }

                    Button {
                        TVTheme.hapticLight()
                        showDevicePicker = true
                    } label: {
                        Label("扫描附近设备", systemImage: "magnifyingglass")
                            .font(.subheadline.weight(.semibold))
                            .lineLimit(1)
                            .minimumScaleFactor(0.85)
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 12)
                    }
                    .buttonStyle(.bordered)
                }
            }
        }
    }

    // MARK: - Connected Hero Card

    private var connectedHeroCard: some View {
        let info = ble.sysInfo
        let state = info?.gpsState ?? .initializing
        let accent = TVTheme.gpsStateColor(state)

        return VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .center) {
                HStack(spacing: 6) {
                    Circle()
                        .fill(accent)
                        .frame(width: 9, height: 9)
                    Text(state.label)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(accent)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(Capsule().fill(accent.opacity(0.15)))

                if let info {
                    Label(info.isStationary ? "静止" : "运动中", systemImage: info.isStationary ? "moon.zzz.fill" : "figure.walk")
                        .font(.caption.weight(.medium))
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 9)
                        .padding(.vertical, 5)
                        .background(Capsule().fill(Color.primary.opacity(0.06)))
                }

                if let hwBadge = ble.hardwareRevisionBadge {
                    Text(hwBadge)
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(ble.isBoardV2 ? TVTheme.sky : TVTheme.indigo)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 4)
                        .background(Capsule().fill((ble.isBoardV2 ? TVTheme.sky : TVTheme.indigo).opacity(0.12)))
                }

                Spacer()

                if let info, info.keepAliveRemainingS > 0 {
                    Label(Formatters.countdown(UInt32(info.keepAliveRemainingS)), systemImage: "timer")
                        .font(.caption.weight(.semibold).monospacedDigit())
                        .foregroundStyle(TVTheme.amber)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 4)
                        .background(Capsule().fill(TVTheme.amber.opacity(0.15)))
                }
            }

            HStack(alignment: .firstTextBaseline, spacing: 8) {
                if let info, info.locationValid {
                    Text(String(format: "%.1f", max(0, info.speed)))
                        .font(.system(size: 52, weight: .bold, design: .rounded))
                        .monospacedDigit()
                    Text("km/h")
                        .font(.headline.weight(.medium))
                        .foregroundStyle(.secondary)
                } else {
                    Text(info?.formattedLocalTime ?? "--:--:--")
                        .font(.system(size: 44, weight: .bold, design: .rounded))
                        .monospacedDigit()
                }
                Spacer()
                VStack(alignment: .trailing, spacing: 4) {
                    if let info, info.locationValid {
                        Text("\(Formatters.compassDirection(info.course)) \(Int(info.course.rounded()))°")
                            .font(.subheadline.weight(.semibold).monospacedDigit())
                        Text(info.formattedLocalTime)
                            .font(.caption.monospacedDigit())
                            .foregroundStyle(.secondary)
                    } else {
                        Text(info?.formattedLocalDate ?? "等待时钟同步")
                            .font(.caption.monospacedDigit())
                            .foregroundStyle(.secondary)
                    }
                    if let updated = ble.lastSysInfoAt {
                        Text("实时 · \(updated.formatted(date: .omitted, time: .standard))")
                            .font(.caption2.monospacedDigit())
                            .foregroundStyle(.tertiary)
                    }
                }
            }
        }
        .padding(18)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: 22, style: .continuous)
                .fill(TVTheme.surface)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 22, style: .continuous)
                .strokeBorder(accent.opacity(0.28), lineWidth: 1.2)
        )
    }

    // MARK: - Telemetry Grid

    private var telemetryGrid: some View {
        let info = ble.sysInfo
        let batPct = info.map { Int($0.batteryPercent) } ?? 0
        let batColor: Color = batPct <= 20 ? TVTheme.rose : (batPct <= 45 ? TVTheme.amber : TVTheme.emerald)
        let epeText = ble.skyModel.lastEpe.map { String(format: "±%.1f m", $0.epe2dM) }

        return LazyVGrid(columns: [GridItem(.flexible(), spacing: 12), GridItem(.flexible(), spacing: 12)], spacing: 12) {
            MetricTile(
                icon: batPct <= 20 ? "battery.25" : (batPct <= 60 ? "battery.50" : "battery.100"),
                iconColor: batColor,
                title: "电池电量",
                value: info != nil ? "\(batPct)%" : "--",
                detail: info.map { String(format: "%.2f V", $0.batteryVoltage) }
            )

            MetricTile(
                icon: "antenna.radiowaves.left.and.right",
                iconColor: TVTheme.sky,
                title: "卫星 / 精度",
                value: info != nil ? "\(info!.satellites) 颗" : "--",
                detail: epeText ?? info.map { $0.hdop < 99 ? String(format: "HDOP %.1f", $0.hdop) : "HDOP --" }
            )

            MetricTile(
                icon: "mountain.2.fill",
                iconColor: TVTheme.indigo,
                title: "海拔高度",
                value: (info?.locationValid == true) ? String(format: "%.1f m", info!.altitude) : "--",
                detail: (info?.pressurePa.isFinite == true && (info?.pressurePa ?? 0) > 1000)
                    ? String(format: "%.1f hPa", info!.pressurePa / 100.0)
                    : "GNSS 椭球高"
            )

            MetricTile(
                icon: "thermometer.medium",
                iconColor: TVTheme.amber,
                title: "板载温度",
                value: (info?.temperatureC.isFinite == true) ? String(format: "%.1f °C", info!.temperatureC) : "--",
                detail: info?.isStationary == true ? "IMU 静止" : "IMU 活跃"
            )
        }
    }

    // MARK: - Coordinates Card

    private var coordinatesCard: some View {
        let info = ble.sysInfo
        return TVCard {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Label("实时坐标", systemImage: "location.fill")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(TVTheme.emerald)
                    Spacer()
                    if let info, info.locationValid {
                        Button {
                            let text = String(format: "%.6f, %.6f", info.latitude, info.longitude)
                            UIPasteboard.general.string = text
                            TVTheme.hapticSuccess()
                            actionFeedback = "已复制坐标 \(text)"
                        } label: {
                            Label("复制", systemImage: "doc.on.doc")
                                .font(.caption.weight(.medium))
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.mini)
                    }
                }

                if let info, info.locationValid {
                    Button {
                        TVTheme.hapticLight()
                        showLiveMap = true
                    } label: {
                        LiveMiniMapPreview(
                            latitude: info.latitude,
                            longitude: info.longitude,
                            course: info.course,
                            speedKmh: info.speed,
                            epeMeters: ble.skyModel.lastEpe?.epe2dM,
                            trailSegments: ble.liveTrailSegments
                        )
                    }
                    .buttonStyle(.plain)

                    HStack(spacing: 16) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("纬度 LAT (WGS-84)")
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                            Text(String(format: "%.6f°", info.latitude))
                                .font(.body.weight(.semibold).monospaced())
                        }
                        Spacer()
                        VStack(alignment: .trailing, spacing: 2) {
                            Text("经度 LON")
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                            Text(String(format: "%.6f°", info.longitude))
                                .font(.body.weight(.semibold).monospaced())
                        }
                    }
                } else {
                    Text("尚未获取有效定位（可在「信号」页查看实时卫星信噪比与天空图）")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
    }

    // MARK: - Quick Controls Card

    private static let keepAlivePresets: [(title: String, minutes: UInt16)] = [
        ("30 分", 30),
        ("1 小时", 60),
        ("2 小时", 120),
        ("4 小时", 240),
        ("8 小时", 480),
        ("12 小时", 720)
    ]

    private var quickControlsCard: some View {
        let remainingS = ble.sysInfo?.keepAliveRemainingS ?? 0
        let isKeepAliveActive = remainingS > 0

        return TVCard {
            VStack(alignment: .leading, spacing: 12) {
                HStack(spacing: 6) {
                    Label("设备控制", systemImage: "bolt.circle.fill")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(TVTheme.sky)
                    Spacer()
                    if let busy = busyAction {
                        HStack(spacing: 4) {
                            ProgressView().controlSize(.mini)
                            Text(busy)
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                        }
                    } else if let msg = actionFeedback {
                        Text(msg)
                            .font(.caption2.weight(.medium))
                            .foregroundStyle(actionIsError ? TVTheme.rose : TVTheme.emerald)
                            .lineLimit(1)
                    }
                }

                HStack(spacing: 10) {
                    Button {
                        runControl("唤醒中…") {
                            try await ble.triggerGpsWakeup()
                            _ = try? await ble.fetchSysInfo()
                            return "已唤醒 GPS"
                        }
                    } label: {
                        Label("立即唤醒 GPS", systemImage: "sun.max.fill")
                            .font(.subheadline.weight(.semibold))
                            .lineLimit(1)
                            .frame(maxWidth: .infinity)
                            .frame(height: 32)
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(TVTheme.emerald)
                    .disabled(busyAction != nil)

                    Button {
                        runControl("刷新中…") {
                            _ = try await ble.fetchSysInfo()
                            return "状态已刷新"
                        }
                    } label: {
                        Image(systemName: "arrow.clockwise")
                            .font(.subheadline.weight(.semibold))
                            .frame(width: 32, height: 32)
                    }
                    .buttonStyle(.bordered)
                    .disabled(busyAction != nil)
                }

                if ble.helloInfo?.capabilities.contains(.trackProfile) == true {
                    Divider()

                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            Label("导航模式 (Profile)", systemImage: ble.trackProfile?.icon ?? "slider.horizontal.3")
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(TVTheme.indigo)
                            Spacer()
                            if let cur = ble.trackProfile {
                                Text(cur.title)
                                    .font(.caption2.weight(.semibold))
                                    .foregroundStyle(TVTheme.indigo)
                            }
                        }

                        HStack(spacing: 8) {
                            ForEach([TrackProfile.walk, .auto, .flight]) { profile in
                                let isSelected = ble.trackProfile == profile
                                Button {
                                    guard !isSelected else { return }
                                    runControl("切换模式…") {
                                        let applied = try await ble.setTrackProfile(profile)
                                        return "已切换为\(applied.title)"
                                    }
                                } label: {
                                    HStack(spacing: 4) {
                                        Image(systemName: profile.icon)
                                            .font(.caption2.weight(.semibold))
                                        Text(profile.shortTitle)
                                            .font(.caption.weight(.semibold))
                                            .lineLimit(1)
                                            .minimumScaleFactor(0.8)
                                    }
                                    .frame(maxWidth: .infinity)
                                    .padding(.vertical, 8)
                                }
                                .buttonStyle(.borderedProminent)
                                .tint(isSelected ? TVTheme.indigo : Color.primary.opacity(0.08))
                                .foregroundStyle(isSelected ? .white : .primary)
                                .disabled(busyAction != nil)
                            }
                        }

                        if let cur = ble.trackProfile {
                            Text(cur.hint)
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                        }
                    }
                }

                if ble.helloInfo?.capabilities.contains(.displayBrightness) == true {
                    Divider()

                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            Label("屏幕亮度 (OLED)", systemImage: ble.displayBrightness?.icon ?? "sun.horizon.fill")
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(TVTheme.amber)
                            Spacer()
                            if let cur = ble.displayBrightness {
                                Text(cur.title)
                                    .font(.caption2.weight(.semibold))
                                    .foregroundStyle(TVTheme.amber)
                            }
                        }

                        HStack(spacing: 8) {
                            ForEach(DisplayBrightnessMode.allCases) { mode in
                                let isSelected = ble.displayBrightness == mode
                                Button {
                                    guard !isSelected else { return }
                                    runControl("切换亮度…") {
                                        let applied = try await ble.setDisplayBrightness(mode)
                                        return "屏幕亮度已切换为\(applied.title)"
                                    }
                                } label: {
                                    HStack(spacing: 4) {
                                        Image(systemName: mode.icon)
                                            .font(.caption2.weight(.semibold))
                                        Text(mode.shortTitle)
                                            .font(.caption.weight(.semibold))
                                            .lineLimit(1)
                                            .minimumScaleFactor(0.8)
                                    }
                                    .frame(maxWidth: .infinity)
                                    .padding(.vertical, 8)
                                }
                                .buttonStyle(.borderedProminent)
                                .tint(isSelected ? TVTheme.amber : Color.primary.opacity(0.08))
                                .foregroundStyle(isSelected ? .white : .primary)
                                .disabled(busyAction != nil)
                            }
                        }

                        if let cur = ble.displayBrightness {
                            Text(cur.hint)
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                        }
                    }
                }

                Divider()

                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Label("Keep-Alive 强制保活", systemImage: "timer")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(isKeepAliveActive ? TVTheme.amber : .secondary)
                        Spacer()
                        if isKeepAliveActive {
                            Text("剩余 \(Formatters.countdown(UInt32(remainingS)))")
                                .font(.caption.weight(.bold).monospacedDigit())
                                .foregroundStyle(TVTheme.amber)
                                .padding(.horizontal, 8)
                                .padding(.vertical, 3)
                                .background(Capsule().fill(TVTheme.amber.opacity(0.15)))
                        } else {
                            Text("未开启")
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                        }
                    }

                    if isKeepAliveActive {
                        Button(role: .destructive) {
                            applyKeepAlive(minutes: 0)
                        } label: {
                            Label("关闭 Keep-Alive", systemImage: "stop.circle.fill")
                                .font(.caption.weight(.semibold))
                                .frame(maxWidth: .infinity)
                                .padding(.vertical, 6)
                        }
                        .buttonStyle(.bordered)
                        .tint(TVTheme.rose)
                        .disabled(busyAction != nil)
                    }

                    LazyVGrid(
                        columns: Array(repeating: GridItem(.flexible(), spacing: 8), count: 3),
                        spacing: 8
                    ) {
                        ForEach(Self.keepAlivePresets, id: \.minutes) { preset in
                            keepAliveChip(title: preset.title, minutes: preset.minutes)
                        }
                    }

                    HStack(spacing: 8) {
                        Stepper(
                            value: $customKeepAliveMinutes,
                            in: 15 ... 720,
                            step: 15
                        ) {
                            Text("自定义 \(formatMinutesLabel(customKeepAliveMinutes))")
                                .font(.caption.weight(.medium).monospacedDigit())
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .minimumScaleFactor(0.85)
                        }
                        Button {
                            applyKeepAlive(minutes: UInt16(max(1, min(720, customKeepAliveMinutes))))
                        } label: {
                            Text("启用")
                                .font(.caption.weight(.semibold))
                                .padding(.horizontal, 6)
                                .padding(.vertical, 4)
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(TVTheme.amber)
                        .controlSize(.small)
                        .disabled(busyAction != nil)
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .background(RoundedRectangle(cornerRadius: 10).fill(Color.primary.opacity(0.04)))
                }
            }
        }
    }

    private func formatMinutesLabel(_ minutes: Int) -> String {
        if minutes >= 60, minutes % 60 == 0 {
            return "\(minutes / 60) 小时"
        }
        if minutes > 60 {
            return "\(minutes / 60)h \(minutes % 60)m"
        }
        return "\(minutes) 分钟"
    }

    private func applyKeepAlive(minutes: UInt16) {
        runControl("设置保活…") {
            let info = try await ble.setGpsKeepAlive(minutes: minutes)
            if minutes == 0 {
                return "已关闭 Keep-Alive"
            }
            if let info, info.keepAliveRemainingS == 0 {
                throw BleMuxError.busy("设备未响应保活（请检查电量是否过低）")
            }
            return "已开启保活 \(formatMinutesLabel(Int(minutes)))"
        }
    }

    private func keepAliveChip(title: String, minutes: UInt16) -> some View {
        Button {
            applyKeepAlive(minutes: minutes)
        } label: {
            Text(title)
                .font(.caption.weight(.semibold))
                .lineLimit(1)
                .minimumScaleFactor(0.85)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 7)
        }
        .buttonStyle(.bordered)
        .tint(TVTheme.amber)
        .disabled(busyAction != nil)
    }

    private func capabilitiesFooter(_ hello: HelloInfo) -> some View {
        HStack {
            Text("Mux v\(hello.protoVersion) · MTU \(hello.attMtu)")
                .font(.caption2.monospacedDigit())
                .foregroundStyle(.secondary)
            Spacer()
            Text(hello.capabilities.labels.joined(separator: " · "))
                .font(.caption2)
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
        .padding(.horizontal, 6)
    }

    private func runControl(_ label: String, work: @escaping () async throws -> String) {
        TVTheme.hapticLight()
        busyAction = label
        actionIsError = false
        Task {
            do {
                let feedback = try await work()
                TVTheme.hapticSuccess()
                actionIsError = false
                actionFeedback = feedback
            } catch {
                TVTheme.hapticError()
                actionIsError = true
                actionFeedback = error.localizedDescription
            }
            busyAction = nil
        }
    }
}
