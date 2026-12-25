# Traceveil BLE 多路复用协议 v2

## 1. 概述

本协议在**单一 Nordic UART Service (NUS)** 上通过固定 **3 字节帧头**复用 4 个逻辑通道：控制 RPC、滑动信用文件下载、滑动信用星历上传、以及设备主动遥测推送（系统状态 + NMEA）。

设计目标：
- **单一 GATT 服务不变**：仅使用 `6e400001-b5a3-f393-e0a9-e50e24dcca9e`（`rx = 6e400002` 写，`tx = 6e400003` 通知），不新增 GATT Service/Characteristic，彻底避免 iOS CoreBluetooth GATT 缓存与 Bluefy 多服务/多特征兼容问题。
- **利用 BLE GATT 原生分包**：每个 GATT 包（`WriteWithoutResponse` / `Notify`）即一个完整帧，不再依赖易失步的字节流解析。
- **零死锁并发**：前端写锁仅保护单次 GATT 写（<1 ms），接收端按 `(ch, seq)` 精确分发；固件端由单一 TX 仲裁任务按严格优先级 `RPC/控制 > BULK_DOWN > SysInfo > NMEA` 发送通知。
- **低功耗默认推送**：连接后默认开启 1 Hz `SysInfo` 推送与**被动模式** NMEA 转发（仅在 GPS 已唤醒时顺手转发，<0.1 mA，绝不唤醒 GPS）；天线测量时可按需申请有时限的强制唤醒租约。

---

## 2. 通用帧结构（所有多字节整数字段均为 Little Endian）

每个 GATT 包（双向）共享相同的 3 字节帧头：

```text
 0                   1                   2                   3..N
+-------------------+-------------------+-------------------+------------------+
| ch (4b) | flags(4)|      op (u8)      |     seq (u8)      |  payload (Var)   |
+-------------------+-------------------+-------------------+------------------+
```

- **`ch`（高 4 bit）**：
  - `0` = `CH_RPC`：短请求/响应控制通道（`seq = 1..255`，响应原样回显 `op` 与 `seq`）
  - `1` = `CH_BULK_DOWN`：文件下载流（`seq = xfer_id`）
  - `2` = `CH_BULK_UP`：AGNSS / EPO 上传流（`seq = xfer_id`）
  - `3` = `CH_TELEM`：设备主动推送（`seq = 0`）
- **`flags`（低 4 bit）**：
  - `0x01` `FLAG_FIN`：流结束 / EOF
  - `0x02` `FLAG_ERR`：错误帧，`payload[0]` 为统一错误码 `ErrCode (u8)`
  - `0x04` `FLAG_MORE`：分片续传（同 `(ch, op, seq)` 拼接，直到 `FLAG_MORE = 0`）
  - `0x08` `FLAG_RESP`：响应方向标志
- **统一错误码 `ErrCode`**：
  `1=INVALID_ARG`, `2=NOT_FOUND`, `3=BUSY`, `4=STORAGE`, `5=LOW_BATTERY`, `6=OFFSET_MISMATCH`, `7=ABORTED`, `8=UNSUPPORTED`, `9=INTERNAL`。

---

## 3. 通道定义

### 3.1 `CH_RPC (0)`

| Op | 名称 | 请求 Payload | 响应 Payload (`FLAG_RESP`) |
| :--- | :--- | :--- | :--- |
| `0x01` | `OP_HELLO` | `[proto_ver=2]` | `[proto_ver:u8][att_mtu:u16][max_payload:u16][caps:u32]` |
| `0x02` | `OP_SET_TELEMETRY` | `[sysinfo_ds:u8][nmea_mask:u8][nmea_wake_s:u16]` | `[sysinfo_ds:u8][nmea_mask:u8][wake_active:u8]` |
| `0x03` | `OP_GET_SYS_INFO` | 空 | 63 B V2 `SystemInfo` |
| `0x04` | `OP_LIST_DIR` | `[path UTF-8]`（空=`/`） | 多帧打包条目（`FLAG_MORE` 续帧）：`[is_dir:u8][name_len:u8][name][size?:u32]` |
| `0x05` | `OP_DELETE_FILE` | `[path UTF-8]` | 空或 `ERR` |
| `0x06` | `OP_GPS_WAKEUP` | 空 | 空 |
| `0x07` | `OP_GPS_KEEP_ALIVE` | `[minutes:u16]`（0=取消） | 空 |
| `0x08` | `OP_GET_AGNSS_INFO` | 空 | 24 B `AgnssInfo` V2：`[version:u8][protocol:u8][state:u8][last_error:u8][total_records:u16][sent_records:u16][verified_sets:u16×4][start_utc:u32][expires_utc:u32]` |
| `0x09` | `OP_WRITE_FINDMY_KEYS` | 68 B 密钥材料（自动分片） | 空或 `ERR` |
| `0x0A` | `OP_READ_FINDMY_KEYS` | 空 | 68 B 密钥材料或 `ERR(NOT_FOUND)` |
| `0x0B` | `OP_GET_FINDMY_STATUS` | 空 | `[enabled:u8]` |
| `0x0C` | `OP_GET_PROFILE` | 空 | `[profile:u8]`（`0=Auto`, `1=Walk`, `2=Flight`） |
| `0x0D` | `OP_SET_PROFILE` | `[profile:u8]` | `[profile:u8]` 或 `ERR(INVALID_ARG)` |
| `0x0E` | `OP_GET_BRIGHTNESS` | 空 | `[mode:u8]`（`0=Auto`, `1=Dim`, `2=Normal`, `3=Bright`） |
| `0x0F` | `OP_SET_BRIGHTNESS` | `[mode:u8]` | `[mode:u8]` 或 `ERR(INVALID_ARG)` |

- `OP_HELLO.caps`：`bit0` Board v2、`bit1` LC76G Flash EPO、`bit2` EPOC v1 压缩、`bit3` Find My、`bit4` NMEA Tap、`bit5` GPSL0 下载压缩、`bit6` 导航模式 Profile 切换、`bit7` OLED 亮度模式控制（含自动日夜亮度 + 息屏前渐暗）。
- `OP_SET_TELEMETRY`：
  - `sysinfo_ds`：0.1 s 单位（`0` 关闭，非零钳制 `5..=100`，默认 `10` = 1.0 s）。
  - `nmea_mask`：`bit0` GSV (`0x01`)、`bit1` GGA (`0x02`)、`bit2` RMC (`0x04`)、`bit3` GSA (`0x08`)、`bit4` PQTMEPE (`0x10`)（`0` 关闭；前端默认 `0x1F` = GSV + GGA + RMC + GSA + PQTMEPE）。
  - `nmea_wake_s`：`0` = **被动模式**（仅在 GPS 已醒着时转发，绝不唤醒 GPS）；`>0` = 强制唤醒并保持 `clamp(1..=600)` 秒，到期自动退回被动模式。

### 3.2 `CH_BULK_DOWN (1)` — 滑动信用文件下载 (`seq = xfer_id`)

- `0x01 DOWN_OPEN (H→D)`：`[flags(bit0=prefer_compressed)][start_offset:u32][init_credit:u32][path UTF-8]`
  → 设备回 `DOWN_OPEN (FLAG_RESP)`：`[total_size:u32][actual_flags:u8]`（或 `ERR`），并立即在 `credit > 0` 内流式发送 `DOWN_DATA`。
- `0x02 DOWN_CREDIT (H→D)`：`[add_bytes:u32]`（主机每收 8 KiB 补发信用，保持零 RTT 空档）。
- `0x03 DOWN_DATA (D→H)`：`[offset:u32][raw_bytes...]`（总开销仅 7 B/包；EOF 置 `FLAG_FIN`，读错置 `FLAG_FIN|FLAG_ERR`）。
- `0x04 DOWN_ABORT (H→D)`：立即中止下载、清空待发缓冲、关闭文件并回 `DOWN_ABORT (FLAG_RESP)`。

### 3.3 `CH_BULK_UP (2)` — 滑动信用 AGNSS / EPO 上传 (`seq = xfer_id`)

- `0x01 UP_START (H→D)`：`[profile:u8][flags:u8][total_bytes:u32][ref_utc:u64][lat_e7:i32][lon_e7:i32][alt_dm:i32]`
  → 设备回 `UP_START (FLAG_RESP)`：`[init_credit:u32][max_chunk:u16][compressed:u8]`。
- `0x02 UP_DATA (H→D)`：`[offset:u32][chunk_bytes...]`（主机在 `credit > 0` 内连续下发）。
- `0x03 UP_CREDIT (D→H)`：`[acked_offset:u32][add_credit:u32]`（v2 每刷 4 KiB LittleFS / v1 每收 2 KiB CASIC 补发信用；出错回 `FLAG_ERR`）。
- `0x04 UP_FINISH (H→D)`：提交并唤醒 GNSS 注入，回 `FLAG_RESP` 或 `ERR`。
- `0x05 UP_ABORT (H→D)`：中止上传并清理状态。

### 3.4 `CH_TELEM (3)` — 设备主动推送 (`seq = 0`)

- `0x01 TELEM_SYS_INFO`：63 B V2 `SystemInfo`（超小 MTU 自动 `FLAG_MORE` 分片；下载期间仍可低带宽照常推送）。
- `0x02 TELEM_NMEA`：原始 NMEA UTF-8 文本（按 `max_payload - 3` 自动切分，`\r\n` 分行；大文件下载/上传期间自动暂停，结束后自动恢复）。
