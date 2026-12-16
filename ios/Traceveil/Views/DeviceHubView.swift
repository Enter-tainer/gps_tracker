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
