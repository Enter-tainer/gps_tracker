import CoreBluetooth
import SwiftUI

struct DevicePickerSheet: View {
    @EnvironmentObject private var ble: BleManager
    @Environment(\.dismiss) private var dismiss
    @AppStorage("traceveil.picker.showAllNus") private var showAllNusDevices = false

    private var visibleDevices: [DiscoveredTracker] {
        let filtered = showAllNusDevices
            ? ble.discoveredDevices
            : ble.discoveredDevices.filter(\.isMgtTracker)
        return filtered
    }

    private var hiddenOtherCount: Int {
        ble.discoveredDevices.filter { !$0.isMgtTracker }.count
    }

    var body: some View {
        NavigationStack {
            List {
                // Current connection section
                if case .connected(let name) = ble.phase {
                    Section("当前已连接") {
                        HStack(spacing: 12) {
                            Image(systemName: "checkmark.circle.fill")
                                .font(.title2)
                                .foregroundStyle(TVTheme.emerald)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(name)
                                    .font(.headline)
                                if let hello = ble.helloInfo {
                                    Text("Mux v\(hello.protoVersion) · MTU \(hello.attMtu) · \(hello.capabilities.labels.joined(separator: " · "))")
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                            }
                            Spacer()
                            Button("断开", role: .destructive) {
                                TVTheme.hapticLight()
                                ble.disconnect()
                                if ble.bluetoothState == .poweredOn {
                                    ble.startScanning()
                                }
                            }
                            .buttonStyle(.bordered)
                        }
                        .padding(.vertical, 4)
                    }
                } else if ble.hasRememberedDevice {
                    Section("上次设备") {
                        Button {
                            TVTheme.hapticLight()
                            ble.reconnectLastDevice()
                            dismiss()
                        } label: {
                            HStack(spacing: 12) {
                                Image(systemName: "arrow.triangle.2.circlepath.circle.fill")
                                    .font(.title2)
                                    .foregroundStyle(TVTheme.sky)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(ble.lastDeviceName ?? "Traceveil Tracker")
                                        .font(.headline)
                                        .foregroundStyle(.primary)
                                    Text("一键快速重连")
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                                Spacer()
                                Image(systemName: "chevron.right")
                                    .font(.caption.weight(.semibold))
                                    .foregroundStyle(.tertiary)
                            }
                        }
                    }
                }

                // Nearby devices
                Section {
                    if ble.bluetoothState != .poweredOn {
                        HStack(spacing: 10) {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .foregroundStyle(TVTheme.amber)
                            Text(bluetoothHint)
                                .font(.subheadline)
                                .foregroundStyle(.secondary)
                        }
                        .padding(.vertical, 8)
                    } else if visibleDevices.isEmpty {
                        HStack(spacing: 12) {
                            if ble.isScanning {
                                ProgressView()
                            } else {
                                Image(systemName: "antenna.radiowaves.left.and.right.slash")
                                    .foregroundStyle(.secondary)
                            }
                            VStack(alignment: .leading, spacing: 2) {
                                Text(ble.isScanning ? "正在搜索附近 MGT Tracker…" : "未在扫描")
                                    .font(.subheadline.weight(.medium))
                                Text(ble.isScanning
                                     ? "按一下设备侧键或晃动触发快速广播"
                                     : "点击右上角刷新按钮开始搜索附近设备")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                            Spacer()
                            if !ble.isScanning {
                                Button("扫描") {
                                    TVTheme.hapticLight()
                                    ble.startScanning()
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                            }
                        }
                        .padding(.vertical, 10)
                    } else {
                        ForEach(visibleDevices) { tracker in
                            Button {
                                TVTheme.hapticLight()
                                ble.connect(to: tracker)
                                dismiss()
                            } label: {
                                HStack(spacing: 12) {
                                    ZStack {
                                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                                            .fill((tracker.isMgtTracker ? TVTheme.sky : Color.secondary).opacity(0.14))
                                            .frame(width: 40, height: 40)
                                        Image(systemName: tracker.isMgtTracker ? "location.north.line.fill" : "dot.radiowaves.left.and.right")
                                            .foregroundStyle(tracker.isMgtTracker ? TVTheme.sky : .secondary)
                                    }
                                    VStack(alignment: .leading, spacing: 3) {
                                        HStack(spacing: 6) {
                                            Text(tracker.name)
                                                .font(.headline)
                                                .foregroundStyle(.primary)
                                                .lineLimit(1)
                                            if let hw = tracker.hardwareTag {
                                                Text(hw)
                                                    .font(.system(size: 10, weight: .bold))
                                                    .foregroundStyle(hw == "V2" ? TVTheme.sky : TVTheme.indigo)
                                                    .padding(.horizontal, 6)
                                                    .padding(.vertical, 2)
                                                    .background(Capsule().fill((hw == "V2" ? TVTheme.sky : TVTheme.indigo).opacity(0.14)))
                                            }
                                        }
                                        Text(tracker.id.uuidString.prefix(13) + "…")
                                            .font(.caption.monospaced())
                                            .foregroundStyle(.secondary)
                                    }
                                    Spacer()
                                    VStack(alignment: .trailing, spacing: 3) {
                                        RssiBars(rssi: tracker.rssi)
                                        Text("\(tracker.rssi) dBm")
                                            .font(.caption2.monospacedDigit())
                                            .foregroundStyle(.secondary)
                                    }
                                }
                                .padding(.vertical, 2)
                            }
                        }
                    }
                } header: {
                    HStack {
                        Text(showAllNusDevices ? "附近设备 (全部 NUS)" : "附近 MGT 设备")
                        Spacer()
                        if ble.isScanning {
                            HStack(spacing: 4) {
                                ProgressView().controlSize(.mini)
                                Text("扫描中")
                                    .font(.caption2)
                                    .foregroundStyle(TVTheme.sky)
                            }
                        }
                    }
                } footer: {
                    if !showAllNusDevices && hiddenOtherCount > 0 {
                        Text("已过滤 \(hiddenOtherCount) 台非 MGT / 未命名 NUS 蓝牙设备")
                    }
                }

                Section("偏好设置") {
                    Toggle("启动时自动重连上次设备", isOn: $ble.autoReconnect)
                    Toggle("显示其他 NUS 蓝牙设备", isOn: $showAllNusDevices)
                }
            }
            .navigationTitle("蓝牙设备")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Button("关闭") { dismiss() }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        TVTheme.hapticLight()
                        ble.startScanning()
                    } label: {
                        Image(systemName: "arrow.clockwise")
                    }
                    .disabled(ble.bluetoothState != .poweredOn)
                }
            }
            .onAppear {
                if ble.bluetoothState == .poweredOn {
                    ble.startScanning()
                }
            }
            .onChange(of: ble.bluetoothState) { _, newState in
                if newState == .poweredOn && !ble.isScanning {
                    ble.startScanning()
                }
            }
            .onDisappear {
                ble.stopScanning()
            }
        }
    }

    private var bluetoothHint: String {
        switch ble.bluetoothState {
        case .poweredOff: return "系统蓝牙已关闭，请在控制中心打开蓝牙"
        case .unauthorized: return "未授予蓝牙权限，请在系统设置中允许 Traceveil 使用蓝牙"
        case .unsupported: return "当前设备不支持低功耗蓝牙"
        default: return "正在初始化蓝牙状态…"
        }
    }
}
