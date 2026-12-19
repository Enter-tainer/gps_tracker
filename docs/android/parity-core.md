# Traceveil Android 对等移植规格：BLE Mux、A-GNSS/EPO、轨迹、NMEA 与 Find My

> 适用范围：Android Kotlin 端对 iOS `Traceveil/Core` 核心协议与纯逻辑的对等实现。本文按 **iOS 实际源码** 编写；固件/Rust 源码用于核对线格式和边界行为。所有多字节整数默认 **小端序（LE）**，所有字符串路径均为 **UTF-8 原始字节**。
>
> 本次完整阅读的源文件：
> - `ios/Traceveil/Core/BleManager.swift`（1834 行）
> - `ios/Traceveil/Core/BleMux.swift`（920 行）
> - `ios/Traceveil/Core/GpzCodec.swift`（186 行）
> - `ios/Traceveil/Core/NmeaParser.swift`（694 行）
> - `ios/Traceveil/Core/EpoCodec.swift`（876 行）
> - `ios/Traceveil/Core/FindMyKeyStore.swift`（366 行）
> - `ios/TraceveilTests/ProtocolTests.swift`（264 行）
>
> 为澄清协议另外核对的实现：`ios/Traceveil/Core/RustEtlBridge.swift`、`gpsl0/gpsl0-ffi/src/lib.rs`、`gpsl0/traceveil-etl/src/track.rs`、`gpsl0/gpsl0-core/src/{lib.rs,container.rs}`、`firmware/src/{ble_mux.rs,ble.rs,protocol.rs,findmy.rs,system_info.rs}`、`firmware/src/gnss/{nmea_tap.rs,agnss.rs,agnss_lc76g.rs,epo_codec.rs,epo_frame.rs}`、`frontend/src/services/findmyKeyGen.ts` 及 `docs/{uart_file_proto.md,delta_compress_gpx.md,gpsl0_format.md,gpsl0_v3_format.md,state_spec.md}`。
>
> 所有 `String(format: "%.1f", ...)` 等数值文本在 Android 必须用 `Locale.US`（小数点 `.`，避免系统 locale 输出逗号）；时间文本使用设备本地时区，协议时间字段只用 UTC/Unix 秒。

---

## 0. 权威顺序与最容易踩错的地方

1. **Mux v2 的唯一依据是 `ios/Traceveil/Core/BleMux.swift` + `BleManager.swift`，并与固件 `firmware/src/ble_mux.rs`、`protocol.rs`、`ble.rs` 交叉核对。**
   - `docs/protocol_parity_spec.md` 描述的是已淘汰的 legacy BLE UART 协议，**命令 ID 完全不同**（例如 legacy `0x01 = LIST_DIR`，Mux v2 `0x01 = HELLO / OP_HELLO`）。不要按它实现 Android。
   - `docs/uart_file_proto.md` 是 Mux v2 概览，但有三处与当前代码不一致，见下文标注。
2. **Mux v2 没有 CRC、没有加密、没有认证、没有帧长度字段。** 帧边界就是 BLE GATT 的一次 write/notification。唯一完整性保护在更高层：EPO 记录的 XOR 校验、EPOC 的 CRC32、GPSL0 的 CRC、CASIC 的 u32 校验和。应用层不要臆造 MAC/加密字段。
3. **iOS 命名与 UUID 的角色相反容易混淆：** `uartTxCharUUID = 6E400002...` 实际是主机 **写** 到设备；`uartRxCharUUID = 6E400003...` 实际是主机 **订阅通知** 接收设备数据。Android 按 UUID 和属性操作，不要照抄变量名的 tx/rx 语义。
4. **Swift 的行为不等于理想协议，有些是明确缺陷。** 下文用「⚠ Swift 现状/偏差」标出。做严格 iOS parity 时保留可观察行为；做健壮 Android 产品实现时建议修正，但要先和测试预期对齐。

---

## 1. GATT 传输、扫描、连接、重连

### 1.1 UUID 与 GATT 角色

来源：`ios/Traceveil/Core/BleMux.swift:5-17`；`BleManager.swift:145-147,1763-1799`；固件 `firmware/src/ble.rs:52`。

| 项 | UUID / 值 | 方向与操作 |
|---|---|---|
| Nordic UART Service | `6E400001-B5A3-F393-E0A9-E50E24DCCA9E` | 扫描过滤与主服务 |
| 写特征（Swift `uartTxCharUUID`） | `6E400002-B5A3-F393-E0A9-E50E24DCCA9E` | **手机 → 设备**，`WriteWithoutResponse`；每次写入一个完整 Mux 帧 |
| 通知特征（Swift `uartRxCharUUID`） | `6E400003-B5A3-F393-E0A9-E50E24DCCA9E` | **设备 → 手机**，Notify；每次 notification 一个完整 Mux 帧 |

- iOS 流程：连接 → `discoverServices([service])` → `discoverCharacteristics([tx,rx])` → 两个特征都必须存在 → `setNotifyValue(true, for: rx)` → 收到通知开启成功回调后才开始 Mux 握手（`BleManager.swift:1723-1799`）。Android 对应：`BluetoothGatt.discoverServices` → 取服务/特征 → `setCharacteristicNotification(rx,true)` + 写 CCCD `00002902-0000-1000-8000-00805F9B34FB` → `onDescriptorWrite` 后开始握手。
- **未配对/未绑定要求**：代码中没有 bonding、MITM、应用层密钥协商。若设备 GATT 需要系统配对由系统处理，不在本规格范围。
- 写队列：CoreBluetooth 用 `canSendWriteWithoutResponse` 等待，`peripheralIsReady` 唤醒等待者；断开时以 `disconnected` 唤醒所有等待者（`BleManager.swift:447-460,393-395,1827-1833`）。Android 必须实现**单飞（single-flight）串行写队列**：一次只提交一个 characteristic write，完成回调/栈可接收下一笔后再发下一帧；不能用多个 coroutine 并发直接 `writeCharacteristic`。同时必须区分设备回包确认与 GATT 写完成，本协议没有每帧 ACK（RPC/UP credit 是上层确认）。

### 1.2 连接状态机（`ConnectionPhase`）

来源：`BleManager.swift:54-75,261-369,1590-1631,1637-1799`。

| 枚举值 | `displayText` | 进入条件 |
|---|---|---|
| `.disconnected` | `"未连接"` | 初始；主动断开；扫描停止且原 phase 为 scanning；连接失败/断开；重置传输状态 |
| `.scanning` | `"扫描设备中…"` | `startScanning()` 且当前非 connected |
| `.connecting(name)` | `"正在连接 \(name)…"` | `connectPeripheral` 发起连接 |
| `.handshaking(name)` | `"握手初始化 \(name)…"` | RX 通知订阅成功后 `beginMuxHandshake` |
| `.connected(name)` | 直接显示 `name` | `hello` 与默认遥测配置尝试完成后 |

流程与边界：

- `startScanning`：仅 `central.state == .poweredOn`，否则日志 warn `"蓝牙未就绪，请检查系统蓝牙开关"` 并返回；清空设备与节流表；`isScanning=true`；若非 connected 则 phase=scanning；以服务 UUID 过滤扫描并开启重复上报（duplicates）；启动每 2 s 一次的清理协程，移除 `lastSeen < now-12s` 的设备（并在有移除时同步清 `lastScanUiUpdateById`）（`BleManager.swift:261-291`）。
- `stopScanning`：取消清理任务、`isScanning=false`、停止扫描；若 phase==scanning 则改 disconnected（`293-303`）。
- `connect(to:)`：按已发现 ID 取外设；找不到只记 warn，不改状态（`310-316`）。
- `connectPeripheral`：先 `stopScanning()`，再 `disconnectInternal(reason:"切换连接", userInitiated:true)`，然后设置新 activePeripheral/待连接名，phase=connecting，发起连接（`338-347`）。
- `disconnect()`：`disconnectInternal(reason:"用户主动断开", userInitiated:true)`；取消握手/自动续期/遥测同步任务，遥测 generation 自增，取消旧外设连接，`resetTransportState`，phase=disconnected（`349-369`）。
- 连接成功：日志 `"GATT 已连接，正在发现 NUS 服务…"`，只发现目标服务（`1723-1729`）。
- 服务发现失败/找不到服务/特征发现失败/缺少 TX 或 RX/开启通知失败：日志 error 后 `disconnectInternal(..., userInitiated:false)`（`1747-1799`）。
- 单个连接失败（`didFailToConnect`）：日志 error `"连接失败: ..."`，`resetTransportState`（不改远程连接，因为未连上）（`1731-1737`）。
- 远端断开：若仍是当前 `activePeripheral`，日志在 reset 内以 `"连接已断开: \(msg)"` warn，然后 phase=disconnected（`1739-1745`）。
- 蓝牙状态变化：保存 `bluetoothState`；`.poweredOn` 时若 `autoReconnect && hasRememberedDevice && phase == .disconnected` 调 `reconnectLastDevice()`；`.poweredOff` 时 stopScanning + reset（reason `"系统蓝牙已关闭"`）；其它状态仅更新状态（`1637-1649`）。
- `reconnectLastDevice`：蓝牙必须 poweredOn；从持久化取 UUID，解析失败或取不到外设则退化为 `startScanning()`；取到则用 `peripheral.name ?? 上次名称 ?? "Traceveil"` 作为显示名并连接（`318-336`）。
- **⚠ Swift 自动重连缺口**：`autoReconnect` 只在两处触发：蓝牙变为 poweredOn、或回到前台时检测到 `phase == .connected` 但 `activePeripheral.state != .connected`（`537-543,1642-1644`）。远端断开回调只 reset，不安排重连；reset 后 phase 已 disconnected，前台检查也不会触发。Android 若产品要求“自动重连”，建议用连接监督器在任何非用户断开后按退避重试，并记录这是对 iOS 的增强。
- **Android 地址差异**：iOS 的 `lastPeripheralKey` 是 CoreBluetooth 不透明 UUID，无法跨平台。Android 持久化对端 `BluetoothDevice.address`（并按需保存名称），重连用 `adapter.getRemoteDevice(mac)`；取不到就回退按服务 UUID 扫描并按名称/最近设备匹配。不要复用 iOS UUID 格式。
- `peripheralDidUpdateName`：更新名称缓存；若是当前设备则保存 lastPeripheralName，并把 connected/handshaking/connecting 的 phase 关联名称同步更新（`1801-1818`）。Android 可在 `onDeviceNameChanged` 或扫描记录变化时做等价更新。

### 1.3 持久化键与默认值

`BleManager.swift:122-143,239-244,131-135`：

| Key | 默认 | 作用 |
|---|---|---|
| `traceveil.lastPeripheralUUID` | 无 | 记住上次外设（Android 改存 MAC） |
| `traceveil.lastPeripheralName` | 无 | 上次显示名 / 重连兜底名 |
| `traceveil.autoReconnect` | `true` | 自动重连开关 |
| `traceveil.agnss.autoRenew` | `true` | LC76G EPO 自动续期开关 |
| `traceveil.agnss.profile` | `"3d"`（未知值回退 `threeDay`） | EPO 上传档位 `"3d"` / `"14d"` |

### 1.4 扫描结果与显示规则

`BleManager.swift:7-28,305-308,1652-1721`：

- 名称清洗：`CBAdvertisementDataLocalNameKey` 与 `peripheral.name` 都 trim 首尾空白，空串视为 nil。优先真实广播名，其次缓存名；都没有显示 `"未命名 NUS 设备 (\(UUID 前 4 个字符))"`；`hasRealName` 表示是否有真实名。注意扫描过滤条件只有 NUS 服务 UUID，**不是**只返回 MGT 设备；`isMgtTracker` 仅用于排序。
- `isMgtTrackerName(name)`：转小写后前缀为 `"mgt "`、`"mgt-"` 或 `"traceveil"`。固件名称形如 `MGT Tracker V1-XXXX` / `MGT Tracker V2-XXXX`（`firmware/src/ble.rs:32-51`）。
- `hardwareTag`：真实名包含 `"V2-"` 或 `"V2 "` → `"V2"`；包含 `"V1-"` 或 `"V1 "` → `"V1"`；否则 nil。
- RSSI：原始值 `127` 视为不可用，替换 `-99`；已存在设备的平滑值 `round(prev*0.65 + new*0.35)`；新设备直接使用当前值。
- 已存在设备：若名称/是否有真实名未变化且距离上次 UI 更新 `<0.8 s`，**直接忽略此次更新**（连 `lastSeen` 都不刷新）；否则更新字段并记录 UI 时间。仅当名称/类别变化时重新排序，避免列表在手指下跳动。
- 排序：`isMgtTracker == true` 优先；同组按 RSSI 降序。新设备也一样排序。
- 清理：由 2 s 定时器移除 12 s 未见的设备。断开/停止扫描不清 `discoveredDevices`（只有 `startScanning` 清）。

### 1.5 MTU、`maxPayload` 与分片

`BleManager.swift:159-160,464-509`；`BleMux.swift:10-14,678-698`；固件 `ble_mux.rs:21-24,329-332`。

- 初始 `maxPayload = 20`（字节，指**一个 GATT 包最大总长度**，含 3 B 头）。首次 HELLO 请 求只用 1 B payload，能放进 20。
- HELLO 成功后：
  ```
  cbMax = activePeripheral.maximumWriteValueLength(for: .withoutResponse) ?? 244
  maxPayload = max(20, min(info.maxPayload, min(244, cbMax)))
  ```
  `info.maxPayload` 来自设备；固件计算为 `clamp(att_mtu - 3, 20, 244)`。设备报告最大 `244`；iOS 还会用实际写长度限制。
- Android：连接后请求高 MTU（如 `requestMtu(247)` 得 ATT_MTU 247 → GATT payload 244）；在 `onMtuChanged` 更新本端候选 `cbMax = min(mtu-3,244)`，再与 HELLO 的 `maxPayload` 取 min，并强制下限 20。若最终协商仍是 23，则 `maxPayload=20`；注意 UPLOAD 最大块下限 16 会带来 23 B 帧的问题（见 §4.2）。
- RPC 分片：`chunkCap = max(1, min(maxPayload,244) - 3)`。请求/响应的 payload 超过 chunkCap 时切成多帧，每帧完整 Mux 头 + 3 B，同 `(ch,op,seq)`，**除最后一帧外** `FLAG_MORE(0x04)` 置位，最后一帧不置。不是流式顺序之外的信封；接收端用 `seq` 归并。
- 空 payload 的 RPC 请求/响应是单帧：flags 无 MORE。

---

## 2. Mux v2 线格式

来源：`BleMux.swift:29-171,651-676`；固件 `ble_mux.rs:1-47,128-173`。

### 2.1 通用帧头（3 B）

```
byte 0:  (channel & 0x0F) << 4 | (flags & 0x0F)
byte 1:  op  (u8)
byte 2:  seq (u8)
byte 3..: payload (长度 = GATT 分包长度 - 3)
```

- 解码：长度 `<3` 返回 nil/忽略；`channel=(b0>>4)&0x0F` 必须在 `0..3`，否则忽略；`flags=b0&0x0F`（未知 flag 位目前不拒绝）；`op=b1`；`seq=b2`；payload 为剩余全部字节。未知 op 由上层忽略或回复 `ERR_UNSUPPORTED`。
- **无 CRC、无压缩、无加密、无签名、无消息总长度字段。**

### 2.2 通道、标志、错误码、能力位

| 通道 | 值 | seq 约定 |
|---|---:|---|
| `CH_RPC` | `0` | 主机请求 `1..255`，响应原样回显；`0` 从不分配 |
| `CH_BULK_DOWN` | `1` | 主机分配的 `xfer_id 1..255` |
| `CH_BULK_UP` | `2` | 主机分配的 `xfer_id 1..255` |
| `CH_TELEM` | `3` | 设备主动推送，`seq=0` |

| Flag | 值 | 语义 |
|---|---:|---|
| `FLAG_FIN` | `0x01` | 流结束/EOF（DOWN_DATA 最后一帧置；错误也可 FIN\|ERR） |
| `FLAG_ERR` | `0x02` | 错误帧，`payload[0]` 为错误码（空 payload 时 iOS 取 0） |
| `FLAG_MORE` | `0x04` | 同 `(ch,op,seq)` 还有后续分片；接收端拼接直到该位为 0 |
| `FLAG_RESP` | `0x08` | 响应方向标志（RPC 响应、DOWN_OPEN/ABORT 响应、UP_START/FINISH 响应等） |

统一错误码 `MuxErrorCode`（`BleMux.swift:143-171`）：

| 值 | 名称 | 值 | 名称 |
|---:|---|---:|---|
| 1 | `INVALID_ARG` | 6 | `OFFSET_MISMATCH` |
| 2 | `NOT_FOUND` | 7 | `ABORTED` |
| 3 | `BUSY` | 8 | `UNSUPPORTED` |
| 4 | `STORAGE` | 9 | `INTERNAL` |
| 5 | `LOW_BATTERY` | 其它 | 显示 `ERR_<raw>` |

`DeviceCapabilities`（`u32 LE`，`BleMux.swift:44-65`）：

| bit | 常量 | 标签（`labels` 顺序） |
|---:|---|---|
| 0 | `boardV2` | `"Board v2"` / 未置 `"Board v1"` |
| 1 | `lc76gEpo` | `"LC76G EPO"` / 未置 `"L76K CASIC"` |
| 2 | `epocV1` | `"EPOC v1"` |
| 3 | `findMy` | `"Find My"` |
| 4 | `nmeaTap` | `"NMEA Tap"` |
| 5 | `gpsl0Dl` | `"GPSL0"` |
| 6 | `trackProfile` | `"Profile"` |

其它派生 UI：`isBoardV2 = caps & bit0`；`isLc76gEpoSupported = caps & bit1`；`hardwareRevisionBadge`：有 boardV2 时有 lc76gEpo 为 `"V2 · LC76G"` 否则 `"V2"`；无 boardV2 恒 `"V1 · L76K"`（`BleManager.swift:96-110`）。

### 2.3 序列号分配

- `allocSeq()`：初值 1；返回当前后自增；若当前为 255 下一个回绕到 1（跳过 0）。断开**不重置**；`allocXferId()` 同理且与 RPC 序列独立（`BleManager.swift:160-161,435-445`）。
- pending RPC 表按 `seq` 索引，不按 `(op,seq)`；`PendingRpc.op` 只在构造时保存，后续从未校验。seq 回绕后若旧请求还挂着，新请求会覆盖旧项。

---

## 3. RPC 通道（`ch=0`）

来源：`BleMux.swift:107-121,678-729,731-835,837-920`；`BleManager.swift:464-509,511-619,697-790,956-969,773-782`；固件 `protocol.rs:145-341`。

### 3.1 通用行为

- 请求帧：`ch=0, flags=0(or MORE on non-final), op, seq, payload`。响应：同 `op`、`seq`，`flags=RESP`，分片时中间帧 `RESP|MORE`。
- `rpc(op,payload,timeoutSeconds=5.0)`：默认超时 **5 s**。写失败、断开、错误帧或超时以对应 error 结束；**无自动重试**（仅遥测同步/keep-alive 等上层有显式重试）。
- 收到 `ch=0` 帧（`BleManager.swift:1389-1408`）：只按 `seq` 查 pending，查不到忽略。若 `ERR`：移除 pending、取消超时、抛 `rpcFailed(op=frame.op,code=payload.first ?? 0)`；**丢弃此前已收分片**。否则追加 payload；若 `MORE` 继续等；否则移除 pending、取消超时、拼接全部 payload 返回。
- 响应可以不带 `RESP` 也会被接受；不要求 `op` 匹配；分片理论上必须同 seq（payload 直接按到达顺序拼，若设备换 op 但 seq 相同不会校验）。无响应总大小上限。
- 超时：移除 pending 并抛 `timeout("RPC 0x%02X")`；之后迟到的响应因无 pending 被忽略。超时/写失败**不发送**取消帧。
- 断开：全部 pending 以 `disconnected` 结束，取消超时任务。
- 错误文本：`rpcFailed` → `"RPC 0x%02X 失败: <ERR_NAME>"`；`malformedFrame(msg)` → `"协议帧异常: \(msg)"`；`timeout(msg)` → `"操作超时: \(msg)"`；`busy(msg)` → 原文；`offsetMismatch` → `"偏移校验不匹配 (期望 \(exp), 实际 \(got))"`；`aborted` → `"传输已中止"`；`disconnected` → `"设备已断开连接"`（`BleMux.swift:628-649`）。

### 3.2 RPC 操作表

| op | Swift 方法 / 名称 | 请求 payload | 成功响应 payload | iOS 超时 | 备注 |
|---:|---|---|---|---:|---|
| `0x01` | `hello()` / `OP_HELLO` | `[proto=2]` 1 B | `[proto:u8][att_mtu:u16][max_payload:u16][caps:u32]` ≥9 B | 5 s | 解析后更新 `helloInfo`、`maxPayload` |
| `0x02` | `setTelemetry()` / `OP_SET_TELEMETRY` | `[sysinfo_interval_ds:u8][nmea_mask:u8][nmea_wake_s:u16]` 4 B | `[interval_ds:u8][eff_mask:u8][wake_active:u8]` ≥3 B | 5 s | 更新 `telemetryStatus` |
| `0x03` | `fetchSysInfo()` / `OP_GET_SYS_INFO` | 空 | 63 B `SystemInfo V2`（≥63 可解析，多余忽略） | 5 s | `applySysInfo` |
| `0x04` | `listDirectory(path="/")` / `OP_LIST_DIR` | `[]` 若 path=="/"，否则路径 UTF-8 | 多帧条目流（见 §3.5） | **10 s** | 返回 `[DeviceFileEntry]` |
| `0x05` | `deleteFile(path)` / `OP_DELETE_FILE` | 路径 UTF-8 无长度前缀 | 空 | 5 s | 收到 ERR 抛错，成功记日志 |
| `0x06` | `triggerGpsWakeup()` / `OP_GPS_WAKEUP` | 空 | 空 | 5 s | 成功日志 `"已发送 GPS 唤醒指令"` |
| `0x07` | `setGpsKeepAlive(minutes)` / `OP_GPS_KEEP_ALIVE` | `[minutes:u16 LE]` | 空 | 5 s | 详见 §3.6 |
| `0x08` | `getAgnssInfo()` / `OP_GET_AGNSS_INFO` | 空 | 16 B 或 24 B `AgnssInfo` | 5 s | 更新 `agnssInfo` |
| `0x09` | `writeFindMyKeys(bundle)` / `OP_WRITE_FINDMY_KEYS` | 68 B 密钥包（可能被 RPC MORE 分片） | **空**（固件成功不发 1 B；旧文档写 0x01 是 legacy） | 5 s | 成功记 `"Find My 68 字节密钥已写入设备"` |
| `0x0A` | `readFindMyKeys()` / `OP_READ_FINDMY_KEYS` | 空 | 68 B 密钥包 | 5 s | `FindMyKeyCodec.unpack`；失败/非法返回 nil，无 key 时设备回 `ERR NOT_FOUND` 会抛错 |
| `0x0B` | `getFindMyStatus()` / `OP_GET_FINDMY_STATUS` | 空 | `[enabled:u8]` | 5 s | 返回 `!rsp.isEmpty && rsp[0] != 0` |
| `0x0C` | `getTrackProfile()` / `OP_GET_PROFILE` | 空 | `[profile:u8]`，有效 0/1/2 | 5 s | 空/未知值抛 `malformedFrame("GET_PROFILE payload N B")`；更新 `trackProfile` |
| `0x0D` | `setTrackProfile(profile)` / `OP_SET_PROFILE` | `[profile:u8]` | `[applied:u8]` | 5 s | 若响应首字节是合法枚举用它，否则回退为请求的 profile；更新并日志 `"已切换导航模式: <title>"` |

> 固件端：`OP_HELLO` 忽略请求 payload 内容，总回协议版本 2；未知 RPC op 回 `ERR_UNSUPPORTED`。设备无 FindMy 功能时 `0x09/0x0A/0x0B` 回 `ERR_UNSUPPORTED`（`protocol.rs:158-281`）。

### 3.3 HELLO 响应与解析

`BleMux.swift:719-729`；`BleManager.swift:502-509`：

```
off size type
0   1    protoVersion (设备始终 2)
1   2    attMtu        (u16 LE)
3   2    maxPayload    (u16 LE；设备端 effective_max_gatt_payload)
5   4    capabilities  (u32 LE)
```

- 长度 `<9` 抛 `malformedFrame("HELLO length N")`。iOS 不检查返回的 `protoVersion == 2`，只日志 `Mux vN 就绪 · MTU=... · payload=...B · labels`。
- `maxPayload` 协商见 §1.5。

### 3.4 Telemetry 配置

`BleMux.swift:19-26,190-200,700-717`；固件 `ble_mux.rs:297-325`、`nmea_tap.rs:16-47,115-138`：

请求 4 B：`sysinfo_interval_ds`（单位 0.1 s）、`nmea_mask`、`nmea_wake_s` u16 LE。

- 设备：`interval_ds==0` 保持 0（关闭）；非 0 钳制到 `5..=100`（即 0.5 s..10 s）。`nmea_mask` 只保留 `mask & 0x1F`（bit0 GSV、bit1 GGA、bit2 RMC、bit3 GSA、bit4 PQTMEPE）。`nmea_wake_s==0` 是被动模式：设备已醒时才转发，不主动唤醒 GPS；`>0` 为强制唤醒租约，设备钳制 1..600 s（协议层回应只看是否 >0）。
- `wake_active = (eff_mask != 0 && requested_wake_s > 0)`；mask=0 会完全禁用 tap（返回 0,false）。
- 响应 3 B：`[实际 interval_ds][实际 sanitize 后 mask][wakeActive != 0]`，长度 `<3` 抛 `malformedFrame("SET_TELEMETRY length N")`。
- **默认 mask 不一致**：iOS `BleConstants.NmeaMask.default = 0x1F`（GSV+GGA+RMC+GSA+PQTMEPE），`BleManager` 握手与前台恢复都发 `0x1F`。`docs/uart_file_proto.md:64` 和固件 `nmea_tap.rs:29-31` 写前端默认 `0x17`（不含 GSA）。Android 为与 iOS 行为对等应发 `0x1F`；文档差异不应改变实现。
- iOS 所有调用 `setTelemetry` 默认 `nmeaWakeS=0`；没有在 BleManager 公开流程里启用强制唤醒租约。

### 3.5 目录列表响应与 `DeviceFileEntry`

`BleMux.swift:558-565,808-835`；`BleManager.swift:773-782`：

- `listDirectory` 把全部 RPC 分片拼成完整 payload，然后依次解析重复条目：

```
[is_dir: u8] [name_len: u8] [name: name_len 字节 UTF-8] [若 !is_dir: size: u32 LE]
```

- 解析循环：剩余 `<2` 停止；`name_len` 超出剩余则 break；UTF-8 解码失败按空串 `""`；文件缺 4 B size 则 break；目录无 size（`nil`）。尾部垃圾字节不报错，返回已解析条目。
- `path` 计算：若 `dirPath=="/"` 前缀 `"/"`；若已以 `"/"` 结尾用原值；否则加 `"/"`；`prefix+name` 后把所有 `"//"` 替换成 `"/"`。例如 `/`+`track.gpz` → `/track.gpz`。
- 排序：目录优先（`isDirectory` true 在前）；同类型按 `name` **降序**。`id=path`。
- 设备侧 `OP_LIST_DIR`：空请求 payload 当 `/`；所有条目由固件同一 RPC 的多帧 `RESP|MORE` 返回，最后空或余量帧无 MORE；失败回 `ERR_STORAGE`（`protocol.rs:286-341`）。

### 3.6 GPS 唤醒 / Keep-Alive

`BleManager.swift:716-738`；固件 `protocol.rs:203-215`：

- `triggerGpsWakeup`: 仅 RPC 0x06，空 payload；成功日志 ok。没有额外本地状态。
- `setGpsKeepAlive(minutes: UInt16)`: 先 `clamped = min(minutes, 1092)`（因为剩余秒数为 u16，1092 min=65520 s <65535；1093 会溢出）；payload 仅 `u16 LE`。成功后日志：0 → `"已发送取消 GPS Keep-Alive"`，否则 `"已发送 GPS Keep-Alive: N 分钟"`。
- 接着立即 `try? fetchSysInfo()`（可能 nil）。若 `clamped>0` 且返回的 `keepAliveRemainingS==0`，睡 **350 ms** 再发一次相同 RPC（错误忽略），再 `try? fetchSysInfo()` 覆盖 `latest`。返回 optional latest；只有第一次 keepAlive RPC 失败会 throw，SysInfo 失败不 throw。设备最短 payload `<2` 回 `ERR_INVALID_ARG`；设备自行处理 0 取消。

### 3.7 `SysInfo` 63 字节布局与解析

`BleMux.swift:233-287,731-784`；固件 `system_info.rs:1-182`；测试 `ProtocolTests.swift:17-49`。

| off | size | 类型 | 字段 | 说明 |
|---:|---:|---|---|---|
| 0 | 1 | u8 | version | 固件当前 = 2 |
| 1 | 8 | f64 LE | latitude | 度；默认 0.0 |
| 9 | 8 | f64 LE | longitude | 度；默认 0.0 |
| 17 | 4 | f32 LE | altitude | 米 |
| 21 | 4 | u32 LE | satellites | 卫星数 |
| 25 | 4 | f32 LE | hdop | 默认 99.9 |
| 29 | 4 | f32 LE | speed | km/h（固件节×1.852） |
| 33 | 4 | f32 LE | course | 度 |
| 37 | 2 | u16 LE | year | |
| 39 | 1 | u8 | month | |
| 40 | 1 | u8 | day | |
| 41 | 1 | u8 | hour | UTC |
| 42 | 1 | u8 | minute | UTC |
| 43 | 1 | u8 | second | UTC |
| 44 | 1 | u8 | locationValid | 非 0 = true |
| 45 | 1 | u8 | dateTimeValid | 非 0 = true |
| 46 | 4 | f32 LE | batteryVoltage | 伏；初始 -1.0；温度/气压可能 NaN |
| 50 | 1 | u8 | gpsState | `GpsStateKind`：未知值回退 `.initializing(0)` |
| 51 | 2 | u16 LE | keepAliveRemainingS | 0=未启用 |
| 53 | 1 | u8 | batteryPercent | 0..100 |
| 54 | 1 | u8 | isStationary | 非 0 = true |
| 55 | 4 | f32 LE | temperatureC | ℃；V2 GNSS 板可能 NaN |
| 59 | 4 | f32 LE | pressurePa | Pa；V2 GNSS 板恒 NaN |

- 解析要求 `payload.count >= 63`，多余字节忽略；不检查 version==2。读取使用 LE；i8/f32 均 IEEE-754 位模式。NaN 的 `isFinite` 校验只用于 live trail（§6.2）。
- `utcDate`：仅 `dateTimeValid && year >= 2020` 才构造 Gregorian UTC 日期；否则 nil。无对 month/day/hour 等范围额外校验。`formattedLocalTime` 转本地时区 `HH:mm:ss`，nil → `"--:--:--"`；`formattedLocalDate` 本地 `yyyy-MM-dd`，nil → `"----/--/--"`。
- `GpsStateKind` 枚举（`BleMux.swift:202-231`）：

| 值 | case | label | shortBadge |
|---:|---|---|---|
| 0 | initializing | 初始化 | `INIT` |
| 1 | searching | 搜星中 | `SRCH` |
| 2 | idleOff | 休眠待机 | `SLEEP` |
| 3 | trackingFixed | 定位追踪 | `FIX` |
| 4 | analyzingStillness | 静止检测 | `STILL` |
| 5 | agnssProcessing | 星历注入 | `AGNSS` |
| 其它 | 回退 0 | 初始化 | `INIT` |

- 固件状态机背景（`docs/state_spec.md:21-26,107-117,279-342`、`firmware/src/system_info.rs:7-16`）：S0 初始化；S1 搜星（冷启动 90 s/重捕获 30 s 超时约束）；S2 GPS 断电休眠，可由运动、BLE wake、A-GNSS 请求退出；S3 追踪（10 s 采样，HDOP<2.0 等低俗门限，>20 km/h 忽略 HDOP/EPE）；S4 静止分析（低于 0.1g 持续约 60 s 进入，5 s GPS 查询超时）；S5 A-GNSS 注入（60 s 总超时/单报文 5 s/最多 70 报文；完成后回原状态）。Android 端只消费 `gpsState` 数值做映射，不实现固件状态机；若做展示可引用这些 UI label，状态转换由固件负责。

### 3.8 `AgnssInfo` 16/24 B 与到期计算

`BleMux.swift:289-556,786-806`；固件 `protocol.rs:216-221`、`gnss/agnss.rs:1-75`；测试 `ProtocolTests.swift:130-191`。

解析（长度 `<16` 抛 `malformedFrame("AGNSS info length N")`）：

| off | size | 类型 | 字段 |
|---:|---:|---|---|
| 0 | 1 | u8 | version（v1=1/v2=2） |
| 1 | 1 | u8 | protocolId（0=L76K CASIC，1=LC76G Flash EPO） |
| 2 | 1 | u8 | state（未知回退 `.idle`） |
| 3 | 1 | u8 | lastError（固件码，见下） |
| 4 | 2 | u16 | totalRecords |
| 6 | 2 | u16 | sentRecords |
| 8 | 2 | u16 | verifiedGps |
| 10 | 2 | u16 | verifiedGlonass |
| 12 | 2 | u16 | verifiedGalileo |
| 14 | 2 | u16 | verifiedBds |
| 16 | 4 | u32 | startUtc（仅当总长度 ≥24，否则 0） |
| 20 | 4 | u32 | expiresUtc（仅当总长度 ≥24，否则 0） |

- `AgnssStateKind`：0 idle `"空闲"`；1 uploading `"上传中"`；2 injecting `"写入模块中"`；3 verifiedOk `"已验证生效"`；4 failed `"注入失败"`。
- `lastError` 为固件内部 A-GNSS 错误码，不映射为 MuxError：`0 NONE`、`1 STORAGE`、`2 INVALID_FORMAT`、`3 LOW_BATTERY`、`4 UART_TIMEOUT`、`5 VERIFY_MISMATCH`、`6 BUSY`（`firmware/src/gnss/agnss.rs:19-31`）。UI headline 只显示数值。
- `protocolName`：protocolId==1 → `"LC76G Flash EPO"`，其它一律 `"L76K CASIC"`。`isCasic = pid==0`，`isLc76gEpo = pid==1`。
- `totalVerifiedSets = verifiedGps+verifiedGlonass+verifiedGalileo+verifiedBds`；`hasVerifiedSets = >0`。`startDate/expiresDate` 仅 `>0` 时有效。
- **单星座有效期 `constellationValidities(now)`**（顺序固定 `GPS, BDS, GAL, GLO`；分别用 gps/bds/galileo/glonass）：
  1. `sets==0`：无 `expiresDate/remainingSeconds`；`isExpired=false`；`isExpiringSoon=false`；`displayText="无"`。
  2. `sets>0` 求 `expUtc`：若 label=="GPS" 且 `expiresUtc>0` → `expiresUtc`；**否则若 `sets == verifiedGps && expiresUtc>0` → 也使用 `expiresUtc`**（⚠ 非 GPS 星座的卫星集合数碰巧等于 GPS 时会借用 GPS 的到期时间）；否则若 `startUtc>0` → `wrappingAdd(startUtc, wrappingMul(sets, 21600))`（每 set 6 h）；否则 0。`expUtc>0` 才生成日期；`remaining=expDate-now`。`isExpired = remaining != nil && remaining<=0`；`isExpiringSoon = remaining>0 && remaining<24h`。
  3. `displayText`：`sets>0` 且 remaining 非 nil → `formatCompactRemaining`；remaining nil（v1 无时间戳）→ `sets%4==0 ? "\(sets/4) 天" : "\(sets/4 保留 1 位小数) 天"`（1 set 按 6 h →4 set=1 天）。
- `validityStatus(now, soonThresholdSeconds=86400)` 优先级：
  1. `state == uploading || injecting` → `.injecting`；
  2. `state == failed && !hasVerifiedSets` → `.failed`（若已有 verified sets，failed 不直接返回，继续按有效期判定）；
  3. `!hasVerifiedSets` → `.empty`；
  4. 收集各 active 星座非 nil 的 remaining：全部为空 → `.verifiedNoTimestamp`；
  5. `maxRem <= 0` → `.expired`；
  6. `minRem <= 0` → `.partialExpired(maxRemaining:maxRem)`；
  7. `minRem < soonThresholdSeconds` → `.expiringSoon(minRemaining:minRem,maxRemaining:maxRem)`；
  8. 否则 `.valid(minRemaining:minRem,maxRemaining:maxRem)`。
- `needsAutoRenew`：仅当状态为 `.empty/.expired/.partialExpired/.expiringSoon` 为 true；`.injecting/.failed/.valid/.verifiedNoTimestamp` 为 false。也就是：无记录、全部过期、任一有效星座过期、或任一活跃星座剩余 <24 h 都触发。
- 文本格式化：
  - `formatCompactRemaining(s)`：`<=0` → `"已过期"`；`>=86400` → `"剩 %.1f 天"`（s/86400）；否则 `h=int(s/3600)`，h>0 → `"剩 h 小时"`；否则 `"剩 max(1,int(s/60)) 分"`。
  - `formatRemainingDuration(s)`：`totalMin=max(0,int(s/60))`；days=totalMin/1440、hours=(totalMin%1440)/60、mins=totalMin%60。days>0：有 hours 则 `"D 天 H 小时"`，否则 `"D 天"`；hours>0：有 mins 则 `"H 小时 M 分"`，否则 `"H 小时"`；mins>0 → `"M 分钟"`；否则 `"< 1 分钟"`。
  - `formatExpiryDate`：本地时区 `MM/dd HH:mm`。
- `headlineSummary`（`BleMux.swift:457-485`）：
  - injecting：`totalRecords>0` → `"正在写入模块 (sent/total)"`；否则 `"正在写入星历…"`。
  - failed → `"星历写入失败 (错误码 \(lastError))"`；empty → `"未注入星历"`；expired → `"星历已全部过期"`。
  - partialExpired(max) → `"部分星座已过期 · 最长剩 <duration(max)>"`。
  - expiringSoon(min,max)：`max<86400` → `"即将过期 · 剩余 <duration(max)>"`；否则 `"部分星座即将过期 · 最短剩 <duration(min)>"`。
  - valid(min,max)：`max-min>12h` → `"全星座有效 · 最长剩 <duration(max)>"`；否则 `"全星座有效 · 剩余 <duration(max)>"`。
  - verifiedNoTimestamp → `"星历已生效（旧版固件无到期时间）"`。
- `sublineSummary`（`487-517`）：
  - empty → `"推送 EPO 星历后，冷启动定位可从 30+ 秒缩短至数秒"`。
  - valid：若有 expiresDate；`max-min>12h` 时取所有有 remaining 的最短星座，返回 `"最短(<label>)剩 <duration(min)> · 最长至 <expiryDate(exp)>"`；否则 `"有效期至 <expiryDate(exp)> · 芯片 Flash 已校验"`；无 expiresDate → nil。
  - expiringSoon/partialExpired：有 expiresDate 且 max>0 → `"GPS/GLO 最长有效至 <expiryDate(exp)> · 建议及时续期"`；否则 nil。
  - expired：有日期 → `"已于 <expiryDate(exp)> 到期 · 请重新推送"`。
  - injecting/failed/verifiedNoTimestamp：有日期则 `"有效期至 <expiryDate(exp)>"`，否则 nil。

**测试向量**：v1 16 B（version1,pid1,state3,err0,total1200,sent1200,GLO/GAL/GPS/BDS各12）→ start/expires 0，`.verifiedNoTimestamp`，`needsAutoRenew=false`。v2 同数据+start=`1_800_000_000`，expires=start+12×21600，在 start+19h 时 `.valid`，headline `"全星座有效 · 剩余 2 天 5 小时"`，不续期。混合（GPS38,GLO38,GAL28,BDS12,total/sent3000,expires=start+38×21600）：+16h 不续期且 `"全星座有效 · 最长剩 8 天 20 小时"`；+54h BDS 只剩18h → 续期，`"部分星座即将过期 · 最短剩 18 小时"`；+80h BDS 过期 → 续期且 `"部分星座已过期"` 前缀；+10 天全部过期 → `.expired` 且续期（`ProtocolTests.swift:130-191`）。

### 3.9 导航模式 `TrackProfile`

`BleMux.swift:67-105`：

| raw | case | title | shortTitle | hint |
|---:|---|---|---|---|
| 0 | auto | 驾车 / 高铁 | 驾车·高铁 | `通用/高铁模式 · 支持最高 400 km/h，静止 60s 休眠` |
| 1 | walk | 步行 | 步行 | `步行/徒步模式 · 严格精度门限，适合慢速移动` |
| 2 | flight | 飞行 | 飞行 | `航空高动态模式 · 支持 1200 km/h，放宽窗边精度且禁 ALP` |

- Swift 的 SF Symbol 名 `car.fill`/`figure.walk`/`airplane` 仅 UI，Android 用等价图标。
- **注意顺序**：0=auto，1=walk，2=flight（不是 walking 在前）。设备端 `from_u8` 只接受0/1/2；否则 `ERR_INVALID_ARG`。固件 `setProfile` 尝试写存储后应用并回 `[id]`（`protocol.rs:222-236`）。

---

## 4. 设备 → 主机遥测 / 文件下载 / 主机 → 设备上传

### 4.1 `CH_TELEM (3)` 接收与重装配

`BleManager.swift:1354-1387`：

- `handleNotification(data)`：`decodeFrame` 失败（<3 B 或 channel 非0..3）直接忽略。按 channel 分发。
- **TELEM_SYS_INFO (`op=0x01`)**：把 `frame.payload` 追加到 `telemSysInfoFrags` 列表。
  - 若 `flags & MORE`：若列表数 `>16` 则清空全部再 return（防无限增长）；否则 return。
  - 无 MORE：拼接所有片段、清空列表、`parseSysInfoPayload`（要求 ≥63）；异常只 log warn `"SysInfo 解析失败 (NB): ..."`，不丢弃连接。之后 `applySysInfo`。
  - 不检查 `seq==0`；正常设备单片约66 B（3头+63）或低 MTU 分片。
- **TELEM_NMEA (`op=0x02`)**：把 `frame.payload` 追加到**字节**缓冲 `nmeaByteBuffer`；按原始字节 `0x0A`（LF）切行，**不是 Swift String 的 Character**（源码注释特别提醒 CRLF 在 Swift 是单个 grapheme）。对每行：取 LF 前字节→从缓冲删除至 LF 含→若最后一个字节是 `0x0D`（CR）删除→UTF-8 解码成功且以 `"$"` 开头才 `skyModel.feed(line:)`；非法 UTF-8 跳过该行。最后若缓冲 `>1024` 字节则清空全部。设备把多句 NMEA 用 `\r\n` 拼在一个或多个号 NIC 包；分片可以断在句中间，所以必须字节流归并。
- 其它 TELEM op 忽略。

### 4.2 文件下载：滑动信用 `CH_BULK_DOWN (1)`

来源：`BleManager.swift:194-214,973-1063,1410-1525`；`BleMux.swift:16-17,123-128,837-868`；固件 `ble.rs:788-1050`、`ble_mux.rs:79-83,196-232,417-470`。

操作码：`0x01 DOWN_OPEN`、`0x02 DOWN_CREDIT`、`0x03 DOWN_DATA`、`0x04 DOWN_ABORT`。`seq = xfer_id`（1..255）。

#### 主机发起 `downloadFile(path, preferCompressed: Bool? = nil)`

1. 必须已连接且 `activeDownload==nil`，否则 `disconnected` 或 `busy("已有下载任务在进行中")`。
2. `useCompressed = preferCompressed ?? caps.gpsl0Dl`；`xferId=allocXferId()`；`filename = path.lastPathComponent`（只作进度标签/日志）；`startOffset=0`。设定 `activeDownload`、进度 `(filename,0,0,0)`。
3. 初始 watchdog **20 s**。
4. 发 `DOWN_OPEN` 帧（ch=1, flags=0, op=1, seq=xferId），payload：
   ```
   [flags:u8] [start_offset:u32 LE=0] [initial_credit:u32 LE=16384] [path UTF-8 无 NUL 无长度]
   ```
   `flags = 0x01` 若 `useCompressed`，否则0。路径非空；固件超过 64 KiB credit 会钳制。
5. 等 `DOWN_OPEN` 响应（必须同 seq；`op=1` 且 `flags` 含 `RESP`）：
   - 若含 `ERR`：`code=payload[0]??0`，抛 `rpcFailed(op=1,code)`，清状态。
   - 成功后 payload ≥5 B：`[total_size:u32 LE][actual_flags:u8]`。iOS 把 totalSize 设入状态和进度，**丢弃 actual_flags**（设备此字节：0x01 表示实际返回了压缩容器，0 表示原始文件）。主机的 `helloInfo.caps.gpsl0Dl` 只决定 preference；实际是否压缩由固件能力/缓存决定，下载结果可能是原始 GPZ 或 GPSL0 压缩字节。解码端起按数据 magic 自动识别（`GpzCodec.decodeTrack`）。
   - 响应长度不足/解析错：抛 `malformedFrame("DOWN_OPEN resp length N")`，清状态。
   - 收到响应后把 watchdog 重置为 **8 s 数据/EOF 看门狗**，日志 `"开始下载 <filename> (<ByteCountFormat...>)"`。
6. 随后设备以 `DOWN_DATA` 流式返回（`flags` 无 `MORE`；分片是独立 offset 帧，不是 RPC 同 seq 拼接）：
   - 仅接受 `seq==active.xferId`；否则忽略。
   - `op=3`：立即取消旧 watchdog 并重新 arm 8 s（即使后续解析失败或 ERR 也会先刷新）；若 `ERR`：`code=payload[0]??0`，清状态、取消 watchdog、抛 `rpcFailed(op=3,code)`（设备读错会发 `FIN|ERR`，ERR 优先于 FIN）。
   - `parseDownDataPayload` 要求 `payload.count>=4`：`[offset:u32 LE][raw_bytes...]`。长度不足则忽略该帧（但 watchdog 已刷新）。
   - **偏移严格校验**：若 `offset != expectedOffset` → 抛 `offsetMismatch(expected,got)`，清状态、取消 watchdog、异步 best-effort 发 `DOWN_ABORT`（ch=1,op=4,seq=xferId,flags=0,空 payload）；不等待 abort 响应。
   - 若 `data` 非空：追加到 chunks；`expectedOffset += data.count`；`bytesSinceCredit += data.count`；更新进度 `bytesDone=expectedOffset,total=totalSize,速度=expectedOffset/max(0.05,now-startedAt)`。
   - 若 `flags & FIN`：清状态/进度、取消 watchdog、拼接全部 chunks 返回 Data。**不检查 expectedOffset==totalSize**；可为 0 字节 EOF（设备对空文件或 offset>=size 会立即发 FIN+0 字节）。
   - 否则（非 FIN）若 `bytesSinceCredit >= 8192`：`grant=bytesSinceCredit`（是全部累计未补发量，不固定 8192），清零，立即发 `DOWN_CREDIT`：ch=1,op=2,seq=xferId,flags=0,payload `[add_bytes:u32 LE=grant]`。FIN 帧不触发补发。
   - 设备收到合法 credit 会 `credit = min(credit+addBytes, 64*1024)`；主机初始 credit 16384，设备按 credit 与 4 KiB 读窗口发；单帧数据最大 `min(237, maxPayload-7)`（244 GATT 时 237 B；低 MTU 时更小）。
7. Watchdog：初始 open 阶段为 **20 s**；open 成功后重新 arm **8 s**。如果超时发生在 `armWatchdog` 闭包（open 阶段，以及 open 后尚未收到任何 DATA 的 8 s 内）：清状态/进度、异步 best-effort 发 `DOWN_ABORT`、以 `timeout("文件下载流超时")` 结束 open/done 等待者。一旦收到过至少一个 DATA 帧，handler 用内联闭包刷新 watchdog：8 s 无新 DATA 时只清状态/进度、以 `timeout("下载中断")` 结束 done 等待者，**不再发 ABORT**（Android 建议统一补发 ABORT 清理设备状态）。
8. `abortDownload()`：若有活动下载，发 `DOWN_ABORT`（空 payload），清 active/progress、取消 watchdog、resume open/done 等待者 `aborted`、日志 `"已中止下载"`。设备若已 idle 也会回 `ABORT|RESP`；活动时清缓冲/关文件后回 `ABORT|RESP`。iOS handler 对 `op=4` 且 `RESP` 清状态并以 `aborted` 结束等待者。
9. 断开 reset：activeDownload=nil；取消 watchdog；open/done continuation 都以 `disconnected` 结束；进度清空。

**⚠ Swift 边缘缺陷**：`downloadFile` 在 open 返回后、设置 `doneCont` 前，用 `if dl.expectedOffset >= dl.totalSize && !dl.chunks.isEmpty && activeDownload !== dl` 尝试兜底“FIN 在 continuation 安装前已到”；若 **0 字节文件** FIN 立即到达，chunks 为空不满足该条件，而 handler 中 `doneCont` 尚 nil，FIN 已取消 watchdog → 没有等待者被唤醒，存在挂死风险。Android 必须用独立完成状态/CompletableDeferred 或 Channel，在 FIN 时无论零长度都完成，并允许 FIN 先于 open 协程恢复到达。

### 4.3 星历/EPO 上传：滑动信用 `CH_BULK_UP (2)`

来源：`BleManager.swift:216-232,1067-1336,1527-1586`；`BleMux.swift:130-136,870-920`；固件 `protocol.rs:343-694`、`agnss_lc76g.rs:186-459`。

操作码：`0x01 UP_START`、`0x02 UP_DATA`、`0x03 UP_CREDIT`、`0x04 UP_FINISH`、`0x05 UP_ABORT`。`seq=xfer_id`。同一时刻只允许一个 activeUpload，否则 `busy("已有上传任务在进行中")`。

#### 主机通用流程（`uploadEpo` / `uploadCasicAgnss` 共用）

1. 检查 connected、activeUpload nil。
2. 确定 `wireData`（见 EPO/CASIC 各自）；`xferId=allocXferId()`；建 ActiveUpload，进度/阶段进入 `uploadingBle`。
3. 发 `UP_START`：ch=2,op=1,seq=xferId,flags=0，payload **固定 26 B**：

```
off size type   含义
0   1    u8     profileCode（EPO 3d=1, 14d=0；CASIC=0）
1   1    u8     flags: bit0 HAS_UTC(0x01), bit1 HAS_POS(0x02), bit2 COMPRESSED(0x04)
2   4    u32 LE total_raw_bytes（未压缩原始字节数；EPOC 压缩时仍是解压后原始长度）
6   8    u64 LE ref_utc（Unix 秒；无则 0）
14  4    i32 LE ref_lat_e7 = round(lat*1e7)（仅 HAS_POS 时；否则0）
18  4    i32 LE ref_lon_e7 = round(lon*1e7)
22  4    i32 LE ref_alt_dm = round(alt_m*10)（无 alt 则 0）
```

   - iOS `encodeUpStartPayload` 总是写满 26 B；`flags` 的 HAS_UTC 仅当 `(refUtcSec ?? 0) > 0`；HAS_POS 当且仅当 `refLat != nil && refLon != nil`；COMPRESSED 按实际 wire 是否 EPOC 置位。固件 `parse_up_start` 最少6 B，可按 flags 读扩展；按 flags 解析。
   - 坐标转换：`Int32((refLat*1e7).rounded())`，默认 rounded = 四舍五入 away from zero；`alt_dm` 同理 ×10；`refUtcSec` 为 `UInt64(Date().timeIntervalSince1970)` 截断/取当前秒。参考位置有效时固件的 ref_pos 带精度 5000 m；之后可由有效定位更新；UTC anchor 用单调时钟推进。
4. 等 `UP_START` 响应（同 seq；op=1 且含 RESP）：payload ≥7 B：`[initial_credit:u32 LE][max_chunk_bytes:u16 LE][compressed:u8]`。iOS `up.credit = initial_credit`，**忽略 compressed 返回字节**。长度不足/解析错：清 active、抛 malformed。若含 ERR：清 active、抛 `rpcFailed(op=1,code)`（不唤醒 credits，因为未进入数据循环）。
   - `UP_START` 超时 **10 s**：清 active、抛 `timeout("UP_START")`；iOS 此路径不发送 abort。
- 固件实际响应参数：LC76G EPO 初始 credit=**8192**，`max_chunk = max(16, min(maxPayload-7, 232))`；L76K CASIC 初始 credit=**4096**，`max_chunk = max(16, min(maxPayload-7, MAX_AGNSS_MESSAGE_SIZE=568))`。两者 `maxPayload=clamp(att_mtu-3, 20, 244)`。
5. 主机计算 `maxChunk = max(16, min(response.max_chunk, maxPayload - 7))`。每个 `UP_DATA` 帧：ch=2,op=2,seq=xferId,flags=0，payload `[wire_offset:u32 LE][chunk bytes...]`（4 B offset + 数据）；单帧总长 3+4+chunk。offset 从 0 连续递增，不能有空隙。
6. 流控：`waitForCredit(needed)` 当 `up.credit < needed` 时等待，等待前后都检查 `up.error`；收到 `UP_CREDIT`：
   - 帧 `op=3`，同 seq（iOS 不要求 RESP，实际上设备正常 credit flags=0；错误帧仅 `FLAG_ERR` 无 RESP）。
   - 若含 `ERR`：`code=payload[0]??0`，设 `up.error=rpcFailed(op=3,code)`，唤醒所有 credit waiters 以该错误结束；**不立即清 activeUpload**，由发送协程 catch 后清理。
   - 否则 payload ≥8 B：`[acked_offset:u32 LE][add_credit:u32 LE]`；更新 `up.ackedOffset`、`up.credit += addCredit`，唤醒等待者。解析失败则忽略（不唤醒）。iOS **从不校验 ackedOffset**，只信 credit 累加；设备只校验 UP_DATA 的 offset 是否等于期望。
   - 每次成功 `rawWrite(dataFrame)` 后主机立即 `up.credit -= chunk.count`、`wireOffset += chunk.count`。GATT 写队列反压与 credit 是两套独立流控。
7. 进度：`startedAt` 在 start 前；每发送完成一帧若 `wireOffset>=total` 或距上次 UI 更新 ≥0.08 s 更新进度：`speed=wireOffset/max(0.05,now-startedAt)`、bytesDone=wireOffset、total。不按 ACK 计进度。
8. 数据发完发 `UP_FINISH`：ch=2,op=4,seq=xferId,flags=0,空 payload。等响应 op=4 且含 RESP（同 seq），超时 **15 s** → 清 active、抛 `timeout("UP_FINISH")`（此路径不发送 abort）。若含 ERR：清 active 并抛 `rpcFailed(op=4,code)`；成功：清 active，进度清空。iOS 不校验 finish 响应 payload 必须空。
9. 出错清理（catch）：仅当 `activeUpload === up` 时清空，并在 connected 时 best-effort 发 `UP_ABORT`（ch=2,op=5,seq=xferId,flags=0,空 payload）；清进度/阶段 idle；重新抛错。由于 START/FINISH 超时处理先清 active，这些超时不会发 abort。设备收到 ABORT：reset 上传状态（LC76G 请求中止解码/写临时文件；L76K abort staging），回 `UP_ABORT|RESP`（iOS 忽略该响应）。Android 建议所有失败路径都发 abort（幂等），设备也会接受未知/当前 seq 并回复。
10. **⚠ 最小 MTU 边界**：`maxPayload=20` 时 `maxPayload-7=13`，但主机/固件都强制 `maxChunk>=16`，产生 23 B 帧超过 20 B GATT 写上限。正常 MTU 247（maxPayload244）不会触发；Android 必须把 ATT_MTU 请求到至少 27（推荐 247），并在协商过低时升级/报错而不是硬发超长包。iOS 同样假设写栈可发。

#### 4.3.1 `uploadEpo(prepared)` 的 wire 数据

- `canEpoc = caps.epocV1`（bit2）。有则 `wireData = EpoCodec.compressToEpocV1(rawRecords: prepared.rawPayload)`，`compressed=true`，log `"EPOC v1 压缩完成: rawB → wireB (ratio%)"`；否则 `wireData=prepared.rawPayload`, `compressed=false`。`UP_START.total_raw_bytes = prepared.rawPayload.count`（**不是 wireData.count**）。
- `UP_START.profileCode = profile.profileCode`；`flags`: UTC 若 refUtc>0，HAS_POS 若 lat/lon 都非 nil，COMPRESSED 按上。`refAltM` 可 nil：若 lat/lon 存在但 alt nil，则 HAS_POS=true、alt_dm=0。
- 成功后 `activeUploadProgress=nil`、`agnssTransferPhase = writingFlash(sentRecords:0,totalRecords:prepared.recordCount)`，log `"EPO 星历传输完成 (N 条记录)，等待模块写入验证"`。此时只代表设备已收完并提交给固件，后续注入/校验由 `pollAgnssUntilSettled` 看 `AgnssInfo`。
- 固件对 LC76G `UP_START` 校验：电池低→内部错3→Mux `ERR_LOW_BATTERY(5)`；`expected_bytes > 368640` 或非72倍数 或 compressed 且 expected=0 → 内部2→`ERR_INVALID_ARG(1)`；正在注入→内部6→`ERR_BUSY(3)`；存储打开失败→`ERR_STORAGE(4)`。`UP_DATA`：空 chunk/offset 不等于累计期望 → 锁存错误并立刻回 `UP_CREDIT|ERR`（`ERR_INVALID_ARG` 或 `ERR_OFFSET_MISMATCH`），后续数据忽略，`UP_FINISH` 返回锁存错误。LC76G 未压缩时实际字节数不得超过 expected；压缩时上限 expected_raw+1024。UP_FINISH 解压/CRC/记录校验/临时文件提交失败 → `ERR_INVALID_ARG`（格式）或 `ERR_STORAGE`；成功后立刻回空 `UP_FINISH|RESP` 并置状态 injecting，之后后台写 Flash 并 `$PAIR470` 校验。

#### 4.3.2 `uploadCasicAgnss(packets: [Data])`（Board v1 / L76K）

`BleManager.swift:1206-1336`：

- 过滤空包；若全空抛 `CasicAgnssError.emptyPayload`。`totalWireBytes = 所有非空包.count 之和`（**在跳过超长包之前计算**）。`wireData` 不拼接，逐包发送。
- `UP_START`: `profileCode=0`，`total_raw_bytes=totalWireBytes`，`flags=0`（无 UTC/POS/压缩），`refUtc=0,refLat/Lon/Alt=nil`，其余字段0；`compressed=false`。
- 收到 start 后同样 `maxChunk = max(16,min(resp.max_chunk,maxPayload-7))`；**每个非空 CASIC 包必须完整放进一个 UP_DATA 包**：若 `pkt.count > maxChunk`，iOS 只 log warn `"跳过超长 CASIC 报文 (NB > maxChunkB)"` 并 continue，不切包、不扣 credit、不增 offset。随后的包 offset 用 `wireOffset`（已发送字节数）连续；credit 扣 `pkt.count`；`wireOffset` 累加；`sentPackets` 计数。
- `UP_DATA` payload offset 为累计发送字节，chunk 为该 CASIC 原始报文（含 `BA CE` 头/校验和尾）。每个包一帧。
- 结束后 `UP_FINISH` 超时15 s/错误处理同通用。成功进度清空、状态 `injectingCasic(sentRecords:0,totalRecords:sentPackets)`、log `"CASIC 星历传输完成 (N 条报文，M B)，正在注入 L76K"`；注意 totalWireBytes 可能大于 wireOffset（有跳包），但设备 L76K 的 finish 不校验总字节数，只提交 staged 队列。
- 固件 L76K `UP_START` 只看 `begin_agnss_upload` 是否忙；响应 initial_credit=4096、max_chunk=min(maxPayload-7,568) 下限16、compressed=0。`UP_DATA`：chunk 空或 `>568`、offset 不等于期望、队列满/失败 → 锁存 `ERR_INVALID_ARG` 并发 `UP_CREDIT|ERR`；成功累加 expected/unacked；当 `unacked>=2048` 或 `total>0 && expected>=total` 发 `UP_CREDIT(acked_offset, grant=unacked)`。`UP_FINISH`：非活动/错 seq → ERR_BUSY；有锁存错 → abort upload 并回该错；成功后 `finish_agnss_upload` 触发 S5 CASIC 注入并立刻回空 RESP。
- 上层设备 UI 实际流程（`DeviceHubView.swift:664-685`）：先 `locationHelper.requestOneShot(timeout:3.0)`（可 nil），再 `CasicAgnssCodec.fetchAndPrepare(location:)`，再 upload，再 `pollCasicAgnssUntilDone(totalPackets:packets.count,timeout:25)`；UI 文案有定位 `"（含参考位置）"`，无定位 `"（无定位，仅时间+星历）"`。注意无定位时 `AID_INI` 仍发，含默认上海坐标与 flags 无定位位，见 §6.7。

### 4.4 上传与下载状态/错误生命周期摘要

| 场景 | iOS 清理 | 通知对端 |
|---|---|---|
| RPC 超时/写失败/ERR | 移除 pending、取消 timeout | 不发取消 |
| 下载 open ERR/解析错 | active=nil、progress=nil、取消 watchdog、结束 open/done | 不需（设备已结束/拒绝） |
| 下载 offset 错 | 同上 | 发 DOWN_ABORT（不等待） |
| 下载 watchdog | 同上；错误分别为 `"文件下载流超时"`（20 s open / 首 DATA 前 8 s）或 `"下载中断"`（已收 DATA 后的 8 s） | 20 s open / 首 DATA 前 8 s 会发 ABORT；已收 DATA 后的刷新 watchdog 不发 |
| 下载手动 abort | 清状态、取消 watchdog、aborted | 发 DOWN_ABORT |
| 上传 credit ERR / DATA 写失败等（active 仍在） | active=nil、progress=nil、phase idle、取消超时 | 发 UP_ABORT |
| UP_START 超时 | active=nil | 不发（设备可能仍在等待，随后无关 seq 的 data 被忽略；设备状态超时或下次 start 重置；Android 建议补 abort） |
| UP_FINISH 超时 | active=nil | 不发（Android 建议补 abort） |
| 断开 | reset 所有 pending/传输/进度，错误=disconnected | 链路已断 |

---

## 5. 遥测需求调度与自动 A-GNSS 续期（BleManager 行为）

### 5.1 握手 `beginMuxHandshake`

`BleManager.swift:1590-1631`：

1. phase=handshaking；取消旧 handshakeTask；启动新 Task。
2. `hello()`（默认5 s）；失败走外层 catch：log `"握手失败: ..."` error，`disconnectInternal(..., userInitiated:false)`。
3. 成功 log `"Mux vN 就绪 · MTU=... · payload=...B · labels"`。
4. 尝试 `setTelemetry(sysinfoIntervalDs: wants ? 10 : 0, nmeaMask: wants ? 0x1F : 0, nmeaWakeS: 0)`，其中 `wants = isAppInForeground && isLiveTelemetryTabVisible`（两者初始 default true）。
   - 成功且 wants：log `"遥测已就绪 · SysInfo \(intervalDs/10)s · NMEA 0x%02X"`。
   - 成功且 !wants：`try? fetchSysInfo()`，log `"已连接（当前非监控页，周期遥测暂挂省电）"`。
   - 内层失败只 log warn `"开启默认遥测失败: ..."`，**不中断握手**。
5. 保存 MAC/名称（iOS UUID）、phase=connected(name)。
6. 若 caps.trackProfile：`try? getTrackProfile()`，成功 log `"当前导航模式: title"`。
7. 若 caps.lc76gEpo：`scheduleAgnssCheckAndAutoRenew()`（§5.3）。
8. 注意：第6/7步属于握手任务尾部，hello 成功前不宣布 connected（但网络数据从通知开启就持续接收）。

### 5.2 前后台遥测暂停/恢复 `updateTelemetryDemand`

`BleManager.swift:520-612`：

- 内部状态：`isAppInForeground=true`、`isLiveTelemetryTabVisible=true`；`markLiveTrailGap()` 在 appInForeground 从 true 变 false 且 liveTrail 非空时设置分段待断点。
- 参数 `appInForeground: Bool?`、`liveTabVisible: Bool?`、`force: Bool=false`。先更新对应内部标志。
- 特判：若 `appInForeground == true`、当前 phase 是 connected、但 activePeripheral.state != connected：log `"返回前台时检测到蓝牙连接已断开"` warn，`disconnectInternal("后台期间连接已断开", false)`；若 autoReconnect 则 `reconnectLastDevice()`；return。
- 非 connected 则 return。
- `wants = isAppInForeground && isLiveTelemetryTabVisible`；`desiredDs = wants ? 10 : 0`；`desiredMask = wants ? 0x1F : 0`；`nmeaWakeS=0`。
- 若 `!force` 且当前没有 `telemetrySyncTask`、且缓存 `telemetryStatus.sysinfoIntervalDs==desiredDs && nmeaMask==desiredMask`：直接返回（不发 RPC）。
- 否则：取消旧 `telemetrySyncTask`；`telemetrySyncGen +=1`；记录 `myGen`；**立即把 `telemetryStatus=nil`**（防止未确认的暂停被缓存误判）。启动新 Task：
  - 若正在进入后台（`appInForeground==false`），iOS 申请 background execution task 保证暂停 RPC 有机会完成；Android 用自身短时前台/生命周期策略等价处理。
  - `maxAttempts = wants ? 2 : 1`（恢复可重试1次，暂停不重试）。
  - 循环 attempt：检查未取消、gen 未变、仍 connected；发 `setTelemetry(desiredDs,desiredMask,0)`（默认5 s超时）；解析 status；若 gen 仍一致更新 `telemetryStatus`，wants==true log `"已恢复 1 Hz 遥测推送（SysInfo + NMEA）"`，否则 `"已暂停 1 Hz 遥测推送（后台/非监控页省电）"`；return。
  - 失败：若未取消/gen一致，且还有 attempt：sleep **600 ms** 后重试；最后一次失败 log warn `"切换遥测推送状态失败: ..."`。
  - defer：若 gen 未被新的同步替换则 `telemetrySyncTask=nil`；结束 iOS background task。
- Android 建议：用单一 coroutine Job + 单调 generation 或 Mutex 实现；生命周期 `ON_STOP` 触发暂停、`ON_START` + live tab visible 触发恢复；`force=true` 在回到前台时强制重发，避免后台冻结丢响应。

### 5.3 LC76G EPO 自动检查/续期

`BleManager.swift:852-954`、`793-842`：

- `handleForegroundResumeAgnssCheck()`：仅当 connected、caps 含 lc76gEpo、`!agnssAutoRenewing` 时调度 `scheduleAgnssCheckAndAutoRenew()`。Android 可在 Activity/Process 回前台回调调用。
- `scheduleAgnssCheckAndAutoRenew()`：取消上一个 `agnssAutoRenewTask`，启动 Task：
  1. `try? getAgnssInfo()`；失败直接 return。
  2. 若 `!autoRenewAgnss` return。
  3. 若 `lastAutoRenewAttemptAt` 存在且距现在 `<6 h` return（**尝试冷却6 h**，不是成功后；断开会清空该时间）。
  4. 必须 `info.protocolId==1 && info.needsAutoRenew()`，否则 return。
  5. 若 `sysInfo==nil`：sleep **1.5 s** 等第一包；醒后若取消或断开 return（不重新检查 sysInfo 是否已有）。
  6. 若 sysInfo 存在且 `batteryPercent <20`：log warn `"星历需续期，但设备电量较低 (N%)，已跳过自动推送"`；`agnssStatusNote="电量低于 20%，已暂停自动续期星历"`；return（**在设置 lastAutoRenewAttemptAt 之前**，所以下次触发可重试；但不要在本次循环内继续重试）。若 sysInfo 仍 nil 则继续，不阻断。
  7. `lastAutoRenewAttemptAt=now`；`agnssAutoRenewing=true`；note `"检测到星历即将过期或缺失，正在自动续期…"`；log info `"A-GNSS 自动续期触发：<info.headlineSummary()>"`；整个后续 defer 把 `agnssAutoRenewing=false`。
  8. `agnssTransferPhase=.preparing("检查在线星历更新…")`；`outcome = await EpoCacheManager.shared.refreshIfStale(forceCheck:true)`；`bundle = EpoCacheManager.shared.loadCached()`（先读本地旧缓存）。
     - `.downloaded(fresh)`：bundle=fresh；log ok `"自动续期：已拉取最新星历包 (N 条)"`
     - `.alreadyUpToDate(cur)`：bundle=cur
     - `.skippedCooldown(cur)`：若 cur 非 nil bundle=cur（但 forceCheck=true 且无并发时应不会走这里）
     - `.failed(msg)`：若 bundle非nil log info `"自动续期：离线/拉取失败 (msg)，使用本机缓存星历"`；若 nil 后续无缓存失败。
  9. 若 bundle nil：phase idle；note `"自动续期失败：无网络且本机无星历缓存"`；log warn `"自动续期跳过：无网络且本机无星历缓存"`；return。
  10. 检查取消/connected；从 `UserDefaults[agnssProfileKey] ?? "3d"` 解析 `EpoProfile`，未知回退 `.threeDay`。
  11. `sel = try EpoCodec.selectProfile(rawData: cache.data, manifest: cache.manifest, profile: profile)`（错误抛出到外层 catch）。
  12. `loc = await silentLocationHelper.requestSilentOneShot(timeout:2.0)`——仅当系统已授权定位才请求，不弹权限框；有 <300 s 缓存直接返回；超时/拒绝/失败返回 nil。再次检查取消/connected。
  13. 构造 `PreparedEpoUpload(profile, rawPayload:sel.payload, recordCount:sel.recordCount, setsBySystem:sel.setsBySystem, manifest:cache.manifest, refUtcSec:UInt64(Date().timeIntervalSince1970), refLat:loc?.lat, refLon:loc?.lon, refAltM:loc?.altitude)`；`try await uploadEpo(prepared)`。
  14. 成功后 note `"星历已推送，等待 LC76G 写入并校验…"`；`settled = await pollAgnssUntilSettled(timeoutSeconds:60.0)`。
      - settled.state==verifiedOk：note `"已自动续期 · <headlineSummary>"`；log ok `"A-GNSS 自动续期完成：<headlineSummary>"`。
      - settled.state==failed：note `"自动续期校验失败 (错误码 \(lastError))"`；log warn `"A-GNSS 自动续期失败 (err=\(lastError))"`。
      - 其它（nil/仍 injecting/uploading/idle/…）：note `"已自动推送星历，模块仍在后台写入"`（不报错）。
  15. 外层 catch：phase idle；note `"自动续期失败: <localizedDescription>"`；log warn 同；defer 复位 autoRenewing。
- `pollAgnssUntilSettled(timeoutSeconds=60.0)`：`defer { phase=.idle }`；deadline=now+timeout；循环 while now<deadline && connected && !cancelled：先 `sleep 800 ms`（首次也等）；再检查 connected/cancel；`try? getAgnssInfo()`：成功则 latest=info；若 state==injecting(2) 或 uploading(1) → phase=`writingFlash(sentRecords:Int(info.sentRecords), totalRecords:Int(info.totalRecords))`，继续；否则 **break**（idle/verifiedOk/failed 都会提前结束）。RPC 失败忽略继续。超时返回最后 latest（可能 nil 或仍 injecting）。实际耗时可能超过60 s，因为每个 `getAgnssInfo` 默认本身5 s超时且不会取消当前调用直到返回。
- `pollCasicAgnssUntilDone(totalPackets:timeoutSeconds=25.0)`：defer phase idle；start=now；deadline；sawInjecting=false；latest=nil；循环先 sleep **600 ms**，检查 connected/cancel；`try? getAgnssInfo()`：成功 latest=info；若 state injecting/uploading → sawInjecting=true；phase=`injectingCasic(sentRecords:Int(info.sentRecords), totalRecords:max(totalPackets, Int(info.totalRecords)))`；**否则若 sawInjecting 或已耗时 ≥3.0 s → return info**。超时返回 latest。L76K 注入结束清空队列回 idle，即“非 injecting/uploading”结束；未观察到 injecting 时至少等3 s 才允许以 idle 结束。
- `refreshEpoCacheIfNeeded(forceCheck=false)`（`BleManager.swift:759-771`）：调用 `EpoCacheManager.refreshIfStale(forceCheck:)`；`.downloaded(bundle)` log ok `"离线星历已自动更新 (N 条记录)"`；`.alreadyUpToDate/.skippedCooldown` 静默；`.failed(msg)` log warn `"自动检查在线星历失败: msg"`。

### 5.4 传输进度与阶段枚举（UI 状态）

`BleManager.swift:30-52,118-120,844-850`：

- `TransferProgress { label: String, bytesDone: Int, bytesTotal: Int, bytesPerSec: Double }`；`fraction = bytesTotal>0 ? min(1.0, Double(bytesDone)/Double(bytesTotal)) : 0`。
- `AgnssTransferPhase`（Equatable）：`.idle`；`.preparing(String)`；`.uploadingBle(bytesDone:Int, bytesTotal:Int, bytesPerSec:Double)`；`.writingFlash(sentRecords:Int, totalRecords:Int)`；`.injectingCasic(sentRecords:Int, totalRecords:Int)`。`isActive = (phase != .idle)`。`setAgnssPreparing(note)` 设为 `.preparing(note)`；`clearAgnssTransferPhase()` 设为 `.idle`。
- 阶段切换点：EPO/上传开始 `.uploadingBle`；EPO `UP_FINISH` 成功后 `.writingFlash(0, recordCount)`；CASIC `UP_FINISH` 成功后 `.injectingCasic(0, sentPackets)`；轮询期间用 `AgnssInfo.sentRecords/totalRecords` 更新 `writingFlash`/`injectingCasic`；轮询函数 `defer .idle`；上传/轮询/自动续期异常也会 `.idle`（手动 UI 的 catch 还会调用 clear）。手动 `DeviceHubView` 在推送前调 `setAgnssPreparing`；Android ViewModel 应同样以单一 phase 状态暴露进度。
- `AgnssInfo.ValidityStatus` 关联值：`.injecting`；`.failed`；`.empty`；`.expired`；`.partialExpired(maxRemaining: TimeInterval)`；`.expiringSoon(minRemaining,maxRemaining)`；`.valid(minRemaining,maxRemaining)`；`.verifiedNoTimestamp`。对应 UI 文案见 §3.8。
- `BleLogEntry.Level`：`info / ok / warn / error`；`BleLogEntry` 有 `id:UUID,time:Date,level,message`，仅内存日志（最多250）。

---

## 6. A-GNSS / EPO 数据、缓存、压缩与 CASIC

来源：`ios/Traceveil/Core/EpoCodec.swift` 全部；固件 `gnss/epo_codec.rs`、`epo_frame.rs`、`gnss/agnss_lc76g.rs`、`gnss/agnss_core.rs`；`ProtocolTests.swift:234-263`。

### 6.1 模型与常量

`EpoProfile`（`EpoCodec.swift:6-14`）：

| rawValue | case | profileCode | title | subtitle |
|---|---|---:|---|---|
| `"3d"` | threeDay | **1** | `3 天精简 (快速)` | `体积小，蓝牙推送约 5-10 秒` |
| `"14d"` | fourteenDay | **0** | `长周期 (~9天)` | `四星座共享芯片空间：GPS/GLO 约 9 天 · GAL 7 天 · BDS 3 天` |

- `EpoManifestSource`: `name: String`, `url: String?`, `etag: String?`, `offset: Int`, `bytes: Int`, `records: Int`, `sha256: String?`（Codable 字段名已是这些 camelCase；JSON 必须匹配，缺非可选字段解码失败）。
- `EpoManifest`: `generatedAt: String`, `bytes: Int`, `records: Int`, `files: Int`, `validUntil: String?`, `sources: [EpoManifestSource]`。`generatedAtDate` 先按 ISO8601 `withInternetDateTime + withFractionalSeconds` 解析，失败再按 `withInternetDateTime`，仍失败 nil。
- `CachedEpoBundle { data: Data, manifest: EpoManifest, fetchedAt: Date }`；`PreparedEpoUpload { profile, rawPayload, recordCount, setsBySystem: [String:Int], manifest, refUtcSec: UInt64, refLat: Double?, refLon: Double?, refAltM: Double? }`。
- `EpoError` 文案：`invalidLength(n)` `"EPO 数据长度无效 (n B)"`；`checksumMismatch(off)` `"EPO 记录校验失败 (offset off)"`；`unknownSvid(s)` `"未知 EPO SVID: s"`；`emptySelection` `"没有筛选出有效的 EPO 星历记录"`；`networkError(m)` `"星历下载失败: m"`；`noCachedBundle` `"本机尚无离线星历缓存，请先在有网时更新"`（后者枚举定义存在但核心代码实际用 outcome 文案）。
- 常量：`recordBytes=72`；`epocMagic="EPC1"` bytes `45 50 43 31`；`epocVersion=1`；`epocMaxBlockRecords=64`；`epocBufBytes=4608`；`blockFlagLz4=0x01`；默认 URL `https://agnss.mgt.moe/api/epo`、`https://agnss.mgt.moe/api/epo/manifest`。
- CRC32 表生成：i=0..255，8 次 `c = (c&1)!=0 ? 0xEDB88320 ^ (c>>1) : c>>1`。`crc32Update(crc,data)` 进入先 `c=crc^0xFFFFFFFF`，每字节 `c=table[(c^byte)&0xFF] ^ (c>>8)`，返回 `c^0xFFFFFFFF`。可用 Java `java.util.zip.CRC32` 等价；注意固件 epo_codec `crc32_update` 也是同一 IEEE 风格可串联函数。

### 6.2 EPO 原始记录与 SVID 分类

- 缓存 `.bin` 是 N 条 **72 字节**原始 EPO 记录的串联，非头部/容器；`len %72 ==0` 且非空。
- 每条记录 18 个 u32 LE word（W0..W17）：
  - W0：`(svid & 0xFF) << 24 | (gps_hour & 0x00FFFFFF)`；SVID 是 W0 最高字节，gps_hour 是低24位（源注释/固件 `epo_frame.rs:116-145`）。
  - W1..W16：64 字节星历体。
  - W17（offset+68）校验 = `W0 ^ W1 ^ ... ^ W16`，u32 LE。
- `constellationOf(svid)`（`EpoCodec.swift:113-120`）：
  - `0,254,255` → nil（不属导航星座：0 未分配/电离层头类；254/255 为 Galileo/BDS mask 头，固件合成用）；
  - `1...32` → `"G"`（GPS，slot=svid-1，0..31）
  - `65...88` → `"R"`（GLONASS，slot=svid-65，0..23）
  - `101...136` → `"E"`（Galileo，slot=svid-101，0..35）
  - `190...253` → `"C"`（BDS，slot=svid-190，0..63）
  - 其它 → 抛 `unknownSvid`。
- `sysId(for:)`: G→0, R→1, E→2, 其它(C)→3。`slotOf(sysId,svid)` 严格区间；不合法抛 unknownSvid。
- 注意 `validateRecord` 仅校验 XOR 与读 SVID/hour/constellation，不验证电文物理内容。

### 6.3 选择上传档位 `selectProfile`

`EpoCodec.swift:155-226`：

1. `rawData` 非空且 count%72==0，否则 `invalidLength(count)`。
2. `.fourteenDay`：`collectValidSlices(start=0,len=rawData.count,hourLimit=nil)` 全量有效记录。
3. `.threeDay`：
   - 在 `manifest.sources` 中按 `name` 精确查找第一个 `"EPO_GR_3_1.DAT"`、`"EPO_GAL_7.DAT"`、`"EPO_BDS_3.DAT"`。
   - **仅当三个都存在时**按以下顺序选取：
     a. GR 源：`collectValidSlices(start=gr31.offset, len=gr31.bytes, hourLimit=nil)`；
     b. GAL 源：同偏移，`hourLimit=12`；
     c. BDS 源：同偏移，`hourLimit=nil`。
   - 否则回退：从整个 rawData `start=0,len=all,hourLimit=12` 一次收集（每个星座各自最多12个不同 hour）。
4. `collectValidSlices`：`end=min(raw.count,startOffset+byteLength)`；`off=startOffset`；while `off+72<=end`：`validateRecord(raw,off)`（校验失败**立即抛出**，不跳过不续扫）；若 constellation nil → `off+=72` continue；若 hourLimit 非 nil：取 `seenHours[sys]`（按星座代码独立）；若该 hour 未见过且已有不同 hour 数 `>=limit` → 跳过此记录（仍然已经过校验）；否则加入 set 并保留。按偏移顺序 append 原始 72 B slice；`off+=72`。
   - `hourLimit` 统计的是**不同 gps_hour 值**，不是记录条数；同一 hour 下的多颗星全部保留；出现顺序保留。
5. 若 selected 为空 → `emptySelection`。拼接所选原始记录为 `payload`；遍历 payload 的 W0 再统计 `setsBySystem`（G/R/E/C → distinct hour 数）。返回 `(payload, recordCount=selected.count, setsBySystem)`。原始记录不重算校验和/不改字段。
- 注意 `.threeDay` 三 manifest 源分支对 GR/BDS 不限制 hour，假定对应源文件本身已是3天批准集；GAL 用12 distinct hours 限制。手动 UI（`DeviceHubView.swift:621-661`）每次点“推送”都重新 `selectProfile`；`locationHelper.requestOneShot(timeout:3.0)`（可能请求权限；有 <300 s 缓存直接用）。自动续期用 §5.3。

### 6.4 EPO 离线缓存下载器 `EpoCacheManager`

`EpoCodec.swift:485-637`：

- 共享单例，状态锁保护 `isRefreshing`、`lastCheckAttemptAt`（仅内存，重启清零）。
- 目录 `Application Support/EpoCache/`（Android 用应用私有持久目录，如 `filesDir/EpoCache`，不要放 cacheDir 以免被系统清掉）：`epo_bundle.bin`（原始 EPO 数据）、`epo_manifest.json`（服务器 manifest 原始 JSON 字节）、`epo_meta.json`（`Meta{fetchedAt: Date}`，Swift 默认 JSONEncoder Date 为 2001-01-01 参考秒 Double；Android 自定格式只需读写语义一致，若导入 iOS 文件需注意）。
- `loadCached()`：读 data 与 manifest 且 JSON 解码成功才返回；`fetchedAt` 取 meta 的 Date，解码失败则用 `manifest.generatedAtDate ?? .distantPast`。不校验 `data.count %72`、记录条数、sha256。
- `fetchRemoteManifest()`：GET `.../api/epo/manifest`，不缓存（`URLRequest.cachePolicy=.reloadIgnoringLocalCacheData` + 请求头 `Cache-Control: no-cache`），超时 **10 s**。非 HTTP 2xx（若 HTTPURLResponse）→ `networkError("manifest HTTP <code>")`。JSONDecoder 解码 `EpoManifest`，失败抛出解码错误。
- `downloadAndStore(manifestData,manifest)`：GET `.../api/epo` 同上 no-cache，超时 **25 s**；非2xx → `networkError("epo HTTP <code>")`；`eData` 空或 `%72 !=0` → `invalidLength`。若 `manifest.bytes>0 && manifest.bytes != eData.count`：重新拉一次 manifest（10 s）；若 `manifest2.bytes !=0 && manifest2.bytes != eData.count` → invalidLength；否则用**第二次的原始 manifestData 与 manifest2** 持久化。否则用第一次原始 manifestData 持久化。**不校验 manifest.sha256、records、files、validUntil**，只比 byte 长度。
- `persistCache`：依次原子写 `epo_bundle.bin`、`epo_manifest.json`（原始 mData）、`epo_meta.json`（now）；构造 bundle 返回；主线程发通知 `Notification.Name("traceveil.epoCacheDidUpdate")`。
- `refreshIfStale(checkCooldownSeconds=900, forceCheck=false)` 返回 `RefreshOutcome` 枚举：`downloaded(bundle)` / `alreadyUpToDate(bundle)` / `skippedCooldown(CachedEpoBundle?)` / `failed(String)`：
  1. `existing=loadCached()`。
  2. 持锁判定：若 `isRefreshing` → 不获锁；否则若 `!forceCheck && existing != nil && lastCheckAttemptAt != nil && now-last < checkCooldownSeconds` → 不获锁；否则 `isRefreshing=true` 获锁。没获锁都返回 `.skippedCooldown(existing)`（不区分cooldown与并发忙）。
  3. `defer isRefreshing=false`。
  4. `try fetchRemoteManifest()`；成功后立即 `lastCheckAttemptAt=now`。
  5. 若 existing 非nil 且 `existing.manifest.generatedAt == remote.generatedAt` 且 `existing.data.count == remote.bytes` 且 `remote.bytes>0`：不下载数据；写 meta `fetchedAt=now`（失败忽略）；返回 `.alreadyUpToDate(existing data + existing manifest + 新 fetchedAt)`；发通知。注意保留旧 manifest 而不是 remote。
  6. 否则 downloadAndStore→`.downloaded`。任何错误 catch 返回 `.failed(error.localizedDescription)`；若 manifest 成功已更新 lastCheckAttemptAt，后续 bundle 下载失败在 15 min 内普通 refresh 会直接 skippedCooldown（forceCheck 可绕过）；manifest 失败不更新时间。
- `fetchAndCache()`：手动强制刷新；**不检查/不设置 isRefreshing、不受 cooldown 限制**；fetch manifest→download/store→更新 lastCheckAttemptAt=now→返回 bundle。若与 refresh 并发没有锁保护（iOS 现状），Android 建议统一 Mutex。
- `PhoneLocationHelper`（`EpoCodec.swift:639-714`）：`desiredAccuracy=kCLLocationAccuracyHundredMeters`（约百米）；`requestOneShot(timeout=4.0)`：若已有位置且 `abs(timestamp-now)<300s` 直接返回；未决定权限则请求 WhenInUse（会弹框）；已授权则 requestLocation；拒绝则 nil；超时返回 nil。`requestSilentOneShot(timeout=2.0)`：同样 <300s 缓存直接返回；**只有已经 authorizedWhenInUse/Always 才 requestLocation，不触发权限弹窗**；否则 nil；超时 nil。Android 对应 FusedLocationProvider/LocationManager：手动 UI 可申请权限并 `getCurrentLocation`，自动续期只在已有权限时静默取最近位置；<300 s 缓存可用；超时返回 nil。位置仅用于 UP_START 的 ref pos。

### 6.5 EPOC v1 压缩（主机编码器）

`EpoCodec.swift:228-480`；固件解码器 `epo_codec.rs:1-535`。Android 只需实现**编码器**上传；若写单测可加解码器校验。

#### 6.5.1 流布局

```
Stream Header (12 B):
  "EPC1" | version u8=1 | flags u8=0 | max_block_records u16 LE | expected_raw_bytes u32 LE
Block[0..k]:
  header (6 B):
    constellation_id u8 (0=GPS,1=GLO,2=GAL,3=BDS)
    block_flags u8     (0x01 LZ4；0x02 RESET_PREV 固件解码器支持，但 iOS 编码器不产出)
    plain_len u16 LE   (解压后 plain 字节数；1..4608)
    comp_len u16 LE    (1..4608；未压缩时必须 == plain_len)
  payload (comp_len B): 原始 plain 或标准 raw LZ4 block
Trailer: CRC32 u32 LE  (初值0、IEEE，覆盖按输出顺序重建的全部原始72B记录)
```

- `expected_raw_bytes = rawRecords.count`（不是条数）；固件拒绝 0、超过 `368640`、非72倍数；`max_block_records` 必须1..64。
- 固件块校验：`constellation_id` 0..3；flags 只允许0x01|0x02；plain_len/comp_len >0且≤4608；非LZ4时 comp_len==plain_len。解压后 `num_sets=plain[0]>0`；每个 set：`gps_hour u32 LE`（高字节必须0，即 ≤0xFFFFFF），`rec_count u8>0`，紧跟 `rec_count` 个 SVID；所有 rec_count 总和≤max_block_records；随后必须正好 `cursor + total_recs*64 == plain_len`；每个 SVID 必须在当前星座合法 slot。
- 预测器：固件 decoder 在 `constellation_id` 变化或 blocks flags 含 RESET_PREV 时清零该星座的所有 `prevValid/prevBody`；同一星座后续 block 保留前值。iOS 编码器按系统分组（每系统处理完再下一个），所以天然只在系统切换时重置。`body` 为原记录 bytes4..67（64B）；对每颗星（slot 唯一0..63）：若该 slot 有 prev → `delta=body XOR prevBody`，否则 `delta=body`；更新 `prevBody=body,prevValid=true`；CRC32 在此更新（用原始72 B）。同一颗星在同一 block 只应出现一次（编码器按输入分组，假定源数据每系统每 hour 内一颗星一次；固件 slot 复写会更新prev）。
- **位面转置**：plain 中 headers 后面的 delta 区（长度 `M*64`，M=blockRecs）按字节 lane 转置：`plain[delta_start + b*M + r] = delta[r][b]`（b=0..63，r=0..M-1）。解码反过来：记录 r 的 body byte b 来自 `plain[delta_start + b*M + r]`。
- 重建原始记录：`w0 = (svid<<24)|(gps_hour & 0xFFFFFF)` LE 4B；body 64B；校验字 `w0 XOR body的16个u32` 放 offset68 LE。

#### 6.5.2 编码器分组与打包循环

`EpoCodec.swift:341-480`：

1. 入参非空且 len%72==0，否则 `invalidLength`。默认 `maxBlockRecords=64`。
2. 顺序扫原始记录：每条先 `validateRecord`；若 `constellationOf(svid)==nil`（SVID 0/254/255）→ **抛 `unknownSvid`**（与 selectProfile 的跳过不同！所以上传前若筛选残留这些头记录会压缩失败）。`raw72` 原始；`body=bytes[4..68)`；`sid=sysId(sysCode)`。
3. 按 `sid` 分桶（bySys[4]），桶内按输入顺序把**连续相同 hour** 的记录聚成 `SetGroup(hour,items[])`；如果同小时但中间夹了别的小时（再次出现）会新建另一个 group。保留组内原顺序。
4. 写流头12 B（见上）。
5. `crc=0`。对 `sid=0..3`：若桶空 continue；`prevValid[64]=false`、`prevBody[64][64]=0`（每系统独立）。
6. 组包：`sets` 是桶的可变副本；`sIdx=0`；外层每轮构造一个新 block：
   - `blockSets=[]`, `blockRecs=0`, `headerBytes=1`。
   - while `sIdx<sets.count && blockSets.count<255`：
     * `candidate=sets[sIdx]`, `candRecs=itemcount`
     * 若 `candRecs>maxBlockRecords`：若当前 block 非空则 `break`（先发已有）；否则取前 `maxBlockRecords` 条 `blockSets=[prefix]`，若还有剩把 `sets[sIdx]` 改成剩余 items（同 hour），否则 `sIdx++`；设 `blockRecs=take`、`headerBytes=1+5+take`、**break** 发这个 block。
     * 否则 `nextRecs=blockRecs+candRecs`、`nextHeaderBytes=headerBytes+5+candRecs`、`nextPlainBytes=nextHeaderBytes+nextRecs*64`。若当前 block 非空且（`nextRecs>maxBlockRecords` 或 `nextPlainBytes>4608`）→ break。否则加入 candidate，更新 blockRecs/headerBytes，`sIdx++`。
   - **plain** 长度 `headerBytes+blockRecs*64`，全0初始化；`plain[0]=blockSets.count`；`cursor=1`；`deltas=[]`。
   - 对每个 group：写 `hour` 4字节LE（低24位有效）于 cursor..cursor+4，`rec_count` 1字节于 cursor+4，cursor+=5；对每个 item：plain[cursor++]=svid；算 slot；算 delta64B（上节）；prevBody[slot]=body、prevValid=true；`deltas.append(delta)`；`crc=crc32Update(crc,item.raw72)`。
   - 转置写 delta 区：`base=cursor`；for b in 0..63 { for r in 0..blockRecs-1 { plain[base + b*blockRecs + r]=deltas[r][b] } }`。
   - `lz4=lz4CompressBlock(plain)`；若 `lz4.count < plain.count` 用 lz4、flags=0x01；否则用 plain、flags=0。写块头：`sid:u8, flags:u8, plain.count:u16 LE, payload.count:u16 LE`，再写 payload。
7. 所有系统块发完后追加 `crc:u32 LE`。输出即完整 wireData。

#### 6.5.3 内置 raw LZ4 block 压缩器（精确算法）

`EpoCodec.swift:230-339`（与 `frontend/src/modules/agnss/EpoCodec.ts` 镜像）：

- Token 字节：高4位 literal 长度、低4位 match 长度−4；若字段值为15，随后写扩展字节序列：重复 `255` 直到余数 `<255`，再写余数（`emitLen(len)`：while rem>=255 输出255、rem-=255；输出 rem）。
- 若输入 `n<=12`：只输出一个 token `(n<<4)`（n≤12 不需扩展）再原样输出所有字节；结束。
- 否则初始化 hash 表：`hashBits=13`、`hashSize=8192`、`head[8192]=-1`、`prev[n]=-1`。`hash4(idx)`：取 src[idx..idx+4] 组成 u32 LE，`v = v * 2654435761 (mod 2^32)`，返回 `(v >> (32-13)) & 8191`（即 `Int((v &* 2_654_435_761) >> 19) & 8191`）。
- 变量 `anchor=0, i=0, mfLimit=n-12, matchLimit=n-5`。while `i<=mfLimit`：
  1. `h=hash4(i)`；`cand=head[h]`；`prev[i]=cand`；`head[h]=i`。
  2. `bestPos=-1,bestLen=3,steps=0`。while `cand>=0 && steps<16`：
     - `dist=i-cand`；若 `dist<=0 || dist>65535` break；
     - 若 src[cand..cand+4]==src[i..i+4]：`ml=4`；while `i+ml<matchLimit && src[cand+ml]==src[i+ml]` ml++；若 `ml>bestLen` 更新 bestPos=cand,bestLen=ml。
     - `cand=prev[cand]`；steps++。（注意链初始化与插入顺序：prev[i] 先存旧head，head=i；最多回溯16个候选）
  3. 若 `bestPos>=0`：
     - `litLen=i-anchor`；`mCode=bestLen-4`；输出首字节 `(min(litLen,15)<<4) | min(mCode,15)`；
     - 若 litLen>=15 输出 `litLen-15` 的扩展字节；输出 src[anchor..i] literals；
     - offset `off=i-bestPos`，输出 `off` 低字节、高字节（u16 LE）；
     - 若 mCode>=15 输出 `mCode-15` 的扩展字节；
     - `endMatch=i+bestLen`；对 `k in (i+1)..<min(endMatch,mfLimit+1)` 做 `insertAt(k)`（`prev[k]=head[hash4(k)]; head[h]=k`）；`i=endMatch; anchor=i`。
  4. 否则 `i+=1`。
- 最后写尾部 literals：`tailLit=n-anchor`；输出 `min(tailLit,15)<<4`；若 tailLit>=15 输出扩展字节 `tailLit-15`；若 anchor<n 输出 src[anchor..n]。**没有 match offset/扩展**（LZ4 最后序列仅 literals）。
- 稳定性：该压缩器是标准 raw LZ4 block（无 frame magic/长度/校验），设备用 `lz4_decompress_block` 解码；不要求 Android 压缩字节与 Swift 完全相同（只要合法且更小时使用 LZ4），但若需要与 iOS/TS golden bytes 对拍则必须逐字节复刻以上 hash 链/匹配截止条件。Android 可手写此约100行，或使用提供 raw block 的 LZ4 库（不要带 frame header）。

### 6.6 设备端 EPO 注入时序（供端到端测试，不在手机实现）

- 固件 LC76G 上传分三段：BLE 接收并流式解压/落 staging（`agnss_lc76g.rs:186-459`）→ 提交后后台 GNSS 任务把原始 72B 记录写入 `/EPO` staging，并按星座经 UART 发 MTK binary 帧 `04 24 | msgID:u16 LE | len:u16 LE | payload | XOR(u8 over msgID..payload) | AA 44`；消息 `1200 START` payload `'G'/'R'/'E'/'C'`、`1201 DATA`（最多6条记录/帧，实测1条/帧配置）、`1202 END`，等待 `1000 BINARY_ACK`（数据级 ACK 超时 500ms、控制级1000ms；完整流超时180s；`epo_frame.rs:10-41,148-192`）。期间用 `$PAIR472` 擦除、`$PAIR590` UTC、`$PAIR600` 参考位置；结束后 `$PAIR470` 查四星座 verified sets/有效期，更新 `AgnssInfo` 为 verifiedOk/failed。手机只需要 UPLOAD 与轮询，不直接发这些 UART 帧。
- L76K CASIC 路径：手机 POST/GET 星历包上传到设备 RAM 队列，设备进入 S5 后逐条把完整 CASIC 二进制报文（`BA CE...`）送 GPS UART，等 ACK 或每报文150ms超时推进，最多70条；完成后清空队列回 idle（`firmware/src/gnss/agnss_core.rs`、`state_spec.md` S5）。`pollCasicAgnssUntilDone` 监控 `AgnssInfo.state` 离开 injecting/uploading。

### 6.7 L76K CASIC A-GNSS 编解码与拉取

`EpoCodec.swift:716-876`；测试 `ProtocolTests.swift:234-263`。

- 常量：endpoint `https://agnss.mgt.moe/api/cached`，GET，no-cache，超时 **20 s**，请求头 `User-Agent: Traceveil-iOS/1.0`；`maxPackets=70`；`maxPacketBytes=568`；`minPacketBytes=10`。
- 错误：`httpError(code)` → `"CASIC 星历服务器返回 HTTP code"`；`emptyPayload` → `"未获取到 CASIC 星历数据"`；`noValidPackets` → `"星历数据包校验失败，未解析到有效 CASIC 报文"`。

**包格式**：

```
[0]=0xBA [1]=0xCE [2..3]=payloadLen u16 LE [4]=classId [5]=msgId [6..6+len)=payload [6+len..+4)=checksum u32 LE
总长 = 6 + payloadLen + 4 = 10 + payloadLen
```

**校验和** `calculateChecksum(classId,msgId,length,payload)`：u32 模加（wrapping）：
`chk = (msgId<<24) + (classId<<16) + length + Σ_{i=0..floor(payload.count/4)-1} readU32LE(payload[4i..])`。**末尾 1..3 个不足整字的 payload 字节被忽略**（AID payload 56、EPO 样例72均整除4）。`buildPacket` 将 len cast u16，输出头+payload+chk LE。

**`createAidIniPacket(latitude?, longitude?, altitude?, now=Date())`**：class `0x0B`, msgId `0x01`, payload 56 B，总66：

```
lat/lon/alt 若 nil 分别默认 31.2304 / 121.4737 / 10.0（即使无位置也用这些默认值）
hasPos = (latitude != nil && longitude != nil)
casicEpochSec = 1_136_073_600 (2006-01-01T00:00:00Z)
totalSec = max(0, now.timeIntervalSince1970 - casicEpochSec)
secPerWeek = 604_800
gpsWeek = UInt16(min(65535, floor(totalSec / secPerWeek)))   -- 注意：未做闰秒/GPS周+偏移，仅此计算
timeOfWeek = totalSec mod 604800                              -- Double（非取整）
freqBias: f32 = 0.0
posAcc: f32 = hasPos ? 50.0 : 10_000.0
timeAcc: f32 = 1.0
freqAcc: f32 = 1.0
reserved: u32 = 0
timerSource: u8 = 1
flags: u8 = 0b0110_0010 (0x62) | (hasPos ? 0x01 : 0)   // 0x62 或 0x63
payload 布局（小端位模式）：
  lat f64 LE (8) | lon f64 LE (8) | alt f64 LE (8) | timeOfWeek f64 LE (8)
  | freqBias f32 LE (4) | posAcc f32 LE (4) | timeAcc f32 LE (4) | freqAcc f32 LE (4)
  | reserved u32 LE (4) | gpsWeek u16 LE (2) | timerSource u8 | flags u8
总 56 B。注意 alt 可以是 nil 而 lat/lon 存在：hasPos=true，但 alt 使用默认10.0。
```

**`parsePackets(data)`**：`bytes=[UInt8]`；`offset=0`；while `offset+10 <= count`：
  - 若 bytes[offset]!=0xBA 或 bytes[offset+1]!=0xCE：`offset+=1; continue`。
  - `payloadLen=u16 LE @offset+2`；`totalLen=6+payloadLen+4`；若 `offset+totalLen>count`：**直接 break**（不再扫描后面是否还有别的有效包；截断尾会终止解析）。
  - class@+4,msg@+5,payload@+6 len; stored checksum u32 LE @+6+len；算 actual；若 `actual==stored && totalLen<=568`：append 原始切片，`offset+=totalLen`；否则 `offset+=2`（错校验或超长时从 BA CE 后两字节续扫，可能找到内部同步）。
- 注意 `maxPacketBytes` 只校验上界 568，不是固件队列 max_message 的唯一限制；CASIC 服务器噪声流解析见测试：前置 `00 FF` 被跳过，坏校验包被跳过，好包保留。

**`fetchAndPrepare(location: CLLocation?)`**：
  1. 请求 endpoint（no-cache，超时20，UA `"Traceveil-iOS/1.0"`）；HTTP 非2xx抛 httpError；rawData 空抛 emptyPayload。
  2. `parsed=parsePackets(rawData)`；空抛 noValidPackets。
  3. `aidIni=createAidIniPacket(latitude:loc?.lat, longitude:loc?.lon, altitude:loc?.alt)`（now当前时间；loc nil 则默认上海与 flags 无定位；lat/lon nil 但 alt 有值时 hasPos false 且 lat/lon仍默认）。
  4. 返回 `[aidIni] + parsed.prefix(69)` → 最多 **70** 个包；AID_INI 总是第一，后面最多69个服务器有效包，多余截断。
- 测试：`createAidIniPacket(lat:31.2304,lon:121.4737,alt:15.0,now:1_760_000_000)` 长度66，`[0]=BA [1]=CE len@2=56 [4]=0B [5]=01`，payload flags 位于包 offset `6+55=61` 应 `0x63`。用 payload 72×0x5A build class08 id07；翻最后字节成坏包；stream `[00,FF]+aidIni+bad+good` → parse 返回2个（aidIni, good）。Android `UA` 是否改 `Traceveil-Android/...` 看产品/服务器是否校验；若严格对等可保持 `Traceveil-iOS/1.0` 或与服务确认。

---

## 7. 轨迹格式：GPZ V1/V2、GPSL0、FFI

来源：`ios/Traceveil/Core/GpzCodec.swift` 全部；`RustEtlBridge.swift:415-531`；`gpsl0/traceveil-etl/src/track.rs:1-338`；`gpsl0/gpsl0-ffi/src/lib.rs:1-287`；`gpsl0/gpsl0-core/src/container.rs:16`、`lib.rs:220-270`；`docs/{delta_compress_gpx.md,gpsl0_format.md,gpsl0_v3_format.md}`；测试 `ProtocolTests.swift:51-69`。

### 7.1 Swift 数据模型与入口

`GpzCodec.swift:6-54`：

```kotlin
data class GpsPoint(val timestamp: UInt, val lat1e7: Int, val lon1e7: Int, val alt1e1: Int) // timestamp 实际 UInt32
// latitude = lat1e7 / 1e7; longitude = lon1e7 / 1e7; altitudeM = alt1e1 / 10.0
data class TrackStats(val pointCount: Int, val distanceMeters: Double, val durationSeconds: UInt32,
                      val elevationGainMeters: Double, val startTimestamp: UInt32?, val endTimestamp: UInt32?)
```

- 错误 `TrackCodecError.emptyInput` `"轨迹文件为空"`；`gpsl0DecodeFailed(msg)` `"GPSL0 解码失败: msg"`。
- `isGpsl0(data)`: `data.count >= 5 && data[0..5] == ASCII "GPSL0"`（0x47 0x50 0x53 0x4C 0x30）。真正 GPSL0 文件 magic 是8字节 `"GPSL0\0\0\0"`；前5字节足够判定。
- `decodeTrack(data)`：空 → 抛 `emptyInput`；是 GPSL0 → `decodeGpsl0`（FFI，错误抛出）；否则 `decodeGpz(data)`。**`decodeGpz` 的 Swift 包装是 `(try? RustEtlBridge.decodeGpz(data)) ?? []`**：不抛错，任何 FFI/解码错误都变空数组；而 Rust `decode_gpz` 本身在坏/截断块时返回已解出的前缀，不是错误。因此坏 GPZ 的 UI 结果可能是 `[]` 或部分轨迹；Android 若做严格错误提示会偏离 iOS，建议至少保留部分成功语义并在日志区分。
- `computeStats(points)`：空 → 全0/start/end nil。非空先调用 Rust `tv_compute_summary_json`→`RustTrackSummary`，映射 `pointCount`, `distanceM`, `durationSeconds=UInt32(max(0,summary.durationS))`, `elevationGainMeters=elevGainM`, `startTimestamp=UInt32(max(0,summary.startTime))`, `endTimestamp=UInt32(max(0,summary.endTime))`。Rust 失败时兜底：仅 `pointCount=points.count`、duration=`last.timestamp>=first.timestamp ? last-first :0`、distance=0、elevGain=0、start=first.timestamp、end=last.timestamp。Android 若复用 Rust ETL 可直接调用同函数；若纯 Kotlin GPZ 解码但需要完整 stats，需要另实现 Rust `track.rs` 的 summary 或只复用 FFI。
- `toGpxString(points,title)`：GPX1.1（XML header standalone=no；命名空间 topografix；creator 写死 `"Traceveil iOS"`；Android 可保留以兼容测试或改平台名）。标题仅转义 `& < >`（**不转义引号 `"`、单引号 `'`**，因 text node 风险较小但仍不完整）；metadata.name/time 与 trk.name。metadata.time 用第一点 timestamp 的 ISO8601（无小数）或当前时间（空 points）。逐点：lat/lon 超出 [-90,90]/[-180,180] 的静默跳过（但仍写空 trkseg）；`lat="%.7f" lon="%.7f"`，`<ele>%.1f</ele>` 来自 altitudeM，`<time>` ISO8601（UTC秒，无小数）。每点输出固定换行缩进。时区/格式化细节要统一用 Locale.US 防止逗号小数。
- `TrackCodec.haversineMeters` private unused? 公式 R=6371000 m，dLat/dlon rad；a=sin²(dLat/2)+cos(lat1)cos(lat2)sin²(dlon/2); 2R asin(min(1,sqrt(a)))。

### 7.2 GPZ V1/V2 实际解码算法（按 Rust `decode_gpz`）

`gpsl0/traceveil-etl/src/track.rs:147-338` 是 `tv_decode_gpz` 的真实实现；`docs/delta_compress_gpx.md` 只作背景，且其 V1 示例的数值缩放有误（见下）。

状态：`points=[]`；`offset=0`；`prevV1: GpsPoint?=nil`；`prevV2: GpsPoint?=nil`；`curVer=0`；输出统一单位经纬 `1e-7°` Int32（V1 也归一化到1e7），高度 `0.1m` Int32，时间戳 UInt32 Unix 秒。

循环 `while offset < bytes.size`：`start_off=offset; header=bytes[offset++]`；解析结果 `Point | Err`：

1. **`header==0xFF`（V1 完整块）**：需要剩余 ≥16，否则 `Err`。读 `u32 ts@0, i32 lat5@4, i32 lon5@8, i32 alt@12`（均 LE，32位）。归一化：`lat = lat5 × 100`（i32 wrapping_mul）；`lon = lon5 ×100`（wrapping）；`alt` 不变。得到点；设 `curVer=1; prevV1=point`；输出。offset+=16。
2. **`header==0xFE`（V2 完整块）**：需要剩余 ≥16，否则 Err。读相同布局，但 `lat7,lon7` 直接是1e7不乘100；alt直接1e1。设 `curVer=2; prevV2=point`；输出。offset+=16。
3. **`header & 0xF0 == 0x00`（V1 Delta，header 0x00..0x0F）**：要求 `curVer==1` 且 `prevV1!=nil`，否则 Err。复制 `pt=prevV1`；`flags=header &0x0F`；按顺序 TS bit3(0x08), LAT bit2(0x04), LON bit1(0x02), ALT bit0(0x01) 读存在的 `varint_s32`（读失败则整块 Err）：
   - TS: `pt.timestamp = pt.timestamp.wrapping_add(d.toU32())`
   - LAT: `pt.lat1e7 = pt.lat1e7.wrapping_add(d.wrapping_mul(100))`
   - LON 同上 ×100
   - ALT: `pt.alt1e1 = pt.alt1e1.wrapping_add(d)`
   全部成功后 `prevV1=pt`、输出。
4. **`header & 0xF0 == 0x10`（V2 Delta，header 0x10..0x1F）**：要求 `curVer==2` 且 `prevV2!=nil`，否则 Err。复制 `pt=prevV2`；同样 flags/顺序/varint；但 LAT/LON 直接 `wrapping_add(d)`（1e7单位），不乘100；TS/ALT同 V1。成功后 `prevV2=pt`、输出。
5. 其它 header → Err。

`varint_s32` 读取（Rust `track.rs:51-67`）：小端7位组 LEB128，最多读5字节；每字节 `unsigned |= (b&0x7F) << shift`（u32，shift=0,7,14,21,28），shift+=7；若当前字节 bit7=0 结束并 ZigZag 解码 `(u >>>1) ^ -(u &1)`（转 i32）；若读满5字节仍有后续/第五字节 bit7 未清/途中 EOF → Err。标准 ZigZag 映射：`0→0,-1→1,1→2,-2→3,2→4...`。编码：`((value shl 1) xor (value shr 31))` 视为 u32，然后 7 位 LEB128 low-first，高位bit7=1继续。

**错误/截断语义（必须理解）**：任一 Err 直接 `break` 整个循环，返回已成功输出的前缀；不回退 offset 重同步，不扫描下一个 magic，不抛异常。空输入→空列表；单个完整块成功即返回1点；完整块头后不足16或delta缺varint→保留前面的点。所有加法是32位回绕（Kotlin `Int` 加自然溢出即可；无符号时间戳用 `UInt` / `Int` bitPattern 转 UInt32）。解码器有两个 prev，但 `curVer` 严格门控 delta 类型：当前打开的完整块版本决定后续 delta；例如 0xFF V1 full → V1 delta → 0xFE V2 full（curVer切2）→ 后面的 V1 delta 非法而停止。版本可反复切换但只要每个 delta 紧跟“当前版本”的最新全量块；新全量块覆盖该版本 prev，另一版本 prev 保留但需切回对应全量块才可再用 delta。

**V1 缩放纠正**：`docs/delta_compress_gpx.md:206-288` 的例子把 35.68° 写成 `35,680,000`（那是1e6量级），按1e5应为 **3,568,000**；139.75° 应为 **13,975,000**（不是139,750,000）。实际固件 `firmware/src/storage/gpz.rs:17-25,69-117` 用 ×1e5，V1 delta 也是1e5单位。有效 V1 示例：full `FF | ts=1700000000 | lat5=3_568_000 | lon5=13_975_000 | alt=500` 解码为 `lat1e7=356_800_000, lon1e7=1_397_500_000, alt1e1=500`；随后 delta header `0x0D`(TS|LAT|ALT) + varints `[0x0A, 0xC8,0x01, 0x32]` → ts+5、lat1e7+100×100=+10_000、alt+25。若照抄文档大数会 Int32 溢出，不要用。

### 7.3 V2 编码器（固件/测试/需要导出时）

`track.rs:69-145`（`tv_encode_gpz_v2` / RustEtlBridge.encodeGpzV2；iOS 播放/下载解码不重编码，Android 导出本地轨迹时可复用）：

- 空点集→空字节。
- 第一点必为 `0xFE` + W：ts u32 LE、lat i32 LE、lon i32 LE、alt i32 LE（16 B）。
- `deltaRun` 初始0；对每个后续点：
  - 若 `deltaRun>=64` → 强制完整块，重置 deltaRun=0；
  - 计算 i64 差值 d=cur-prev（四字段）；若任一 `|d|>0x7FFFFFFF` → 强制完整块，重置0；
  - 否则 flags: dTs!=0→0x08；dLat!=0→0x04；dLon!=0→0x02；dAlt!=0→0x01；header=0x10|flags；按 Ts,Lat,Lon,Alt 顺序仅对非零字段写 ZigZag varint；deltaRun++。
- 因此首点后最多连续64个delta（每点一次），第65个后续点（总第66点）是全量块；所有差异字段为0时仍写 `0x10` 无payload（1字节点）。
- **测试向量**（`ProtocolTests.swift:51-69`）：`FE | ts=1700000000 LE | lat=312304100 LE | lon=1214737000 LE | alt=420 LE | 1F | 14 0A 05 04` → 点0 `(1700000000,312304100,1214737000,420)`；点1 `(1700000010,312304105,1214736997,422)`（ZigZag 20→+10, 10→+5, 5→−3, 4→+2）。

### 7.4 GPSL0 v3 与可直接复用的 Rust FFI

- **识别**：`GPSL0\0\0\0` 8字节 magic；版本 `u16@8`=1→GPSL0 v1旧格式，=2→当前 v3（`version=2, model_id=22`）；v3 是36B固定头 + 变长差分varint块索引 + range-coded载荷，带 header/index/block CRC32。详细位级规范在 `docs/gpsl0_v3_format.md`；v1历史在 `docs/gpsl0_format.md`。`gpsl0-core` 同时解码 v1（model_id 1..10）与 v3；编码默认 v2/v3。**不要尝试在 Kotlin 手写 v3 range coder**；这是纯 Rust 最适合复用的部分。
- `GpzCodec.decodeGpsl0`（`GpzCodec.swift:56-104`）调用 C ABI `gpsl0_decode(ptr,len)`，读返回 buffer。`RustEtlBridge.decodeGpz` 调 `tv_decode_gpz(ptr,len)`。FFI 实现 `gpsl0/gpsl0-ffi/src/lib.rs`。
- **通用返回缓冲 ABI**（`gpsl0-ffi/src/lib.rs:7-46`）：所有函数返回 `*mut u8`，由 `vec![0u8; total]` 分配并 `forget`；前4字节是 `total: u32 LE`；**之后 body 的起始是 ptr+4**。必须调用 `gpsl0_free_result(ptr)`（读 ptr[0..4] total 重建 Vec len=cap=total 释放）；空指针不调用。返回错误：body 前4字节 status=1，随后 body+4 msgLen u32，body+8.. msgLen UTF-8。`gpsl0_decode` 成功是 `pack_meta_and_track`，不是通用 make_bytes_ok：body[0..4]=status=0；body[4..8]=version；body[8..12]=flags_mode；body[12..16]=coord_quantum；body[16..20]=alt_quantum；body[20..24]=n_points；body[24..28]=block_points；body[28..32]=sync_blocks；body[32..36]=n_blocks；body[36..40]=model_id；body[40..44]=header_crc32；body[44..48]=index_crc32；body[48..52]=byte_length；body[52..56]=out_points；随后 `nBlocks×24` 字节块索引（每块6个u32：start_ts,end_ts,point_count,byte_offset,byte_length,crc32）；再随后四组 SoA `out_points×4`，顺序 timestamp(u32/i32位), lat(i32), lon(i32), alt(i32)，全部 LE。iOS 只用 `nBlocks@body+32`、`outPoints@body+52` 验证长度并读四组数组（`GpzCodec.swift:79-102`）。即：点 i 的 lat 偏移=`arrays_start + n*4 + i*4`，lon=`+2n*4`，alt=`+3n*4`，其中 `arrays_start=56+nBlocks*24`。
- **`tv_decode_gpz` ABI**（`lib.rs:208-236`）：成功 body：status u32=0@0，n u32@4；然后 t/int i32 数组 n×4、lat、lon、alt 各 n×4（四组 SoA）。错误走 status=1 格式，但 Rust `decode_gpz` 本身不返回 Err，只可能空指针输入错误（`len>0 && ptr null` 上层不会）。`RustEtlBridge.decodeGpz` 校验 status、n、长度后读四组（`RustEtlBridge.swift:466-503`）。
- **`tv_compute_summary_json` ABI**：输入四个 `*const i32` SoA 与 n_points u32；成功返回 `make_bytes_ok`：body=status0 u32 + payloadLen u32 + JSON bytes（即总缓冲 ptr+12 开始 JSON）。JSON `RustTrackSummary` 字段 camelCase：pointCount,distanceM,durationS,elevGainM,minEle,maxEle,startTime,endTime,minLat,maxLat,minLon,maxLon,overviewCoords。iOS `consumeBytesResult` 读 ptr+4 status， ptr+8 payloadLen，ptr+12 payload（`RustEtlBridge.swift:420-437,522-531`）。`gpsl0_encode_v3`、`tv_encode_gpz_v2`、`gpsl0_inspect_header`、fog/region导出等同库。
- **⚠ Rust 内部检测 bug**：`traceveil-etl/src/track.rs:38-40` 的 `is_gpsl0_bytes` 检查的是 `b"GPL0"`（4字节）而实际 magic 是 `GPSL0\0\0\0`；`decode_any_track` 因此会把真实 GPSL0 识别成 GPZ 返回空/错。iOS 避开了它：先用 Swift `GpzCodec.isGpsl0` 检查前5字节 `GPSL0`，是则直接调 `gpsl0_decode`，否才调 `tv_decode_gpz`。Android 复用 FFI 时必须保持同样的分发顺序，不要调用 `decode_any_track` 做格式判定。

---

## 8. NMEA 解析与 `GnssSkyModel`

来源：`ios/Traceveil/Core/NmeaParser.swift` 全部；测试 `ProtocolTests.swift:71-89`。NMEA 行由 §4.1 的 TELEM 字节流分割后传入 `feed(line:)`。

### 8.1 枚举、颜色与数据类

`ConstellationId`（`NmeaParser.swift:6-48`）：rawValue 即 NMEA talker 前缀两字母：

| raw | shortName | displayName | Color RGB 0..1（Swift Color） |
|---|---|---|---|
| `"GP"` | `GPS` | `GPS` | (0.23,0.51,0.96) |
| `"GB"` | `BDS` | `北斗` | (0.96,0.25,0.37) |
| `"GA"` | `GAL` | `Galileo` | (0.96,0.62,0.04) |
| `"GL"` | `GLO` | `GLONASS` | (0.06,0.73,0.51) |
| `"GQ"` | `QZS` | `QZSS` | (0.55,0.36,0.96) |
| `"SB"` | `SBAS` | `SBAS` | (0.02,0.71,0.83) |

数据类字段（`50-172`）：

- `SatRecord`: `key:String`, `constellation:ConstellationId`, `prn:Int`, `elevation:Double?`, `azimuth:Double?`, `cn0:Int?`, `signalId:String?`, `signalLabel:String?`, `var inUse:Bool`, `seenAt:Date`; `id=key`。
- `GgaFix`: `utcTime:String`, `latitude:Double?`, `longitude:Double?`, `fixQuality:Int`, `usedSats:Int`, `hdop:Double?`, `altitudeM:Double?`, `seenAt:Date`; `qualityLabel=fixQualityLabel`。
- `RmcFix`: `utcTime:String`, `utcDate:String`, `active:Bool`, `latitude/longitude:Double?`, `speedKmh:Double?`, `courseDeg:Double?`, `mode:String?`, `seenAt`。
- `GsaDop`: `constellation:ConstellationId?`, `fixType:Int`（1 no fix,2 2D,3 3D）, `activePrns:[Int]`, `pdop/hdop/vdop:Double?`, `seenAt`。
- `PqtmEpe`: `version:Int`, `northM`, `eastM`, `downM`, `epe2dM`, `epe3dM:Double`, `seenAt`。
- `Cn0TrendSample`: `id=UUID`（每次新 id；Android 可用递增ID或时间戳）, `timestamp`, `maxCn0:Int`, `top4MeanCn0:Double`, `meanCn0:Double`, `trackedCount:Int`, `epe2dM:Double?`。
- `PositionSample`: `lat`, `lon:Double`, `altM:Double?`, `epe2dM:Double?`, `time:Date`。
- `DriftPoint`: `eastM`, `northM`, `ageRatio:Double`；`DriftStats`: `originLat`, `originLon`, `points:[DriftPoint]`, `cep50M`, `cep95M`, `maxM`, `lastRadiusM`, `scaleM`。
- `SectorSignal`: `sectorIdx:Int`, `startDeg`, `endDeg:Double`, `avgCn0:Double?`, `trackedCount:Int`, `visibleCount:Int`。
- `BaselineSnapshot`: `savedAt:Date`, `highCn0:Double`, `meanCn0:Double`, `trackedCount:Int`, `epe2dM:Double?`。
- `ParsedNmeaEvent`: `.gsv(sats)`, `.gga(GgaFix)`, `.rmc(RmcFix)`, `.gsa(GsaDop)`, `.pqtmepe(PqtmEpe)`。

### 8.2 基础解析与质量标签

`NmeaParser.fixQualityLabel`（`176-187`）：0 `"无定位"`；1 `"SPS 定位"`；2 `"DGPS / SBAS"`；4 `"RTK 固定"`；5 `"RTK 浮点"`；6 `"航位推算"`；其它 `"Fix(\(q))"`（3 没有专门标签，落 default）。

`parseLine(line, now)`（`237-258`）：
- trim 首尾 whitespace/newlines；必须以 `$` 开头，否则 nil。去掉 `$` 后按第一个 `*` 分割取前半 `body`（**完全忽略校验和/不验证 checksum**；无 `*` 也接受）；空 body→nil。按逗号分割且**保留空字段**（`omittingEmptySubsequences:false`）；fields[0] 转大写。
- 分发：head 以 `"GSV"`、`"GGA"`、`"RMC"`、`"GSA"` 结尾（任意 talker 前缀皆可）；或 `head=="PQTMEPE"` 精确；其它 nil。注意先判断后缀，像 `$XGSV...` 也匹配。
- `parseDouble(raw)`（`342-346`）：trim；空→nil；Swift `Double(s)` 解析且有限（NaN/Infinity 拒绝）→值；否则 nil。
- `parseCoord(raw,hemi)`（`348-358`）：raw 与 hemi 都必需；raw finite；`deg=floor(val/100)`；`min=val-deg*100`；`dec=deg+min/60`；hemi trim 后大写：`S` 或 `W` → 取负；不是 `N/E/S/W` → nil；结果 finite→dec。不检查经纬度范围；`ddmm.mmmm` 格式假设。

### 8.3 各语句解析细节

**GSV**（`360-396`）：
- 需要 `fields.count>=4`。`talker = fields[0]前2字符大写`。
- `satFieldCount=fields.count-4`；`hasSignalId = satFieldCount>0 && satFieldCount%4==1`；若 hasSignalId，`signalId=fields.last` trim 后非空则原样（trim）否则 nil；`tupleEnd=fields.count-1`（有信号ID）或 `fields.count`。杂项 message number/total/sentence count（fields[1..3]）忽略。
- `i=4; while i+3<tupleEnd`：若 fields[i] 解析 finite 且 `>0`：`prn=Int(prnD)`（正数截断）；`elevation=parseDouble(fields[i+1])` 后 clamp 到 0..90（nil保持nil）；`azimuth=parseDouble(fields[i+2])` 后归一化 `((v mod360)+360) mod360`（Swift truncatingRemainder，负数也转正）；`rawCn0=parseDouble(fields[i+3])`；`cn0 = rawCn0!=nil && rawCn0>0 ? Int(rawCn0.rounded()) : nil`（默认四舍五入 away-from-zero；raw≤0 或 nil→nil）；`const=constellationOf(talker,prn)`；`signalLabel=decodeSignalName(const,signalId)`；`key = signalId != nil ? "\(const.rawValue)\(prn)#\(signalId)" : "\(const.rawValue)\(prn)"`；加入 SatRecord(`inUse=false, seenAt=now`)；`i+=4`。返回 `.gsv(sats)`（即使空数组）。

**`constellationOf(talker,prn)`**（`189-201`）：
1. talker 大写 `BD` 或 `GB` → GB；`GA`→GA；`GL`→GL；`GQ`→GQ；
2. 否则按 PRN（覆盖 GP/GN talker）：prn 193..200 → GQ；prn 65..96 → GL；
3. 若 talker 为 GP 或 GN，且 prn 33..64 或 120..158 → SB；
4. 其余 → GP。
- 另：NMEA 多星座 GSV 的 talker `GN` 且 prn 1..32 等 → GP（由第4步）。

**`decodeSignalName(const,signalId)`**（`203-235`）：先 trim+uppercase；nil/空/`"0"` → nil；否则：
| 星座 | signalId → label | 其它非空 |
|---|---|---|
| GP | `1` L1 C/A；`6` L2C；`7` 或 `8` L5 | `"S"+raw` |
| GB | `1` B1I；`3` B1C；`5` B2a；`B` B2I | `"S"+raw` |
| GA | `7` E1；`1` E5a；`2` E5b | `"S"+raw` |
| GL | `1` L1OF；`3` L2OF | `"S"+raw` |
| GQ | `1` L1 C/A；`4` L1S；`7`/`8` L5 | `"S"+raw` |
| SB | 任意非空（含未知） | `"L1"` |

**GGA**（`398-410`）：需要 `fields.count>=13`；`utcTime=fields[1]` 原样；lat=parseCoord(fields[2],fields[3])；lon=parseCoord(fields[4],fields[5])；`fixQuality=Int(parseDouble(fields[6]) ?? 0)`；`usedSats=Int(parseDouble(fields[7]) ?? 0)`；`hdop=parseDouble(fields[8])`；`altitudeM=parseDouble(fields[9])`；seenAt=now。忽略 fields10..（geoid separation、age、station）。字段缺失但总数≥13时对应nil/0。返回可选，fields.count<13→nil。

**RMC**（`412-426`）：需要 `fields.count>=10`；`utcTime=fields[1]`；`utcDate=fields[9]`；`active = fields[2].trim.uppercased()=="A"`；lat fields3/4；lon fields5/6；`knots=parseDouble(fields[7])`；`speedKmh = knots != nil ? knots*1.852 : nil`；`courseDeg=parseDouble(fields[8])`；`mode = fields.count>12 ? fields[12].trim : nil`（不upper）；seenAt。fields10/11(magvar/E-W)被跳过。

**GSA**（`446-466`）：需要 `fields.count>=18`；talker=fields0前2大写；`fixType=Int(parseDouble(fields[2]) ?? 1)`（缺省/非数→1）；遍历 idx 3...14 inclusive（12个PRN槽）：finite 且>0→`activePrns.append(Int(p))`；`sysId = fields.count>=19 ? parseDouble(fields[18]).map(Int.init) : nil`；`constellation=systemIdToConstellation(sysId,talker)`；`pdop=parseDouble(fields[15])`，`hdop=fields[16]`，`vdop=fields[17]`；seenAt。
- `systemIdToConstellation`（`428-444`）：sysId 1→GP,2→GL,3→GA,4→GB,5→GQ；否则/不在1..5 按 talker：`GP`→GP，`GL`→GL，`GA`→GA，`GB` 或 `BD`→GB，`GQ`→GQ，其它→nil。

**PQTMEPE**（`468-485`）：仅 head 精确 `PQTMEPE`；`fields.count>=7`；fields1..6 都必须 parseDouble 成功（version,north,east,down,epe2d,epe3d）；`version=Int(fields1)`；其余原值 Double；seenAt。返回 nil 若任一缺失/非数。字段顺序 `$PQTMEPE,<ver>,<north>,<east>,<down>,<epe2d>,<epe3d>`（`ProtocolTests` 用 `$PQTMEPE,2,1.50,1.20,2.80,1.92,3.39*5A` → version2,north1.50,east1.20,down2.80,epe2d1.92,epe3d3.39）。

**测试 GSV**：`$GBGSV,1,1,02,05,60,100,38,11,50,200,41,1*70` → 2颗：PRN5 elev60 az100 cn038 signalId"1" constGB label`"B1I"`；PRN11 elev50 az200 cn041 signalId"1" label B1I；key `GB5#1`,`GB11#1`。校验和 `70`不校验（本测试值不验证）。

### 8.4 纯分析函数

`computeDriftStats(samples, lockedOrigin)`（`NmeaParser.swift:260-311`）：空→nil；n=samples.count；originLat/Lon = lockedOrigin ?? 所有样本算术均值；`cosLat=max(0.01, cos(originLat*π/180))`；`metersPerDegLat=111320.0`。对每样本 i：`northM=(lat-originLat)*111320`；`eastM=(lon-originLon)*111320*cosLat`；`r=|hypot(east,north)|`；append DriftPoint(eastM,northM,`ageRatio = n==1 ?1.0 : i/(n-1)`)。`radii.sorted()`，`pct(p)=sorted[min(count-1, Int(count*p))]`（p=0.5→cep50M，0.95→cep95M；**索引是 count*p 截断，不是严格最近秩/插值**）；maxM=last；lastRadiusM=radii.last。`needed=max(maxM*1.25,0.5)`；scales=[0.5,1,2,5,10,20,50,100,250]；`scaleM`=第一个 ≥needed 的 scale，否则 `ceil(needed/50)*50`。返回 DriftStats。

`computeSectorSignals(sats, sectorCount=12)`（`313-340`）：step=360/sectorCount；初始化 sum/tracked/visible 各 sectorCount；遍历 sats：仅看带 azimuth 的（nil跳过）；`norm=((az mod360)+360) mod360`；`idx=min(sectorCount-1, Int(norm/step))`；visible[idx]++；若 cn0 != nil 且 >0：sums[idx]+=cn0，tracked[idx]++（未要求 inUse）。输出每 idx：SectorSignal(idx, startDeg=idx*step, endDeg=(idx+1)*step, avgCn0=tracked>0 ? sums/tracked : nil, trackedCount, visibleCount)。注意 SatRecord 的 inUse 不参与此统计。

### 8.5 `GnssSkyModel` 聚合器

`NmeaParser.swift:490-694`。`@MainActor`（Android 用主线程/单协程状态容器；读写在同调度器避免竞态）。`ObservableObject`，对外发布：

- `satellites:[SatRecord]=[]`, `lastGga/lastRmc/lastEpe=nil`, `pdop/hdop/vdop:Double?=nil`, `fixType:Int=1`, `trend:[Cn0TrendSample]=[]`, `positionHistory:[PositionSample]=[]`, `rawNmeaLines:[String]=[]`, `baseline:BaselineSnapshot?=nil`, `lockedOrigin:(lat,lon)?=nil`, `ttffStartAt:Date?=nil`, `ttffCompletedS:Double?=nil`, `isPaused=false`（`@Published var` 外部可写；暂停时 feed 直接 return 不记录任何行）。
- 私有：`satMap:[String:SatRecord]`，`activePrnsByConst:[ConstellationId:Set<Int>]`，`lastTrendAt=.distantPast`，`staleInterval=6.5 s`。
- `reset()`：清空 satMap、activePrnsByConst、satellites、lastGga/lastRmc/lastEpe、pdop/hdop/vdop、fixType=1、trend、positionHistory、rawNmeaLines、lockedOrigin、ttffStartAt/Completed。**不清 `baseline`、`isPaused`，也不重置 `lastTrendAt`**（⚠ iOS 小问题，Android 可清 lastTrendAt 以避免 reset 后最多1 s不出 trend）。
- `resetDrift()`：清 positionHistory、lockedOrigin。`toggleLockOrigin()`：已锁→nil；否则若 lastGga lat/lon 非nil→设该值，否则保持 nil。`startTtffIfUnfixed()`：若 `lastGga?.fixQuality ?? 0 == 0` → `ttffStartAt=now`, `ttffCompletedS=nil`（若已 fix 则不动）。`toggleBaseline()`：已有→nil；否则要求 `top4MeanCn0` 与 `meanCn0` 都非nil，保存 `BaselineSnapshot(savedAt:now, highCn0:top4MeanCn0, meanCn0:meanCn0, trackedCount:trackedCount, epe2dM:lastEpe?.epe2dM)`（`highCn0` 名字叫 high 但存 top4 均值）。
- `feed(line)`：若 `isPaused` return；`now=Date()`；rawNmeaLines.append(line)，cap120移除最旧；`parseLine(line,now)`，nil return。switch：
  - `.gsv(recs)`：对每条 `var sat`：若 `activePrnsByConst[sat.constellation]` 存在且含 `sat.prn` → `sat.inUse=true`；`satMap[sat.key]=sat`（同 key 覆盖，包括 seenAt、cn0 等）；然后 `pruneAndPublish(now)`。
  - `.gga(gga)`：`lastGga=gga`；若有 hdop 更新 `hdop`（不论 fixQuality）；若 `fixQuality>0`：若有 `ttffStartAt` 且 `ttffCompletedS==nil` → `ttffCompletedS=now-ttffStartAt`；若 lat、lon 都非nil：append PositionSample(lat,lon,altM=gga.altitudeM,epe2dM=lastEpe?.epe2dM,time=now) 到 positionHistory，cap120移除最旧；之后 `maybeAppendTrend(now)`。fixQuality==0 不记位置/不收 TTFF，但仍记 lastGga/HDOP/trend。
  - `.rmc(rmc)`：`lastRmc=rmc`（不更新 hdop、trend、positionHistory）。
  - `.gsa(gsa)`：若 constellation非nil → `activePrnsByConst[c]=Set(gsa.activePrns)`；若 fixType>0 → `fixType=gsa.fixType`；非nil pdop/hdop/vdop 分别覆盖；然后遍历 satMap 所有条目 `sat.inUse = activePrnsByConst[sat.constellation]?.contains(sat.prn) ?? false` 写回；`pruneAndPublish(now)`。注意每来一条某星座GSA，所有星座的 inUse 都按各自已保存集合重算（没收到过GSA的星座→false）。
  - `.pqtmepe(epe)`：`lastEpe=epe`。
- `pruneAndPublish(now)`：`satMap = satMap.filter { now.timeIntervalSince(seenAt) <= 6.5 }`（严格 ≤6.5s；只被 GSV/GSA 触发，GGA/PQTMEPE 不触发）；`satellites = values.sorted`：先 `cn0 ?? -1` **降序**；若同 cn0，比较 `constellation.rawValue` 字符串升序（`"GA" < "GB" < "GL" < "GP" < "GQ" < "SB"`，注意不是枚举声明顺序）；再 `prn` 升序。之后 `maybeAppendTrend(now)`。
- `maybeAppendTrend(now)`：若 `now-lastTrendAt <1.0s` return；`tracked = satellites.compactMap(\.cn0)`（所有非nil cn0，包含可能被舍入为0的；不是只 >0）；若空 return（且不更新 lastTrendAt）；`lastTrendAt=now`；`maxC=max`；`meanC=sum/count`；`top4=tracked.sorted(>) .prefix(4)`；`top4Mean=sum(top4)/top4.count`；append `Cn0TrendSample(timestamp:now,maxCn0:maxC,top4MeanCn0:top4Mean,meanCn0:meanC,trackedCount:tracked.count,epe2dM:lastEpe?.epe2dM)`；cap90移除最旧。由 GSV/GSA 的 pruneAndPublish 和 GGA 分支调用；因此即使只读到GGA但已有旧卫星，也可能1Hz追加trend。
- 派生属性：
  - `fixDimensionAndQualityLabel`：`q=lastGga?.fixQuality ??0`；`qText=fixQualityLabel(q)`；若 q==0→qText；否则若 fixType==3→`"3D · <qText>"`；若 fixType==2→`"2D · <qText>"`；否则 qText。
  - `trackedCount = satellites.filter { ($0.cn0 ?? 0) > 0 }.count`。
  - `maxCn0 = satellites.compactMap(\.cn0).max()`（nil 若empty）。
  - `meanCn0 = compactMap cn0` 非空均值，空 nil。
  - `top4MeanCn0 = compactMap cn0 降序取前4非空均值`，空 nil。

---

## 9. Find My 密钥（P-224）与设备写入/读取

来源：`ios/Traceveil/Core/FindMyKeyStore.swift` 全部；固件 `findmy.rs:1-359,514-593`、`protocol.rs:237-278`、`storage/mod.rs:57-61,998-1071`；`frontend/src/services/findmyKeyGen.ts`；测试 `ProtocolTests.swift:91-105`。

### 9.1 密钥包模型与持久化格式

`FindMyKeyBundle`（`FindMyKeyStore.swift:4-33`）：

| 字段 | 长度/类型 | 说明 |
|---|---|---|
| `privateKey` | 28 B | NIST P-224 (secp224r1) 主私钥标量 `d`，**大端 28 字节无符号**，必须 `1 ≤ d < n` |
| `publicKey` | 57 B | 未压缩 SEC1：`0x04 \|\| X(28B BE) \|\| Y(28B BE)`；由 privateKey 推导，不写入设备包 |
| `symmetricKey` | 32 B | 初始对称密钥 `SK0`（随机32B） |
| `epoch` | UInt64 | Unix 秒；生成时对齐到900s边界，作为 counter=0 |
| `packed` | 68 B | `[privateKey 28][symmetricKey 32][epoch u64 LE 8]` |

- `epochDate = Date(timeIntervalSince1970: epoch)`。
- `exportJson()`（`17-32`）：字典 key 排序并 prettyPrinted：`private_key`(小写hex), `public_key`(小写hex), `symmetric_key`(小写hex), `epoch`(数值), `epoch_iso`(ISO8601 `withInternetDateTime`，通常 `1970-...Z` 无小数)。若 JSONSerialization 失败返回 `"{}"`。Android 备份导出应保持字段名/格式一致；**密钥是敏感材料，勿写日志**。
- `FindMyKeyCodec` 常量：`privateKeySize=28`、`symmetricKeySize=32`、`epochSize=8`、`keyRotationSecs=900`、`packedSize=68`。`Data.hexString` 小写两位hex（`35-39`）。

### 9.2 生成/打包/解包

1. `generate()`（`48-66`）：
   - 生成28随机字节到 `priv`，重复若 `!P224.isValidPrivateKey(priv)`（即 `k==0` 或 `k>=n`；弱随机/全零会被拒）。随机源 `SecRandomCopyBytes(kSecRandomDefault,...)`。
   - `pub = P224.publicKey(forPrivateKey: priv) ?? Data(count:57)`（⚠ 推导失败时生成会得到57个零字节的非法公钥而非抛错；正常合法 priv 不会失败）。
   - 生成32随机字节 `sk0`（不检查全零）。
   - `now=UInt64(Date().timeIntervalSince1970)`（向下取整秒）；`epoch = now - (now % 900)`（UTC Unix 15min绝对槽起点）。
   - `packed=pack(priv,sk0,epoch)` 返回 bundle。
2. `pack(privateKey,symmetricKey,epoch)`（`68-74`）：`priv.prefix(28) + sk0.prefix(32) + u64 LE(epoch)`。Swift `prefix` 对短数据不补零→packed 可能<68；Android 应要求/校验长度正好28/32（解包严格68）。
3. `unpack(data)`（`76-83`）：必须 `data.count==68`，否则 nil；`priv=data[0..28]`；`sk0=data[28..60]`；`epoch=readUInt64LE(60)`；调用 `P224.publicKey(forPrivateKey:priv)`；若无效/失败返回 nil；否则返回 bundle（packed=原data）。不校验 sk0/epoch。
4. **Android 随机源**：`SecureRandom`（`nextBytes`）生成28/32字节；拒绝循环直到私钥合法。不要用 `Random`/时间种子。生成与推导不应在主线程做（虽然单次很快，P-224 标量乘在移动端可能几十ms；放 IO dispatcher）。

### 9.3 P-224 纯 Swift 实现参数与算法

`FindMyKeyStore.swift:86-366`，无第三方 Swift 密码库，仅 `Security` 的随机源。参数：

- 曲线 secp224r1（NIST P-224），素域 `p = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF000000000000000000000001`（=2^224−2^96+1）。
- 阶 `n = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFF16A2E0B8F03E13DD29455C5C2A3D`；余因子1。
- 生成元 `Gx = 0xB70E0CBD6BB4BF7F321390B94A03C1D356C21122343280D6115C1D21`；`Gy = 0xBD376388B5F723FB4C22DFE6CD4375A05A07476444D5819985007E34`。
- 曲线 `y²=x³−3x+b mod p`（源码 Jacobian 公式按 a=−3 实现），`b = 0xB4050A850C04B3ABF54132565044B0B7D7BFD8BA270B39432355FFB4`（`frontend/src/services/findmyKeyGen.ts:13-26` 给出完整域参数并展示 TS 用 `@noble/curves` 的 `createCurve`/`Field`/`sha256`）。
- 内部 `U256` 为4个 little-endian `UInt64` limbs（w0 LSW），大端28B ↔ limbs 转换；`isValidPrivateKey` 精确28B且 `0<k<n`。
- `publicKey(forPrivateKey:)`：验证私钥→`scalarMul(G,k)`（double-and-add 从 bit0 到223）→若 infinity 返回 nil→`toAffine`（Fermat 逆 `z^(p−2) mod p`）→`0x04 || X.BE28 || Y.BE28`。`fpAdd/fpSub` 在溢出或 ≥p 时约减；`fpMul` 朴素 double-and-add；`fpInv` 快速幂。性能不是生产密码学最优，但可作为行为测试金标准。
- **测试**：priv=1（28B：前27字节0，末字节1）→ publicKey=57B，首字节4，x=Gx 的28B大端，y=Gy的28B大端；随机 `generate()` packed=68，unpack 后 publicKey相同（`ProtocolTests.swift:91-105`）。

**Android 依赖选择**：
- 推荐 **BouncyCastle**（`org.bouncycastle:bcprov-jdk18on`，具体版本由 Android 依赖基线锁定；本次 recon 的 `android/gradle/libs.versions.toml` 尚没有 BC 项）。使用其 secp224r1 曲线（`CustomNamedCurves.getByName("secp224r1")` 或 `NISTNamedCurves.getByName("P-224")`，视版本 API），从28B大端标量构造私钥，取 G 标量乘点，输出未压缩57B（`getEncoded(false)`）。必须用 CSPRNG 生成标量并校验 `1..n-1`。避免把私钥当 BigInt 后直接 `KeyFactory` 导入时被编码成 DER/带符号；应明确无符号大端。
- **不要依赖 Android 默认 JCA Provider 一定支持 secp224r1**（不同 ROM/Provider 支持不一致）；若用 JCA，需显式 BouncyCastle provider 并仪器测试。也可以纯 Kotlin/BigInteger 实现曲线以贴合 Swift 行为，但性能和侧信道不如成熟库；不推荐自写 ARM 汇编。
- 仅生成/解析68B密钥包**不需要 SHA-256**。SHA-256只在（a）设备侧滚动密钥推导（固件已做），或（b）Android 若自行实现滚动密钥/报告查询时使用；见 §9.5。

### 9.4 BLE 写入/读取/状态协议

手机侧方法（`BleManager.swift:956-969`）：

- `writeFindMyKeys(bundle)`：`rpc(op=0x09,payload=bundle.packed)`，默认5 s；RPC 层按 `maxPayload` 分片（MTU23/maxPayload20时chunkCap17 → 4帧：17+17+17+17，前三帧 `FLAG_MORE`，同 op/seq；MTU247/maxPayload244时chunkCap241，68B一帧）。成功仅 `_ = try await rpc`，不要求响应字节；日志 `"Find My 68 字节密钥已写入设备"`。若设备回 ERR（如 `ERR_STORAGE`/`ERR_UNSUPPORTED`/`ERR_INVALID_ARG`）抛 `rpcFailed`；上层需捕获。**成功响应是空 payload，不是旧 legacy 文档的 `0x01`**。
- `readFindMyKeys()`：`rpc(op=0x0A,空)`→`FindMyKeyCodec.unpack(rsp)`；返回 optional。设备无 key 回 `ERR NOT_FOUND` → RPC 抛 `rpcFailed`（不是返回 nil）；返回68B但私钥非法→unpack nil。上层应区分「无 key」和「非法 key」至少要记录。
- `getFindMyStatus()`：`rpc(op=0x0B,空)`；返回 `!rsp.isEmpty && rsp[0] != 0`；0或空→false，非0→true。旧文档可能写0/1；Swift按非零。

固件实现核对（`firmware/src/protocol.rs:237-278`，需 `findmy` feature 编译）：

| op | 处理 |
|---|---|
| `0x09 WRITE_FINDMY_KEYS` | 若 `payload.len()!=68` → `ERR_INVALID_ARG`。否则复制68B，调用 `storage::write_findmy_keys(&keys)`；失败 → `ERR_STORAGE`。成功：取 pk=keys[0..28], sk=keys[28..60], epoch=u64 LE keys[60..68]；`findmy::invalidate_sk_cache()` 删除旧 `/FINDMY.SKC`；`findmy::init(&pk,&sk,epoch)` 重载主密钥并使 SK 缓存失效、KEY_GENERATION++、唤醒任务；`findmy::set_enabled(true)`；回**空 payload RESP**。**不验证**提供的 pk 是否在曲线上/是否为0；手机必须只写入自己生成/验证过的合法包。 |
| `0x0A READ_FINDMY_KEYS` | `storage::read_findmy_keys()`：仅当存在且读满68B返回68原始字节；否则 `ERR_NOT_FOUND`（不返回部分/不重算公钥）。 |
| `0x0B GET_FINDMY_STATUS` | 回 `[u8::from(findmy::is_enabled())]`：1启用/0禁用。 |
| 固件未启 `findmy` | 0x09/0A/0B 都 `ERR_UNSUPPORTED`（且 HELLO caps bit3=0）。 |

- 设备存储路径：内部 NOR/LittleFS 或 SD 的 `/FINDMY.KEY`（68B，原子写）；滚动对称密钥缓存 `/FINDMY.SKC`（36B = SK32 || counter u32 LE）。写 key 时删除 SKC 并立即启用广播；广播真正开始还需**有效 GPS 时间**（见 §9.5）。
- 安全注意：写/读返回的原始密钥经过明文 BLE GATT，协议无加密/认证；不要 UI 明文显示或日志输出。Android 如需保存备份，只保存在应用私有存储/用户主动导出；不要写入日志/崩溃报告。iOS `FindMyKeyStore` 本身不负责持久化备份，只生成 bundle。

### 9.5 设备侧滚动密钥（供端到端验证/报告查询参考）

`firmware/src/findmy.rs:1-16,126-325,398-448,561-704` 使用 Rust crates `p224` + `sha2`（固件侧，非手机）：主私钥 d（28B逐字节按大端转成标量并 `reduce_bytes`，不要求直接<q）→滚动密钥：
- `counter = floor(unix_ts/900) - floor(epoch/900)`，要求 unix_ts≥epoch 且 diff ≤ `MAX_FINDMY_COUNTER=365*10*96=350400`；epoch正常生成已对齐900；有效时间来自 GPS SYSTEM_INFO 的 date_time_valid 且可解析日期（uref），没有初始 GPS 时间时不广播；之后用单调时钟以最后有效 GPS 时间推进。
- `SK_i`：初始 `SK_0` 为 bundle symmetricKey；每一步 `SK_i = ANSI_X9.63_KDF(SK_{i-1}, shared_info="update", 32)`。KDF 用 SHA-256：`for counter_be32=1.. : SHA256(input || counter.to_be_bytes() || shared_info)` 拼接截断到32/72字节。
- 生成 `diversify` 输出72B：`kdf(SK_i, "diversify", 72)`；前36B=u，后36B=v。`u' = (int_be(u) mod (q-1)) + 1`，`v'` 同理（q=n）；`d_i = (d * u' + v') mod q`；`P_i=d_i*G`。分享只用 P_i 的 x 28B：BLE 随机静态地址首6字节 canonical `[x0|0xC0,x1,x2,x3,x4,x5]`（SoftDevice `addr` 字节反序存储为 `[x5,x4,x3,x2,x1,x0|0xC0]`）；广告 payload 31B：`1e ff 4c 00 12 19 <status> x[6..28](22B) <x[0]>>6> 00`；battery status 2bits：>80%→0x00，>30%→0x40，>10%→0x80，else0xC0。每900s边界后+1s触发轮换；SK缓存持久化 `/FINDMY.SKC` 加速追赶。这些全部在固件内，手机只负责提供主密钥 bundle + 可选读取。
- 如果 Android 要离线计算滚动公钥/查询 Apple 报告（仓库 tools 有 FindMy 脚本但非本次核心文件），需同样具备：P-224 点乘/标量运算、SHA-256、ANSI X9.63 KDF（`MessageDigest("SHA-256")` + BigInteger mod(q−1) 即可，不需要额外库），以及后续报告解密用的 AES-GCM/ECDH（不在 iOS Core 这六个文件内，本文不展开）。**关于 FMDN/EIK**：本次在工作区检索 `FMDN|fmdn|EIK|eik` 仅命中 `.gitignore`/`SECURITY.md`/`docs/open-source-release.md` 的敏感文件命名说明，没有任何实现或协议定义；不能从这些 iOS 文件推出 google FMDN（Find My Device Network）EIK 密钥生成/写入/读取协议，Android 不应在本次 scope 中假装实现它。若产品需要 FMDN，需单独立项获取官方/权威规范。

---

## 10. 实时轨迹 `liveTrail` 与日志

`BleManager.swift:30-40,88-95,167-178,621-714`；测试 `ProtocolTests.swift:193-222`：

- 状态：`liveTrailSegments: [[PreviewCoord]]`（每段点列）；`liveTrailPointCount=sum counts`；`lastLiveTrailCoord=最后一段最后一点`；`lastLiveTrailSampleAt: Date?`；`liveTrailBreakPending: Bool`。`clearLiveTrail()` 全清；`markLiveTrailGap()` **仅当 segments 非空时**置 `breakPending=true`。
- `applySysInfo(info)`：总是 `sysInfo=info; lastSysInfoAt=now`；随后仅当 `locationValid && latitude.isFinite && longitude.isFinite && abs(lat)<=90 && abs(lon)<=180 && !(lat==0 && lon==0)` 才追加 sample。否则不追加（但 sysInfo已更新）。不检查 gpsState/age/HDOP。
- `appendLiveTrailSample(...)` 默认 `maxTotalPoints=1200, maxGapSeconds=20.0, maxJumpMeters=250.0, minStepMeters=2.5`：
  1. `shouldSplit = breakPending || segments.last 为空/无last || (lastSampleAt != nil && now-lastSampleAt >20.0) || haversine(prev,coord)>250.0`（严格大于；无 lastSampleAt 不因时间切）。
  2. 若 split：`breakPending=false`；若当前最后一段恰好只有1个点，则**替换**该段为 `[coord]`（不新增段，避免孤立尾巴）；否则 `segments.append([coord])`；`lastSampleAt=now`。
  3. 否则（有前点且不切）：计算 dist；**先** `lastSampleAt=now`；若 `dist <2.5`（严格 `<`）则直接 return（不追加，但最后采样时间已刷新，所以后续 gap 从上一次收到有效样本算，不是从最后绘制点算）；否则 append coord 到当前段。
  4. 裁剪：`total=sum counts`；while `total>1200 && segments非空`：`excess=total-1200`；若首段 count≤excess：`total-=首段count; removeFirst`；否则 `首段.removeFirst(excess)`；若首段剩余 count<2 且段数>1：`total-=首段剩余count; removeFirst`；break。（若 excess 超过首段但还更多，循环继续）。总点数不超1200（保留最新）。
- 测试（`ProtocolTests.swift:193-222`）：t0=1700000000；连续3点 lat 31.2300→31.2301→31.2302（同一经度、间隔1s，每步约11.1m≥2.5）→ 1段3点；设 breakPending=true，5s后新点31.2400/121.4800 → 新段，再来31.2401+1s → 2段（第二段2点）；40s后31.2402/121.4800（相对前点时间39s>20）→ 新段；41s后31.2500/121.4900（与前点1s但空间约1.4km>250）→ 新段。最终4段。
- 日志 `log(message, level=.info)` 追加 `BleLogEntry(time:now, level, message)`，level: info/ok/warn/error；超过250条删最旧；`clearLogs` 清空。Android 用环形列表/SharedFlow 暴露，不持久化。

---

## 11. 超时、重试、窗口与节流速查表

### 11.1 主机侧（iOS Core 中实际数值）

| 场景 | 数值/行为 | 来源 |
|---|---|---|
| 扫描清理 tick / 设备 stale | 每 2 s / 12 s 未见移除 | `BleManager.swift:276-288` |
| 扫描 UI 更新节流 | 0.8 s（名称/真实名变化立即更新） | `1684-1696` |
| RSSI 平滑 | `round(0.65*old+0.35*new)`；127→−99 | `1664,1687` |
| 初始 maxPayload | 20 B（总 GATT 帧上限） | `159,386` |
| RPC 默认超时 / LIST_DIR | 5 s / 10 s | `464,775` |
| RPC 分片 | chunkCap=`max(1,min(maxPayload,244)-3)`；nonfinal `MORE`；无重试 | `678-698` |
| pending 表键 | 仅 seq；不校验 op/RESP | `181-192,1389-1408` |
| seq/xferId | 1..255 回绕跳过0；断开不清零 | `435-445` |
| 遥测期望 | 前台且 live tab 可见：ds=10(1s),mask=0x1F；否则0,0；wake=0 | `548-550` |
| 遥测恢复重试 | wants true：2次尝试，间隔600ms；暂停：1次；单次 RPC 5s | `587-609` |
| 后台缺省遥测 | 握手时 wants=false 只尝试 `fetchSysInfo`（错误忽略） | `1598-1613` |
| KeepAlive clamp/重试 | max 1092 min；若>0且remaining==0，等350ms重发一次再fetch | `722-738` |
| 下载初始 credit/阈值 | 16384 B / 每累计≥8192 全部补发；设备 credit 上限 64 KiB | `BleMux.swift:16-17`; `ble_mux.rs:83,449-457` |
| 下载 open 看门狗 / 数据看门狗 | 20 s / 8 s（每个 DATA 帧刷新，ERR 也先刷新） | `984-1000,1029,1456-1466` |
| 下载单帧数据上限 | 设备：`min(237, maxPayload-7)`；244GATT时237 | `ble_mux.rs:80-82`; `ble.rs:1004-1008` |
| 上传 START / FINISH 超时 | 10 s / 15 s | `1117,1172,1246,1305` |
| 上传 maxChunk | `max(16, min(resp.max_chunk, maxPayload-7))` | `1133,1262` |
| 上传进度刷新 | 至少0.08 s一次或最终；speed 分母最小0.05s | `1149-1165`; `1282-1298` |
| EPO 设备初始 credit / 补货阈值 | LC76G: 8192 / ≥4096 解压后原始字节；L76K:4096 / ≥2048 或发送到 total | `protocol.rs:35-45,547-556,588-601` |
| EPO 设备 max chunk | LC76G 232；L76K 568；均另受 maxPayload-7 约束，floor16 | `protocol.rs:424-427,489-492` |
| EPO 轮询 | 每800ms查询，先睡后查，总 deadline 60s，`defer idle`；离开 injecting/uploading 即结束 | `BleManager.swift:794-814` |
| CASIC 轮询 | 每600ms查询，总 deadline 25s，先睡后查；至少3s或 sawInjecting 后，非 injecting/uploading 结束 | `818-842` |
| 自动续期 | 前台/连接后触发；6h 尝试冷却（内存）；电量<20%跳过；首次sysinfo等待1.5s；静默定位2s超时/缓存<300s；强制刷新缓存；上传后轮询60s | `854-954` |
| EPO 缓存检查冷却 | 900 s（仅普通 refresh 且已有缓存）；forceCheck/无缓存绕过；manifest 超时10s；bundle 超时25s；Retry manifest 一次仅当字节数不匹配 | `EpoCodec.swift:533-621` |
| 位置一次性 | 手动3s/允许询问权限；自动2s/静默；缓存位置年龄<300s直接给；精度百米 | `DeviceHubView.swift:631,671`; `EpoCodec.swift:641-714` |
| CASIC HTTP | timeout20s；UA `Traceveil-iOS/1.0`；最多70包；最大单包568B | `EpoCodec.swift:733-736,852-874` |
| GPSL0/GPZ 解码 | 无超时；native 同步；结果≤u32长度 | `GpzCodec.swift:48-108` |
| 日志保留 | 250条 | `BleManager.swift:248-257` |
| NMEA 行缓冲/raw 行 | TELEM 字节缓冲 >1024B 清空；GnssSkyModel rawNmeaLines 120；trend 90；positionHistory 120；卫星 stale 6.5s；trend 最小间隔1.0s | `BleManager.swift:1383-1385`; `NmeaParser.swift:572-575,602-604,630-664` |
| live trail | 1200 点 / 20 s gap / 250 m jump / 最小步长2.5 m | `BleManager.swift:635-695` |
| FindMy 生成 | 900 s旋转槽；28B priv+32B sk+8B epoch LE；P-224 | `FindMyKeyStore.swift:41-84` |

### 11.2 设备侧固定常量（Android 重组/模拟/测试时需要知道）

- `PROTO_VERSION=2`、`MAX_GATT_PAYLOAD=244`、`MUX_HDR_LEN=3`、`MAX_MUX_PAYLOAD=241`；`effective_max_gatt_payload(mtu)=clamp(mtu-3,20,244)`（`ble_mux.rs:21-24,329-332`）。
- 通道 flag/错误/能力/op 同 §2。`CH_RPC` 请求重装配缓冲 RpcReassembler<256>（仅请求分片；256B上限；超限 `ERR_INVALID_ARG`）；但 `OP_WRITE_FINDMY_KEYS`68B/EPO计数等均能容纳。响应分片无总上限但设备帧≤244。
- 设备发送仲裁优先级（`ble.rs:499-548`）：CTRL(RPC响应等) > BULK_DOWN 一帧 > SysInfo > NMEA；bulk active 时 NMEA 暂停；SysInfo 仍照常。Android 只需按 ch/op/seq 分发，不依赖到达顺序；但 bulk down 与 RPC 响应可交错，必须支持并行状态机。
- 下载分块：设备每轮最多读 4096B 窗口（READ_WINDOW_BUF），在 credit>0 时切 ≤237B 的 DOWN_DATA 发；最后不足一帧或 EOF 会发带 `FIN` 的末帧（可带0数据）。空文件/start_offset>=total：立即发 FIN+0B。读出错发 `DOWN_DATA|FIN|ERR` code=ERR_STORAGE(4)。abort 在单包边界检测（`ble.rs:904-1050`）。设备 `DOWN_OPEN` 成功响应 `total_size` 是**实际传输字节数**：若 prefer_compressed 且成功压缩，就是 GPSL0 压缩容器长度，`actual_flags=1`；否则原始大小、0。宿主 `downloadFile`忽略 actual_flags，但解码必须按返回数据 magic 自动识别。
- 上传错误映射（固件内部→Mux）：1 STORAGE→4，2 INVALID_FORMAT→1，3 LOW_BATTERY→5，6 BUSY→3，其它→9 INTERNAL（`protocol.rs:97-104`）；先以 `ERR|RESP` 回 START/FINISH；数据阶段错误以 `UP_CREDIT|ERR`（无 RESP）锁存，下一帧 FINISH 回带错 RESP。
- L76K 注入内部：`MAX_AGNSS_MESSAGES=70`、`MAX_AGNSS_MESSAGE_SIZE=568`、单报文发送超时150ms，状态 S5 总超时/总时长遵循 `state_spec.md`；`pollCasicAgnssUntilDone` 默认25s仅观察窗口。LC76G EPO 流超时180s、数据帧最多6条记录/帧、ACK数据500ms/控制1000ms，这些只影响设备自动注入耗时；手机轮询60s可能先超时返回 latest，UI 展示“仍在后台写入”。

---

## 12. Android 重写边界与 Rust `gpsl0` 复用评估

### 12.1 必须用 Kotlin/Android 原生 API 重写（gpsl0-ffi 不覆盖）

| 模块 | 必须重写内容 | Android 建议依赖/API |
|---|---|---|
| BLE 扫描/连接/GATT/MTU | `BluetoothLeScanner`, `ScanFilter`(service UUID), `BluetoothGatt`, `requestMtu`, 通知/CCCD, 单飞写队列, 连接状态监督/退避 | Android framework；权限 `BLUETOOTH_SCAN/CONNECT`(API31+)，旧版定位权限；不要用 iOS UUID/后台语义 |
| Mux v2 | 帧编解码、RPC seq/pending/分片/超时、错误码、双向串行写、通知分发、断线清理 | Kotlin + coroutines/StateFlow；纯逻辑可放无 Android 依赖模块做 JVM 单测 |
| 遥测/自动续期 | 前后台/页面可见性调度、重试、缓存 A-GNSS 状态、轮询 | Lifecycle/ProcessLifecycleOwner 或 Activity 回调 + CoroutineScope；短时后台暂停 RPC 需应用自身生命周期策略 |
| 文件下载/上传流控 | activeDownload/activeUpload 状态机、窗口 credit、watchdog、offset、重连清理 | Kotlin coroutines Channel/CompletableDeferred；**修掉 §4.2 零长度挂起/§11 最小MTU问题** |
| GPZ V1/V2（可选纯 Kotlin） | 解码/编码/统计（若不复用 FFI） | 纯 Kotlin 字节数组 + Int 无符号处理；建议直接调用 FFI 更省事，或仅解码小改 Kotlin 并写互操作测试 |
| NMEA/天空模型 | 全部 §8 parse/analytics/聚合 | 纯 Kotlin；用 `java.util.Locale.US` 格式化；注意校验和目前不验，若要严格需另设测试 |
| EPO 缓存/筛选/EPOC/LZ4/CASIC | HTTP/JSON缓存、record校验/选择、EPOC编码、LZ4 raw block、CRC32、CASIC AID_INI/解析/上传 | OkHttp（当前 Android recon 已见依赖，或 HttpURLConnection）、kotlinx.serialization/JSON、java.util.zip.CRC32、SecureRandom、协程；LZ4 可自写 compact block encoder |
| FindMy | P-224公私钥生成/校验、68B打包/解包、JSON导出、RPC写入读取 | **BouncyCastle** 或可靠EC库 + SecureRandom；`java.security.MessageDigest("SHA-256")` 仅滚动KDF用 |
| 模型/序列化/UI派生 | `SysInfo`, `GpsPoint`, `AgnssInfo`, `DeviceFileEntry`, `TrackProfile`, UI文案、过期计算 | Kotlin data class/enum/sealed；UI 文案可为中文常量保持对等 |

### 12.2 直接复用 Rust `gpsl0` 的部分与可行性核查

**结论：可以直接复用 Rust 编译 Android 原生库，`gpsl0-core` 及 `gpsl0-ffi` 是纯 Rust（无 C 依赖）。本次 recon 快照中仓库没有 Android 构建/加载胶水，需要新增（本次只读 recon 未编译、未生成任何库；此后其他并行实现可能已补充脚本，以实际工作树为准）。**

- Crate 事实：
  - `gpsl0/Cargo.toml:1-3` workspace members `gpsl0-core`, `traceveil-etl`, `gpsl0-wasm`, `gpsl0-ffi`；release `opt-level=3,lto=true,codegen-units=1,panic="abort",strip=true`。
  - `gpsl0/gpsl0-core/Cargo.toml:1-20`：无外部 deps；features `default=["std","v1","decode"]`、`std=["alloc"]`、`alloc=[]`、`v1=["alloc"]`、`decode=["alloc"]`；lib 名 `gpsl0_core`。`traceveil-etl` 依赖 `gpsl0-core + serde + serde_json`（`gpsl0/traceveil-etl/Cargo.toml`）。
  - `gpsl0/gpsl0-ffi/Cargo.toml:1-12`：`crate-type=["staticlib","cdylib"]`，只依赖 `gpsl0-core` 与 `traceveil-etl`；没有 JNI 函数，全部是 `extern "C"` C ABI 导出。
  - `gpsl0-core/src/lib.rs:220-270`：`encode`支持 opts.version 1/2，`decode`按 magic 内 version 1/2 分派，`inspect_header`类似；v3 默认 encode 用 `version:2, model_id:Some(22)`（见 `gpsl0-ffi/src/lib.rs:146-179`）。iOS 只用到 `gpsl0_decode`、`gpsl0_free_result`、`tv_decode_gpz`、`tv_encode_gpz_v2`、`tv_compute_summary_json`、`gpsl0_encode_v3` 等；iOS 链接脚本可参考 `ios/build_gpsl0_ios.sh`（xcframework静态库），Android 改为每 ABI `.so`。
- **本次环境实测（只读检查）**：
  - `cargo --version` → `cargo 1.97.0 (c980f4868 2026-06-30)`；`rustc 1.97.0 (2d8144b78 2026-07-07)`。
  - `rustup target list --installed` 已安装 `aarch64-linux-android`（还装 thumbv7em、wasm、host）；**未安装** `armv7-linux-androideabi`、`x86_64-linux-android`、`i686-linux-android`。
  - `cargo-ndk` **未安装**（MISSING）；`rustup`/`cargo` 在 PATH。
  - Android SDK 位于 `C:\Users\mgt\AppData\Local\Android\Sdk`，`ndk/26.3.11579264` 存在；`android/app/build.gradle.kts` 的 minSdk=26/compileSdk=36/Kotlin JVM17；本次 recon 观察到依赖列表含 `kotlinx.serialization.json`、`okhttp`、`jna`(AAR) 等（其它 teammate 可能同时修改，以最终构建文件为准）；没有 BouncyCastle 项。
- **构建方式**：
  1. 安装 `cargo-ndk`（如 `cargo install cargo-ndk`，本次未执行）并 rustup 添加目标 ABI（release 至少 `armv7-linux-androideabi`、`aarch64-linux-android`、`x86_64-linux-android` 若模拟器/多 ABI；当前仅 arm64 可直接用现有 target + NDK clang/linker 手动配置）。NDK 26 可直接链接。
  2. `cargo ndk -t arm64-v8a -o android/app/src/main/jniLibs build --manifest-path gpsl0/Cargo.toml -p gpsl0-ffi --release`（示例，`--manifest-path`/输出需按实际 Gradle 布线；本环境未运行）。产物 `libgpsl0_ffi.so`；`staticlib` 也可 `.a` 链入 wrapper。
  3. **JNI 胶水**：`gpsl0-ffi` 当前没有 `Java_*` 导出，不能直接 `System.loadLibrary` 后调用 Kotlin 方法。两种选项：
     - A（推荐）：在 Rust 侧加一个薄 JNI bridge（`jni` crate 或手写 JNI 函数，属于后续实现改动），接收 `ByteArray`→`&[u8]` 调 `gpsl0_decode`/`tv_decode_gpz`→把 C buffer 拷贝成 Java `byteArray`/`intArray` 或直接返回解析后的 Kotlin `List<GpsPoint>`→finally 调 `gpsl0_free_result`。这样 Kotlin 不用接触裸指针；ABI 边界安全。
     - B：当前 Android 已引入 **JNA**（`net.java.dev.jna:jna` AAR，本次观察 `build.gradle` 行70/版本目录行18）；可用 JNA 接口映射 `gpsl0_decode(Pointer, int): Pointer`、`Pointer.getByteArray(0,total)`、`getInt(offset)`、`gpsl0_free_result(Pointer)` 调 `.so`，避免写 C/JNI。JNA 每次调用开销远高于直接JNI，但轨迹解码是用户触发文件操作（几十KB~MB）可接受；务必在 `finally` free，并注意 Java `int` 有符号映射 u32 length 需转 `Long`/`Int` 合理处理。JNA 对 32/64位均支持已打包 AAR，但需要把 `.so` 放到对应 jniLibs ABI 目录。若后续性能要求高再换 JNI。
  4. 必须最先复用/保持实现的导出：`gpsl0_decode`（GPSL0 v1/v3全量解码）、`gpsl0_free_result`、`gpsl0_inspect_header`（可选快速元数据）；`tv_decode_gpz`（GPZ V1/V2），`gpsl0_encode_v3`/`tv_encode_gpz_v2`（导出），`tv_compute_summary_json`（统计/概览）。Fog/MVT/region 属 ETL 地图功能不在本六个文件范围，但同一 `.so` 已包含，可后续复用。
- **必须 Kotlin 的密码学细节建议**：
  - P-224：BouncyCastle 提供 `secp224r1` 参数与点运算；验证 `d∈[1,n-1]`；公钥统一未压缩 `04||x||y` 57B；生成 epoch `now - now%900`；输出 LE epoch。若只是把 P-224 也放 Rust：仓库固件已有 `p224`/`sha2` 依赖，但 `gpsl0-ffi` **没有**导出 FindMy 函数；为新 FFI 额外引入密码库会扩大 native 面，不推荐仅为此。
  - SHA-256：Android JDK `MessageDigest` 内置，无需 BC；若自己算 KDF，直接 `BigInteger(1,u)` 对 `n-1` 取模再+1；`counter_be32` 用4字节大端；输出按大端字节序。`SK_i` 递推从 `SK0` 到目标 counter 可能很多步（GPS 时间与 epoch 差大），Android 只做展示/报告时要缓存。

### 12.3 推荐实现/测试顺序（供 Android 落地）

1. 纯 Kotlin 数据模型 + 帧编解码 + RPC codec，对照 `ProtocolTests.swift` 的帧/SysInfo/AgnssInfo/Profile 向量写 JVM 单测；不依赖蓝牙。
2. 抽象 `Transport`（`send(GattFrame)` + `Flow<ByteArray>` + 连接状态）使 `BleMuxClient` 可用假 transport 测试 RPC分片、超时、断开、bulk credit/watchdog；Android `BluetoothGattTransport` 只做 I/O。
3. 接真机做 MTU 协商/握手/遥测/列表/下载小文件/空文件（验证修复零字节 completion）/大文件（>16KB 触发多次 DOWN_CREDIT）/中止/断线。对固件 `tools/ble_sim` 或真机抓包核对。
4. EPO：纯 Kotlin manifest JSON/cache/select 单测；用可用 EPO bundle 对 EPOC 编码器做自解码/固件解码对拍；上传真机 LC76G（若硬件）。EPOC 流 CRC 与 72B record XOR 是首要用例。
5. CASIC：AID_INI 固定时间向量（1_760_000_000）和 parsePackets 测试；无硬件仅测试，实机验证上传/轮询（注意 >237B 包被跳过限制）。
6. GPZ：至少覆盖 `ProtocolTests` V2向量，再补 V1 full/delta 手工向量、混合版本/截断/坏 header/多字节 varint zigzag 极限；与 Rust FFI 输出逐点对比。GPSL0 v1/v3 用现有仓库样例/单元测试，Android 只通过 FFI 解码并核对 `GpsPoint`。
7. NMEA：GSV GB信号ID示例、PQTMEPE示例、GGA/RMC/GSA 空字段/负坐标/不支持talker、checksum不校验行为、多包拆在CRLF中间、>1024清空；GnssSkyModel stale 6.5s、sort、trend 1s/90上限、GSA inUse。
8. FindMy：priv=1→G 坐标测试；随机生成/打包/解包/JSON导出；真机写入(0x09)/读回(0x0A)/状态(0x0B)/电量重启后状态；注意设备无 `findmy` 时收到 `ERR_UNSUPPORTED` 正常降级。
9. 性能/安全：BLE 全部 I/O 与 JSON/crypto 移出主线程；密钥不进日志；超时/重连清理所有 pending 与 native buffer。

---

## 13. 测试与实现对照清单（Definition of Done）

- [ ] Mux 帧：byte0 高/低半字节；四种 channel；RPC 请求多帧 `MORE`、`seq=1..255` 跳0回绕；未知 channel/短帧忽略；无 CRC/加密字段。
- [ ] GATT：NUS UUID 正确；写 6E400002（no-response）与收 6E400003 notify 方向不混；单飞写队列；断开唤醒所有等待者；MTU 后在 `maxPayload` 范围内发。
- [ ] 扫描/连接：真实名/匿名名/RSSI 127→−99/0.65平滑/0.8s UI节流/12s prune/2s tick；连接失败与 remote disconnect 清理；autoReconnect 行为按产品决定并记录与 iOS 差异；Android 用 MAC 不用 iOS UUID。
- [ ] 13 个 RPC op 的 ID、payload、响应长度、默认5s（LIST_DIR 10s）、ERR 处理；HELLO cap 位正确；setTelemetry 默认 0x1F 与固件 sanitize 后匹配；telemetryStatus 缓存/force/重试。
- [ ] 63B SysInfo 全字段偏移/类型/NaN不崩溃；GpsState 0..5与未知回退0；日期有效性 year>=2020+dateTimeValid；live trail 阈值/裁剪/分段；日志250。
- [ ] Bulk down：OPEN payload 9B+path；初始credit16384；offset严格；8s watchdog刷新；>=8192补发累计grant；FIN/ERR优先级；offset错发ABORT；零长度/空文件完成无挂起；实际compressed flag忽略但按返回数据magic解码。
- [ ] Bulk up：UP_START26B flags/舍入/raw总长；maxChunk计算；credit 等待/扣减/ackedOffset忽略；错误处理与 abort；START10s/FINISH15s；EPOC压缩时 total_raw_bytes=解压长度；CASIC单帧整包与超长跳过记录；轮询间隔/deadline/结束条件。
- [ ] EPO：manifest/cache 文件、冷却900s、HTTP错误/字节重取一次/原子写/通知；72B XOR与SVID/hour；四档分类；threeDay manifest三源分支与fallback；distinct-hour计数；EPOC12B头/6B块头/位面转置/XOR prev/CRC32；raw LZ4；CRC覆盖原始72B按输出顺序。
- [ ] CASIC：AID_INI66B flags0x62/0x63、默认位置字段、2006 epoch/week/TOW Double、checksum u32模加忽略尾字节；parsePackets 噪声/坏校验/截断break/长度568；最多70包；UA与20s；上传跳过超长log。
- [ ] GPZ：0xFE/0xFF全量、0x00..0F V1 delta、0x10..1F V2 delta；V1×100归一化；zigzag LEB128最多5字节；curVer严格；截断/坏头返回前缀；V2测试向量；V2编码64 delta强制full；GPX转义/范围过滤。
- [ ] GPSL0：识别前5字节 `GPSL0`，不要被 Rust `GPL0` bug 误导；FFI 返回缓冲 total/body/status/layout/free；错误转中文 `GPSL0 解码失败: msg`；空输入抛错；统计兜底。
- [ ] NMEA：不验校验和；保留空字段；GSV4元组+可选末尾signalId；talker/PRN规则；信号名映射；GGA/RMC/GSA/PQTMEPE字段；sky model inUse/prune/sort/trend/TTFF/baseline/drift/sector公式。
- [ ] FindMy：28B标量范围；57B未压缩公钥；32B随机SK；900s对齐epoch；68B layout LE；JSON字段/hex小写；RPC分片写/读/状态；ERR处理；设备滚动密钥公式与限制；FMDN/EIK无实现需明确不做。
- [ ] 文档冲突已按源码裁定：不要混入 legacy `protocol_parity_spec` 的 0x01=LIST_DIR/0x07=START_AGNSS 等；旧 FindMy 0x0C/0x0D/0x0E 是 legacy 编号，Mux v2 是 0x09/0x0A/0x0B；旧 WRITE_FINDMY_KEYS 成功回1字节、Mux v2 回空；旧 telemetry 默认0x17 vs iOS发0x1F；旧 GET_AGNSS_INFO 16B/no timestamps vs Mux v2 支持24B。
