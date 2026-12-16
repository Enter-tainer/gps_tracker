import SwiftUI

struct DashboardView: View {
    @EnvironmentObject private var ble: BleManager
    @Binding var showDevicePicker: Bool
    var embeddedInHub: Bool = false

    @State private var busyAction: String?
    @State private var actionFeedback: String?
    @State private var showLiveMap = false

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
                if let up = ble.activeUploadProgress {
                    TransferProgressBanner(progress: up)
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
                            Label("重连 \(ble.lastDeviceName ?? "上次设备")", systemImage: "bolt.fill")
                                .font(.subheadline.weight(.semibold))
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

                Spacer()

                if let info, info.keepAliveRemainingS > 0 {
                    Label(Formatters.duration(UInt32(info.keepAliveRemainingS)), systemImage: "timer")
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
                            trail: ble.liveTrail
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

    private var quickControlsCard: some View {
        TVCard {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    Label("设备控制", systemImage: "bolt.circle.fill")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(TVTheme.sky)
                    Spacer()
                    if let msg = actionFeedback {
                        Text(msg)
                            .font(.caption2)
                            .foregroundStyle(TVTheme.emerald)
                            .lineLimit(1)
                    }
                }

                HStack(spacing: 10) {
                    Button {
                        runControl("正在唤醒 GPS…") {
                            try await ble.triggerGpsWakeup()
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
                        runControl("正在刷新…") {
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

                VStack(alignment: .leading, spacing: 6) {
                    Text("Keep-Alive 强制保持唤醒")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    HStack(spacing: 8) {
                        keepAliveChip(title: "关闭", minutes: 0)
                        keepAliveChip(title: "15 分", minutes: 15)
                        keepAliveChip(title: "30 分", minutes: 30)
                        keepAliveChip(title: "60 分", minutes: 60)
                    }
                }
            }
        }
    }

    private func keepAliveChip(title: String, minutes: UInt16) -> some View {
        Button {
            runControl("设置中…") {
                try await ble.setGpsKeepAlive(minutes: minutes)
                return minutes == 0 ? "已关闭 Keep-Alive" : "保持唤醒 \(minutes) 分钟"
            }
        } label: {
            Text(title)
                .font(.caption.weight(.semibold))
                .frame(maxWidth: .infinity)
                .padding(.vertical, 8)
        }
        .buttonStyle(.bordered)
        .tint(minutes == 0 ? .secondary : TVTheme.amber)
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
        Task {
            do {
                let feedback = try await work()
                TVTheme.hapticSuccess()
                actionFeedback = feedback
            } catch {
                TVTheme.hapticError()
                actionFeedback = error.localizedDescription
            }
            busyAction = nil
        }
    }
}
