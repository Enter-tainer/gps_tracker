import CoreBluetooth
import Foundation
import UIKit

// MARK: - Public device APIs

extension BleManager {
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
            for attempt in 1 ... maxAttempts {
                guard !Task.isCancelled, telemetrySyncGen == myGen, phase.isConnected else { return }
                do {
                    let cfg = TelemetryConfig(sysinfoIntervalDs: desiredDs, nmeaMask: desiredMask, nmeaWakeS: 0)
                    let rsp = try await rpc(.setTelemetry, payload: BleMuxCodec.encodeTelemetryPayload(cfg))
                    let st = try BleMuxCodec.parseTelemetryStatus(rsp)
                    guard telemetrySyncGen == myGen else { return }
                    telemetryStatus = st
                    if st.sysinfoIntervalDs == 0 {
                        self.log("已暂停 1 Hz 遥测推送（后台/非监控页省电）", level: .info)
                    } else {
                        self.log("已恢复 1 Hz 遥测推送（SysInfo + NMEA）", level: .info)
                    }
                    return
                } catch {
                    guard !Task.isCancelled, telemetrySyncGen == myGen else { return }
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
                if segments[0].count < 2, segments.count > 1 {
                    total -= segments[0].count
                    segments.removeFirst()
                }
                break
            }
        }
    }

    func applySysInfo(_ info: SysInfo) {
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
        case let .downloaded(bundle):
            log("离线星历已自动更新 (\(bundle.manifest.records) 条记录)", level: .ok)
        case .alreadyUpToDate:
            break
        case .skippedCooldown:
            break
        case let .failed(msg):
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
        while Date() < deadline, phase.isConnected, !Task.isCancelled {
            try? await Task.sleep(nanoseconds: 800_000_000)
            guard phase.isConnected, !Task.isCancelled else { break }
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
        while Date() < deadline, phase.isConnected, !Task.isCancelled {
            try? await Task.sleep(nanoseconds: 600_000_000)
            guard phase.isConnected, !Task.isCancelled else { break }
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

    func scheduleAgnssCheckAndAutoRenew() {
        agnssAutoRenewTask?.cancel()
        agnssAutoRenewTask = Task { [weak self] in
            guard let self, let info = try? await self.getAgnssInfo(), !Task.isCancelled, autoRenewAgnss else { return }
            if let last = lastAutoRenewAttemptAt, Date().timeIntervalSince(last) < 6 * 3600 {
                return
            }
            guard info.protocolId == 1, info.needsAutoRenew() else { return }

            // Wait briefly for first SysInfo packet if not yet received so we can check battery.
            if sysInfo == nil {
                try? await Task.sleep(nanoseconds: 1_500_000_000)
                guard !Task.isCancelled, phase.isConnected else { return }
            }
            if let sys = sysInfo, sys.batteryPercent < 20 {
                self.log("星历需续期，但设备电量较低 (\(sys.batteryPercent)%)，已跳过自动推送", level: .warn)
                agnssStatusNote = "电量低于 20%，已暂停自动续期星历"
                return
            }

            lastAutoRenewAttemptAt = Date()
            agnssAutoRenewing = true
            agnssStatusNote = "检测到星历即将过期或缺失，正在自动续期…"
            self.log("A-GNSS 自动续期触发：\(info.headlineSummary())", level: .info)
            defer { self.agnssAutoRenewing = false }

            do {
                agnssTransferPhase = .preparing("检查在线星历更新…")
                let outcome = await EpoCacheManager.shared.refreshIfStale(forceCheck: true)
                var bundle = EpoCacheManager.shared.loadCached()
                switch outcome {
                case let .downloaded(fresh):
                    bundle = fresh
                    self.log("自动续期：已拉取最新星历包 (\(fresh.manifest.records) 条)", level: .ok)
                case let .alreadyUpToDate(cur):
                    bundle = cur
                case let .skippedCooldown(cur):
                    if let cur { bundle = cur }
                case let .failed(msg):
                    if bundle != nil {
                        self.log("自动续期：离线/拉取失败 (\(msg))，使用本机缓存星历", level: .info)
                    }
                }
                guard let cache = bundle else {
                    agnssTransferPhase = .idle
                    agnssStatusNote = "自动续期失败：无网络且本机无星历缓存"
                    self.log("自动续期跳过：无网络且本机无星历缓存", level: .warn)
                    return
                }
                guard !Task.isCancelled, phase.isConnected else {
                    agnssTransferPhase = .idle
                    return
                }

                let savedRaw = UserDefaults.standard.string(forKey: Self.agnssProfileKey) ?? EpoProfile.threeDay.rawValue
                let profile = EpoProfile(rawValue: savedRaw) ?? .threeDay
                let sel = try EpoCodec.selectProfile(rawData: cache.data, manifest: cache.manifest, profile: profile)
                let loc = await silentLocationHelper.requestSilentOneShot(timeout: 2.0)
                guard !Task.isCancelled, phase.isConnected else { return }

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
                try await uploadEpo(prepared)
                agnssStatusNote = "星历已推送，等待 LC76G 写入并校验…"
                let settled = await pollAgnssUntilSettled(timeoutSeconds: 60.0)
                if let settled, settled.state == .verifiedOk {
                    agnssStatusNote = "已自动续期 · \(settled.headlineSummary())"
                    self.log("A-GNSS 自动续期完成：\(settled.headlineSummary())", level: .ok)
                } else if let settled, settled.state == .failed {
                    agnssStatusNote = "自动续期校验失败 (错误码 \(settled.lastError))"
                    self.log("A-GNSS 自动续期失败 (err=\(settled.lastError))", level: .warn)
                } else {
                    agnssStatusNote = "已自动推送星历，模块仍在后台写入"
                }
            } catch {
                agnssTransferPhase = .idle
                agnssStatusNote = "自动续期失败: \(error.localizedDescription)"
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
}
