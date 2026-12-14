import SwiftUI

struct RootTabView: View {
    @EnvironmentObject private var ble: BleManager
    @EnvironmentObject private var trackStore: LocalTrackStore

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
    }
}
