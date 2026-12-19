import Foundation

// MARK: - Bulk transfer (file download + EPO upload)

extension BleManager {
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
                guard !Task.isCancelled, let self, activeDownload === dl else { return }
                activeDownload = nil
                activeDownloadProgress = nil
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
                        try await rawWrite(openFrame)
                    } catch {
                        if activeDownload === dl {
                            activeDownload = nil
                            activeDownloadProgress = nil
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
                if dl.expectedOffset >= dl.totalSize, !dl.chunks.isEmpty, self.activeDownload !== dl {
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
                UpStartPayload(
                    profileCode: prepared.profile.profileCode,
                    totalBytes: UInt32(prepared.rawPayload.count),
                    compressed: compressed,
                    refUtcSec: prepared.refUtcSec,
                    refLat: prepared.refLat,
                    refLon: prepared.refLon,
                    refAltM: prepared.refAltM
                )
            )
            let startFrame = BleMuxCodec.encodeFrame(channel: .bulkUp, op: BulkUpOp.start.rawValue, seq: xferId, payload: startPayload)

            let startMeta = try await withCheckedThrowingContinuation { (cont: CheckedContinuation<(UInt32, UInt16, Bool), Error>) in
                up.startCont = cont
                up.startTimeout = Task { [weak self] in
                    try? await Task.sleep(nanoseconds: 10_000_000_000)
                    guard !Task.isCancelled, let self, activeUpload === up else { return }
                    activeUpload = nil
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
                let slice = wireData.subdata(in: wireOffset ..< (wireOffset + sliceLen))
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
                    guard !Task.isCancelled, let self, activeUpload === up else { return }
                    activeUpload = nil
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
                UpStartPayload(
                    profileCode: 0,
                    totalBytes: UInt32(totalWireBytes),
                    compressed: false,
                    refUtcSec: 0,
                    refLat: nil,
                    refLon: nil,
                    refAltM: nil
                )
            )
            let startFrame = BleMuxCodec.encodeFrame(channel: .bulkUp, op: BulkUpOp.start.rawValue, seq: xferId, payload: startPayload)

            let startMeta = try await withCheckedThrowingContinuation { (cont: CheckedContinuation<(UInt32, UInt16, Bool), Error>) in
                up.startCont = cont
                up.startTimeout = Task { [weak self] in
                    try? await Task.sleep(nanoseconds: 10_000_000_000)
                    guard !Task.isCancelled, let self, activeUpload === up else { return }
                    activeUpload = nil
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
                    guard !Task.isCancelled, let self, activeUpload === up else { return }
                    activeUpload = nil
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
}
