# BLE UART 文件传输协议

## 1. 简介

本文档定义了通过 BLE UART 服务在主机（例如电脑、手机）和 nRF52 设备之间进行文件传输的协议。该协议允许主机浏览设备内部 Flash 上的文件系统、打开文件、读取文件内容以及关闭文件。

## 2. 协议基础

### 2.1. 传输层

本协议基于 BLE UART 服务进行数据传输。所有数据包都通过 UART 的 TX 和 RX 特性进行交换。

### 2.2. 字节序

所有多字节数值字段（例如长度、偏移量）均采用**小端字节序 (Little Endian)**。

### 2.3. 通用数据包结构

#### 2.3.1. 命令包 (主机 -> 设备)

```
+--------------+-----------------+--------------------+
| CMD ID (1B)  | Payload Len (2B)| Payload (Variable) |
+--------------+-----------------+--------------------+
```

*   **CMD ID**: 命令标识符 (见 3. 命令与响应标识符)。
*   **Payload Len**: `Payload` 字段的长度（字节数）。
*   **Payload**: 命令特定的数据。

#### 2.3.2. 响应包 (设备 -> 主机)

```
+-----------------+--------------------+
| Payload Len (2B)| Payload (Variable) |
+-----------------+--------------------+
```

*   **Payload Len**: `Payload` 字段的长度（字节数）。
*   **Payload**: 响应特定的数据。操作的成功或失败通过 `Payload Len` 和 `Payload` 内容来推断。

### 2.4. MTU (最大传输单元) 注意事项

*   BLE 的 ATT_MTU 限制了单个 BLE 包的最大长度。典型值可能是 23 字节（默认）到 517 字节（协商后）。
*   本协议设计时，单个命令或响应包（包括头部）应尽量适应协商后的 MTU 大小，以避免分片。
*   对于可能超过 MTU 的数据传输（如 `read_chunk` 的响应），协议层面需要进行数据分块处理。`read_chunk` 命令本身就是为了解决这个问题。

## 3. 命令与响应标识符

| 命令名称              | CMD ID | 描述                     |
| :-------------------- | :----- | :----------------------- |
| `LIST_DIR`            | `0x01` | 列出目录内容             |
| `OPEN_FILE`           | `0x02` | 打开文件                 |
| `READ_CHUNK`          | `0x03` | 读取文件块               |
| `CLOSE_FILE`          | `0x04` | 关闭文件                 |
| `DELETE_FILE`         | `0x05` | 删除文件                 |
| `GET_SYS_INFO`        | `0x06` | 查询设备系统信息         |
| `START_AGNSS_WRITE`   | `0x07` | 开始 AGNSS 数据写入      |
| `WRITE_AGNSS_CHUNK`   | `0x08` | 写入 AGNSS 数据块        |
| `END_AGNSS_WRITE`     | `0x09` | 结束 AGNSS 数据写入      |
| `GPS_WAKEUP`          | `0x0A` | 手动触发 GPS 唤醒        |
| `GPS_KEEP_ALIVE`      | `0x0B` | 设置 GPS 持续开启时长    |
| `WRITE_FINDMY_KEYS`    | `0x0C` | 写入 Find My 密钥材料                  |
| `READ_FINDMY_KEYS`     | `0x0D` | 读取 Find My 密钥材料                  |
| `GET_FINDMY_STATUS`    | `0x0E` | 查询 Find My 状态                      |
| `OPEN_FILE_COMPRESSED` | `0x0F` | 按需将 `.gpz` 现场转成 GPSL0 v3 后打开 |
| `GET_AGNSS_INFO`       | `0x10` | 查询 AGNSS 协议与 Flash EPO 注入状态   |
| `READ_WINDOW`          | `0x11` | 流式窗口读取文件数据                   |
| `NMEA_STREAM`          | `0x12` | 手动开启 / 关闭 NMEA 透传（天线诊断）    |

## 4. 详细命令规范

### 4.1. `LIST_DIR`

*   **目的**: 列出指定目录下的文件和子目录。每次调用只返回一个文件或目录的信息。
*   **CMD ID**: `0x01`

#### 4.1.1. 命令包 (`LIST_DIR_CMD`)

*   **Payload**:
    ```
    +--------------------------+
    | Path Length (1B)         |
    +--------------------------+
    | Path (ASCII, Variable)   |
    +--------------------------+
    ```
    *   **Path Length**: `Path` 字段的长度。如果为 `0`，则表示列出根目录。
    *   **Path**: 要列出内容的目录路径，ASCII 编码。路径分隔符为 `/`。

#### 4.1.2. 响应包 (`LIST_DIR_RSP`)

*   **Payload**:
    ```
    +--------------------------+
    | More Flag (1B)           |
    +--------------------------+
    | Entry Type (1B)          |
    +--------------------------+
    | Name Length (1B)         |
    +--------------------------+
    | Name (ASCII, Variable)   |
    +--------------------------+
    // Optional: File Size (4B, Little Endian) if Entry Type is File
    +--------------------------+
    | File Size (4B)           |
    +--------------------------+
    ```
    *   **More Flag**:
        *   `0x00`: 目录中没有更多条目，这是最后一项。
        *   `0x01`: 目录中还有更多条目，可以再次发送 `LIST_DIR` 命令获取下一项。
    *   **Entry Type**:
        *   `0x00`: 文件 (File)
        *   `0x01`: 目录 (Directory)
    *   **Name Length**: `Name` 字段的长度。
    *   **Name**: 文件或目录的名称，ASCII 编码。
    *   **File Size**: (仅当 `Entry Type` 为文件时存在) 文件大小，单位字节，小端字节序。

*   **行为**:
    *   首次发送带有特定路径的 `LIST_DIR_CMD`，设备返回该目录下的第一个条目。
    *   如果 `More Flag` 为 `0x01`，再次发送相同路径的 `LIST_DIR_CMD` 时，设备简单地返回下一个条目。
    *   对于空目录，返回 `More Flag` 为 `0x00`，且不包含其他字段（`Payload Len` 为 `1`）。
    *   遍历目录尚未完成时，不得遍历其他目录。

### 4.2. `OPEN_FILE`

*   **目的**: 打开一个文件以供读取。设备一次只能打开一个文件。如果已有一个文件打开，则此命令会失败，除非先调用 `CLOSE_FILE`。
*   **CMD ID**: `0x02`

#### 4.2.1. 命令包 (`OPEN_FILE_CMD`)

*   **Payload**:
    ```
    +--------------------------+
    | File Path Length (1B)    |
    +--------------------------+
    | File Path (ASCII, Var)   |
    +--------------------------+
    ```
    *   **File Path Length**: `File Path` 字段的长度。
    *   **File Path**: 要打开的文件的完整路径，UTF-8 编码。

#### 4.2.2. 响应包 (`OPEN_FILE_RSP`)

*   **Payload** (如果成功):
    ```
    +--------------------------+
    | File Size (4B)           |
    +--------------------------+
    ```
    *   **File Size**: 文件总大小（字节），小端字节序。
*   **行为**:
    *   如果文件成功打开，响应包的 `Payload Len` 为 `4`，`Payload` 包含 `File Size`。
    *   如果文件不存在、无法打开或已有其他文件打开，响应包的 `Payload Len` 为 `0`。

### 4.3. `READ_CHUNK`

*   **目的**: 从当前打开的文件中读取一块数据。
*   **CMD ID**: `0x03`

#### 4.3.1. 命令包 (`READ_CHUNK_CMD`)

*   **Payload**:
    ```
    +--------------------------+
    | Offset (4B)              |
    +--------------------------+
    | Bytes to Read (2B)       |
    +--------------------------+
    ```
    *   **Offset**: 读取的起始偏移量（从文件开头计算，0-based），小端字节序。
    *   **Bytes to Read**: 希望读取的字节数，小端字节序。此值应小于等于 `ATT_MTU - (RSP Header Size)`。主机需要根据 BLE 的 MTU 来决定此值。

#### 4.3.2. 响应包 (`READ_CHUNK_RSP`)

*   **Payload**:
    ```
    +--------------------------+
    | Actual Bytes Read (2B)   |
    +--------------------------+
    | Data (Variable)          |
    +--------------------------+
    ```
    *   **Actual Bytes Read**: 实际读取到的字节数，小端字节序。
    *   **Data**: 读取到的文件数据。仅当 `Actual Bytes Read > 0` 时存在。
*   **行为**:
    *   如果读取成功，`Payload Len` = `2 + Actual Bytes Read`。`Actual Bytes Read` 为实际读取的字节数。
    *   如果 `Offset` 超出文件范围、没有文件被打开或发生其他读取错误，`Payload Len` 为 `2`，且 `Actual Bytes Read` 为 `0`。
    *   如果读取到文件末尾，`Actual Bytes Read` 会小于请求的 `Bytes to Read`。如果 `Offset` 就在文件末尾，`Actual Bytes Read` 为 `0` (此时 `Payload Len` 为 `2`)。
    *   主机应检查 `Actual Bytes Read` 来确定接收了多少数据。
    *   **MTU 处理**: 主机请求的 `Bytes to Read` 必须考虑到响应包的头部大小 (`RSP ID`, `Payload Len`, `Actual Bytes Read`)，确保整个响应包不超过 MTU。
        *   `Max Data per RSP = Negotiated_MTU - (1+2+2)` (RSP ID + Payload Len字段 + Actual Bytes Read 字段)
        *   主机请求的 `Bytes to Read` 应 `<= Max Data per RSP`。

### 4.4. `CLOSE_FILE`

*   **目的**: 关闭当前打开的文件。
*   **CMD ID**: `0x04`

#### 4.4.1. 命令包 (`CLOSE_FILE_CMD`)

*   **Payload**: 无。(`Payload Len` 为 `0`)

#### 4.4.2. 响应包 (`CLOSE_FILE_RSP`)

*   **Payload**: 无。(`Payload Len` 为 `0`)
*   **行为**:
    *   收到此响应包（`Payload Len` 为 `0`）即表示操作完成。设备应确保文件已关闭。

### 4.5. `DELETE_FILE`

*   **目的**: 删除指定路径的文件。仅支持删除文件，不支持删除目录。
*   **CMD ID**: `0x05`

#### 4.5.1. 命令包 (`DELETE_FILE_CMD`)

*   **Payload**:
    ```
    +--------------------------+
    | File Path Length (1B)    |
    +--------------------------+
    | File Path (ASCII, Var)   |
    +--------------------------+
    ```
    *   **File Path Length**: `File Path` 字段的长度。
    *   **File Path**: 要删除的文件完整路径，UTF-8 编码。

#### 4.5.2. 响应包 (`DELETE_FILE_RSP`)

*   **Payload**:
    *   成功: `Payload Len` 为 `0`，无内容。
    *   失败: `Payload Len` 为 `0`，无内容。
*   **行为**:
    *   如果文件删除成功，响应包 `Payload Len` 为 `0`。
    *   如果文件不存在、路径非法或删除失败，响应包 `Payload Len` 也为 `0`。
    *   主机可通过后续 `LIST_DIR` 命令确认文件是否已被删除。

### 4.6. `GET_SYS_INFO`

*   **目的**: 主机主动查询设备当前系统信息（如 GPS 状态、电池电压等）。
*   **CMD ID**: `0x06`

#### 4.6.1. 命令包 (`GET_SYS_INFO_CMD`)

*   **Payload**: 无（`Payload Len` 为 `0`）

#### 4.6.2. 响应包 (`GET_SYS_INFO_RSP`)

*   **版本说明**: 支持 V1 (50 字节) 和 V2 (63 字节) 两种格式，主机通过 payload 长度区分。

*   **V1 格式 (50 字节, master 分支)**:
    ```
    +--------------------------+
    | latitude (8B, double)    |
    +--------------------------+
    | longitude (8B, double)   |
    +--------------------------+
    | altitude (4B, float)     |
    +--------------------------+
    | satellites (4B, uint32)  |
    +--------------------------+
    | hdop (4B, float)         |
    +--------------------------+
    | speed (4B, float)        |
    +--------------------------+
    | course (4B, float)       |
    +--------------------------+
    | year (2B, uint16)        |
    +--------------------------+
    | month (1B, uint8)        |
    +--------------------------+
    | day (1B, uint8)          |
    +--------------------------+
    | hour (1B, uint8)         |
    +--------------------------+
    | minute (1B, uint8)       |
    +--------------------------+
    | second (1B, uint8)       |
    +--------------------------+
    | locationValid (1B, uint8)|
    +--------------------------+
    | dateTimeValid (1B, uint8)|
    +--------------------------+
    | batteryVoltage (4B, float)|
    +--------------------------+
    | gpsState (1B, uint8)     |
    +--------------------------+
    ```

*   **V2 格式 (63 字节, 当前版本)**:
    ```
    +--------------------------+
    | version (1B, uint8) = 2  |
    +--------------------------+
    | [上述 50 字节 legacy]    |
    +--------------------------+
    | keepAliveRemainingS      |
    | (2B, uint16)             |
    +--------------------------+
    | batteryPercent (1B, u8)  |
    +--------------------------+
    | isStationary (1B, u8)    |
    +--------------------------+
    | temperatureC (4B, float) |
    +--------------------------+
    | pressurePa (4B, float)   |
    +--------------------------+
    ```
    *   `version`: 版本号，V2 = 2
    *   `batteryPercent`: 电池百分比 (0-100)
    *   `isStationary`: 设备是否静止 (0/1)
    *   `temperatureC`: BMP280 温度（摄氏度）
    *   `pressurePa`: BMP280 气压（帕斯卡）
    *   `keepAliveRemainingS`：GPS keep-alive 剩余秒数，0 表示未激活

*   **行为**:
    *   主机发送 `GET_SYS_INFO` 命令，设备立即返回当前系统信息。
    *   响应包长度：V1 = 50 字节，V2 = 63 字节。
    *   字段均为小端字节序。

### 4.7. `START_AGNSS_WRITE`

*   **目的**: 开始 AGNSS 数据写入传输。
*   **CMD ID**: `0x07`

#### 4.7.1. 命令包 (`START_AGNSS_WRITE_CMD`)

*   **Payload (CASIC / L76K)**: 无（`Payload Len = 0`）。
*   **Payload (LC76G Flash EPO, 可选 26 字节小端)**:
    ```
    +------------+----------+----------------+-------------------+
    | Profile(1B)| Flags(1B)| TotalBytes(4B) | RefUtcSec (8B LE) |
    +------------+----------+----------------+-------------------+
    | RefLatE7 (4B i32 LE) | RefLonE7 (4B i32 LE) | RefAltDm (4B i32 LE) |
    +----------------------+----------------------+----------------------+
    ```
    *   `Profile`: `0` = 14 天满配 (`EPO_GR_3_1..5 + EPO_GAL_7 + EPO_BDS_3`)，`1` = 3 天全星座。
    *   `Flags`:
        *   bit 0 (`0x01`): `RefUtcSec` 有效（用于 `$PAIR590`）；
        *   bit 1 (`0x02`): `RefLatE7/LonE7/AltDm` 有效（用于 `$PAIR600`）；
        *   bit 2 (`0x04`): `FLAG_PIPELINED`，主机请求开启窗口流水线 ACK 模式（v1 CASIC 与 v2 LC76G Flash EPO 均支持）；
        *   bit 3 (`0x08`): `FLAG_COMPRESSED`，主机请求以无损 `EPOC v1`（`"EPC1"`）分块压缩格式流式上传（必须同时置位 `FLAG_PIPELINED`，仅 LC76G Flash EPO 支持）。
    *   `TotalBytes`: 即将写入的 AGNSS 数据总字节数（LC76G Flash EPO 为解压后原始 72 B 记录总字节数，须为 `72` 的整数倍且 `<= 368,640`）。

#### 4.7.2. 响应包 (`START_AGNSS_WRITE_RSP`)

*   **Payload**:
    *   未启用流水线或老固件成功时：为 `0` 字节（或 `[0x00]`）；
    *   启用 `FLAG_PIPELINED (0x04)` 且固件协商成功时：
        *   v1 CASIC：返回 `4` 字节小端 `[0x00, MaxWindowChunks(1B u8 = 32, 老固件 16), MaxChunkBytes(2B u16 LE = 128)]`（每窗口最多连续下发协商数目条完整 CASIC 消息）；
        *   v2 LC76G Flash EPO（未请求压缩）：返回 `4` 字节小端 `[0x00, MaxWindowChunks(1B u8 = 36, 老固件 18), MaxChunkBytes(2B u16 LE = 232)]`（恰好对齐 8 KiB = 2×4 KiB LittleFS 页；老固件为 4 KiB）；
        *   v2 LC76G Flash EPO（请求压缩且固件支持）：返回 `5` 字节 `[0x00, 36, 232 LE, 0x01(EPOC_V1)]`（不支持压缩的老固件仍返回 4 字节，主机自动退回未压缩流水线）；
    *   失败时：为 `1` 字节 `[err_code]`（`1=Storage`, `2=InvalidFormat`, `3=LowBattery`, `6=Busy`）。
*   **行为**: 收到成功响应即表示设备准备接收 AGNSS 数据；若第 5 字节为 `0x01`，主机先将原始 72 B 记录流编码为 `EPOC v1` 线缆流再按协商窗口大小（`MaxWindowChunks >= 36` 时 8 KiB，否则 4 KiB）分片传输（`WRITE_AGNSS_CHUNK_RSP` 的 `ReceivedBytes` 核对线缆压缩字节数）。

### 4.8. `WRITE_AGNSS_CHUNK`

*   **目的**: 传输一块 AGNSS 数据。
*   **CMD ID**: `0x08`

#### 4.8.1. 命令包 (`WRITE_AGNSS_CHUNK_CMD`)

*   **Payload**:
    ```
    +--------------------------+
    | Chunk Size / Flags (2B)  |
    +--------------------------+
    | Data (Variable)          |
    +--------------------------+
    ```
    *   **Chunk Size / Flags**: 小端 `u16`：
        *   bit 15 (`0x8000`) = `NO_ACK`（仅在 `START_AGNSS_WRITE` 成功协商流水线后生效）：置位时设备静默写入暂存并**不回发 Notify**；若窗内某静默包出错，固件会锁存错误码、忽略该窗后续 `NO_ACK` 包，并在窗尾同步包（或 `END_AGNSS_WRITE`）时统一上报；
        *   低 15 位 (`0x7FFF`) = `Data` 长度（字节）。非流水线模式下忽略 bit 15，直接按完整 16 位长度处理。
    *   **Data**: 要写入的 AGNSS 数据块（CASIC 单包，或 LC76G 原始 72 B EPO 记录流切片）。大小应考虑 MTU 与协商后的 `MaxChunkBytes` 限制。

#### 4.8.2. 响应包 (`WRITE_AGNSS_CHUNK_RSP`)

*   **Payload**:
    *   `NO_ACK (0x8000)` 置位时：**无响应**（不发送 Notify）；
    *   非流水线同步包成功时：为 `0` 字节（或 `[0x00]`）；
    *   流水线窗尾同步包（`NO_ACK = 0`）成功时：为 `5` 字节 `[0x00, ReceivedBytes(4B u32 LE)]`，用于主机核对累计接收字节数；
    *   失败时：为 `1` 字节 `[err_code]`。
*   **行为**:
    *   停等模式：收到成功响应即表示 AGNSS 数据块写入成功；
    *   流水线模式：主机每窗最多连发 `MaxWindowChunks - 1` 个 `NO_ACK` 分片 + 1 个同步分片（窗总字节建议对齐 `4096 B` / `8192 B`，使 LittleFS 刷盘恰好落在窗尾 ACK 前完成），待收到 5 字节 ACK 并校验 `ReceivedBytes` 一致后再发送下一窗。

### 4.9. `END_AGNSS_WRITE`

*   **目的**: 结束当前的 AGNSS 数据写入传输。
*   **CMD ID**: `0x09`

#### 4.9.1. 命令包 (`END_AGNSS_WRITE_CMD`)

*   **Payload**: 无（`Payload Len` 为 `0`）

#### 4.9.2. 响应包 (`END_AGNSS_WRITE_RSP`)

*   **Payload**: 成功时为 `0` 字节（或 `[0x00]`）；失败时为 `1` 字节 `[err_code]`。

*   **行为**:
    *   设备收到 `END_AGNSS_WRITE` 命令后，完成 AGNSS 数据暂存并唤醒 GNSS 任务。
    *   LC76G 侧在后台以 `0x04 0x24 ... 0xAA 0x44`（MsgID `1200/1201/1202`）注入 Flash EPO 并以 `$PAIR470` 回读校验，进度与结果可通过 `GET_AGNSS_INFO (0x10)` 轮询。

### 4.10. `GPS_WAKEUP`

*   **目的**: 手动触发 GPS 唤醒，模拟运动检测以启动 GPS 定位。
*   **CMD ID**: `0x0A`

#### 4.10.1. 命令包 (`GPS_WAKEUP_CMD`)

*   **Payload**: 无（`Payload Len` 为 `0`）

#### 4.10.2. 响应包 (`GPS_WAKEUP_RSP`)

*   **Payload**: 无（`Payload Len` 为 `0`）
*   **行为**:
    *   设备收到此命令后，会模拟运动检测信号。
    *   如果 GPS 当前处于关闭状态 (`S2_IDLE_GPS_OFF`)，会立即启动 GPS 并开始搜索定位。
    *   如果 GPS 已经在工作状态，会记录运动检测但不改变当前状态。
    *   收到响应包即表示唤醒命令已执行。

### 4.11. `GPS_KEEP_ALIVE`

*   **目的**: 设置 GPS 持续开启时长，在指定时间内阻止 GPS 因静止而关闭。
*   **CMD ID**: `0x0B`

#### 4.11.1. 命令包 (`GPS_KEEP_ALIVE_CMD`)

*   **Payload** (`2` 字节):
    | 字段              | 大小 (字节) | 类型       | 描述                                              |
    | :---------------- | :---------- | :--------- | :------------------------------------------------ |
    | `Duration`        | 2           | uint16\_LE | 持续开启时长（分钟）。`0` = 取消当前的 Keep-Alive。 |

#### 4.11.2. 响应包 (`GPS_KEEP_ALIVE_RSP`)

*   **Payload**: 无（`Payload Len` 为 `0`）
*   **行为**:
    *   设备收到此命令后，GPS 将在指定时间内保持开启，不因静止检测而进入 S2 休眠状态。
    *   如果 GPS 当前处于关闭状态 (`S2_IDLE_GPS_OFF`)，会立即启动 GPS 并开始搜索定位。
    *   在 Keep-Alive 期间，S1 搜星超时后不会进入 S2，而是继续重试。
    *   发送 `Duration = 0` 可立即取消 Keep-Alive，恢复正常功耗管理。
    *   Keep-Alive 到期后自动恢复正常状态机行为。

### 4.12. `WRITE_FINDMY_KEYS` (需要 `findmy` feature)

*   **目的**: 将 Find My 密钥材料写入设备 SD 卡并立即激活离线查找功能。
*   **CMD ID**: `0x0C`

#### 4.12.1. 命令包 (`WRITE_FINDMY_KEYS_CMD`)

*   **Payload** (`68` 字节):
    ```
    +--------------------------+
    | Private Key (28B)        |
    +--------------------------+
    | Symmetric Key (32B)      |
    +--------------------------+
    | Epoch (8B, uint64 LE)    |
    +--------------------------+
    ```
    *   **Private Key**: P-224 椭圆曲线私钥（28 字节）。
    *   **Symmetric Key**: 初始对称密钥 SK₀（32 字节），用于滚动密钥派生。
    *   **Epoch**: Unix 时间戳（秒），counter=0 的时间基准，小端字节序。

#### 4.12.2. 响应包 (`WRITE_FINDMY_KEYS_RSP`)

*   **Payload** (成功时):
    *   `Payload Len`: `1`
    *   `Success (1B)`: `0x01` 表示成功。
*   **Payload** (失败时):
    *   `Payload Len`: `0`（payload 大小不匹配或 SD 卡写入失败）
*   **行为**:
    *   设备将 68 字节密钥材料写入 SD 卡 `/FINDMY.KEY` 文件。
    *   写入成功后立即初始化 Find My 模块并开始 BLE 广播。
    *   密钥每 15 分钟基于 GPS 时间自动轮换。

### 4.13. `READ_FINDMY_KEYS` (需要 `findmy` feature)

*   **目的**: 从设备 SD 卡读取已存储的 Find My 密钥材料。
*   **CMD ID**: `0x0D`

#### 4.13.1. 命令包 (`READ_FINDMY_KEYS_CMD`)

*   **Payload**: 无（`Payload Len` 为 `0`）

#### 4.13.2. 响应包 (`READ_FINDMY_KEYS_RSP`)

*   **Payload** (已有密钥时):
    *   `Payload Len`: `68`
    *   内容格式与 `WRITE_FINDMY_KEYS` 的 payload 相同：`[Private Key: 28B][Symmetric Key: 32B][Epoch: 8B LE]`
*   **Payload** (无密钥时):
    *   `Payload Len`: `0`
*   **行为**:
    *   设备从 SD 卡 `/FINDMY.KEY` 文件读取密钥材料。
    *   如果文件不存在或读取失败，返回空响应。

### 4.14. `GET_FINDMY_STATUS` (需要 `findmy` feature)

*   **目的**: 查询 Find My 离线查找功能的当前状态。
*   **CMD ID**: `0x0E`

#### 4.14.1. 命令包 (`GET_FINDMY_STATUS_CMD`)

*   **Payload**: 无（`Payload Len` 为 `0`）

#### 4.14.2. 响应包 (`GET_FINDMY_STATUS_RSP`)

*   **Payload** (`1` 字节):
    ```
    +--------------------------+
    | Enabled (1B, uint8)      |
    +--------------------------+
    ```
    *   **Enabled**: `0x01` = Find My 已启用且正在广播，`0x00` = 未启用。

### 4.15. `OPEN_FILE_COMPRESSED`

*   **目的**: 打开文件并优先按需将 `.gpz` 快照在设备端压成 GPSL0 v3（单槽缓存 `/_dl.gl0`），后续通过 `READ_WINDOW` / `READ_CHUNK` 分块读取。
*   **CMD ID**: `0x0F`

#### 4.15.1. 命令包 (`OPEN_FILE_COMPRESSED_CMD`)

*   与 `OPEN_FILE_CMD` (`0x02`) 完全相同：`[Path Length: 1B] [File Path: UTF-8]`。

#### 4.15.2. 响应包 (`OPEN_FILE_COMPRESSED_RSP`)

*   与 `OPEN_FILE_RSP` (`0x02`) 完全相同：
    *   成功：`Payload Len` = `4`，`Payload` = `File Size` (`u32` LE)，表示随后 `READ_WINDOW` / `READ_CHUNK` 可读取的实际字节长度（可能是 GPSL0 v3 压缩流，也可能在降级时为原 `.gpz`）。
    *   失败（或老固件未实现 `0x0F`）：`Payload Len` = `0`；新主机收到空响应且连接仍有效时应自动回退到 `OPEN_FILE` (`0x02`)。

#### 4.15.3. 行为与降级策略

*   **Sibling 命中**：若请求 `.gpz` 且同日已存在 `.gpsl0` / `.gl0`，直接打开已压实文件。
*   **单槽缓存命中**：若上一次生成的 `/_dl.gl0` 对应同路径且原 `.gpz` 字节长度未变化，直接复用（零额外擦写），支持 BLE 断连重连后从原 `offset` 续传。
*   **现场压实**：仅读取当前已落盘的 `[0, snapshot_len)` 前缀做 2-pass GPSL0 v3 编码（不删除原 `.gpz`，不阻塞 1 Hz 写点）。
*   **自动降级为原文件**：非 `.gpz`、文件 `< 2048 B`、低电量、LittleFS 剩余空间不足 `max(64 KiB, snapshot_len / 2)` 或内部错误时，直接回退打开原文件；主机通过前 8 字节魔数 `"GPSL0\0\0\0"` 自动区分实际格式。

### 4.16. `GET_AGNSS_INFO`

*   **目的**: 查询固件支持的 AGNSS 协议类型、当前上传/注入状态、错误码及最近一次 `$PAIR470` 回读集数。
*   **CMD ID**: `0x10`

#### 4.16.1. 命令包 (`GET_AGNSS_INFO_CMD`)

*   **Payload**: 无（`Payload Len` 为 `0`）

#### 4.16.2. 响应包 (`GET_AGNSS_INFO_RSP`)

*   **Payload** (`16` 字节，小端字节序；不支持该命令的老固件返回 `0` 字节):
    ```
    +------------+-------------+----------+---------------+
    | Version(1B)| Protocol(1B)| State(1B)| LastError(1B) |
    +------------+-------------+----------+---------------+
    | TotalRecords (2B u16 LE) | SentRecords (2B u16 LE)  |
    +--------------------------+--------------------------+
    | VerifiedGps (2B u16 LE)  | VerifiedGlo (2B u16 LE)  |
    +--------------------------+--------------------------+
    | VerifiedGal (2B u16 LE)  | VerifiedBds (2B u16 LE)  |
    +--------------------------+--------------------------+
    ```
    *   `Version`: `1`
    *   `Protocol`: `0` = CASIC (L76K)，`1` = LC76G Flash EPO
    *   `State`: `0` = Idle，`1` = Uploading，`2` = Injecting，`3` = VerifiedOk，`4` = Failed
    *   `LastError`: `0` = None，`1` = StorageError，`2` = InvalidFormat，`3` = LowBattery，`4` = UartTimeout，`5` = VerifyMismatch，`6` = Busy
    *   `VerifiedGps/Glo/Gal/Bds`: 最近一次 `$PAIR470` 回读的各星座 6 小时集数。

### 4.17. `READ_WINDOW`

*   **目的**: 从当前打开的文件中连续流式读取一个窗口（默认 16 KiB，上限 32 KiB），由设备按 4 KiB 整页读盘并连续发送多条 Notify，替代逐包停等的 `READ_CHUNK`。
*   **CMD ID**: `0x11`

#### 4.17.1. 命令包 (`READ_WINDOW_CMD`)

*   **Payload** (`10` 字节，小端字节序):
    ```
    +--------------------------+--------------------------+----------------------+
    | Offset (4B u32 LE)       | WindowLen (4B u32 LE)    | MaxChunk (2B u16 LE) |
    +--------------------------+--------------------------+----------------------+
    ```
    *   `Offset`: 起始偏移量（0-based）。
    *   `WindowLen`: 请求窗口字节数，固件侧上限钳制为 `32768`（32 KiB）。
    *   `MaxChunk`: 单条 Notify 的最大数据负载，固件侧按 `min(req, att_mtu - 3 - 9, 235)` 钳制（`0` 表示默认 `235`）。

#### 4.17.2. 流式响应包 (`READ_WINDOW_RSP`)

*   每窗触发 1 至 N 条独立 GATT Notify，每条仍采用 `[PayloadLen: u16 LE][Payload...]` 外框封装，`Payload` 为：
    ```
    +--------------------+------------+---------------------+--------------------+
    | Offset (4B u32 LE) | Flags (1B) | DataLen (2B u16 LE) | Data (0..235 B)    |
    +--------------------+------------+---------------------+--------------------+
    ```
    *   `Offset`: 本包 `Data[0]` 对应的精确文件偏移量，主机据此实时检测乱序或丢包。
    *   `Flags`: bit 0 (`0x01`) = `DONE`（本窗最后一包），bit 1 (`0x02`) = `ERROR`（读盘错误，固定与 `DONE` 同置且 `DataLen = 0`）。
    *   **回退兼容**：不支持 `0x11` 的老固件会返回 `PayloadLen = 0` 的空外框；主机收到空包后缓存该连接不支持 `0x11`，立即回退到 `READ_CHUNK (0x03)`。

### 4.18. `NMEA_STREAM`

*   **目的**: 手动开启 / 关闭原始 NMEA 透传，用于天线与 C/N0 诊断。**默认关闭**：未开启时不复制、不排队、不发送任何字节，GPS 仍按原状态机休眠，不额外耗电。开启后设备在窗口内保持 GPS 唤醒，把选中的 NMEA 语句原样推送到专用的诊断特征上。
*   **CMD ID**: `0x12`
*   **适用范围**: v1（L76K）与 v2（LC76G-PA）相同；语句内容由接收机决定，设备不解析。

#### 4.18.1. 命令包 (`NMEA_STREAM_CMD`)

*   **Payload** (`0..4` 字节，小端字节序):
    ```
    +-------------+-------------+--------------------------+
    | On (1B)     | Mask (1B)   | Seconds (2B u16 LE, 可选) |
    +-------------+-------------+--------------------------+
    ```
    *   `On`: `1` = 开启，`0` = 立即关闭。
    *   `Mask`: 选择语句，`bit0` GSV、`bit1` GGA、`bit2` RMC、`bit3` GSA；`0` 或缺省 = `GSV | GGA`。
    *   `Seconds`: 窗口长度，缺省 `120`，钳制到 `1..=600`；到点自动关闭。
    *   空 Payload 视为非法请求，**不会**开启透传。

#### 4.18.2. 响应包 (`NMEA_STREAM_RSP`)

*   **Payload** (`2` 字节):
    ```
    +-----------------+-----------------+
    | Accepted (1B)   | Mask (1B)       |
    +-----------------+-----------------+
    ```
    *   `Accepted`: `1` = 已受理，`0` = 接收机任务命令队列已满，主机应重试（空 Payload 时恒为 `0`）。
    *   `Mask`: 实际生效的选择位；`Accepted = 0` 时为 `0`。

#### 4.18.3. 流式数据 (`NMEA_STREAM_DATA`)

*   走 NUS 的 `tx` 特征，用保留的帧类型区分：现有应答的外框是 `[PayloadLen: u16 LE][Payload...]`，透传帧用 **`PayloadLen = 1` + 载荷 `0x7F`**，后面紧跟原始 NMEA 语句：
    ```
    [0x01, 0x00][0x7F] + "$GPGSV,...,*hh\r\n"
    ```
*   **不破坏现有协议**：现有 `PayloadLen = 1` 的应答只有 `LIST_DIR` 末条、`START_AGNSS_WRITE`、`WRITE_FINDMY_KEYS`、`GET_FINDMY_STATUS`，载荷分别是 `0/1/2`；`0x7F` 不会被它们用到。且透传帧**只在主机发过 `0x12` 之后才出现**，不发 `0x12` 的主机永远不会收到它。
*   **一条 Notify = 一条完整 NMEA 语句 + `\r\n`**（原文，无额外头部）。语句最长 `128` 字节，`\r\n` 即分帧符；主机按 `\n` 拆分即可。
*   同时保留独立的诊断服务（`6e400020-…` / `6e400021-…`）供支持的客户端使用；iOS 上 `getPrimaryService` 返回 `CBError 2`（不支持），所以跨平台以 NUS 为准。
*   **背压**: 接收机每得到一个完整语句就投递一次，不等待 BLE。队列满时丢弃最旧的一条并计数，保证手机卡顿不会阻塞 GPS 串口。
*   **结束**: 窗口到期、主机关闭、BLE 断开、GPS 进入休眠，任一发生即停止推送；重新开启需再次发送本命令。

## 5. 流程示例
### 5.1. 列出根目录并读取文件 "/log.txt"


1.  **主机发送 `LIST_DIR` 命令 (列出根目录)**
    *   `CMD ID`: `0x01`
    *   `Payload Len`: `1` (Path Length 字段本身)
    *   `Payload`:
        *   `Path Length`: `0x01`
        *   `Path`: `/` (ASCII: `2F`)
    *   设备的根目录为 `/`，主机希望列出该目录下的所有文件和子目录。

2.  **设备发送一个或多个 `LIST_DIR_RSP` 响应包**
    *   主机持续接收，直到某个包的 `Finish Flag` 为 `0x01`。
    *   假设在这些响应中，主机找到了名为 "log.txt" 且类型为文件的条目。

3.  **主机发送 `OPEN_FILE` 命令 (打开 "/log.txt")**
    *   `CMD ID`: `0x02`
    *   `Payload Len`: `1 + 8` (File Path Length 字段 + "/log.txt" 的长度)
    *   `Payload`:
        *   `File Path Length`: `0x08`
        *   `File Path`: `/log.txt` (ASCII: `2F 6C 6F 67 2E 74 78 74`)

4.  **设备发送 `OPEN_FILE_RSP` 响应包**
    *   如果成功:
        *   `Payload Len`: `4`
        *   `Payload`: `File Size` (例如，如果文件大小为 1024 字节，则为 `00 04 00 00` 小端)
    *   如果失败 (例如文件不存在):
        *   `Payload Len`: `0`
    *   主机记录文件大小。

5.  **主机循环发送 `READ_CHUNK` 命令以读取文件内容**
    *   假设文件大小为 `TOTAL_FILE_SIZE`，主机选择一次读取 `CHUNK_SIZE` 字节 (需考虑 MTU)。
    *   **第一次读取:**
        *   `CMD ID`: `0x03`
        *   `Payload Len`: `6` (Offset 4B + Bytes to Read 2B)
        *   `Payload`:
            *   `Offset`: `0x00000000`
            *   `Bytes to Read`: `CHUNK_SIZE` (例如 `0x0080` 表示 128 字节)
    *   **设备发送 `READ_CHUNK_RSP` 响应包:**
        *   `Payload Len`: `2 + Actual Bytes Read`
        *   `Payload`:
            *   `Actual Bytes Read`: 实际读取的字节数 (例如 `0x0080`)
            *   `Data`: 文件数据
    *   主机将接收到的数据追加到本地缓冲区。
    *   **后续读取:**
        *   主机更新 `Offset` (上一轮 `Offset + Actual Bytes Read`)。
        *   继续发送 `READ_CHUNK_CMD` 直到读取完整文件 (总读取字节数达到 `TOTAL_FILE_SIZE` 或 `Actual Bytes Read` 为 0)。

6.  **文件读取完毕后，主机发送 `CLOSE_FILE` 命令**
    *   `CMD ID`: `0x04`
    *   `Payload Len`: `0`

7.  **设备发送 `CLOSE_FILE_RSP` 响应包**
    *   `Payload Len`: `0`
    *   主机确认文件已关闭。

### 5.2. 传输 AGNSS 数据到设备

1.  **主机发送 `START_AGNSS_WRITE` 命令 (开始 AGNSS 数据传输)**
    *   `CMD ID`: `0x07`
    *   `Payload Len`: `4` (Total Size)
    *   `Payload`:
        *   `Total Size`: AGNSS 数据的总大小 (例如 `0x00000800` 表示 2048 字节，小端)

2.  **设备发送 `START_AGNSS_WRITE_RSP` 响应包**
    *   `Payload Len`: `0`
    *   主机确认设备准备接收 AGNSS 数据。

3.  **主机循环发送 `WRITE_AGNSS_CHUNK` 命令传输数据**
    *   假设总数据大小为 `TOTAL_DATA_SIZE`，主机选择一次传输 `CHUNK_SIZE` 字节 (需考虑 MTU)。
    *   **第一次传输:**
        *   `CMD ID`: `0x08`
        *   `Payload Len`: `2 + CHUNK_SIZE` (Chunk Size + Data)
        *   `Payload`:
            *   `Chunk Size`: 当前块大小 (例如 `0x0080` 表示 128 字节)
            *   `Data`: AGNSS 数据的第一块
    *   **设备发送 `WRITE_AGNSS_CHUNK_RSP` 响应包:**
        *   `Payload Len`: `0`
    *   **后续传输:**
        *   继续发送 `WRITE_AGNSS_CHUNK_CMD` 直到传输完所有 AGNSS 数据。

4.  **数据传输完毕后，主机发送 `END_AGNSS_WRITE` 命令**
    *   `CMD ID`: `0x09`
    *   `Payload Len`: `0`

5.  **设备发送 `END_AGNSS_WRITE_RSP` 响应包**
    *   `Payload Len`: `0`

6.  **传输完成**
    *   设备将 AGNSS 数据发送给 GPS 模块以加速定位。

### 5.3. 手动触发 GPS 唤醒

1.  **主机发送 `GPS_WAKEUP` 命令**
    *   `CMD ID`: `0x0A`
    *   `Payload Len`: `0`
    *   `Payload`: 无

2.  **设备发送 `GPS_WAKEUP_RSP` 响应包**
    *   `Payload Len`: `0`
    *   设备会模拟运动检测，如果 GPS 处于关闭状态则立即启动 GPS 定位。

3.  **唤醒完成**
    *   GPS 开始工作，设备状态转换为定位搜索模式。

## 6. MTU 考虑

*   主机在 `WRITE_AGNSS_CHUNK` 命令中发送的数据大小应考虑 BLE MTU 限制。
*   推荐的最大数据块大小: `Negotiated_MTU - (1+2+2)` (CMD ID + Payload Len + Chunk Size)
*   对于典型的 BLE MTU (23-517 字节)，建议单个数据块不超过 100-500 字节。

## 7. 协议版本和兼容性

*   当前协议版本: 1.5
*   Find My 命令（0x0C-0x0E）需要固件编译时启用 `findmy` feature flag，未启用时设备不识别这些命令。
*   `OPEN_FILE_COMPRESSED` (`0x0F`) 请求/响应线格式与 `OPEN_FILE` (`0x02`) 完全一致。当打开 `.gpz` 文件且电量与剩余空间满足条件时，固件会在片内将当前 `.gpz` 前缀快照按需编码为 GPSL0 v3 并缓存在单槽临时文件 `/_dl.gl0` 中返回其大小；低电量、低存储、小文件（`< 2048 B`）或非 `.gpz` 时自动退化为直接打开原文件。主机通过前 8 字节魔数 `"GPSL0\0\0\0"` 区分实际返回载荷格式，并在收到老固件空响应时回退到 `OPEN_FILE` (`0x02`)。
*   `GET_AGNSS_INFO` (`0x10`) 对老固件返回空包时主机应自动回退到 CASIC (`0x07` 无载荷)。
*   `READ_WINDOW` (`0x11`) 与 `OPEN_FILE` (`0x02`) / `OPEN_FILE_COMPRESSED` (`0x0F`) 正交组合；老固件返回空包时主机自动回退 `READ_CHUNK` (`0x03`)。
*   新增功能保持向后兼容，不影响现有的文件读取和 AGNSS 功能。
