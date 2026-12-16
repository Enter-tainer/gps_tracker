import SwiftUI

@main
struct TraceveilApp: App {
    @StateObject private var ble = BleManager()
    @StateObject private var trackStore = LocalTrackStore()
    @StateObject private var cloudAuth: CloudAuthManager
    @StateObject private var cloudSync: CloudSyncStore

    init() {
        let auth = CloudAuthManager()
        _cloudAuth = StateObject(wrappedValue: auth)
        _cloudSync = StateObject(wrappedValue: CloudSyncStore(auth: auth))
    }

    var body: some Scene {
        WindowGroup {
            RootTabView()
                .environmentObject(ble)
                .environmentObject(trackStore)
                .environmentObject(cloudAuth)
                .environmentObject(cloudSync)
        }
    }
}
