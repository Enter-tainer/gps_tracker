import CoreBluetooth
import SwiftUI

struct DevicePickerSheet: View {
    @EnvironmentObject private var ble: BleManager
    @Environment(\.dismiss) private var dismiss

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
                    } else if ble.discoveredDevices.isEmpty {
                        HStack(spacing: 12) {
                            ProgressView()
                            VStack(alignment: .leading, spacing: 2) {
                                Text("正在搜索附近 Traceveil 设备…")
                                    .font(.subheadline.weight(.medium))
                                Text("按一下设备侧键或晃动触发快速广播")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                        }
                        .padding(.vertical, 10)
                    } else {
                        ForEach(ble.discoveredDevices) { tracker in
                            Button {
                                TVTheme.hapticLight()
                                ble.connect(to: tracker)
                                dismiss()
                            } label: {
                                HStack(spacing: 12) {
                                    ZStack {
                                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                                            .fill(TVTheme.sky.opacity(0.14))
                                            .frame(width: 40, height: 40)
                                        Image(systemName: "location.north.line.fill")
                                            .foregroundStyle(TVTheme.sky)
                                    }
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(tracker.name)
                                            .font(.headline)
                                            .foregroundStyle(.primary)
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
                        Text("附近设备 (NUS)")
                        Spacer()
                        if case .scanning = ble.phase {
                            Text("扫描中")
                                .font(.caption2)
                                .foregroundStyle(TVTheme.sky)
                        }
                    }
                }

                Section("偏好设置") {
                    Toggle("启动时自动重连上次设备", isOn: $ble.autoReconnect)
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
                if ble.bluetoothState == .poweredOn && !ble.phase.isConnected {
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
