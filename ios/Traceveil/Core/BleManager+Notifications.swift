import CoreBluetooth
import Foundation
import UIKit

// MARK: - Inbound notification dispatch

extension BleManager {
    // MARK: - Inbound Notification Dispatch

    func handleNotification(_ data: Data) {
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
                var lineBytes = nmeaByteBuffer.subdata(in: nmeaByteBuffer.startIndex ..< nlIdx)
                nmeaByteBuffer.removeSubrange(nmeaByteBuffer.startIndex ... nlIdx)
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
                guard !Task.isCancelled, let self, activeDownload === dl else { return }
                activeDownload = nil
                activeDownloadProgress = nil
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
                if let err = error { w.resume(throwing: err) } else { w.resume() }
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
}
