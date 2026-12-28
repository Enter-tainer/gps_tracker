import CoreBluetooth
import Foundation
import UIKit

// MARK: - Discovered Device & Log Types

struct DiscoveredTracker: Identifiable, Hashable {
    let id: UUID
    let name: String
    let hasRealName: Bool
    let isMgtTracker: Bool
    let rssi: Int
    let lastSeen: Date

    var hardwareTag: String? {
        if name.contains("V2-") || name.contains("V2 ") { return "V2" }
        if name.contains("V1-") || name.contains("V1 ") { return "V1" }
        return nil
    }
}

struct BleLogEntry: Identifiable {
    enum Level { case info, ok, warn, error }
    let id = UUID()
    let time: Date
    let level: Level
    let message: String
}

struct TransferProgress: Sendable {
    let label: String
    let bytesDone: Int
    let bytesTotal: Int
    let bytesPerSec: Double

    var fraction: Double {
        guard bytesTotal > 0 else { return 0 }
        return min(1.0, Double(bytesDone) / Double(bytesTotal))
    }
}

enum AgnssTransferPhase: Equatable, Sendable {
    case idle
    case preparing(String)
    case uploadingBle(bytesDone: Int, bytesTotal: Int, bytesPerSec: Double)
    case writingFlash(sentRecords: Int, totalRecords: Int)
    case injectingCasic(sentRecords: Int, totalRecords: Int)

    var isActive: Bool {
        self != .idle
    }
}

enum ConnectionPhase: Equatable {
    case disconnected
    case scanning
    case connecting(String)
    case handshaking(String)
    case connected(String)

    var isConnected: Bool {
        if case .connected = self { return true }
        return false
    }

    var displayText: String {
        switch self {
        case .disconnected: "未连接"
        case .scanning: "扫描设备中…"
        case let .connecting(n): "正在连接 \(n)…"
        case let .handshaking(n): "握手初始化 \(n)…"
        case let .connected(n): n
        }
    }
}

// MARK: - Native CoreBluetooth BLE Mux v2 Manager

@MainActor
final class BleManager: NSObject, ObservableObject {
    @Published var bluetoothState: CBManagerState = .unknown
    @Published var phase: ConnectionPhase = .disconnected
    @Published private(set) var isScanning: Bool = false
    @Published var discoveredDevices: [DiscoveredTracker] = []
    @Published var helloInfo: HelloInfo?
    @Published var sysInfo: SysInfo?
    @Published var lastSysInfoAt: Date?
    @Published var liveTrailSegments: [[PreviewCoord]] = []
    @Published var telemetryStatus: TelemetryStatus?
    @Published var trackProfile: TrackProfile?
    @Published var displayBrightness: DisplayBrightnessMode?

    var liveTrailPointCount: Int {
        liveTrailSegments.reduce(0) { $0 + $1.count }
    }

    var isBoardV2: Bool {
        helloInfo?.capabilities.contains(.boardV2) == true
    }

    var isLc76gEpoSupported: Bool {
        helloInfo?.capabilities.contains(.lc76gEpo) == true
    }

    var hardwareRevisionBadge: String? {
        guard let caps = helloInfo?.capabilities else { return nil }
        if caps.contains(.boardV2) {
            return caps.contains(.lc76gEpo) ? "V2 · LC76G" : "V2"
        }
        return "V1 · L76K"
    }

    var lastLiveTrailCoord: PreviewCoord? {
        liveTrailSegments.last?.last
    }

    @Published var agnssInfo: AgnssInfo?
    @Published var agnssAutoRenewing: Bool = false
    @Published var agnssStatusNote: String?
    @Published var agnssTransferPhase: AgnssTransferPhase = .idle
    @Published var activeDownloadProgress: TransferProgress?
    @Published var activeUploadProgress: TransferProgress?
    @Published private(set) var logs: [BleLogEntry] = []
    @Published var autoReconnect: Bool {
        didSet { UserDefaults.standard.set(autoReconnect, forKey: Self.autoReconnectKey) }
    }

    @Published var autoRenewAgnss: Bool {
        didSet { UserDefaults.standard.set(autoRenewAgnss, forKey: Self.autoRenewAgnssKey) }
    }

    let skyModel = GnssSkyModel()

    private static let lastPeripheralKey = "traceveil.lastPeripheralUUID"
    static let lastPeripheralNameKey = "traceveil.lastPeripheralName"
    private static let autoReconnectKey = "traceveil.autoReconnect"
    private static let autoRenewAgnssKey = "traceveil.agnss.autoRenew"
    static let agnssProfileKey = "traceveil.agnss.profile"

    var lastDeviceName: String? {
        UserDefaults.standard.string(forKey: Self.lastPeripheralNameKey)
    }

    var hasRememberedDevice: Bool {
        UserDefaults.standard.string(forKey: Self.lastPeripheralKey) != nil
    }

    let serviceUUID = CBUUID(string: BleConstants.uartServiceUUID)
    let txUUID = CBUUID(string: BleConstants.uartTxCharUUID)
    let rxUUID = CBUUID(string: BleConstants.uartRxCharUUID)

    var central: CBCentralManager!
    var peripheralsById: [UUID: CBPeripheral] = [:]
    var advertisedNamesById: [UUID: String] = [:]
    var lastScanUiUpdateById: [UUID: Date] = [:]
    private var scanPruneTask: Task<Void, Never>?
    var pendingConnectName: String?
    var activePeripheral: CBPeripheral?
    var txChar: CBCharacteristic?
    var rxChar: CBCharacteristic?

    var maxPayload: Int = 20
    var nextRpcSeq: UInt8 = 1
    var nextXferId: UInt8 = 1

    /// CoreBluetooth TX backpressure queue
    var writeReadyWaiters: [CheckedContinuation<Void, Error>] = []

    // Telemetry reassembly & demand-driven pause/resume
    var telemSysInfoFrags: [Data] = []
    var nmeaByteBuffer = Data()
    var isAppInForeground: Bool = true
    var isLiveTelemetryTabVisible: Bool = true
    var telemetrySyncTask: Task<Void, Never>?
    var telemetrySyncGen: UInt64 = 0
    var lastLiveTrailSampleAt: Date?
    var liveTrailBreakPending: Bool = false

    var wantsPassiveTelemetry: Bool {
        isAppInForeground && isLiveTelemetryTabVisible
    }

    /// Pending RPC map
    final class PendingRpc {
        let op: UInt8
        var fragments: [Data] = []
        var timeoutTask: Task<Void, Never>?
        var continuation: CheckedContinuation<Data, Error>?

        init(op: UInt8, continuation: CheckedContinuation<Data, Error>) {
            self.op = op
            self.continuation = continuation
        }
    }

    var pendingRpc: [UInt8: PendingRpc] = [:]

    /// Active Bulk Download state
    final class ActiveDownload {
        let xferId: UInt8
        let filename: String
        var expectedOffset: UInt32
        var totalSize: UInt32 = 0
        var opened: Bool = false
        var bytesSinceCredit: UInt32 = 0
        var chunks: [Data] = []
        let startedAt = Date()
        var watchdog: Task<Void, Never>?
        var openCont: CheckedContinuation<(UInt32, UInt8), Error>?
        var doneCont: CheckedContinuation<Data, Error>?

        init(xferId: UInt8, filename: String, startOffset: UInt32) {
            self.xferId = xferId
            self.filename = filename
            expectedOffset = startOffset
        }
    }

    var activeDownload: ActiveDownload?

    /// Active Bulk Upload state
    final class ActiveUpload {
        let xferId: UInt8
        var credit: Int = 0
        var ackedOffset: UInt32 = 0
        var error: Error?
        var creditWaiters: [CheckedContinuation<Void, Error>] = []
        var startCont: CheckedContinuation<(UInt32, UInt16, Bool), Error>?
        var finishCont: CheckedContinuation<Void, Error>?
        var startTimeout: Task<Void, Never>?
        var finishTimeout: Task<Void, Never>?

        init(xferId: UInt8) {
            self.xferId = xferId
        }
    }

    var activeUpload: ActiveUpload?

    private var handshakeTask: Task<Void, Never>?
    var agnssAutoRenewTask: Task<Void, Never>?
    var lastAutoRenewAttemptAt: Date?
    let silentLocationHelper = PhoneLocationHelper()

    override init() {
        autoReconnect = UserDefaults.standard.object(forKey: Self.autoReconnectKey) as? Bool ?? true
        autoRenewAgnss = UserDefaults.standard.object(forKey: Self.autoRenewAgnssKey) as? Bool ?? true
        super.init()
        central = CBCentralManager(delegate: self, queue: .main)
    }

    // MARK: - Logging

    func log(_ message: String, level: BleLogEntry.Level = .info) {
        logs.append(BleLogEntry(time: Date(), level: level, message: message))
        if logs.count > 250 {
            logs.removeFirst(logs.count - 250)
        }
    }

    func clearLogs() {
        logs.removeAll()
    }

    // MARK: - Scanning & Connection

    func startScanning() {
        guard central.state == .poweredOn else {
            log("蓝牙未就绪，请检查系统蓝牙开关", level: .warn)
            return
        }
        discoveredDevices.removeAll()
        lastScanUiUpdateById.removeAll()
        isScanning = true
        if !phase.isConnected {
            phase = .scanning
        }
        central.scanForPeripherals(withServices: [serviceUUID], options: [
            CBCentralManagerScanOptionAllowDuplicatesKey: true
        ])

        // Bonded peripherals may already be held connected by iOS bluetoothd (and therefore
        // not advertising NUS). Retrieve them so the user can always see and connect to them.
        let alreadyConnected = central.retrieveConnectedPeripherals(withServices: [serviceUUID])
        let now = Date()
        for p in alreadyConnected {
            peripheralsById[p.identifier] = p
            let cachedName = p.name
                .flatMap { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                .flatMap { $0.isEmpty ? nil : $0 }
            let resolved = advertisedNamesById[p.identifier] ?? cachedName
            let displayName = resolved ?? "已配对 NUS 设备 (\(p.identifier.uuidString.prefix(4)))"
            let hasRealName = resolved != nil
            let isMgt = resolved.map { Self.isMgtTrackerName($0) } ?? true
            if !discoveredDevices.contains(where: { $0.id == p.identifier }) {
                discoveredDevices.append(DiscoveredTracker(
                    id: p.identifier,
                    name: displayName,
                    hasRealName: hasRealName,
                    isMgtTracker: isMgt,
                    rssi: -50,
                    lastSeen: now
                ))
            }
            log("发现已配对/系统已连设备: \(displayName)")
        }
        if !alreadyConnected.isEmpty {
            discoveredDevices.sort { lhs, rhs in
                if lhs.isMgtTracker != rhs.isMgtTracker { return lhs.isMgtTracker }
                return lhs.rssi > rhs.rssi
            }
        }

        scanPruneTask?.cancel()
        scanPruneTask = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 2_000_000_000)
                guard !Task.isCancelled, let self, isScanning else { break }
                let connectedIds = Set(
                    self.central.retrieveConnectedPeripherals(withServices: [self.serviceUUID]).map(\.identifier)
                )
                let cutoff = Date().addingTimeInterval(-12.0)
                let before = discoveredDevices.count
                discoveredDevices.removeAll { $0.lastSeen < cutoff && !connectedIds.contains($0.id) }
                if discoveredDevices.count != before {
                    lastScanUiUpdateById = lastScanUiUpdateById.filter { key, _ in
                        self.discoveredDevices.contains { $0.id == key }
                    }
                }
            }
        }
        log("开始扫描附近 MGT Tracker 设备…")
    }

    func stopScanning() {
        scanPruneTask?.cancel()
        scanPruneTask = nil
        isScanning = false
        if central.isScanning {
            central.stopScan()
        }
        if case .scanning = phase {
            phase = .disconnected
        }
    }

    static func isMgtTrackerName(_ name: String) -> Bool {
        let lower = name.lowercased()
        return lower.hasPrefix("mgt ") || lower.hasPrefix("mgt-") || lower.hasPrefix("traceveil")
    }

    func connect(to tracker: DiscoveredTracker) {
        guard let peripheral = peripheralsById[tracker.id] else {
            log("找不到外设实例，请重新扫描", level: .warn)
            return
        }
        connectPeripheral(peripheral, displayName: tracker.name)
    }

    func reconnectLastDevice() {
        guard central.state == .poweredOn else {
            log("蓝牙未就绪", level: .warn)
            return
        }
        guard let uuidStr = UserDefaults.standard.string(forKey: Self.lastPeripheralKey),
              let uuid = UUID(uuidString: uuidStr) else {
            startScanning()
            return
        }
        let retrieved = central.retrievePeripherals(withIdentifiers: [uuid])
        if let peripheral = retrieved.first {
            let name = peripheral.name ?? lastDeviceName ?? "Traceveil"
            peripheralsById[peripheral.identifier] = peripheral
            connectPeripheral(peripheral, displayName: name)
        } else {
            startScanning()
        }
    }

    private func connectPeripheral(_ peripheral: CBPeripheral, displayName: String) {
        stopScanning()
        disconnectInternal(reason: "切换连接", userInitiated: true)
        activePeripheral = peripheral
        pendingConnectName = displayName
        peripheral.delegate = self
        phase = .connecting(displayName)
        log("正在连接 \(displayName)…")
        central.connect(peripheral, options: nil)
    }

    func disconnect() {
        disconnectInternal(reason: "用户主动断开", userInitiated: true)
    }

    func disconnectInternal(reason: String, userInitiated: Bool) {
        handshakeTask?.cancel()
        handshakeTask = nil
        agnssAutoRenewTask?.cancel()
        agnssAutoRenewTask = nil
        telemetrySyncTask?.cancel()
        telemetrySyncTask = nil
        telemetrySyncGen &+= 1

        if let p = activePeripheral, p.state == .connected || p.state == .connecting {
            central.cancelPeripheralConnection(p)
        }
        resetTransportState(reason: reason)
        if userInitiated {
            phase = .disconnected
        }
    }

    func resetTransportState(reason: String) {
        let err = BleMuxError.disconnected
        activePeripheral = nil
        txChar = nil
        rxChar = nil
        helloInfo = nil
        telemetryStatus = nil
        trackProfile = nil
        displayBrightness = nil
        agnssInfo = nil
        agnssAutoRenewing = false
        agnssStatusNote = nil
        agnssTransferPhase = .idle
        lastAutoRenewAttemptAt = nil
        agnssAutoRenewTask?.cancel()
        agnssAutoRenewTask = nil
        maxPayload = 20
        telemSysInfoFrags.removeAll()
        nmeaByteBuffer.removeAll()
        activeDownloadProgress = nil
        activeUploadProgress = nil
        markLiveTrailGap()

        let waiters = writeReadyWaiters
        writeReadyWaiters.removeAll()
        for w in waiters { w.resume(throwing: err) }

        for (_, p) in pendingRpc {
            p.timeoutTask?.cancel()
            p.continuation?.resume(throwing: err)
            p.continuation = nil
        }
        pendingRpc.removeAll()

        if let dl = activeDownload {
            activeDownload = nil
            dl.watchdog?.cancel()
            dl.openCont?.resume(throwing: err)
            dl.openCont = nil
            dl.doneCont?.resume(throwing: err)
            dl.doneCont = nil
        }

        if let up = activeUpload {
            activeUpload = nil
            up.startTimeout?.cancel()
            up.finishTimeout?.cancel()
            up.error = err
            let cw = up.creditWaiters
            up.creditWaiters.removeAll()
            for w in cw { w.resume(throwing: err) }
            up.startCont?.resume(throwing: err)
            up.startCont = nil
            up.finishCont?.resume(throwing: err)
            up.finishCont = nil
        }

        if phase.isConnected {
            log("连接已断开: \(reason)", level: .warn)
        }
        phase = .disconnected
    }

    // MARK: - Sequence Allocation & Raw GATT Write

    private func allocSeq() -> UInt8 {
        let s = nextRpcSeq
        nextRpcSeq = nextRpcSeq == 255 ? 1 : (nextRpcSeq + 1)
        return s
    }

    func allocXferId() -> UInt8 {
        let id = nextXferId
        nextXferId = nextXferId == 255 ? 1 : (nextXferId + 1)
        return id
    }

    func rawWrite(_ frame: Data) async throws {
        guard let p = activePeripheral, let tx = txChar, p.state == .connected else {
            throw BleMuxError.disconnected
        }
        while !p.canSendWriteWithoutResponse {
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                self.writeReadyWaiters.append(cont)
            }
            guard let p2 = activePeripheral, p2.state == .connected else {
                throw BleMuxError.disconnected
            }
        }
        p.writeValue(frame, for: tx, type: .withoutResponse)
    }

    // MARK: - RPC Channel

    func rpc(_ op: RpcOp, payload: Data = Data(), timeoutSeconds: TimeInterval = 5.0) async throws -> Data {
        guard activePeripheral?.state == .connected, txChar != nil else {
            throw BleMuxError.disconnected
        }
        let seq = allocSeq()
        let frames = BleMuxCodec.encodeRpcFrames(op: op, seq: seq, payload: payload, maxPayload: maxPayload)

        return try await withCheckedThrowingContinuation { cont in
            let pending = PendingRpc(op: op.rawValue, continuation: cont)
            pending.timeoutTask = Task { [weak self] in
                try? await Task.sleep(nanoseconds: UInt64(timeoutSeconds * 1_000_000_000))
                guard !Task.isCancelled, let self else { return }
                if let removed = pendingRpc.removeValue(forKey: seq) {
                    removed.continuation?.resume(throwing: BleMuxError.timeout("RPC 0x\(String(format: "%02X", op.rawValue))"))
                    removed.continuation = nil
                }
            }
            self.pendingRpc[seq] = pending

            Task { [weak self] in
                guard let self else { return }
                do {
                    for f in frames {
                        try await rawWrite(f)
                    }
                } catch {
                    if let removed = pendingRpc.removeValue(forKey: seq) {
                        removed.timeoutTask?.cancel()
                        removed.continuation?.resume(throwing: error)
                        removed.continuation = nil
                    }
                }
            }
        }
    }

    // MARK: - Post-Discovery Handshake

    func beginMuxHandshake(deviceName: String, peripheralId: UUID) {
        phase = .handshaking(deviceName)
        handshakeTask?.cancel()
        handshakeTask = Task { [weak self] in
            guard let self else { return }
            do {
                let info = try await self.hello()
                let capLabels = info.capabilities.labels.joined(separator: ", ")
                self.log("Mux v\(info.protoVersion) 就绪 · MTU=\(info.attMtu) · payload=\(self.maxPayload)B · \(capLabels)", level: .ok)
                do {
                    let wants = wantsPassiveTelemetry
                    let st = try await setTelemetry(
                        sysinfoIntervalDs: wants ? 10 : 0,
                        nmeaMask: wants ? BleConstants.NmeaMask.default : 0,
                        nmeaWakeS: 0
                    )
                    if wants {
                        self.log("遥测已就绪 · SysInfo \(Double(st.sysinfoIntervalDs) / 10.0)s · NMEA 0x\(String(format: "%02X", st.nmeaMask))", level: .ok)
                    } else {
                        _ = try? await fetchSysInfo()
                        self.log("已连接（当前非监控页，周期遥测暂挂省电）", level: .ok)
                    }
                } catch {
                    self.log("开启默认遥测失败: \(error.localizedDescription)", level: .warn)
                }

                UserDefaults.standard.set(peripheralId.uuidString, forKey: Self.lastPeripheralKey)
                UserDefaults.standard.set(deviceName, forKey: Self.lastPeripheralNameKey)
                phase = .connected(deviceName)
                if info.capabilities.contains(.trackProfile) {
                    if let p = try? await getTrackProfile() {
                        self.log("当前导航模式: \(p.title)", level: .info)
                    }
                }
                if info.capabilities.contains(.displayBrightness) {
                    if let b = try? await getDisplayBrightness() {
                        self.log("当前屏幕亮度: \(b.title)", level: .info)
                    }
                }
                if info.capabilities.contains(.lc76gEpo) {
                    scheduleAgnssCheckAndAutoRenew()
                }
            } catch {
                self.log("握手失败: \(error.localizedDescription)", level: .error)
                disconnectInternal(reason: error.localizedDescription, userInitiated: false)
            }
        }
    }
}
