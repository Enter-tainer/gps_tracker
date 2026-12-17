import SwiftUI

struct RootTabView: View {
    @EnvironmentObject private var ble: BleManager
    @EnvironmentObject private var trackStore: LocalTrackStore
    @EnvironmentObject private var cloudAuth: CloudAuthManager
    @EnvironmentObject private var cloudSync: CloudSyncStore
    @Environment(\.scenePhase) private var scenePhase

    @State private var selectedTab = 0
    @State private var showDevicePicker = false
    @State private var didInitialCloudRefresh = false
    @State private var pendingLocalReplay: StoredTrackRecord?

    var body: some View {
        TabView(selection: $selectedTab) {
            ExploreMapView(
                showDevicePicker: $showDevicePicker,
                pendingLocalReplay: $pendingLocalReplay
            ) {
                selectedTab = 3
            }
            .tabItem {
                Label("探索", systemImage: "map.fill")
            }
            .tag(0)

            DeviceHubView(showDevicePicker: $showDevicePicker)
                .tabItem {
                    Label("设备", systemImage: "antenna.radiowaves.left.and.right")
                }
                .tag(1)

            FilesView(showDevicePicker: $showDevicePicker) { record in
                pendingLocalReplay = record
                selectedTab = 0
            }
            .tabItem {
                Label("同步", systemImage: "arrow.triangle.2.circlepath.circle.fill")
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
            if !didInitialCloudRefresh && cloudAuth.isSignedIn {
                didInitialCloudRefresh = true
                Task { await cloudSync.refreshFromCloud(trackStore: trackStore) }
            }
            Task { await EpoCacheManager.shared.refreshIfStale() }
        }
        .onChange(of: scenePhase) { _, newPhase in
            switch newPhase {
            case .active:
                ble.updateTelemetryDemand(appInForeground: true, force: true)
                Task { await EpoCacheManager.shared.refreshIfStale() }
                ble.handleForegroundResumeAgnssCheck()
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
