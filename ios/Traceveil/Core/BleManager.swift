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
        case .disconnected: return "未连接"
        case .scanning: return "扫描设备中…"
        case .connecting(let n): return "正在连接 \(n)…"
        case .handshaking(let n): return "握手初始化 \(n)…"
        case .connected(let n): return n
        }
    }
}

// MARK: - Native CoreBluetooth BLE Mux v2 Manager

@MainActor
final class BleManager: NSObject, ObservableObject {
    @Published private(set) var bluetoothState: CBManagerState = .unknown
    @Published private(set) var phase: ConnectionPhase = .disconnected
    @Published private(set) var isScanning: Bool = false
    @Published private(set) var discoveredDevices: [DiscoveredTracker] = []
    @Published private(set) var helloInfo: HelloInfo?
    @Published private(set) var sysInfo: SysInfo?
    @Published private(set) var lastSysInfoAt: Date?
    @Published private(set) var liveTrailSegments: [[PreviewCoord]] = []
    @Published private(set) var telemetryStatus: TelemetryStatus?
    @Published private(set) var trackProfile: TrackProfile?
    @Published private(set) var displayBrightness: DisplayBrightnessMode?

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
    @Published private(set) var agnssInfo: AgnssInfo?
    @Published private(set) var agnssAutoRenewing: Bool = false
    @Published private(set) var agnssStatusNote: String?
    @Published private(set) var agnssTransferPhase: AgnssTransferPhase = .idle
    @Published private(set) var activeDownloadProgress: TransferProgress?
    @Published private(set) var activeUploadProgress: TransferProgress?
    @Published private(set) var logs: [BleLogEntry] = []
    @Published var autoReconnect: Bool {
        didSet { UserDefaults.standard.set(autoReconnect, forKey: Self.autoReconnectKey) }
    }
    @Published var autoRenewAgnss: Bool {
        didSet { UserDefaults.standard.set(autoRenewAgnss, forKey: Self.autoRenewAgnssKey) }
    }

    let skyModel = GnssSkyModel()

    private static let lastPeripheralKey = "traceveil.lastPeripheralUUID"
    private static let lastPeripheralNameKey = "traceveil.lastPeripheralName"
    private static let autoReconnectKey = "traceveil.autoReconnect"
    private static let autoRenewAgnssKey = "traceveil.agnss.autoRenew"
    static let agnssProfileKey = "traceveil.agnss.profile"

    var lastDeviceName: String? {
        UserDefaults.standard.string(forKey: Self.lastPeripheralNameKey)
    }

    var hasRememberedDevice: Bool {
        UserDefaults.standard.string(forKey: Self.lastPeripheralKey) != nil
    }

    private let serviceUUID = CBUUID(string: BleConstants.uartServiceUUID)
    private let txUUID = CBUUID(string: BleConstants.uartTxCharUUID)
    private let rxUUID = CBUUID(string: BleConstants.uartRxCharUUID)

    private var central: CBCentralManager!
    private var peripheralsById: [UUID: CBPeripheral] = [:]
    private var advertisedNamesById: [UUID: String] = [:]
    private var lastScanUiUpdateById: [UUID: Date] = [:]
    private var scanPruneTask: Task<Void, Never>?
    private var pendingConnectName: String?
    private var activePeripheral: CBPeripheral?
    private var txChar: CBCharacteristic?
    private var rxChar: CBCharacteristic?

    private var maxPayload: Int = 20
    private var nextRpcSeq: UInt8 = 1
    private var nextXferId: UInt8 = 1

    // CoreBluetooth TX backpressure queue
    private var writeReadyWaiters: [CheckedContinuation<Void, Error>] = []

    // Telemetry reassembly & demand-driven pause/resume
    private var telemSysInfoFrags: [Data] = []
    private var nmeaByteBuffer = Data()
    private var isAppInForeground: Bool = true
    private var isLiveTelemetryTabVisible: Bool = true
    private var telemetrySyncTask: Task<Void, Never>?
    private var telemetrySyncGen: UInt64 = 0
    private var lastLiveTrailSampleAt: Date?
    private var liveTrailBreakPending: Bool = false

    var wantsPassiveTelemetry: Bool {
        isAppInForeground && isLiveTelemetryTabVisible
    }

    // Pending RPC map
    private final class PendingRpc {
        let op: UInt8
        var fragments: [Data] = []
        var timeoutTask: Task<Void, Never>?
        var continuation: CheckedContinuation<Data, Error>?

        init(op: UInt8, continuation: CheckedContinuation<Data, Error>) {
            self.op = op
            self.continuation = continuation
        }
    }
    private var pendingRpc: [UInt8: PendingRpc] = [:]

    // Active Bulk Download state
    private final class ActiveDownload {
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
            self.expectedOffset = startOffset
        }
    }
    private var activeDownload: ActiveDownload?

    // Active Bulk Upload state
    private final class ActiveUpload {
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
    private var activeUpload: ActiveUpload?

    private var handshakeTask: Task<Void, Never>?
    private var agnssAutoRenewTask: Task<Void, Never>?
    private var lastAutoRenewAttemptAt: Date?
    private let silentLocationHelper = PhoneLocationHelper()

    override init() {
        self.autoReconnect = UserDefaults.standard.object(forKey: Self.autoReconnectKey) as? Bool ?? true
        self.autoRenewAgnss = UserDefaults.standard.object(forKey: Self.autoRenewAgnssKey) as? Bool ?? true
        super.init()
        self.central = CBCentralManager(delegate: self, queue: .main)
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
        scanPruneTask?.cancel()
        scanPruneTask = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 2_000_000_000)
                guard !Task.isCancelled, let self, self.isScanning else { break }
                let cutoff = Date().addingTimeInterval(-12.0)
                let before = self.discoveredDevices.count
                self.discoveredDevices.removeAll { $0.lastSeen < cutoff }
                if self.discoveredDevices.count != before {
                    self.lastScanUiUpdateById = self.lastScanUiUpdateById.filter { key, _ in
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

    private func disconnectInternal(reason: String, userInitiated: Bool) {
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

    private func resetTransportState(reason: String) {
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

    private func allocXferId() -> UInt8 {
        let id = nextXferId
        nextXferId = nextXferId == 255 ? 1 : (nextXferId + 1)
        return id
    }

    private func rawWrite(_ frame: Data) async throws {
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
                if let removed = self.pendingRpc.removeValue(forKey: seq) {
                    removed.continuation?.resume(throwing: BleMuxError.timeout("RPC 0x\(String(format: "%02X", op.rawValue))"))
                    removed.continuation = nil
                }
            }
            self.pendingRpc[seq] = pending

            Task { [weak self] in
                guard let self else { return }
                do {
                    for f in frames {
                        try await self.rawWrite(f)
                    }
                } catch {
                    if let removed = self.pendingRpc.removeValue(forKey: seq) {
                        removed.timeoutTask?.cancel()
                        removed.continuation?.resume(throwing: error)
                        removed.continuation = nil
                    }
                }
            }
        }
    }

    // MARK: - Public Device APIs

    func hello() async throws -> HelloInfo {
        let rsp = try await rpc(.hello, payload: Data([BleConstants.protoVersion]))
        let info = try BleMuxCodec.parseHelloPayload(rsp)
        let cbMax = activePeripheral?.maximumWriteValueLength(for: .withoutResponse) ?? BleConstants.maxGattPayload
        maxPayload = max(20, min(Int(info.maxPayload), min(BleConstants.maxGattPayload, cbMax)))
        helloInfo = info
        return info
    }

    @discardableResult
    func setTelemetry(sysinfoIntervalDs: UInt8 = 10, nmeaMask: UInt8 = BleConstants.NmeaMask.default, nmeaWakeS: UInt16 = 0) async throws -> TelemetryStatus {
        let cfg = TelemetryConfig(sysinfoIntervalDs: sysinfoIntervalDs, nmeaMask: nmeaMask, nmeaWakeS: nmeaWakeS)
        let rsp = try await rpc(.setTelemetry, payload: BleMuxCodec.encodeTelemetryPayload(cfg))
        let status = try BleMuxCodec.parseTelemetryStatus(rsp)
        telemetryStatus = status
        return status
    }

    /// Pause 1 Hz SysInfo + passive NMEA pushes when the app is backgrounded or on non-live tabs
    /// (Files / Tools), and resume them automatically when returning to Dashboard / Signal.
    ///
    /// Pass `force: true` on foreground resume so we never trust cached `telemetryStatus`
    /// after iOS background suspension (where an in-flight pause RPC may have reached the
    /// tracker while its response was dropped/frozen before updating `telemetryStatus`).
    func updateTelemetryDemand(appInForeground: Bool? = nil, liveTabVisible: Bool? = nil, force: Bool = false) {
        if let fg = appInForeground {
            isAppInForeground = fg
            if !fg {
                markLiveTrailGap()
            }
        }
        if let tab = liveTabVisible { isLiveTelemetryTabVisible = tab }

        // If returning to foreground and CoreBluetooth silently dropped the link while suspended,
        // clean up local state and trigger auto-reconnect instead of leaving UI stuck.
        if appInForeground == true, phase.isConnected, activePeripheral?.state != .connected {
            log("返回前台时检测到蓝牙连接已断开", level: .warn)
            disconnectInternal(reason: "后台期间连接已断开", userInitiated: false)
            if autoReconnect {
                reconnectLastDevice()
            }
            return
        }

        guard phase.isConnected else { return }

        let wants = wantsPassiveTelemetry
        let desiredDs: UInt8 = wants ? 10 : 0
        let desiredMask: UInt8 = wants ? BleConstants.NmeaMask.default : 0

        if !force,
           telemetrySyncTask == nil,
           telemetryStatus?.sysinfoIntervalDs == desiredDs,
           telemetryStatus?.nmeaMask == desiredMask {
            return
        }

        let enteringBackground = (appInForeground == false)
        telemetrySyncTask?.cancel()
        telemetrySyncGen &+= 1
        let myGen = telemetrySyncGen
        // Invalidate cached status immediately so a later foreground resume never
        // skips re-enabling telemetry due to an unacknowledged in-flight pause RPC.
        telemetryStatus = nil

        telemetrySyncTask = Task { [weak self] in
            guard let self else { return }
            var bgTaskId: UIBackgroundTaskIdentifier = .invalid
            if enteringBackground {
                bgTaskId = UIApplication.shared.beginBackgroundTask(withName: "PauseBleTelemetry") {
                    if bgTaskId != .invalid {
                        UIApplication.shared.endBackgroundTask(bgTaskId)
                        bgTaskId = .invalid
                    }
                }
            }
            defer {
                if self.telemetrySyncGen == myGen {
                    self.telemetrySyncTask = nil
                }
                if bgTaskId != .invalid {
                    UIApplication.shared.endBackgroundTask(bgTaskId)
                }
            }

            let maxAttempts = wants ? 2 : 1
            for attempt in 1...maxAttempts {
                guard !Task.isCancelled, self.telemetrySyncGen == myGen, self.phase.isConnected else { return }
                do {
                    let cfg = TelemetryConfig(sysinfoIntervalDs: desiredDs, nmeaMask: desiredMask, nmeaWakeS: 0)
                    let rsp = try await self.rpc(.setTelemetry, payload: BleMuxCodec.encodeTelemetryPayload(cfg))
                    let st = try BleMuxCodec.parseTelemetryStatus(rsp)
                    guard self.telemetrySyncGen == myGen else { return }
                    self.telemetryStatus = st
                    if st.sysinfoIntervalDs == 0 {
                        self.log("已暂停 1 Hz 遥测推送（后台/非监控页省电）", level: .info)
                    } else {
                        self.log("已恢复 1 Hz 遥测推送（SysInfo + NMEA）", level: .info)
                    }
                    return
                } catch {
                    guard !Task.isCancelled, self.telemetrySyncGen == myGen else { return }
                    if attempt < maxAttempts {
                        try? await Task.sleep(nanoseconds: 600_000_000)
                        continue
                    }
                    self.log("切换遥测推送状态失败: \(error.localizedDescription)", level: .warn)
                }
            }
        }
    }

    func fetchSysInfo() async throws -> SysInfo {
        let rsp = try await rpc(.getSysInfo)
        let info = try BleMuxCodec.parseSysInfoPayload(rsp)
        applySysInfo(info)
        return info
    }

    func clearLiveTrail() {
        liveTrailSegments.removeAll()
        lastLiveTrailSampleAt = nil
        liveTrailBreakPending = false
    }

    func markLiveTrailGap() {
        if !liveTrailSegments.isEmpty {
            liveTrailBreakPending = true
        }
    }

    /// Pure helper for appending a live sample into segmented polylines so background pauses,
    /// BLE disconnects, or spatial/time gaps never draw a straight jump line across the map.
    static func appendLiveTrailSample(
        segments: inout [[PreviewCoord]],
        lastSampleAt: inout Date?,
        breakPending: inout Bool,
        coord: PreviewCoord,
        at now: Date,
        maxTotalPoints: Int = 1200,
        maxGapSeconds: TimeInterval = 20.0,
        maxJumpMeters: Double = 250.0,
        minStepMeters: Double = 2.5
    ) {
        let shouldSplit: Bool = {
            if breakPending { return true }
            guard let lastSeg = segments.last, let prev = lastSeg.last else { return true }
            if let prevTime = lastSampleAt, now.timeIntervalSince(prevTime) > maxGapSeconds {
                return true
            }
            let dist = CoordTransform.haversineMeters(
                lat1: prev.lat, lon1: prev.lon,
                lat2: coord.lat, lon2: coord.lon
            )
            if dist > maxJumpMeters { return true }
            return false
        }()

        if shouldSplit {
            breakPending = false
            // Replace an isolated 1-point trailing stub if it never formed a segment
            if let lastCount = segments.last?.count, lastCount == 1 {
                segments[segments.count - 1] = [coord]
            } else {
                segments.append([coord])
            }
            lastSampleAt = now
        } else if let prev = segments.last?.last {
            let dist = CoordTransform.haversineMeters(
                lat1: prev.lat, lon1: prev.lon,
                lat2: coord.lat, lon2: coord.lon
            )
            lastSampleAt = now
            if dist < minStepMeters { return }
            segments[segments.count - 1].append(coord)
        }

        // Trim oldest points when exceeding cap
        var total = segments.reduce(0) { $0 + $1.count }
        while total > maxTotalPoints, !segments.isEmpty {
            let excess = total - maxTotalPoints
            if segments[0].count <= excess {
                total -= segments[0].count
                segments.removeFirst()
            } else {
                segments[0].removeFirst(excess)
                if segments[0].count < 2 && segments.count > 1 {
                    total -= segments[0].count
                    segments.removeFirst()
                }
                break
            }
        }
    }

    private func applySysInfo(_ info: SysInfo) {
        let now = Date()
        sysInfo = info
        lastSysInfoAt = now
        guard info.locationValid,
              info.latitude.isFinite, info.longitude.isFinite,
              abs(info.latitude) <= 90, abs(info.longitude) <= 180,
              !(info.latitude == 0 && info.longitude == 0) else {
            return
        }
        Self.appendLiveTrailSample(
            segments: &liveTrailSegments,
            lastSampleAt: &lastLiveTrailSampleAt,
            breakPending: &liveTrailBreakPending,
            coord: PreviewCoord(lat: info.latitude, lon: info.longitude),
            at: now
        )
    }

    func triggerGpsWakeup() async throws {
        _ = try await rpc(.gpsWakeup)
        log("已发送 GPS 唤醒指令", level: .ok)
    }

    @discardableResult
    func setGpsKeepAlive(minutes: UInt16) async throws -> SysInfo? {
        let clamped = min(minutes, 1092) // SysInfo keepAliveRemainingS is u16 (max 65535s = 1092m)
        var payload = Data(capacity: 2)
        payload.appendUInt16LE(clamped)
        _ = try await rpc(.gpsKeepAlive, payload: payload)
        log(clamped == 0 ? "已发送取消 GPS Keep-Alive" : "已发送 GPS Keep-Alive: \(clamped) 分钟", level: .ok)

        // Immediately sync SysInfo so UI countdown & GPS wake state update right away.
        var latest = try? await fetchSysInfo()
        if clamped > 0, let info = latest, info.keepAliveRemainingS == 0 {
            // Brief retry in case GNSS task was busy (e.g. sleep/boot transition)
            try? await Task.sleep(nanoseconds: 350_000_000)
            _ = try? await rpc(.gpsKeepAlive, payload: payload)
            latest = try? await fetchSysInfo()
        }
        return latest
    }

    @discardableResult
    func getTrackProfile() async throws -> TrackProfile {
        let rsp = try await rpc(.getProfile)
        guard let raw = rsp.first, let profile = TrackProfile(rawValue: raw) else {
            throw BleMuxError.malformedFrame("GET_PROFILE payload \(rsp.count)B")
        }
        trackProfile = profile
        return profile
    }

    @discardableResult
    func setTrackProfile(_ profile: TrackProfile) async throws -> TrackProfile {
        let rsp = try await rpc(.setProfile, payload: Data([profile.rawValue]))
        let applied = rsp.first.flatMap(TrackProfile.init(rawValue:)) ?? profile
        trackProfile = applied
        log("已切换导航模式: \(applied.title)", level: .ok)
        return applied
    }

    @discardableResult
    func getDisplayBrightness() async throws -> DisplayBrightnessMode {
        let rsp = try await rpc(.getBrightness)
        guard let raw = rsp.first, let mode = DisplayBrightnessMode(rawValue: raw) else {
            throw BleMuxError.malformedFrame("GET_BRIGHTNESS payload \(rsp.count)B")
        }
        displayBrightness = mode
        return mode
    }

    @discardableResult
    func setDisplayBrightness(_ mode: DisplayBrightnessMode) async throws -> DisplayBrightnessMode {
        let rsp = try await rpc(.setBrightness, payload: Data([mode.rawValue]))
        let applied = rsp.first.flatMap(DisplayBrightnessMode.init(rawValue:)) ?? mode
        displayBrightness = applied
        log("已切换屏幕亮度: \(applied.title)", level: .ok)
        return applied
    }

    func refreshEpoCacheIfNeeded(forceCheck: Bool = false) async {
        let outcome = await EpoCacheManager.shared.refreshIfStale(forceCheck: forceCheck)
        switch outcome {
        case .downloaded(let bundle):
            log("离线星历已自动更新 (\(bundle.manifest.records) 条记录)", level: .ok)
        case .alreadyUpToDate:
            break
        case .skippedCooldown:
            break
        case .failed(let msg):
            log("自动检查在线星历失败: \(msg)", level: .warn)
        }
    }

    func listDirectory(path: String = "/") async throws -> [DeviceFileEntry] {
        let payload = path == "/" ? Data() : Data(path.utf8)
        let rsp = try await rpc(.listDir, payload: payload, timeoutSeconds: 10.0)
        return BleMuxCodec.parseDirEntries(rsp, dirPath: path)
    }

    func deleteFile(path: String) async throws {
        _ = try await rpc(.deleteFile, payload: Data(path.utf8))
        log("已删除设备文件: \(path)", level: .ok)
    }

    @discardableResult
    func getAgnssInfo() async throws -> AgnssInfo {
        let rsp = try await rpc(.getAgnssInfo)
        let parsed = try BleMuxCodec.parseAgnssInfoPayload(rsp)
        agnssInfo = parsed
        return parsed
    }

    /// Poll `getAgnssInfo()` while LC76G is writing/verifying Flash EPO until settled.
    @discardableResult
    func pollAgnssUntilSettled(timeoutSeconds: TimeInterval = 60.0) async -> AgnssInfo? {
        defer { agnssTransferPhase = .idle }
        let deadline = Date().addingTimeInterval(timeoutSeconds)
        var latest: AgnssInfo?
        while Date() < deadline && phase.isConnected && !Task.isCancelled {
            try? await Task.sleep(nanoseconds: 800_000_000)
            guard phase.isConnected && !Task.isCancelled else { break }
            if let info = try? await getAgnssInfo() {
                latest = info
                if info.state == .injecting || info.state == .uploading {
                    agnssTransferPhase = .writingFlash(
                        sentRecords: Int(info.sentRecords),
                        totalRecords: Int(info.totalRecords)
                    )
                } else {
                    break
                }
            }
        }
        return latest
    }

    /// Poll `getAgnssInfo()` while L76K is streaming queued CASIC packets over UART.
    @discardableResult
    func pollCasicAgnssUntilDone(totalPackets: Int, timeoutSeconds: TimeInterval = 25.0) async -> AgnssInfo? {
        defer { agnssTransferPhase = .idle }
        let start = Date()
        let deadline = start.addingTimeInterval(timeoutSeconds)
        var sawInjecting = false
        var latest: AgnssInfo?
        while Date() < deadline && phase.isConnected && !Task.isCancelled {
            try? await Task.sleep(nanoseconds: 600_000_000)
            guard phase.isConnected && !Task.isCancelled else { break }
            if let info = try? await getAgnssInfo() {
                latest = info
                if info.state == .injecting || info.state == .uploading {
                    sawInjecting = true
                    agnssTransferPhase = .injectingCasic(
                        sentRecords: Int(info.sentRecords),
                        totalRecords: max(totalPackets, Int(info.totalRecords))
                    )
                } else if sawInjecting || Date().timeIntervalSince(start) >= 3.0 {
                    // L76K CASIC clears its queue back to `.idle` when injection completes.
                    return info
                }
            }
        }
        return latest
    }

    func setAgnssPreparing(_ note: String) {
        agnssTransferPhase = .preparing(note)
    }

    func clearAgnssTransferPhase() {
        agnssTransferPhase = .idle
    }

    /// Called when the app returns to foreground while already connected:
    /// refreshes chip A-GNSS status (zero GPS wakeup) and triggers auto-renew if any constellation dipped below 24h.
    func handleForegroundResumeAgnssCheck() {
        guard phase.isConnected,
              helloInfo?.capabilities.contains(.lc76gEpo) == true,
              !agnssAutoRenewing else {
            return
        }
        scheduleAgnssCheckAndAutoRenew()
    }

    private func scheduleAgnssCheckAndAutoRenew() {
        agnssAutoRenewTask?.cancel()
        agnssAutoRenewTask = Task { [weak self] in
            guard let self else { return }
            guard let info = try? await self.getAgnssInfo(), !Task.isCancelled else { return }
            guard self.autoRenewAgnss else { return }
            if let last = self.lastAutoRenewAttemptAt, Date().timeIntervalSince(last) < 6 * 3600 {
                return
            }
            guard info.protocolId == 1, info.needsAutoRenew() else { return }

            // Wait briefly for first SysInfo packet if not yet received so we can check battery.
            if self.sysInfo == nil {
                try? await Task.sleep(nanoseconds: 1_500_000_000)
                guard !Task.isCancelled, self.phase.isConnected else { return }
            }
            if let sys = self.sysInfo, sys.batteryPercent < 20 {
                self.log("星历需续期，但设备电量较低 (\(sys.batteryPercent)%)，已跳过自动推送", level: .warn)
                self.agnssStatusNote = "电量低于 20%，已暂停自动续期星历"
                return
            }

            self.lastAutoRenewAttemptAt = Date()
            self.agnssAutoRenewing = true
            self.agnssStatusNote = "检测到星历即将过期或缺失，正在自动续期…"
            self.log("A-GNSS 自动续期触发：\(info.headlineSummary())", level: .info)
            defer { self.agnssAutoRenewing = false }

            do {
                self.agnssTransferPhase = .preparing("检查在线星历更新…")
                let outcome = await EpoCacheManager.shared.refreshIfStale(forceCheck: true)
                var bundle = EpoCacheManager.shared.loadCached()
                switch outcome {
                case .downloaded(let fresh):
                    bundle = fresh
                    self.log("自动续期：已拉取最新星历包 (\(fresh.manifest.records) 条)", level: .ok)
                case .alreadyUpToDate(let cur):
                    bundle = cur
                case .skippedCooldown(let cur):
                    if let cur { bundle = cur }
                case .failed(let msg):
                    if bundle != nil {
                        self.log("自动续期：离线/拉取失败 (\(msg))，使用本机缓存星历", level: .info)
                    }
                }
                guard let cache = bundle else {
                    self.agnssTransferPhase = .idle
                    self.agnssStatusNote = "自动续期失败：无网络且本机无星历缓存"
                    self.log("自动续期跳过：无网络且本机无星历缓存", level: .warn)
                    return
                }
                guard !Task.isCancelled, self.phase.isConnected else {
                    self.agnssTransferPhase = .idle
                    return
                }

                let savedRaw = UserDefaults.standard.string(forKey: Self.agnssProfileKey) ?? EpoProfile.threeDay.rawValue
                let profile = EpoProfile(rawValue: savedRaw) ?? .threeDay
                let sel = try EpoCodec.selectProfile(rawData: cache.data, manifest: cache.manifest, profile: profile)
                let loc = await self.silentLocationHelper.requestSilentOneShot(timeout: 2.0)
                guard !Task.isCancelled, self.phase.isConnected else { return }

                let prepared = PreparedEpoUpload(
                    profile: profile,
                    rawPayload: sel.payload,
                    recordCount: sel.recordCount,
                    setsBySystem: sel.setsBySystem,
                    manifest: cache.manifest,
                    refUtcSec: UInt64(Date().timeIntervalSince1970),
                    refLat: loc?.coordinate.latitude,
                    refLon: loc?.coordinate.longitude,
                    refAltM: loc?.altitude
                )
                try await self.uploadEpo(prepared)
                self.agnssStatusNote = "星历已推送，等待 LC76G 写入并校验…"
                let settled = await self.pollAgnssUntilSettled(timeoutSeconds: 60.0)
                if let settled, settled.state == .verifiedOk {
                    self.agnssStatusNote = "已自动续期 · \(settled.headlineSummary())"
                    self.log("A-GNSS 自动续期完成：\(settled.headlineSummary())", level: .ok)
                } else if let settled, settled.state == .failed {
                    self.agnssStatusNote = "自动续期校验失败 (错误码 \(settled.lastError))"
                    self.log("A-GNSS 自动续期失败 (err=\(settled.lastError))", level: .warn)
                } else {
                    self.agnssStatusNote = "已自动推送星历，模块仍在后台写入"
                }
            } catch {
                self.agnssTransferPhase = .idle
                self.agnssStatusNote = "自动续期失败: \(error.localizedDescription)"
                self.log("A-GNSS 自动续期失败: \(error.localizedDescription)", level: .warn)
            }
        }
    }

    func getFindMyStatus() async throws -> Bool {
        let rsp = try await rpc(.getFindMyStatus)
        return !rsp.isEmpty && rsp[rsp.startIndex] != 0
    }

    func readFindMyKeys() async throws -> FindMyKeyBundle? {
        let rsp = try await rpc(.readFindMyKeys)
        return FindMyKeyCodec.unpack(rsp)
    }

    func writeFindMyKeys(_ bundle: FindMyKeyBundle) async throws {
        _ = try await rpc(.writeFindMyKeys, payload: bundle.packed)
        log("Find My 68 字节密钥已写入设备", level: .ok)
    }

    // MARK: - Bulk File Download (CH_BULK_DOWN)

    func downloadFile(path: String, preferCompressed: Bool? = nil) async throws -> Data {
        guard phase.isConnected else { throw BleMuxError.disconnected }
        guard activeDownload == nil else { throw BleMuxError.busy("已有下载任务在进行中") }

        let useCompressed = preferCompressed ?? (helloInfo?.capabilities.contains(.gpsl0Dl) ?? false)
        let xferId = allocXferId()
        let filename = (path as NSString).lastPathComponent
        let dl = ActiveDownload(xferId: xferId, filename: filename, startOffset: 0)
        activeDownload = dl
        activeDownloadProgress = TransferProgress(label: filename, bytesDone: 0, bytesTotal: 0, bytesPerSec: 0)

        func armWatchdog(timeoutSec: TimeInterval) {
            dl.watchdog?.cancel()
            dl.watchdog = Task { [weak self] in
                try? await Task.sleep(nanoseconds: UInt64(timeoutSec * 1_000_000_000))
                guard !Task.isCancelled, let self, self.activeDownload === dl else { return }
                self.activeDownload = nil
                self.activeDownloadProgress = nil
                let err = BleMuxError.timeout("文件下载流超时")
                Task { try? await self.rawWrite(BleMuxCodec.encodeFrame(channel: .bulkDown, op: BulkDownOp.abort.rawValue, seq: xferId)) }
                dl.openCont?.resume(throwing: err)
                dl.openCont = nil
                dl.doneCont?.resume(throwing: err)
                dl.doneCont = nil
            }
        }

        armWatchdog(timeoutSec: 20.0)

        do {
            let openPayload = BleMuxCodec.encodeDownOpenPayload(
                path: path,
                preferCompressed: useCompressed,
                startOffset: 0,
                initialCredit: BleConstants.defaultDownCreditBytes
            )
            let openFrame = BleMuxCodec.encodeFrame(channel: .bulkDown, op: BulkDownOp.open.rawValue, seq: xferId, payload: openPayload)

            let (totalSize, _) = try await withCheckedThrowingContinuation { (cont: CheckedContinuation<(UInt32, UInt8), Error>) in
                dl.openCont = cont
                Task { [weak self] in
                    guard let self else { return }
                    do {
                        try await self.rawWrite(openFrame)
                    } catch {
                        if self.activeDownload === dl {
                            self.activeDownload = nil
                            self.activeDownloadProgress = nil
                            dl.watchdog?.cancel()
                        }
                        dl.openCont?.resume(throwing: error)
                        dl.openCont = nil
                    }
                }
            }

            armWatchdog(timeoutSec: 8.0)
            log("开始下载 \(filename) (\(ByteCountFormatter.string(fromByteCount: Int64(totalSize), countStyle: .file)))")

            let data = try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Data, Error>) in
                if dl.expectedOffset >= dl.totalSize && !dl.chunks.isEmpty && self.activeDownload !== dl {
                    cont.resume(returning: dl.chunks.reduce(into: Data()) { $0.append($1) })
                    return
                }
                dl.doneCont = cont
            }
            activeDownloadProgress = nil
            return data
        } catch {
            if activeDownload === dl {
                activeDownload = nil
                dl.watchdog?.cancel()
            }
            activeDownloadProgress = nil
            throw error
        }
    }

    func abortDownload() async {
        guard let dl = activeDownload else { return }
        let frame = BleMuxCodec.encodeFrame(channel: .bulkDown, op: BulkDownOp.abort.rawValue, seq: dl.xferId)
        try? await rawWrite(frame)
        activeDownload = nil
        activeDownloadProgress = nil
        dl.watchdog?.cancel()
        dl.openCont?.resume(throwing: BleMuxError.aborted)
        dl.openCont = nil
        dl.doneCont?.resume(throwing: BleMuxError.aborted)
        dl.doneCont = nil
        log("已中止下载", level: .warn)
    }

    // MARK: - Bulk EPO Upload (CH_BULK_UP)

    func uploadEpo(_ prepared: PreparedEpoUpload) async throws {
        guard phase.isConnected else { throw BleMuxError.disconnected }
        guard activeUpload == nil else { throw BleMuxError.busy("已有上传任务在进行中") }

        let canEpoc = helloInfo?.capabilities.contains(.epocV1) ?? false
        let wireData: Data
        let compressed: Bool
        if canEpoc {
            wireData = try EpoCodec.compressToEpocV1(rawRecords: prepared.rawPayload)
            compressed = true
            let ratio = Int((Double(wireData.count) / Double(prepared.rawPayload.count)) * 100)
            log("EPOC v1 压缩完成: \(prepared.rawPayload.count)B → \(wireData.count)B (\(ratio)%)")
        } else {
            wireData = prepared.rawPayload
            compressed = false
        }

        let xferId = allocXferId()
        let up = ActiveUpload(xferId: xferId)
        activeUpload = up
        let startedAt = Date()
        var lastUiUpdate = Date.distantPast
        activeUploadProgress = TransferProgress(label: "A-GNSS EPO (\(prepared.profile.rawValue))", bytesDone: 0, bytesTotal: wireData.count, bytesPerSec: 0)
        agnssTransferPhase = .uploadingBle(bytesDone: 0, bytesTotal: wireData.count, bytesPerSec: 0)

        func waitForCredit(_ needed: Int) async throws {
            while up.credit < needed {
                if let err = up.error { throw err }
                try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                    up.creditWaiters.append(cont)
                }
            }
            if let err = up.error { throw err }
        }

        do {
            let startPayload = BleMuxCodec.encodeUpStartPayload(
                profileCode: prepared.profile.profileCode,
                totalBytes: UInt32(prepared.rawPayload.count),
                compressed: compressed,
                refUtcSec: prepared.refUtcSec,
                refLat: prepared.refLat,
                refLon: prepared.refLon,
                refAltM: prepared.refAltM
            )
            let startFrame = BleMuxCodec.encodeFrame(channel: .bulkUp, op: BulkUpOp.start.rawValue, seq: xferId, payload: startPayload)

            let startMeta = try await withCheckedThrowingContinuation { (cont: CheckedContinuation<(UInt32, UInt16, Bool), Error>) in
                up.startCont = cont
                up.startTimeout = Task { [weak self] in
                    try? await Task.sleep(nanoseconds: 10_000_000_000)
                    guard !Task.isCancelled, let self, self.activeUpload === up else { return }
                    self.activeUpload = nil
                    up.startCont?.resume(throwing: BleMuxError.timeout("UP_START"))
                    up.startCont = nil
                }
                Task { [weak self] in
                    do { try await self?.rawWrite(startFrame) } catch {
                        up.startTimeout?.cancel()
                        if self?.activeUpload === up { self?.activeUpload = nil }
                        up.startCont?.resume(throwing: error)
                        up.startCont = nil
                    }
                }
            }

            let maxChunk = max(16, min(Int(startMeta.1), maxPayload - 7))
            var wireOffset = 0
            while wireOffset < wireData.count {
                let sliceLen = min(maxChunk, wireData.count - wireOffset)
                try await waitForCredit(sliceLen)
                let slice = wireData.subdata(in: wireOffset..<(wireOffset + sliceLen))
                let dataFrame = BleMuxCodec.encodeFrame(
                    channel: .bulkUp,
                    op: BulkUpOp.data.rawValue,
                    seq: xferId,
                    payload: BleMuxCodec.encodeUpDataPayload(offset: UInt32(wireOffset), chunk: slice)
                )
                try await rawWrite(dataFrame)
                up.credit -= sliceLen
                wireOffset += sliceLen

                let now = Date()
                if wireOffset >= wireData.count || now.timeIntervalSince(lastUiUpdate) >= 0.08 {
                    lastUiUpdate = now
                    let dt = max(0.05, now.timeIntervalSince(startedAt))
                    let speed = Double(wireOffset) / dt
                    activeUploadProgress = TransferProgress(
                        label: "A-GNSS EPO (\(prepared.profile.rawValue))",
                        bytesDone: wireOffset,
                        bytesTotal: wireData.count,
                        bytesPerSec: speed
                    )
                    agnssTransferPhase = .uploadingBle(
                        bytesDone: wireOffset,
                        bytesTotal: wireData.count,
                        bytesPerSec: speed
                    )
                }
            }

            let finFrame = BleMuxCodec.encodeFrame(channel: .bulkUp, op: BulkUpOp.finish.rawValue, seq: xferId)
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                up.finishCont = cont
                up.finishTimeout = Task { [weak self] in
                    try? await Task.sleep(nanoseconds: 15_000_000_000)
                    guard !Task.isCancelled, let self, self.activeUpload === up else { return }
                    self.activeUpload = nil
                    up.finishCont?.resume(throwing: BleMuxError.timeout("UP_FINISH"))
                    up.finishCont = nil
                }
                Task { [weak self] in
                    do { try await self?.rawWrite(finFrame) } catch {
                        up.finishTimeout?.cancel()
                        if self?.activeUpload === up { self?.activeUpload = nil }
                        up.finishCont?.resume(throwing: error)
                        up.finishCont = nil
                    }
                }
            }

            activeUploadProgress = nil
            agnssTransferPhase = .writingFlash(sentRecords: 0, totalRecords: prepared.recordCount)
            log("EPO 星历传输完成 (\(prepared.recordCount) 条记录)，等待模块写入验证", level: .ok)
        } catch {
            if activeUpload === up {
                activeUpload = nil
                if phase.isConnected {
                    let abortFrame = BleMuxCodec.encodeFrame(channel: .bulkUp, op: BulkUpOp.abort.rawValue, seq: xferId)
                    try? await rawWrite(abortFrame)
                }
            }
            activeUploadProgress = nil
            agnssTransferPhase = .idle
            throw error
        }
    }

    /// Stream discrete CASIC binary packets over `CH_BULK_UP` for Board v1 (L76K).
    func uploadCasicAgnss(_ packets: [Data]) async throws {
        guard phase.isConnected else { throw BleMuxError.disconnected }
        guard activeUpload == nil else { throw BleMuxError.busy("已有上传任务在进行中") }
        let nonEmpty = packets.filter { !$0.isEmpty }
        guard !nonEmpty.isEmpty else { throw CasicAgnssError.emptyPayload }

        let totalWireBytes = nonEmpty.reduce(0) { $0 + $1.count }
        let xferId = allocXferId()
        let up = ActiveUpload(xferId: xferId)
        activeUpload = up
        let startedAt = Date()
        var lastUiUpdate = Date.distantPast
        activeUploadProgress = TransferProgress(label: "A-GNSS CASIC", bytesDone: 0, bytesTotal: totalWireBytes, bytesPerSec: 0)
        agnssTransferPhase = .uploadingBle(bytesDone: 0, bytesTotal: totalWireBytes, bytesPerSec: 0)

        func waitForCredit(_ needed: Int) async throws {
            while up.credit < needed {
                if let err = up.error { throw err }
                try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                    up.creditWaiters.append(cont)
                }
            }
            if let err = up.error { throw err }
        }

        do {
            let startPayload = BleMuxCodec.encodeUpStartPayload(
                profileCode: 0,
                totalBytes: UInt32(totalWireBytes),
                compressed: false,
                refUtcSec: 0,
                refLat: nil,
                refLon: nil,
                refAltM: nil
            )
            let startFrame = BleMuxCodec.encodeFrame(channel: .bulkUp, op: BulkUpOp.start.rawValue, seq: xferId, payload: startPayload)

            let startMeta = try await withCheckedThrowingContinuation { (cont: CheckedContinuation<(UInt32, UInt16, Bool), Error>) in
                up.startCont = cont
                up.startTimeout = Task { [weak self] in
                    try? await Task.sleep(nanoseconds: 10_000_000_000)
                    guard !Task.isCancelled, let self, self.activeUpload === up else { return }
                    self.activeUpload = nil
                    up.startCont?.resume(throwing: BleMuxError.timeout("UP_START"))
                    up.startCont = nil
                }
                Task { [weak self] in
                    do { try await self?.rawWrite(startFrame) } catch {
                        up.startTimeout?.cancel()
                        if self?.activeUpload === up { self?.activeUpload = nil }
                        up.startCont?.resume(throwing: error)
                        up.startCont = nil
                    }
                }
            }

            let maxChunk = max(16, min(Int(startMeta.1), maxPayload - 7))
            var wireOffset = 0
            var sentPackets = 0
            for pkt in nonEmpty {
                if pkt.count > maxChunk {
                    log("跳过超长 CASIC 报文 (\(pkt.count)B > \(maxChunk)B)", level: .warn)
                    continue
                }
                try await waitForCredit(pkt.count)
                let dataFrame = BleMuxCodec.encodeFrame(
                    channel: .bulkUp,
                    op: BulkUpOp.data.rawValue,
                    seq: xferId,
                    payload: BleMuxCodec.encodeUpDataPayload(offset: UInt32(wireOffset), chunk: pkt)
                )
                try await rawWrite(dataFrame)
                up.credit -= pkt.count
                wireOffset += pkt.count
                sentPackets += 1

                let now = Date()
                if wireOffset >= totalWireBytes || now.timeIntervalSince(lastUiUpdate) >= 0.08 {
                    lastUiUpdate = now
                    let dt = max(0.05, now.timeIntervalSince(startedAt))
                    let speed = Double(wireOffset) / dt
                    activeUploadProgress = TransferProgress(
                        label: "A-GNSS CASIC",
                        bytesDone: wireOffset,
                        bytesTotal: totalWireBytes,
                        bytesPerSec: speed
                    )
                    agnssTransferPhase = .uploadingBle(
                        bytesDone: wireOffset,
                        bytesTotal: totalWireBytes,
                        bytesPerSec: speed
                    )
                }
            }

            let finFrame = BleMuxCodec.encodeFrame(channel: .bulkUp, op: BulkUpOp.finish.rawValue, seq: xferId)
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                up.finishCont = cont
                up.finishTimeout = Task { [weak self] in
                    try? await Task.sleep(nanoseconds: 15_000_000_000)
                    guard !Task.isCancelled, let self, self.activeUpload === up else { return }
                    self.activeUpload = nil
                    up.finishCont?.resume(throwing: BleMuxError.timeout("UP_FINISH"))
                    up.finishCont = nil
                }
                Task { [weak self] in
                    do { try await self?.rawWrite(finFrame) } catch {
                        up.finishTimeout?.cancel()
                        if self?.activeUpload === up { self?.activeUpload = nil }
                        up.finishCont?.resume(throwing: error)
                        up.finishCont = nil
                    }
                }
            }

            activeUploadProgress = nil
            agnssTransferPhase = .injectingCasic(sentRecords: 0, totalRecords: sentPackets)
            log("CASIC 星历传输完成 (\(sentPackets) 条报文，\(wireOffset) B)，正在注入 L76K", level: .ok)
        } catch {
            if activeUpload === up {
                activeUpload = nil
                if phase.isConnected {
                    let abortFrame = BleMuxCodec.encodeFrame(channel: .bulkUp, op: BulkUpOp.abort.rawValue, seq: xferId)
                    try? await rawWrite(abortFrame)
                }
            }
            activeUploadProgress = nil
            agnssTransferPhase = .idle
            throw error
        }
    }

    // MARK: - Inbound Notification Dispatch

    private func handleNotification(_ data: Data) {
        guard let frame = BleMuxCodec.decodeFrame(data) else { return }
        switch frame.channel {
        case .telem:
            handleTelemFrame(frame)
        case .rpc:
            handleRpcFrame(frame)
        case .bulkDown:
            handleBulkDownFrame(frame)
        case .bulkUp:
            handleBulkUpFrame(frame)
        }
    }

    private func handleTelemFrame(_ frame: DecodedMuxFrame) {
        if frame.op == TelemOp.sysInfo.rawValue {
            telemSysInfoFrags.append(frame.payload)
            if frame.flags.contains(.more) {
                if telemSysInfoFrags.count > 16 { telemSysInfoFrags.removeAll() }
                return
            }
            let full = telemSysInfoFrags.reduce(into: Data()) { $0.append($1) }
            telemSysInfoFrags.removeAll()
            do {
                let info = try BleMuxCodec.parseSysInfoPayload(full)
                applySysInfo(info)
            } catch {
                log("SysInfo 解析失败 (\(full.count)B): \(error.localizedDescription)", level: .warn)
            }
        } else if frame.op == TelemOp.nmea.rawValue {
            // Split on raw 0x0A byte (LF) — NOT Swift String.firstIndex(of: "\n"),
            // because "\r\n" is a single Unicode grapheme cluster in Swift String!
            nmeaByteBuffer.append(frame.payload)
            while let nlIdx = nmeaByteBuffer.firstIndex(of: 0x0A) {
                var lineBytes = nmeaByteBuffer.subdata(in: nmeaByteBuffer.startIndex..<nlIdx)
                nmeaByteBuffer.removeSubrange(nmeaByteBuffer.startIndex...nlIdx)
                if lineBytes.last == 0x0D {
                    lineBytes.removeLast()
                }
                if let rawLine = String(data: lineBytes, encoding: .utf8), rawLine.hasPrefix("$") {
                    skyModel.feed(line: rawLine)
                }
            }
            if nmeaByteBuffer.count > 1024 {
                nmeaByteBuffer.removeAll()
            }
        }
    }

    private func handleRpcFrame(_ frame: DecodedMuxFrame) {
        guard let pending = pendingRpc[frame.seq] else { return }
        if frame.flags.contains(.err) {
            pendingRpc.removeValue(forKey: frame.seq)
            pending.timeoutTask?.cancel()
            let code = frame.payload.first ?? 0
            pending.continuation?.resume(throwing: BleMuxError.rpcFailed(op: frame.op, code: code))
            pending.continuation = nil
            return
        }

        pending.fragments.append(frame.payload)
        if frame.flags.contains(.more) { return }

        pendingRpc.removeValue(forKey: frame.seq)
        pending.timeoutTask?.cancel()
        let full = pending.fragments.reduce(into: Data()) { $0.append($1) }
        pending.continuation?.resume(returning: full)
        pending.continuation = nil
    }

    private func handleBulkDownFrame(_ frame: DecodedMuxFrame) {
        guard let dl = activeDownload, frame.seq == dl.xferId else { return }

        if frame.op == BulkDownOp.open.rawValue, frame.flags.contains(.resp) {
            if frame.flags.contains(.err) {
                let code = frame.payload.first ?? 0
                let err = BleMuxError.rpcFailed(op: frame.op, code: code)
                activeDownload = nil
                activeDownloadProgress = nil
                dl.watchdog?.cancel()
                dl.openCont?.resume(throwing: err)
                dl.openCont = nil
                dl.doneCont?.resume(throwing: err)
                dl.doneCont = nil
                return
            }
            do {
                let meta = try BleMuxCodec.parseDownOpenResp(frame.payload)
                dl.totalSize = meta.totalSize
                dl.opened = true
                activeDownloadProgress = TransferProgress(label: dl.filename, bytesDone: 0, bytesTotal: Int(meta.totalSize), bytesPerSec: 0)
                dl.openCont?.resume(returning: meta)
                dl.openCont = nil
            } catch {
                activeDownload = nil
                activeDownloadProgress = nil
                dl.watchdog?.cancel()
                dl.openCont?.resume(throwing: error)
                dl.openCont = nil
                dl.doneCont?.resume(throwing: error)
                dl.doneCont = nil
            }
            return
        }

        if frame.op == BulkDownOp.abort.rawValue, frame.flags.contains(.resp) {
            activeDownload = nil
            activeDownloadProgress = nil
            dl.watchdog?.cancel()
            dl.openCont?.resume(throwing: BleMuxError.aborted)
            dl.openCont = nil
            dl.doneCont?.resume(throwing: BleMuxError.aborted)
            dl.doneCont = nil
            return
        }

        if frame.op == BulkDownOp.data.rawValue {
            // Refresh 8s data watchdog
            dl.watchdog?.cancel()
            dl.watchdog = Task { [weak self] in
                try? await Task.sleep(nanoseconds: 8_000_000_000)
                guard !Task.isCancelled, let self, self.activeDownload === dl else { return }
                self.activeDownload = nil
                self.activeDownloadProgress = nil
                dl.doneCont?.resume(throwing: BleMuxError.timeout("下载中断"))
                dl.doneCont = nil
            }

            if frame.flags.contains(.err) {
                let code = frame.payload.first ?? 0
                activeDownload = nil
                activeDownloadProgress = nil
                dl.watchdog?.cancel()
                dl.doneCont?.resume(throwing: BleMuxError.rpcFailed(op: frame.op, code: code))
                dl.doneCont = nil
                return
            }

            guard let parsed = BleMuxCodec.parseDownDataPayload(frame.payload) else { return }
            if parsed.offset != dl.expectedOffset {
                let err = BleMuxError.offsetMismatch(expected: dl.expectedOffset, got: parsed.offset)
                activeDownload = nil
                activeDownloadProgress = nil
                dl.watchdog?.cancel()
                Task { try? await self.rawWrite(BleMuxCodec.encodeFrame(channel: .bulkDown, op: BulkDownOp.abort.rawValue, seq: dl.xferId)) }
                dl.doneCont?.resume(throwing: err)
                dl.doneCont = nil
                return
            }

            if !parsed.data.isEmpty {
                dl.chunks.append(parsed.data)
                dl.expectedOffset += UInt32(parsed.data.count)
                dl.bytesSinceCredit += UInt32(parsed.data.count)
                let dt = max(0.05, Date().timeIntervalSince(dl.startedAt))
                activeDownloadProgress = TransferProgress(
                    label: dl.filename,
                    bytesDone: Int(dl.expectedOffset),
                    bytesTotal: Int(dl.totalSize),
                    bytesPerSec: Double(dl.expectedOffset) / dt
                )
            }

            if frame.flags.contains(.fin) {
                activeDownload = nil
                activeDownloadProgress = nil
                dl.watchdog?.cancel()
                let full = dl.chunks.reduce(into: Data()) { $0.append($1) }
                dl.doneCont?.resume(returning: full)
                dl.doneCont = nil
                return
            }

            if dl.bytesSinceCredit >= BleConstants.downCreditRefillThreshold {
                let grant = dl.bytesSinceCredit
                dl.bytesSinceCredit = 0
                let creditFrame = BleMuxCodec.encodeFrame(
                    channel: .bulkDown,
                    op: BulkDownOp.credit.rawValue,
                    seq: dl.xferId,
                    payload: BleMuxCodec.encodeDownCreditPayload(addBytes: grant)
                )
                Task { try? await self.rawWrite(creditFrame) }
            }
        }
    }

    private func handleBulkUpFrame(_ frame: DecodedMuxFrame) {
        guard let up = activeUpload, frame.seq == up.xferId else { return }

        func wakeCreditWaiters(error: Error? = nil) {
            let list = up.creditWaiters
            up.creditWaiters.removeAll()
            for w in list {
                if let err = error { w.resume(throwing: err) }
                else { w.resume() }
            }
        }

        if frame.op == BulkUpOp.start.rawValue, frame.flags.contains(.resp), let cont = up.startCont {
            up.startCont = nil
            up.startTimeout?.cancel()
            if frame.flags.contains(.err) {
                let code = frame.payload.first ?? 0
                activeUpload = nil
                cont.resume(throwing: BleMuxError.rpcFailed(op: frame.op, code: code))
                return
            }
            do {
                let meta = try BleMuxCodec.parseUpStartResp(frame.payload)
                up.credit = Int(meta.initialCredit)
                cont.resume(returning: meta)
            } catch {
                activeUpload = nil
                cont.resume(throwing: error)
            }
            return
        }

        if frame.op == BulkUpOp.credit.rawValue {
            if frame.flags.contains(.err) {
                let code = frame.payload.first ?? 0
                let err = BleMuxError.rpcFailed(op: frame.op, code: code)
                up.error = err
                wakeCreditWaiters(error: err)
                return
            }
            if let parsed = BleMuxCodec.parseUpCreditPayload(frame.payload) {
                up.ackedOffset = parsed.ackedOffset
                up.credit += Int(parsed.addCredit)
                wakeCreditWaiters()
            }
            return
        }

        if frame.op == BulkUpOp.finish.rawValue, frame.flags.contains(.resp), let cont = up.finishCont {
            up.finishCont = nil
            up.finishTimeout?.cancel()
            activeUpload = nil
            if frame.flags.contains(.err) {
                let code = frame.payload.first ?? 0
                cont.resume(throwing: BleMuxError.rpcFailed(op: frame.op, code: code))
            } else {
                cont.resume()
            }
        }
    }

    // MARK: - Post-Discovery Handshake

    private func beginMuxHandshake(deviceName: String, peripheralId: UUID) {
        phase = .handshaking(deviceName)
        handshakeTask?.cancel()
        handshakeTask = Task { [weak self] in
            guard let self else { return }
            do {
                let info = try await self.hello()
                self.log("Mux v\(info.protoVersion) 就绪 · MTU=\(info.attMtu) · payload=\(self.maxPayload)B · \(info.capabilities.labels.joined(separator: ", "))", level: .ok)
                do {
                    let wants = self.wantsPassiveTelemetry
                    let st = try await self.setTelemetry(
                        sysinfoIntervalDs: wants ? 10 : 0,
                        nmeaMask: wants ? BleConstants.NmeaMask.default : 0,
                        nmeaWakeS: 0
                    )
                    if wants {
                        self.log("遥测已就绪 · SysInfo \(Double(st.sysinfoIntervalDs) / 10.0)s · NMEA 0x\(String(format: "%02X", st.nmeaMask))", level: .ok)
                    } else {
                        _ = try? await self.fetchSysInfo()
                        self.log("已连接（当前非监控页，周期遥测暂挂省电）", level: .ok)
                    }
                } catch {
                    self.log("开启默认遥测失败: \(error.localizedDescription)", level: .warn)
                }

                UserDefaults.standard.set(peripheralId.uuidString, forKey: Self.lastPeripheralKey)
                UserDefaults.standard.set(deviceName, forKey: Self.lastPeripheralNameKey)
                self.phase = .connected(deviceName)
                if info.capabilities.contains(.trackProfile) {
                    if let p = try? await self.getTrackProfile() {
                        self.log("当前导航模式: \(p.title)", level: .info)
                    }
                }
                if info.capabilities.contains(.displayBrightness) {
                    if let b = try? await self.getDisplayBrightness() {
                        self.log("当前屏幕亮度: \(b.title)", level: .info)
                    }
                }
                if info.capabilities.contains(.lc76gEpo) {
                    self.scheduleAgnssCheckAndAutoRenew()
                }
            } catch {
                self.log("握手失败: \(error.localizedDescription)", level: .error)
                self.disconnectInternal(reason: error.localizedDescription, userInitiated: false)
            }
        }
    }
}

// MARK: - CBCentralManagerDelegate & CBPeripheralDelegate

extension BleManager: CBCentralManagerDelegate, CBPeripheralDelegate {
    nonisolated func centralManagerDidUpdateState(_ central: CBCentralManager) {
        Task { @MainActor in
            self.bluetoothState = central.state
            if central.state == .poweredOn {
                self.log("CoreBluetooth 已就绪")
                if self.autoReconnect && self.hasRememberedDevice && self.phase == .disconnected {
                    self.reconnectLastDevice()
                }
            } else if central.state == .poweredOff {
                self.stopScanning()
                self.resetTransportState(reason: "系统蓝牙已关闭")
            }
        }
    }

    nonisolated func centralManager(
        _ central: CBCentralManager,
        didDiscover peripheral: CBPeripheral,
        advertisementData: [String: Any],
        rssi RSSI: NSNumber
    ) {
        let advLocalName = (advertisementData[CBAdvertisementDataLocalNameKey] as? String)
            .flatMap { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .flatMap { $0.isEmpty ? nil : $0 }
        let cachedPeripheralName = peripheral.name
            .flatMap { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .flatMap { $0.isEmpty ? nil : $0 }
        let rssiVal = RSSI.intValue == 127 ? -99 : RSSI.intValue

        Task { @MainActor in
            guard self.isScanning else { return }
            let now = Date()
            self.peripheralsById[peripheral.identifier] = peripheral
            if let advLocalName {
                self.advertisedNamesById[peripheral.identifier] = advLocalName
            }

            let resolvedRealName = self.advertisedNamesById[peripheral.identifier] ?? cachedPeripheralName
            let displayName = resolvedRealName ?? "未命名 NUS 设备 (\(peripheral.identifier.uuidString.prefix(4)))"
            let hasRealName = resolvedRealName != nil
            let isMgt = resolvedRealName.map { Self.isMgtTrackerName($0) } ?? false

            if let idx = self.discoveredDevices.firstIndex(where: { $0.id == peripheral.identifier }) {
                let prev = self.discoveredDevices[idx]
                let nameChanged = prev.name != displayName || prev.hasRealName != hasRealName
                let lastUi = self.lastScanUiUpdateById[peripheral.identifier] ?? .distantPast
                // Keep `lastSeen` fresh without spamming SwiftUI re-renders at 20+ Hz.
                if !nameChanged && now.timeIntervalSince(lastUi) < 0.8 {
                    return
                }
                let smoothedRssi = Int((Double(prev.rssi) * 0.65 + Double(rssiVal) * 0.35).rounded())
                self.discoveredDevices[idx] = DiscoveredTracker(
                    id: peripheral.identifier,
                    name: displayName,
                    hasRealName: hasRealName,
                    isMgtTracker: isMgt,
                    rssi: smoothedRssi,
                    lastSeen: now
                )
                self.lastScanUiUpdateById[peripheral.identifier] = now
                // Only re-sort if name/category changed so rows don't jump under the user's finger.
                if nameChanged {
                    self.discoveredDevices.sort { lhs, rhs in
                        if lhs.isMgtTracker != rhs.isMgtTracker { return lhs.isMgtTracker }
                        return lhs.rssi > rhs.rssi
                    }
                }
            } else {
                let item = DiscoveredTracker(
                    id: peripheral.identifier,
                    name: displayName,
                    hasRealName: hasRealName,
                    isMgtTracker: isMgt,
                    rssi: rssiVal,
                    lastSeen: now
                )
                self.discoveredDevices.append(item)
                self.lastScanUiUpdateById[peripheral.identifier] = now
                self.discoveredDevices.sort { lhs, rhs in
                    if lhs.isMgtTracker != rhs.isMgtTracker { return lhs.isMgtTracker }
                    return lhs.rssi > rhs.rssi
                }
            }
        }
    }

    nonisolated func centralManager(_ central: CBCentralManager, didConnect peripheral: CBPeripheral) {
        Task { @MainActor in
            guard self.activePeripheral?.identifier == peripheral.identifier else { return }
            self.log("GATT 已连接，正在发现 NUS 服务…")
            peripheral.discoverServices([self.serviceUUID])
        }
    }

    nonisolated func centralManager(_ central: CBCentralManager, didFailToConnect peripheral: CBPeripheral, error: Error?) {
        let msg = error?.localizedDescription ?? "未知连接错误"
        Task { @MainActor in
            self.log("连接失败: \(msg)", level: .error)
            self.resetTransportState(reason: msg)
        }
    }

    nonisolated func centralManager(_ central: CBCentralManager, didDisconnectPeripheral peripheral: CBPeripheral, error: Error?) {
        let msg = error?.localizedDescription ?? "远端断开"
        Task { @MainActor in
            guard self.activePeripheral?.identifier == peripheral.identifier else { return }
            self.resetTransportState(reason: msg)
        }
    }

    nonisolated func peripheral(_ peripheral: CBPeripheral, didDiscoverServices error: Error?) {
        Task { @MainActor in
            if let error {
                self.log("服务发现失败: \(error.localizedDescription)", level: .error)
                self.disconnectInternal(reason: error.localizedDescription, userInitiated: false)
                return
            }
            guard let svc = peripheral.services?.first(where: { $0.uuid == self.serviceUUID }) else {
                self.log("未找到 Nordic UART Service", level: .error)
                self.disconnectInternal(reason: "无 NUS 服务", userInitiated: false)
                return
            }
            peripheral.discoverCharacteristics([self.txUUID, self.rxUUID], for: svc)
        }
    }

    nonisolated func peripheral(_ peripheral: CBPeripheral, didDiscoverCharacteristicsFor service: CBService, error: Error?) {
        Task { @MainActor in
            if let error {
                self.log("特征发现失败: \(error.localizedDescription)", level: .error)
                self.disconnectInternal(reason: error.localizedDescription, userInitiated: false)
                return
            }
            guard let chars = service.characteristics else { return }
            for ch in chars {
                if ch.uuid == self.txUUID { self.txChar = ch }
                if ch.uuid == self.rxUUID { self.rxChar = ch }
            }
            guard let rx = self.rxChar, self.txChar != nil else {
                self.log("NUS TX/RX 特征不完整", level: .error)
                self.disconnectInternal(reason: "NUS 特征不完整", userInitiated: false)
                return
            }
            peripheral.setNotifyValue(true, for: rx)
        }
    }

    nonisolated func peripheral(_ peripheral: CBPeripheral, didUpdateNotificationStateFor characteristic: CBCharacteristic, error: Error?) {
        Task { @MainActor in
            if let error {
                self.log("开启 RX 通知失败: \(error.localizedDescription)", level: .error)
                self.disconnectInternal(reason: error.localizedDescription, userInitiated: false)
                return
            }
            guard characteristic.uuid == self.rxUUID, characteristic.isNotifying else { return }
            let name = self.advertisedNamesById[peripheral.identifier]
                ?? self.pendingConnectName
                ?? peripheral.name
                ?? self.lastDeviceName
                ?? "Traceveil"
            self.beginMuxHandshake(deviceName: name, peripheralId: peripheral.identifier)
        }
    }

    nonisolated func peripheralDidUpdateName(_ peripheral: CBPeripheral) {
        guard let updated = peripheral.name, !updated.isEmpty else { return }
        Task { @MainActor in
            self.advertisedNamesById[peripheral.identifier] = updated
            guard self.activePeripheral?.identifier == peripheral.identifier else { return }
            UserDefaults.standard.set(updated, forKey: Self.lastPeripheralNameKey)
            switch self.phase {
            case .connected:
                self.phase = .connected(updated)
            case .handshaking:
                self.phase = .handshaking(updated)
            case .connecting:
                self.phase = .connecting(updated)
            default:
                break
            }
        }
    }

    nonisolated func peripheral(_ peripheral: CBPeripheral, didUpdateValueFor characteristic: CBCharacteristic, error: Error?) {
        guard error == nil, let value = characteristic.value else { return }
        Task { @MainActor in
            self.handleNotification(value)
        }
    }

    nonisolated func peripheralIsReady(toSendWriteWithoutResponse peripheral: CBPeripheral) {
        Task { @MainActor in
            let waiters = self.writeReadyWaiters
            self.writeReadyWaiters.removeAll()
            for w in waiters { w.resume() }
        }
    }
}
