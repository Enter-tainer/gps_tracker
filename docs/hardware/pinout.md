# 引脚映射 / Pinout

三份来源，互相印证：

1. **固件**（权威）：[`firmware/src/board/mod.rs`](../../firmware/src/board/mod.rs)、[`v1.rs`](../../firmware/src/board/v1.rs) 与 [`v2.rs`](../../firmware/src/board/v2.rs) 定义了 v1 / v2.1 的 MCU 侧引脚与外设；
2. **PCB 网表**：从 `hardware/pcb/nrf52840 gps tracker/pcb/PCB_meshtastic nrf52840 prototype.epcb2` 的 PCB 数据中读出「焊盘 → 网络」；
3. **原理图**：工程内 `Sheet_1` 页。

## 1. v1 MCU 侧（nRF52840，`board/v1.rs`）

| 功能 | `v1.rs` 字段 | nRF52 引脚 | 网络名 | 连接对象 | 备注 |
| --- | --- | --- | --- | --- | --- |
| 状态 LED | `led` | `P0.15` | — | ProMicro 模块板载 LED | 固件只做了 `Output`，未主动闪烁 |
| 用户按键 | `button` | `P1.00` | `USR` | 轻触键 `UUSR` | `Input` + `Pull::Up`，低电平有效；短/长/超长按见 `button.rs` |
| GPS RX | `gps_uart_rx` | `P0.22` | `GPSTX` | L76K 模块 TX | 115200 8N1（初始化阶段先用 9600） |
| GPS TX | `gps_uart_tx` | `P0.20` | `GPSRX` | L76K 模块 RX | 固件用 CASIC 指令把模块切到 115200 / 5 Hz |
| GPS 电源使能 | `gps_en` | `P0.24` | `GPSEN` | L76K 电源使能脚 | 高 = 上电；S2 空闲态整段断电 |
| I2C SDA | `i2c_sda` | `P1.04` | `SDA` | OLED / BMP280 / LIS3DHTR | 三者共用一条总线，固件加锁串行访问 |
| I2C SCL | `i2c_scl` | `P0.11` | `SCL` | 同上 | — |
| SPI MISO | `spi_miso` | `P0.02` | `MISO` | microSD `U10` | 实机使用 `SPI2`（8 MHz，规避 SPIM3 Errata 195）；仅 `sim` 模拟器构建使用 `SPI3` |
| SPI MOSI | `spi_mosi` | `P1.15` | `MOSI` | microSD `U10` | — |
| SPI SCK | `spi_sck` | `P1.11` | `SCK` | microSD `U10` | — |
| SPI CS | `spi_cs` | `P1.13` | `CS` | microSD `U10` | 软件片选 |
| 电池采样 | `battery_adc` | `P0.31` | `ADC` | 200k/300k 分压 | SAADC，12 bit，`0.6V/GAIN1_6` |
| 3V3 轨使能 | `v3v3_en` | `P0.13` | `3V3` | 3.3V 轨 | 固件启动即拉高保持供电 |
| 预留串口 RX | `serial2_rx` | `P0.06` | — | 未连接 | 固件 `drop()`，预留 |
| 预留串口 TX | `serial2_tx` | `P0.08` | — | 未连接 | 同上 |

> `BUSY` 与 `IRQ` 两个网络接到了 ProMicro 模块的焊盘上，但 **v1.0 固件没有使用**：
> 加速度计 `INT1/INT2` 在 PCB 上是悬空的，运动检测靠固件轮询；OLED 走 I2C，不需要 BUSY。

## 2. ProMicro nRF52840 模块焊盘 → 网络

PCB 网表中 `C2`（模块）的 26 个焊盘对应关系（1 脚位置以 PCB 丝印为准）：

| 焊盘 | 网络 | 焊盘 | 网络 |
| --- | --- | --- | --- |
| 1 | `BAT` | 14 | 未连接（自动网络名 `$1N7062`） |
| 2 | `BAT` | 15 | `SDA` |
| 3 | `GND` | 16 | `SCL` |
| 4 | `RSTPORT` | 17 | `USR` |
| 5 | `3V3` | 18 | `GPSEN` |
| 6 | `ADC` | 19 | `GPSTX` |
| 7 | `BUSY` | 20 | `GPSRX` |
| 8 | `MISO` | 21 | `RXEN`（预留，仅接模块） |
| 9 | `MOSI` | 22 | `GND` |
| 10 | `CS` | 23 | `GND` |
| 11 | `SCK` | 24 | 未连接 |
| 12 | `IRQ` | 25 | 未连接（自动网络名 `$1N427`） |
| 13 | `RST` | 26 | `GND` |

## 3. I2C 地址

| 器件 | 地址 | 说明 |
| --- | --- | --- |
| `U11` LIS3DHTR | `0x18` | SA0 接 GND |
| `U4` BMP280 | `0x76` | SDO 接 GND（`I2CAddress::SdoGrounded`） |
| `OLED1` SSD1306 | `0x3C` | 4P 模块默认地址 |

三个地址不冲突，可挂在同一组 `SDA`/`SCL` 上。

## 4. 平台外设资源占用（固件角度）

| 资源 | 用途 |
| --- | --- |
| `UARTE0` | GPS 串口（115200，`BufferedUarte`） |
| `TWISPI0` | I2C（OLED / BMP280 / LIS3DHTR） |
| `SPI2` | microSD（实机 8 MHz，规避 nRF52840 SPIM3 Errata 195；仅 `--features sim` 下为 `SPI3`） |
| `SAADC` | 电池电压 |
| `TIMER1` + `PPI_CH8/CH9` + `PPI_GROUP1` | Embassy 时间驱动（MPSL / SDC 占用了 RTC0、TIMER0，故用 RTC1 / TIMER1） |
| `USBD` | USB MSC（直读 TF 卡）+ UF2 bootloader |

## 5. v2.1 引脚映射速览（`board/v2.rs`）

v2.1 硬件（ProMicro nRF52840 + Quectel LC76G (PA) + W25Q128 NOR + LIS2DW12TR + 双电源域 `3.3V_AON` / `3.3V_SW`）的权威定义在 [`firmware/src/board/v2.rs`](../../firmware/src/board/v2.rs)，完整逐脚网表、供电域与睡眠引脚约束见 [`docs/design-v2.1-final.md`](../design-v2.1-final.md) §3–§5：

| 功能块 | 外设实例 | 电源域 | nRF52 引脚 | 说明 |
| --- | --- | --- | --- | --- |
| `3.3V_SW` 门控 | GPIO | — | `P0.13` | 高 = 上电，深睡必须 `Output LOW` |
| 状态 LED / 用户键 | GPIO | — | `P0.15` / `P1.11` | `P1.11` 低有效（内上拉） |
| 电池采样 | `SAADC` | `VBAT` | `P0.31` (AIN7) | 1MΩ / 1MΩ + 100nF 常接分压（`Vbat = Vadc × 2`） |
| GNSS (`LC76G PA`) | `UARTE0` + `TIMER1` | `3.3V_SW` + `V_BCKP` | `RX=P0.08`, `TX=P0.06` (经 `R14` 1kΩ), `RST_N=P0.02`, `EN=P1.13` | `P1.13` 在 LC76G 上为 RESERVED，必须恒高阻；`P0.02` 拉低 ≥100ms 退出 Backup |
| OLED (SSD1306) | `TWISPI1` | `3.3V_SW` | `SDA=P1.04`, `SCL=P0.11` | 地址 `0x3C`；断 `3.3V_SW` 后拉低 ~200ms 泄放再置高阻 |
| NOR Flash (`W25Q128`) | `SPI2` | `3.3V_AON` | `SCK=P0.17`, `MOSI=P0.20`, `MISO=P0.22`, `CS=P1.06` | 深睡时 `SCK`/`MOSI` 驱动 `Output LOW`，`MISO`/`CS` 置高阻（`R10` 外上拉） |
| IMU (`LIS2DW12TR`) | `TWISPI0` | `3.3V_AON` | `SDA=P1.00`, `SCL=P0.24`, `INT1=P1.15`, `INT2=P0.10` | 地址 `0x19`（`SA0→3.3V_AON`）；`P0.10` 需 UICR `nfc-pins-as-gpio` |

## 6. 自己核对的方法

- 看固件：[`firmware/src/board/v1.rs`](../../firmware/src/board/v1.rs) 与 [`firmware/src/board/v2.rs`](../../firmware/src/board/v2.rs) 的 `Board::new()`，字段名即功能；跨板约束见 [`firmware/src/board/mod.rs`](../../firmware/src/board/mod.rs) 与 [`caps.rs`](../../firmware/src/board/caps.rs)。
- 看硬件：用 EasyEDA Pro 打开 `hardware/pcb/nrf52840 gps tracker/nrf52840 gps tracker.eprj3` 里的 v1 PCB 或 v2.1 `PCB1.epcb2`，点焊盘高亮网络；
  或者直接用文本编辑器搜 `.epcb2` 里的 `PAD` / `PAD_NET` 记录查看网络名。
- 改板：如果换了模块或改了引脚，更新对应版本的 `board/v1.rs` 或 `board/v2.rs` 的 `Board` 结构体即可，其余驱动都从 `Board` 取引脚。
