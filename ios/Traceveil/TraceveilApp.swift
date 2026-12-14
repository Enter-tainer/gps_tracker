import SwiftUI

@main
struct TraceveilApp: App {
    @StateObject private var ble = BleManager()
    @StateObject private var trackStore = LocalTrackStore()

    var body: some Scene {
        WindowGroup {
            RootTabView()
                .environmentObject(ble)
                .environmentObject(trackStore)
        }
    }
}
