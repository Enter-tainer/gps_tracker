import SwiftUI

struct RootTabView: View {
    @EnvironmentObject private var ble: BleManager
    @EnvironmentObject private var trackStore: LocalTrackStore
    @Environment(\.scenePhase) private var scenePhase

    @State private var selectedTab = 0
    @State private var showDevicePicker = false

    var body: some View {
        TabView(selection: $selectedTab) {
            DashboardView(showDevicePicker: $showDevicePicker)
                .tabItem {
                    Label("仪表盘", systemImage: "gauge.with.dots.needle.67percent")
                }
                .tag(0)

            GnssSignalView(sky: ble.skyModel, showDevicePicker: $showDevicePicker)
                .tabItem {
                    Label("信号", systemImage: "antenna.radiowaves.left.and.right")
                }
                .tag(1)

            FilesView(showDevicePicker: $showDevicePicker)
                .tabItem {
                    Label("文件", systemImage: "folder.fill")
                }
                .tag(2)

            ToolsView(showDevicePicker: $showDevicePicker)
                .tabItem {
                    Label("工具", systemImage: "wrench.and.screwdriver.fill")
                }
                .tag(3)
        }
        .tint(TVTheme.sky)
        .sheet(isPresented: $showDevicePicker) {
            DevicePickerSheet()
                .presentationDetents([.medium, .large])
                .presentationDragIndicator(.visible)
        }
        .onAppear {
            ble.updateTelemetryDemand(
                appInForeground: scenePhase != .background,
                liveTabVisible: selectedTab == 0 || selectedTab == 1
            )
        }
        .onChange(of: scenePhase) { _, newPhase in
            switch newPhase {
            case .active:
                ble.updateTelemetryDemand(appInForeground: true, force: true)
            case .background:
                ble.updateTelemetryDemand(appInForeground: false)
            case .inactive:
                break
            @unknown default:
                break
            }
        }
        .onChange(of: selectedTab) { _, newTab in
            ble.updateTelemetryDemand(liveTabVisible: newTab == 0 || newTab == 1)
        }
    }
}
