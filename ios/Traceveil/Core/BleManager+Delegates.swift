import CoreBluetooth
import Foundation
import UIKit

// MARK: - CBCentralManagerDelegate & CBPeripheralDelegate

extension BleManager: CBCentralManagerDelegate, CBPeripheralDelegate {
    nonisolated func centralManagerDidUpdateState(_ central: CBCentralManager) {
        Task { @MainActor in
            self.bluetoothState = central.state
            if central.state == .poweredOn {
                self.log("CoreBluetooth 已就绪")
                if self.autoReconnect, self.hasRememberedDevice, self.phase == .disconnected {
                    self.reconnectLastDevice()
                }
            } else if central.state == .poweredOff {
                self.stopScanning()
                self.resetTransportState(reason: "系统蓝牙已关闭")
            }
        }
    }

    nonisolated func centralManager(
        _: CBCentralManager,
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
                if !nameChanged, now.timeIntervalSince(lastUi) < 0.8 {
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

    nonisolated func centralManager(_: CBCentralManager, didConnect peripheral: CBPeripheral) {
        Task { @MainActor in
            guard self.activePeripheral?.identifier == peripheral.identifier else { return }
            self.log("GATT 已连接，正在发现 NUS 服务…")
            peripheral.discoverServices([self.serviceUUID])
        }
    }

    nonisolated func centralManager(_: CBCentralManager, didFailToConnect _: CBPeripheral, error: Error?) {
        let msg = error?.localizedDescription ?? "未知连接错误"
        Task { @MainActor in
            self.log("连接失败: \(msg)", level: .error)
            self.resetTransportState(reason: msg)
        }
    }

    nonisolated func centralManager(_: CBCentralManager, didDisconnectPeripheral peripheral: CBPeripheral, error: Error?) {
        let cbErr = error as? CBError
        let msg: String
        let peerRemovedBond = cbErr?.code == .peerRemovedPairingInformation
        if peerRemovedBond {
            msg = "设备配对记录已重置，请前往「设置 → 蓝牙」忽略此设备后重新配对"
        } else if cbErr?.code == .encryptionTimedOut {
            msg = "蓝牙加密超时：请先超长按追踪器按键 5 秒进入配对模式后重试"
        } else {
            msg = error?.localizedDescription ?? "远端断开"
        }
        Task { @MainActor in
            guard self.activePeripheral?.identifier == peripheral.identifier else { return }
            if peerRemovedBond {
                self.log(msg, level: .error)
            }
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
            self.log("正在启用加密通知（首次连接请核对追踪器屏幕 6 位码并短按机身按键）…")
            peripheral.setNotifyValue(true, for: rx)
        }
    }

    nonisolated func peripheral(_ peripheral: CBPeripheral, didUpdateNotificationStateFor characteristic: CBCharacteristic, error: Error?) {
        Task { @MainActor in
            if let error {
                let nsErr = error as NSError
                let isAuthErr = nsErr.domain == CBATTErrorDomain
                    && (nsErr.code == CBATTError.insufficientAuthentication.rawValue
                        || nsErr.code == CBATTError.insufficientEncryption.rawValue)
                let isPeerRemoved = (error as? CBError)?.code == .peerRemovedPairingInformation
                let msg: String
                if isPeerRemoved {
                    msg = "设备配对记录已重置，请前往「设置 → 蓝牙」忽略此设备后重新配对"
                } else if isAuthErr {
                    msg = "蓝牙配对未通过：请先超长按追踪器按键 5 秒进入 60s 配对模式，核对 6 位码并短按确认"
                } else {
                    msg = "开启 RX 通知失败: \(error.localizedDescription)"
                }
                self.log(msg, level: .error)
                self.disconnectInternal(reason: msg, userInitiated: isPeerRemoved || isAuthErr)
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

    nonisolated func peripheral(_: CBPeripheral, didUpdateValueFor characteristic: CBCharacteristic, error: Error?) {
        guard error == nil, let value = characteristic.value else { return }
        Task { @MainActor in
            self.handleNotification(value)
        }
    }

    nonisolated func peripheralIsReady(toSendWriteWithoutResponse _: CBPeripheral) {
        Task { @MainActor in
            let waiters = self.writeReadyWaiters
            self.writeReadyWaiters.removeAll()
            for w in waiters { w.resume() }
        }
    }
}
