# Traceveil v2.1 硬件设计

> 本文是**唯一现行版本**，描述当前原理图（`sch/TraceveilV2/` 四页）与将要投板的 PCB。
> 不含历史版本、变更记录或已废弃方案。

## 0. 概况

| 项 | 值 |
| --- | --- |
| 主控 | nRF52840 ProMicro（nologo.tech），26 pad |
| 供电 | 1500mAh 3.7V 软包（自带保护板），经 J1 接入 |
| 板框 | 95.0 × 30.0 mm，四角 R2，1.6 mm 厚 |
| 叠层 | 4 层（嘉立创 JLC04161H-7628） |
| 外设 | Quectel LC76G (PA) GPS（Pin-to-Pin 兼容 L76K）+ 20×20×4 陶瓷贴片天线、W25Q128 NOR、LIS2DW12TR / LIS3DHTR（二选一，首板装 U2A LIS2DW12TR）、0.96" OLED |
| 器件数 | **35 个**（其中 DNP 1 个：U2B） |
| 网络数 | **26 个**，零匿名网络 |
| 阻容封装 | 电阻全 0603；10µF / 4.7µF / 1µF / 100nF 全 0805；33pF 0603 C0G |

单位：原理图 1 单位 = 10 mil；封装尺寸 mm。

---

## 1. 电源架构

```
BAT1 1500mAh 软包（带保护板）
 ├─ B+ ──┬─ VBAT ─→ M1.B+ / M1.RAW（主控 + 充电输入）
 │       ├─ VBAT ─→ U1.RT9080N.VIN / EN
 │       └─ VBAT ─→ R5 1MΩ → BAT_ADC → R6 1MΩ → GND（常接低功耗分压 + C9 100nF）
 └─ B− ───────────→ GND

U1 RT9080N-33GJ5（常开，Iq 2µA typ / 4µA max）── 3.3V_AON
 ├─ U2A / U2B 加速度计（VDD + VDD_IO + CS + SA0，二选一，首板装 U2A LIS2DW12TR）
 ├─ U4 LC76G (PA).V_BCKP（经 R1 100Ω）
 ├─ U3 W25Q128 VCC（深度休眠 1µA typ）
 └─ 上拉 R2/R3（ACC I²C）、R10/R11/R12（Flash）

M1.5 = 模块板载 LDO 输出（P0.13 门控）── 3.3V_SW
 ├─ U4 LC76G (PA).VCC
 ├─ J2 OLED.VCC
 └─ R8/R9（OLED I²C 上拉）

GPS_EN (M1.P1.13) ──→ U4.pin5 RESERVED（LC76G 必须保持高阻悬空；仅回退 L76K 时为 WAKEUP）
GPS_RST (M1.P0.02) ──→ U4.pin9 RESET_N（LC76G 退出 Backup 唤醒脚，拉低 ≥100ms）
```

### 1.1 三种供电状态

| 场景 | 3.3V_SW (P0.13) | GPS_EN | 说明 |
| --- | --- | --- | --- |
| 深睡 / 屏灭待机 | **关** | 悬空高阻（强制） | 先发 `$PAIR650,0*25` 进备份再关 P0.13；GPS 落备份域（V_BCKP ≈13µA），热启动 + EASY 3 天离线星历 |
| 操作 / 亮屏 | 开 | 悬空高阻（强制） | OLED 工作；若不定位则发 `$PAIR650,0*25`（Backup 休眠，需定位时拉低 GPS_RST ≥100ms 唤醒）或 `$PAIR003*39`（软停引擎） |
| 追踪记录 | 开 | 悬空高阻（强制） | LC76G (PA) 常规连续 ~10mA，或开 ALP 模式（`$PAIR732,1*21`）~5.5mA；Flash 记录 |

> 屏灭待机依然**直接关 P0.13**（省去模块板载 LDO Iq 与 OLED 静态电流）；且因 LC76G 无 WAKEUP 脚，不存在 L76K 下拉 WAKEUP 导致的 50~600µA 灌流。

### 1.2 功耗账

**S_deep（P0.13 低、GPS 落备份域、System ON + WFI + RTC）**

| 轨 | 项 | typ | max | 依据 |
| --- | --- | --- | --- | --- |
| 3.3V_AON | U1 RT9080N Iq | 2.0µA | 4.0µA | 手册 |
| | U1 SNS 内部链路 | 0.55µA | 0.55µA | §8 第 4 条 |
| | W25Q128 DPD | 1.0µA | **20µA** | 若没进 DPD：10/60µA |
| | U2A LIS2DW12TR LP1 1.6Hz | 0.38µA | 1.0µA | 手册仅给 typ `0.38µA`；LP1 12.5Hz typ `1.6µA`，LP1 400Hz 双击模式约 `10~15µA` |
| | GPS V_BCKP（LC76G PA，经 R1） | 13.0µA | 13.0µA（手册无 max） | 手册；若回退 L76K 为 `8.0µA` |
| | 电容漏电 | 0.05µA | 0.2µA | IR ≥500MΩ·µF |
| | **AON 小计** | **17.0µA** | **38.8µA** | |
| VBAT | 电量分压（R5/R6 = 1M+1M 常接） | 1.85µA（@3.7V） | 2.1µA（@4.2V） | 无温漂漏电、零开关器件 |
| 模块 | 实测（P0.13 拉低、3V3=0V、引脚全高阻、停时钟、WFI） | **≈5µA**（`VBAT > 3.4V`） | **≈50µA**（`VBAT ≤ 3.4V`） | 已定位：`VBAT > 3.4V` 时 REG0 正常工作实测 **≈5µA**；`VBAT ≤ 3.4V` 逼近压差后升至 ≈50µA。见 §9.3 |
| | 内部电池分压（P0.04，电阻 NC） | 0 | 0（若贴了 ~210µA） | 来料核对 |
| **整机 S_deep** | | **≈23.9µA**（`>3.4V`） | **≈68.8µA**（`≤3.4V`） | = AON 17.0 + 模块 5（`>3.4V`）/ 50（`≤3.4V`）+ 分压 1.85 |

> **电芯账本**还要再加：保护板 3µA + 自放电等效 21~42µA（在 J1 之内、电流表之外）。
> 对外标称写「**`VBAT > 3.4V` 时 AON 支路 17.0µA + 模块实测 ~5µA + 电量分压 1.85µA ≈ 整机 23.9µA**（`VBAT ≤ 3.4V` 低电段模块升至 ~50µA，整机 ≈68.8µA）」。

> **睡眠形态（已定：System ON + WFI + RTC）：**
>
> **关键事实：模块的 3.3V LDO 只喂载板的 GPS/OLED，nRF 自己始终由 VDDH 供电。** 所以「P0.13 低（关外设）+ nRF 继续跑 BLE 广播」可以同时做到。
>
> **已实测定位**：模块在「P0.13 拉低、3V3=0V、引脚全高阻、停时钟、WFI」下，**电池电压 `> 3.4V` 时实测仅 ≈5µA**；只有当 `VBAT ≤ 3.4V`（逼近 `REG0` 3.3V 输出压差区）时才会升至 ≈50µA。
>
> 产品主固件采用 **System ON + WFI + RTC** 形态（非 System OFF）；`bench/power-off` 末尾的 `wfi()` 死循环测的正是这一静态，如需单独测真 System OFF（如运输/仓储模式）需换成 `POWER.systemoff()` 并拔 SWD。

**S_on（3.3V_SW 开、LC76G Backup 休眠、屏灭）**

| 项 | typ | max |
| --- | --- | --- |
| AON 支路 | 17.0µA | 38.8µA |
| 模块板载 LDO（`ME6211` 丝印 `S2TK` / 参考图 `ME6217`）Iq | ~30~55µA | 130µA |
| LC76G (PA) Backup（`$PAIR650,0*25`） | ~13~20µA | 待实测（若仅 `$PAIR003*39` 软停引擎则为 mA 级） |
| GPS_EN 漏电 | 0µA | 0µA（LC76G Pin 5 RESERVED，MCU 恒高阻） |
| OLED 模块静态 | 10µA | 100µA |
| 模块自身 | 4µA | 60µA |
| **合计** | **≈0.08~0.15mA** | **≈0.35mA** |

**S_gps（追踪记录）**：
- 常规连续定位 **≈ 12~16mA**：LC76G (PA) ~10mA + MCU 活跃 2~6mA + Flash 写峰值 25mA（占空比低）+ OLED 按需（1500mAh 约 95~120h）。
- **ALP 模式（`$PAIR732,1*21`）≈ 8~10mA**：LC76G (PA) ~5.5mA + MCU 2~4mA（1500mAh 约 150~180+h）。
- **两级 DC/DC 均已启用**（2026-12 实机 A/B）：模块上 `NL1 = 3.3µH`（REG0，DCCH↔VDD）+ `NL3 = 15nH` / `NL4 = 10µH`（REG1，DCC↔DEC4，`NC21/NC22` 去耦）。REG1 从 LDO 切到 DC/DC 后，活跃时 MCU 那 2~6mA 可再降约 1~2mA；睡眠 µA 级不受影响。

**首板验收判据**（µA 表）：
- AON 支路 S_deep **16~18µA** 正常；**≈26µA** ⇒ Flash 停在 ICC1（没进 DPD）；**>300µA** ⇒ 有引脚被驱动低。
- 3.3V_SW 在 P0.13 拉低后 **<100mV** 且保持 **≥1000ms（1 s）**（LC76G 硬件设计手册 §3.5；对应固件 `firmware/src/board/caps.rs` `sw_rail_min_off_ms = 1000`）。

---

## 2. BOM

### 2.1 模块与芯片

| 位号 | 型号 | 封装 | 数量 | 来源 | 备注 |
| --- | --- | --- | --- | --- | --- |
| M1 | nRF52840 ProMicro（nologo.tech） | **26 pad 方形焊盘（2.54mm）** | 1 | 库存 #35 | 原理图用真实器件 **`PROMICRO NRF52840 方形焊盘-BBB`**（符号 26 脚、封装 26 焊盘，已存入本工程库），**脚号 1–26 ≡ 焊盘号**。背面 BOOST 短接 → 充电 100→300mA |
| U1 | **ME6214C33M5G**（首选防假）或 **RT9080(N)-33GJ5** | SOT-23-5 / TSOT-23-5（pitch 0.95） | 1 | 立创自营（`ME6214C33M5G` 或 `RT9080-33GJ5` `C841192`） | **⚠ 切勿买淘宝散片 `RT9080-33GJ5`**（2026-12 实测丝印对得上的假料 `Iq ≈ 65µA`）。推荐 **`ME6214C33M5G`**（南京微盟，`Iq=0.7µA`，300mA，`Pin4=NC`，Pin-to-Pin 直替且几乎无假货）或立创自营正品 `RT9080-33GJ5`（`Iq=2µA`）/`TPS7A0533PDBVR`（`Iq=1µA`）；`pin4` 一律接 `VOUT`（§3.2） |
| U2A | LIS2DW12TR | LGA-12（2.0×2.0×0.7，pitch 0.50） | 1 | 需购（如立创 C189624） | 地址 0x19（SA0→3.3V_AON）；**首板装这颗**（WHO_AM_I = 0x44，LP1 1.6Hz 0.38µA，支持硬件 Stationary/Motion 与双击/翻转/自由落体） |
| U2B | LIS3DHTR | LGA-16（3.0×3.0×1.0，pitch 0.50） | 1 | 库存 #U11 | 地址 0x19（SA0→3.3V_AON）；**DNP，首板留空**（保留焊盘备选） |
| U3 | W25Q128JVSIQ | SOP-8 / SOIC-8 **208mil** | 1 | 库存 #45 | 防混：`JVFIQ`(SOIC-16)、`JVPIQ`/`JVEIQ`(WSON-8)、`JVSIM`(QE=0)；`TR` 只是卷带 |
| U4 | Quectel LC76G (PA) | LCC-18 + 10 LGA（10.1×9.7×2.0，外圈 pitch 1.10） | 1 | 需购 | **必须买 PA 后缀**（3.3V 低功耗版：连续 10mA / ALP 5.5mA；切勿误买 AB 36mA 或 PB 1.8V）；外圈 18 脚 Pin-to-Pin 兼容 L76K（L76K 可作备选直替） |
| ANT1 | 陶瓷贴片天线 **20×20×4** | 1 脚馈电 | 1 | 需购 | 器件 `GPS-ANT-20X20`（符号沿用 `CGIP.25.4.A.02`，封装用 v1 实测的 `25*25*4GPS陶瓷天线`——**该封装丝印实为 20×20**）；孔径 0.90mm / 焊盘 1.8mm |

### 2.2 电池、接口与按键

| 位号 | 型号 | 封装 | 数量 | 来源 |
| --- | --- | --- | --- | --- |
| BAT1 | 1500mAh 3.7V 软包（带保护板） | 软包 | 1 | 需购；**经 J1 接入，无独立符号** |
| J1 | JST 1.25 2P 座，v1 同款 `X9821WR-02R-LPSN` | **通孔** `CONN-TH_2P-P1.25_XKB_X9821WR-02R-LPSN` | 1 | 库存 #40 |
| J2 | 2.54mm 4P 直排针，v1 同款 `0.96OLED_4P_MODULE_JX` | **直针** `0.96OLED_4P`（2.54mm THT） | 1 | 库存 #34；**线序 GND-VCC-SCL-SDA**，插装前万用表复核丝印 |
| SW2 | 用户键，v1 同款 `BUTTON_C9900040040` | SMD 5.1×5.1 四脚（**PCB 必须用 `KEY-SMD_4P-L5.1-W5.1-P3.70-LS6.5`**） | 1 | 库存 #32 |
| SW3 | 复位键，v1 同款 `BUTTON_C9900040040` | SMD 5.1×5.1 四脚（**PCB 必须用 `KEY-SMD_4P-L5.1-W5.1-P3.70-LS6.5`**） | 1 | 库存 #32 |

### 2.3 电阻（全部 0603 1%）

| 位号 | 阻值 | 连接与作用 |
| --- | --- | --- |
| R1 | 100Ω | 3.3V_AON → GPS_BCKP（限流 + 滤波，fc≈161Hz） |
| R2 | 4.7kΩ | ACC_SCL 上拉 → 3.3V_AON |
| R3 | 4.7kΩ | ACC_SDA 上拉 → 3.3V_AON |
| R5 | 1MΩ（`0603WAF1004T5E` / `C22935`） | VBAT → BAT_ADC（分压上臂） |
| R6 | 1MΩ（`0603WAF1004T5E` / `C22935`） | BAT_ADC → GND（分压下臂） |
| R8 | 4.7kΩ | OLED_SCL 上拉 → 3.3V_SW（常装） |
| R9 | 4.7kΩ | OLED_SDA 上拉 → 3.3V_SW（常装） |
| R10 | 10kΩ | SPI_CS 上拉 → 3.3V_AON（/CS 上电期须跟随 VCC） |
| R11 | 10kΩ | U3 IO2 上拉 → 3.3V_AON（悬空输入定电平） |
| R12 | 10kΩ | U3 IO3 上拉 → 3.3V_AON（同上） |
| R14 | 1kΩ（`0603WAF1001T5E` / `C21190`） | GPS_TX → GPS_RXD（跨电源域 UART 限流串阻，防 3.3V_SW 断电期间异常倒灌） |

> R8/R9 必须常装：不装则 I²C 完全依赖模块自带上拉（来料没上拉 = 总线永久不通）；且 400kHz 下模块 10k+100pF=847ns 超 300ns，并联后 3.2k → 271ns 合格。它们同时是断轨泄放路径（§5 第 12 条）。

### 2.4 电容

| 位号 | 容值 | 耐压/材质/封装（料号参考） | 连接 |
| --- | --- | --- | --- |
| C1 | 10µF | 25V X5R 0805（`CL21A106KAYNNNE` / `C15850`，新购替换原 1206） | VBAT–GND（U1 输入；手册只要求「有效 ≥1µF、无上限」） |
| C2 | 10µF | 25V X5R 0805（`CL21A106KAYNNNE` / `C15850`，新购替换原 1206） | 3.3V_AON–GND（U1 输出） |
| C3 | 4.7µF | 25V X5R 0805（`CL21A475KAQNNNE`，沿用库存） | GPS_BCKP–GND（Quectel 手册 Fig.5 值；过大违反「V_BCKP 不晚于 VCC」） |
| C4 | 100nF | 50V X7R 0805（`CL21B104KBCNNNC`，沿用库存） | GPS_BCKP–GND |
| C5 | 100nF | 50V X7R 0805（`CL21B104KBCNNNC`，沿用库存） | 3.3V_AON–GND（紧贴 U2A pin9；装 U2B 时兼顾 pin14） |
| C6 | 100nF | 50V X7R 0805（`CL21B104KBCNNNC`，沿用库存） | 3.3V_AON–GND（紧贴 U3 pin8） |
| C7 | 10µF | 25V X5R 0805（`CL21A106KAYNNNE` / `C15850`，新购替换原 1206） | 3.3V_SW–GND（紧贴 U4 VCC） |
| C8 | 100nF | 50V X7R 0805（`CL21B104KBCNNNC`，沿用库存） | 3.3V_SW–GND |
| C9 | 100nF | 50V X7R 0805（`CL21B104KBCNNNC`，沿用库存） | BAT_ADC–GND（SAADC 采样电荷池） |
| C10 | 10µF | 25V X5R 0805（`CL21A106KAYNNNE` / `C15850`，新购替换原 1206） | 3.3V_AON–GND（与 C5 并联，紧贴 U2A pin9；装 U2B 时兼顾 pin14） |
| C11 | 33pF | 50V C0G 0603（`0603N330J101CT`，沿用库存） | 3.3V_SW–GND（紧贴 U4 VCC） |
| C12 | 33pF | 50V C0G 0603（`0603N330J101CT`，沿用库存） | GPS_BCKP–GND |
| C13 | 1µF | 25V X7R 0805（`CL21B105KBFNNNE`，沿用库存） | 3.3V_AON–GND（紧贴 U3 VCC） |

---

## 3. 逐器件连接

### 3.1 M1 — nRF52840 ProMicro（26 pad）

**符号说明**：原理图直接用真实器件 **`PROMICRO NRF52840 方形焊盘-BBB`**（符号 26 脚、封装 26 焊盘，已复制进本工程库）。**脚号 ≡ 焊盘号，1–26 无偏移**，故下表"脚号"一列同时就是模块焊盘号。

> **脚位已用三份独立证据逐脚核对通过**：
> 1. 模块丝印图：右列 B+/BAT/GND/RST/VCC/031/029/002/115/113/111/010/009，左列 B−/006/008/GND/GND/017/020/022/024/100/011/104/106；
> 2. 真实符号 26 个 PIN 的 `Pin Number`/`Pin Name`（1=B+ … 26=B−）；
> 3. 真实封装 26 个 PAD 的 `num`/`centerX,centerY`。
>
> - **右列 x=+295**：pad 1–13，y 从 +550 递减到 −650（**从上到下**）；
> - **左列 x=−305**：pad 14–26，y 从 −650 递增到 +550（**从下往上**）；
> - 焊盘椭圆 60×60、孔 35.984（v1 已验证可焊）；两列间距 600mil，纵向 1200mil = **30.48mm**。
> - 换算口诀：**左列 Lₙ = 27−n，右列 Rₙ = n**。

| 脚号 | 模块名 / nRF | 网络 | 说明 |
| --- | --- | --- | --- |
| 1 | B+ | VBAT | 电池正 |
| 2 | RAW | VBAT | 与 B+ 同节点（模块充电输入） |
| 3 | GND | GND | |
| 4 | RST | RST | → SW3 → GND（内部上拉，不外加上拉） |
| 5 | 3.3V | 3.3V_SW | 模块 LDO 输出，P0.13 门控 |
| 6 | D21 / P0.31 | BAT_ADC | AIN7 |
| 7 | D20 / P0.29 | — | 空闲 GPIO（预留） |
| 8 | D19 / P0.02 | GPS_RST | → U4.RESET_N（平时高阻；LC76G 退出 Backup 模式必须拉低 ≥100ms 唤醒） |
| 9 | D18 / P1.15 | ACC_INT1 | ← 加速度计 INT1 |
| 10 | D15 / P1.13 | GPS_EN | → U4.pin5（**LC76G 上为 RESERVED，固件必须永久高阻悬空**；仅回退 L76K 时作 WAKEUP 低有效） |
| 11 | D14 / P1.11 | USER_BTN | ↔ SW2 ↔ GND |
| 12 | D16 / P0.10 | ACC_INT2 | ← 加速度计 INT2（NFC 脚改 GPIO，需 UICR `NFCT_PINS_AS_GPIO`）；预留体感操作用 |
| 13 | D10 / P0.09 | — | NFC 脚，空闲 GPIO |
| 14 | D9 / P1.06 | SPI_CS | → U3./CS（R10 上拉） |
| 15 | D8 / P1.04 | OLED_SDA | ↔ J2.SDA |
| 16 | D7 / P0.11 | OLED_SCL | → J2.SCL |
| 17 | D6 / P1.00 | ACC_SDA | ↔ 加速度计 SDA（R3 上拉） |
| 18 | D5 / P0.24 | ACC_SCL | → 加速度计 SCL（R2 上拉） |
| 19 | D4 / P0.22 | SPI_MISO | ← U3.DO |
| 20 | D3 / P0.20 | SPI_MOSI | → U3.DI |
| 21 | D2 / P0.17 | SPI_SCK | → U3.CLK |
| 22 | GND | GND | |
| 23 | GND | GND | |
| 24 | D0 / P0.08 | GPS_RX | ← U4.TXD |
| 25 | D1 / P0.06 | GPS_TX | → R14(1kΩ) → U4.RXD（跨电源域防倒灌限流） |
| 26 | B− | GND | 电池负 |

> 不出排针的模块脚：P0.13（VCC 门控）、P0.15（板载 LED）、P0.04 上的模块内部电池分压（电阻 NC）；此外模块板载 `VBUS`（`USB+`）直连 nRF52840 的 **`AD2`（VBUS）引脚**，因此固件可直接读取 `POWER.USBREGSTATUS.VBUSDETECT` 判断是否插上 USB 供电。

### 3.2 U1 — RT9080N-33GJ5（TSOT-23-5）

| 脚 | 网络 | 备注 |
| --- | --- | --- |
| 1 VIN | VBAT | + C1 10µF 到 GND |
| 2 GND | GND | |
| 3 EN | VBAT | 直接短接 VIN（常开，不可悬空） |
| 4 **SNS/NC** | **3.3V_AON** | **一律接 VOUT**：N 版是 SNS（接 VOUT 才闭环；悬空或接 GND 会让输出冲到 ≈VIN）；非 N 版是 NC（接 VOUT 无电流）。线短粗，接 C2 正端 |
| 5 VOUT | 3.3V_AON | + C2 10µF 到 GND |

> **上电验证**（限流电源 4.2V / 50mA，VOUT 接 1kΩ 假负载）：
> ① 通断档测 **pin4↔pin5 < 几 Ω**；② VOUT 应为 **3.23~3.37V**；若 **≈VIN（>3.6V）= SNS 没接上，立刻断电**。
> 不要用万用表直接读 pin4（该节点内阻约 6MΩ，表笔会引入误差）。
>
> **⚠ 假料避坑与 Pin-to-Pin 替代（2026-12 首板实测教训）**：
> - 淘宝散片 `RT9080-33GJ5` 为打磨假料重灾区——即使顶面丝印与原厂代码一致，实测空载静态电流 `Iq` 仍高达 **`≈65µA`**（经 `power-breakdown` 三段排除法实锤：W25Q128 Standby `94µA` → DPD `87µA` → nRF52840 System OFF `85µA`，扣除已知 20µA 后剩余 65µA 全在 `U1`）。
> - **Pin-to-Pin 直替清单**（均满足 `1:VIN, 2:GND, 3:EN, 4:NC/SNS, 5:VOUT`，`Pin 4` 与 `Pin 5` 短接完全安全）：
>   - **`ME6214C33M5G`**（南京微盟，**首选**）：`Iq = 0.7µA`，300mA，压差 160mV@100mA（25mA 负载仅 ~40mV），国产一线几乎无假货；
>   - **`RT9080-33GJ5`**（仅限立创商城自营 `C841192` / 贸泽 / DigiKey）：`Iq = 2.0µA`，600mA；
>   - **`TPS7A0533PDBVR`**（TI，立创自营/授权渠道）：`Iq = 1.0µA`，200mA；
>   - **`S-1313A33-M5T1U3`**（ABLIC，务必选 `A/B` 版确保 `Pin 4 = NC`）：`Iq = 0.9µA`，200mA。
> - **不可直替的常见坑型号**：`TPS7A0233PDBVR`（Pin 1/5 输入输出**反的**）、`TPS78233DDCR` / `SGM2033`（脚位不同）、`SGM2036` / `LP2985`（Pin 4 为 `BP` 旁路脚，不可短接 `VOUT`）。
> - 手头误买的 `RT9080N-08GJ5`（0.8V 基准版）虽理论上可断 Pin 4 飞两颗分压电阻调 3.3V，但飞线一旦开路会冲至 4.2V 烧毁整轨 3.3V_AON 器件，**严禁抢救使用**。

### 3.3 电量采样（常接低功耗分压）

| 器件/脚 | 网络 |
| --- | --- |
| R5 (1MΩ) | VBAT — BAT_ADC |
| R6 (1MΩ) | BAT_ADC — GND |
| C9 (100nF) | BAT_ADC — GND |

放弃高边双 MOS 开关，改用 `1MΩ / 1MΩ + 100nF` 常接分压：静态电流 **1.85µA@3.7V / 2.1µA@4.2V**（优于双 MOS 高温 `I_DSS` 上限且无温漂），省去 4 颗器件与 1 根 GPIO。戴维南等效源阻 `R5‖R6 = 500kΩ` 满足 nRF52840 SAADC 手册要求（≤800kΩ）；且 `C9 = 100nF` 为 SAADC 内部采样电容（~2.5pF）的 40,000 倍，单次采样压降 `<0.1 LSB`，**无需等待建立时间**（RC 回充时间常数 `τ = 50ms`，按 ≥30s 采样间隔远大于回充时间）。

### 3.4 加速度计（U2A / U2B，二选一）

两套焊盘并排、共享信号，**两颗 SA0 都接 3.3V_AON（同址 0x19）**，只焊一颗。**首板装 U2A（LIS2DW12TR）**——超低功耗（LP1 1.6Hz 0.38µA）、14-bit 低噪且支持硬件 Stationary/Motion 状态机与双击/翻转/自由落体体感交互；**U2B（LIS3DHTR）保留焊盘备选（DNP）**。

| 信号 | U2A：LIS2DW12TR（LGA-12） | U2B：LIS3DHTR（LGA-16） |
| --- | --- | --- |
| SCL | 脚1 ← ACC_SCL | 脚4 ← ACC_SCL |
| SDA | 脚4 ↔ ACC_SDA | 脚6 ↔ ACC_SDA |
| CS（I²C 模式） | 脚2 → 3.3V_AON | 脚8 → 3.3V_AON |
| **SA0（地址）** | 脚3 → 3.3V_AON（0x19） | 脚7 → 3.3V_AON（0x19） |
| INT1 | 脚12 → ACC_INT1 | 脚11 → ACC_INT1 |
| INT2 | 脚11 → ACC_INT2 | 脚9 → ACC_INT2 |
| VDD | 脚9 → 3.3V_AON | 脚14 → 3.3V_AON |
| VDD_IO | 脚10 → 3.3V_AON | 脚1 → 3.3V_AON |
| GND | 脚6 / **脚7 RES 必须接 GND** / 脚8 | 脚5 / **脚10 RES 必须接 GND** / 脚12 |
| 退耦 | C5 100nF + C10 10µF 紧贴脚9 | 共用 C5 + C10 |

> **SA0 不能接 GND**：内部上拉不可关（手册未给阻值，3.3V 约 20~22kΩ），接 GND 会持续漏 ~150µA。
> `INT1`/`INT2` 默认推挽输出，无需外接上拉或下拉电阻。
> 两颗同址后用 **WHO_AM_I** 区分（LIS2DW12 = 0x44，LIS3DH = 0x33；注意 0x33 同时也是 SA0=1 的读地址字节）。
> ⚠ **两颗都装会彻底不可用**：同址导致双 ACK + SDA 线与，WHO_AM_I 读回 0x00，两颗都被判成"无器件"。**装配必须二选一。**

### 3.5 U3 — W25Q128JVSIQ（SOP-8 208mil）

| 脚 | 网络 | 备注 |
| --- | --- | --- |
| 1 /CS | SPI_CS | + R10 10k 上拉到 3.3V_AON |
| 2 DO (IO1) | SPI_MISO | /CS 高时高阻 |
| 3 IO2 | FLASH_IO2 | 经 R11 10k 上拉（QE 固定=1，该脚是数据脚，不是 /WP） |
| 4 GND | GND | |
| 5 DI (IO0) | SPI_MOSI | |
| 6 CLK | SPI_SCK | |
| 7 IO3 | FLASH_IO3 | 经 R12 10k 上拉（同上） |
| 8 VCC | 3.3V_AON | C6 100nF + C13 1µF |

### 3.6 U4 — Quectel LC76G (PA)（LCC-18，Pin-to-Pin 兼容 L76K）

| 脚 | 名称 | 网络 | 备注 |
| --- | --- | --- | --- |
| 1 | GND | GND | |
| 2 | TXD | GPS_RX | → M1.脚24 |
| 3 | RXD | GPS_RXD | ← R14(1kΩ) ← M1.脚25（跨电源域限流防倒灌） |
| 4 | 1PPS | — | 悬空 |
| 5 | RESERVED | GPS_EN | **LC76G 为 RESERVED，禁止驱动**（M1.P1.13 必须永久高阻悬空；仅回退 L76K 时为 WAKEUP） |
| 6 | V_BCKP | GPS_BCKP | R1 100Ω 来自 3.3V_AON（1.65~3.6V，典型 13µA）；C3 + C4 + C12 |
| 7 | RESERVED | — | 必须悬空 |
| 8 | VCC | 3.3V_SW | 2.55~3.6V（典型 3.3V，连续 10mA / ALP 5.5mA）；C7 + C8 + C11 |
| 9 | RESET_N | GPS_RST | → M1.脚8；内部上拉，**禁止外加上拉**；退出 Backup 模式时拉低 ≥100ms 唤醒 |
| 10 | GND | GND | |
| 11 | RF_IN | GPS_ANT | 50Ω 直连 20×20×4 无源陶瓷天线（L1 单频，无 π 网络，沿用 v1） |
| 12 | GND | GND | |
| 13 | ANT_ON | — | 无源天线不用，悬空 |
| 14 | VDD_RF | — | 仅给有源天线馈电，悬空 |
| 15 | RESERVED | — | 必须悬空 |
| 16–17 | I2C_SDA / I2C_SCL | — | 本板不用，悬空 |
| 18 | RESERVED | — | 必须悬空（L76K 上为 SET） |

> LC76G 底部内圈另有 10 个 LGA 焊盘（Pin 19–28：SPI / GEOFENCE / JAM_IND / 3D_FIX / NC / GND），本板全部不接；PCB U4 腹下绿油完整覆盖、无裸露焊盘或开窗过孔，直接贴装无短路风险。默认 UART 波特率 **115200 bps**，控制协议为 **`$PAIR`**（非 L76K 的 `$PCAS`）。

### 3.7 J1 / J2 / SW2 / SW3

| 器件 | 连接 |
| --- | --- |
| J2.1 **GND** | GND（库存 OLED 模块 pin1 = GND，反接会烧模块） |
| J2.2 **VCC** | 3.3V_SW |
| J2.3 SCL | OLED_SCL（R8 4.7k 上拉到 3.3V_SW） |
| J2.4 SDA | OLED_SDA（R9 4.7k 上拉到 3.3V_SW） |
| SW2 | USER_BTN(1) ↔ GND(**4**)（1/4 为两组对角电极）；固件开内部上拉，低有效；PCB 用 v1 四脚封装 `KEY-SMD_4P-L5.1-W5.1-P3.70-LS6.5` |
| SW3 | RST(1) ↔ GND(**4**)；⚠ 换料/改封装必须确认同极对（4 脚键是 1‖2、3‖4，跨接 1–2 会常闭把 RST 永久拉低），PCB 用 `KEY-SMD_4P-L5.1-W5.1-P3.70-LS6.5` |
| BAT1 / J1 | 电池正 → J1.1；J1.2 = GND（J1 为通孔 `X9821WR-02R-LPSN`） |

---

## 4. 网络清单（26 个，零匿名）

| 网络 | 端点数 | 连接 |
| --- | --- | --- |
| VBAT | 7 | J1.1, M1.1/2, U1.VIN/EN, R5, C1 |
| 3.3V_AON | 22 | U1.VOUT/SNS, C2, U2A VDD/VDD_IO/CS/SA0, U2B VDD/VDD_IO/CS/SA0, R2/R3, C5/C6/C10/C13, R1, U3.VCC, R10/R11/R12 |
| 3.3V_SW | 8 | M1.5, U4.VCC, C7/C8/C11, J2.2, R8/R9 |
| GPS_BCKP | 5 | R1, U4.V_BCKP, C3/C4/C12 |
| GND | 33 | 全板 |
| BAT_ADC | 4 | R5, R6, C9, M1.6 |
| GPS_TX | 2 | M1.25, R14.1 |
| GPS_RXD | 2 | R14.2, U4.3 |
| GPS_RX | 2 | U4.2, M1.24 |
| GPS_EN | 2 | M1.10, U4.pin5（LC76G RESERVED 须高阻；L76K WAKEUP） |
| GPS_RST | 2 | M1.8, U4.RESET_N |
| GPS_ANT | 2 | U4.RF_IN ↔ ANT1 |
| SPI_CS | 3 | M1.14, R10, U3.1 |
| SPI_MISO | 2 | M1.19, U3.2 |
| SPI_MOSI | 2 | M1.20, U3.5 |
| SPI_SCK | 2 | M1.21, U3.6 |
| FLASH_IO2 | 2 | U3.3, R11 |
| FLASH_IO3 | 2 | U3.7, R12 |
| ACC_SCL | 4 | M1.18, R2, U2A.1, U2B.4 |
| ACC_SDA | 4 | M1.17, R3, U2A.4, U2B.6 |
| ACC_INT1 | 3 | M1.9, U2A.12, U2B.11 |
| ACC_INT2 | 3 | M1.12, U2A.11, U2B.9 |
| OLED_SCL | 3 | M1.16, J2.3, R8 |
| OLED_SDA | 3 | M1.15, J2.4, R9 |
| USER_BTN | 2 | M1.11, SW2.1 |
| RST | 2 | M1.4, SW3.1 |

---

## 5. 固件约束

1. **`GPS_EN (P1.13)` 必须永久高阻悬空**：LC76G Pin 5 为 `RESERVED`，启动最早期即将 `P1.13` 设为 `Dir=Input + Input=Disconnect + Pull=Disabled`，全程禁止输出高/低或开上下拉。（仅若板子回退焊装 L76K 时才按低有效 WAKEUP 控制。）
2. **关 3.3V_SW 前必须把 6 根脚高阻化**：`GPS_EN`(P1.13)、`GPS_RST`(P0.02)、`GPS_TX`(P0.06)、`GPS_RX`(P0.08)、`OLED_SCL`(P0.11)、`OLED_SDA`(P1.04)。
   - 高阻化 = `Dir=Input` + `Input=Disconnect` + `Pull=Disabled` 三件事。⚠ `drop(Uarte)`/`drop(Twim)` **不还原引脚方向**（embassy-nrf 0.11 `deconfigure_pin()` 只关输入缓冲）→ 必须显式配置或写 PIN_CNF。
   - `GPS_EN` 恒高阻不驱动；`GPS_RST` 内部上拉 → 只在「输出低 ↔ 输入断开」之间切换、**永不输出高**，结构上不可能倒灌；OLED 只走 TWIM（开漏），禁止 bit-bang 与内部上拉。
   - **`GPS_TX` 串联 `R14 = 1kΩ` 作为硬件兜底**：即使遇到复位、panic、UF2 bootloader 或固件 bug 意外输出高电平，也可将向 LC76G ESD 二极管的倒灌电流限制在 `<2.7mA` 以内；正常深睡仍应 `deinit` UARTE0 并置高阻以实现零漏电。
3. **LC76G (PA) 协议与电源管理（`$PAIR`，默认 115200 bps）**：
   - 应答格式为 `$PAIR001,<cmd_id>,<result>*<cs>`（`0` = 成功）。
   - 上电初始化：默认已开启 **EASY™** 离线 3 天星历预测（`$PAIR490,1*2A`）；可按需配多星座 `$PAIR066,1,1,1,1,0,0*3A`（GPS+GLO+GAL+BDS）并用 `$PAIR513*3D` 写入内部 Flash；步行/徒步记录可开 **ALP 模式** `$PAIR732,1*21`（~5.5mA，关 ALP 用 `$PAIR732,0*20`）。
   - **进 Backup 休眠**：先发 `$PAIR650,0*25` 并等待 `$PAIR001,650,0` ACK（保留星历到 V_BCKP 域）→ 6 脚高阻 → 拉低 `P0.13` 断 `3.3V_SW`。
   - **从 Backup 唤醒**：拉高 `P0.13` 恢复 `3.3V_SW` → 将 `GPS_RST (P0.02)` 拉低 **≥100ms** 再释放回高阻（注意：UART RXD 无法唤醒硬 Backup 模式）。若 `3.3V_SW` 保持开启仅需软停 GNSS，可发 `$PAIR003*39`（再发 `$PAIR002*38` 重启引擎）。
4. **W25Q128 深度休眠**：
   - 进：/CS 低 → `0xB9` → 第 8 bit 后拉高 /CS → 3µs 内进入；
   - 出：**必须先发 `0xAB`**，/CS 保持 ≥`tRES1` 3µs；只等待不会退出；
   - **进 DPD 前必须等 BUSY=0**：擦写中除读状态外指令全被忽略，`0xB9` 被静默丢弃（不坏数据，但没睡，停在 ICC1 60µA max 而非 DPD 20µA max）；
   - 上电（或非 DPD 下软复位）后默认待机 10µA；**DPD 中 66h/99h 被忽略，复位不能退出 DPD**；DPD 跨 MCU 复位存活 → 驱动初始化第一步无条件发 `0xAB`；
   - **只允许 1-1-1 标准指令**（本硬件 Dual 也不可能：SPIM 的 MOSI/MISO 单向）。禁止 `32h`/`6Bh`/`EBh`/`77h`/`94h`/`3Bh`/`BBh`/`92h`。QE 固定=1 意味着器件侧接受这些指令，而 IO2/IO3 未接 MCU 又被 10k 拉高 → 发 `32h` 会写坏一半数据位，属静默坏数据；
   - **JEDEC ID = `EF 40 18`**（JVSIQ/JQ）；JVSIM/JM 是 `EF 70 18`。
5. **进深睡前**：由于 `W25Q128` 挂在 `3.3V_AON` 且 `CLK`/`DI` 无外部上下拉，**`SPI_SCK`（`P0.17`）与 `SPI_MOSI`（`P0.20`）必须驱动为 `Output LOW`**（禁止置高阻，否则 CMOS 输入漂移至中点额外漏电 `110~160µA`，见 §9.3 #3 与 `firmware/src/board/mod.rs` `release_v2_flash_pins_hi_z`）；`SPI_MISO`（`P0.22`）与 `SPI_CS`（`P1.06`）置高阻（R10 10kΩ 上拉保证 `/CS` 为高）；写完再睡，擦写中途断电会损坏扇区。
6. **加速度计（U2A / U2B 二选一，首板为 U2A LIS2DW12TR）**：两颗地址都是 `0x19`，用 `WHO_AM_I` 区分（LIS2DW12 = 0x44，LIS3DH = 0x33）。
   - `P1.15`(INT1) 与 `P0.10`(INT2) **禁止开内部上拉**（传感器推挽输出，开 13k 会灌 254µA）；latched 中断睡前必须清 latch，否则 DETECT 常有效 → 唤醒风暴；睡前关掉其它脚的 sense（PORT/DETECT 是整端口 OR）。
   - `LIS2DW12TR` 需禁用 single-data-conversion-on-demand，并确认 `P0.10` 已通过 UICR `NFCT_PINS_AS_GPIO` 切为普通 GPIO。
   - 善用 LIS2DW12 硬件 **`Stationary / Motion` 状态机**（`Sleep-to-Wake / Return-to-Sleep`）替代 MCU 定时轮询；`INT1` 负责运动唤醒，`INT2` 可绑定双击/自由落体/6D 翻转交互，片内 12-bit 温度仅用于 OLED 显示。
   - I²C 上限 400kHz（4.7k 上拉只对 ≤75pF 总线成立）。
7. **GPS 唤醒与硬件复位**：`GPS_RST` 平时高阻输入，**兼作 LC76G 退出 Backup 的唤醒脉冲脚**与异常硬复位脚（拉低 **≥100ms** 再释放）。
8. **P0.13 拉低 = 3.3V_SW 断电**。深睡顺序：发 `$PAIR650,0*25` 等 ACK → 关 OLED → 6 脚高阻 → 拉低 P0.13 → OLED SCL/SDA 拉低泄放 ~200ms 后切回高阻 → 进 System ON + WFI + RTC。
9. **LC76G (PA) 实测确认项**：实测 `$PAIR650,0*25` 后断 `3.3V_SW` 时 `V_BCKP` 电流（标称 ~13µA）以及 `3.3V_SW` 维持开启时的 Backup 电流（仅若回退 L76K 时才存在 WAKEUP 内部上拉灌流 50~600µA）。
10. **待机策略**：屏灭一律直接关 `P0.13`（先发 `$PAIR650,0*25`）；仅在亮屏操作且不定位时发 `$PAIR650,0*25`（或 `$PAIR003*39`）让 LC76G 休眠，`GPS_EN` 恒高阻。
11. **电量采样**：常接 `1MΩ / 1MΩ + 100nF` 分压，无需使能脚与等待建立时间；分压系数 **2.0**；SAADC 用 `0.6V` 内参 / `GAIN1_6`（`P0.31` 数字输入缓冲保持断开），采样周期 ≥30s 或唤醒/上传前采即可。
12. **GNSS 断电泄放时序（无泄放电阻）**：按 LC76G 硬件设计手册 §3.5，确保模块完全掉电复位要求 `VCC` 掉到 `<100mV` 并保持 **`≥1000ms`（1 s）**（固件对应 `firmware/src/board/caps.rs` `sw_rail_min_off_ms = 1000`）。
    - 轨上 11~21µF 靠漏电放完要 **3.5~127s**（断轨 1s 后仍在 2.4~3.2V）；
    - **正确做法**：先完成 `$PAIR650,0*25` 再拉低 `P0.13` 断轨，随后仅将 `OLED_SCL/SDA` 驱动为低约 **200ms**（模块 10k 上拉与 R8/R9 并联构成泄放路径，将 `3.3V_SW` 放至 `<100mV`），**泄放完成后在进入深睡前切回高阻（`Dir=Input` + `Input=Disconnect` + `Pull=Disabled`）**，并保证下次重新拉高 `P0.13` 前 `3.3V_SW` 保持关断至少 **1000ms**；`GPS_EN`/`GPS_RST`/`GPS_TX`/`GPS_RX` 全程保持高阻，避免若内部上拉挂在 `V_BCKP` 域时倒拉 `3.3V_AON` 漏电；
    - 唤醒后先确保 I²C 引脚处于高阻释放态再拉高 `P0.13`，并在 I²C 初始化前做 9 时钟 bus-clear。
13. **外设实例互斥**：本设计需 2×TWIM + 1×SPI。`SPIM0/TWIM0`、`SPIM1/TWIM1` 是同一实例 → W25Q128 只能用 **SPIM2（推荐，8MHz ≈ 1MB/s）** 或 SPIM3（32MHz ≈ 4MB/s，但需 Errata 198 workaround，且 Errata 195 与深睡预算冲突）。**QSPI 物理不可用**（模块未引出 P0.19/21/23）。v1 的 `SPI3` 不能照搬。
14. **睡前把相关引脚设成高阻**（`Dir=Input` + `Input=Disconnect` + `Pull=Disabled`）：
    - ⚠ **例外：`P0.13` 必须是「输出低」，绝不能高阻、绝不能对它置 default**——模块的 EN 上有上拉到 VDDH（文档估算 10MΩ，`bench/power-off` 注释板级约 ~680kΩ / 漏 ~4.9µA），放高阻 = LDO 被打开 = **多 100~135µA**（单项代价超过其它所有优化之和）
    - `P1.06`(SPI_CS) 输出低 → 330µA；内部下拉 → 143µA
    - `P1.00/P0.24`(ACC I²C) 输出低 → 702µA/根；内部下拉 → 186µA/根
    - `P1.15` 例外：输入 + 无上下拉 + `SENSE=High`
    - 睡前做一次 I²C bus-clear（9 SCL + STOP），防从机拉死 SDA
15. **加速度计档位**：首板 `LIS2DW12TR` 深睡用 **LP1 ODR = 1.6Hz（`0.38µA`）** 或 12.5Hz（`1.6µA`）；仅在需要双击体感唤醒时切至 LP1 400Hz（约 `10~15µA`）。（若回退 LIS3DH 则用 LP 1Hz `2µA`，禁止 HR 50Hz `11µA`。）
16. **LFCLK 用外部晶振**：模块板上有 32.768kHz 晶振（Y2），当前固件用内部 RC（500ppm）→ 改 XTAL 后 MPSL 精度可降到 ~40–50ppm，广播窗口缩短。
17. **BLE 广播间隔**：100ms ≈ 60µA、500ms ≈ 15µA、1s ≈ 9µA、2s ≈ 6µA。建议 ≥1s。
18. **深睡入口清单（System ON + WFI + RTC）**：停 UARTE0/TWIM/SPIM/SAADC/非必需 TIMER，关 USBD 与 VBUS 检测，等 EasyDMA 完成；唤醒源只用 **GPIOTE PORT/DETECT**（绝不用 IN event：17.37µA vs 2.36µA），只给 `P1.15` 和 `P1.11` 开 sense；如在裸板实测纯硬件底噪，须断开调试器。
19. **System OFF 注意事项（仅若未来引入仓储/运输关机模式）**：产品日常睡眠使用 System ON + WFI + RTC，不使用 System OFF；若以后确需进 System OFF，**必须配有效唤醒源**（本板有 `ACC_INT1(P1.15)`、`USER_BTN(P1.11)` 与 `SW3` 复位键），不得上电无条件进 System OFF（Adafruit UF2 双击复位仍可救回 DFU）。

20. **唤醒后的引脚态**：CPU 唤醒 = 复位，但 `PIN_CNF` 是 retained register（需实测确认）。**无论哪种结果，启动最早期必须显式建立全部引脚安全态，不得依赖复位默认值。**

---

## 6. PCB 设计与机械

### 6.1 叠层（4 层）

嘉立创 **JLC04161H-7628**（1.6mm）：**实际布线与首板投板（`PCB1.epcb2`，376 根走线 / 72 个过孔）采用 L1 信号+器件 / L2 完整 `GND` / L3 完整 `GND` / L4 信号+电源+GND**（未在 L3 分割电源平面，避免跨分割参考面问题）。

| 项 | 值 |
| --- | --- |
| 下单要求 | 指定 JLC04161H-7628，**不勾选付费阻抗控制**（短微带线按 0.35mm 绘制，标准压合公差已足够） |
| L1→L2 介质 | 0.21mm（7628×1 prepreg） |
| εr | 4.4~4.6 |
| **50Ω 微带线宽** | **0.35mm**（≈13.75mil） |
| 理论 2 层对照 | 若降为 2 层 1.6mm，50Ω 需约 2.9mm，远宽于 U4 (LC76G/L76K) RF_IN 焊盘（pitch 1.1mm）；**注：v1 本身亦为 4 层板（内层 `GND` + `3V3`）** |

沿用 4 层的理由：50Ω 线宽可与 RF_IN 焊盘同量级过渡；L2/L3 双完整地给 RF 与数字回流提供连续参考面；20×20×4 陶瓷贴片需要不被分割的完整地；SOIC-8 208mil + 4mm 陶瓷块需要板刚性。

### 6.2 机械与外形（沿用 v1，外壳不改）

| 项 | 约束 |
| --- | --- |
| 板框 | 95.0 × 30.0 mm，四角 R2 |
| 板厚 | 1.6 mm |
| 接口位置 | OLED 排针、两颗按键、电池座、GPS 陶瓷天线、模块天线朝向 —— **全部沿用 v1**，不得移出原有开孔 |
| 外壳开孔 | ① 模块背面调试接口（SWD）操作孔；② 模块背面 BOOST 焊盘观察/补焊孔 |
| 内部高度 | 陶瓷天线 4mm 高，外壳顶壁上方留 ≥2mm 且不得金属化 |

布局顺序：先按 v1 钉死外形与接口位置，再把新器件（加速度计比原型号小、去掉 SD 卡座与气压计、W25Q128 只占 SOP-8）塞中间空隙。

### 6.3 天线

两块天线都沿用 v1 的处理方式（v1 同尺寸板框、同款 **20×20×4** 陶瓷贴片，实机长期正常）。

| 天线 | 做法 |
| --- | --- |
| U4 GPS 陶瓷贴片 | RF_IN **直连**（无 π 匹配网络，同 v1）；天线下方按 v1 铺地；位置与朝向不变 |
| M1 模块板载天线 | 按 v1 的挖空范围与朝向；位置不变 |

> 陶瓷贴片靠正下方完整地平面工作：这块地**不能挖空、不能分割、不能走线**。

### 6.4 其余布线

1. **U4 RF 走线**：50Ω（0.35mm），尽量短直，不跨分割地；L2 在走线正下方连续，两侧加地过孔。
2. **U2A/U2B**：C5/C10 紧贴 U2A pin9（装 U2B 时兼顾 pin14）；器件下方不走线不打孔；远离板边；所贴器件所有焊盘必焊。
3. **U4**：RF_IN 焊接防静电；相邻 GND 脚不做热焊盘、满连接。
4. **U3**：C6/C13 紧贴 VCC，GND 回流到 pin4（与 pin8 对角）。
5. **U1**：C1/C2 紧贴 VIN/VOUT，地端就近打过孔；SNS 走线接负载端。
6. **3.3V_SW**：GPS 与 OLED 分两路走，GPS 支路先经 C7 再进 U4.VCC。
7. **电源线宽与内层平面**：VBAT（充电 300mA）0.5~1.0mm，3.3V_SW 0.5mm，每段 ≥2 个 0.3mm 过孔；**实际 `PCB1.epcb2` 中 L2 与 L3 均为完整 `GND` 内电层**（未做 L3 电源分割），电源轨直接在 L1/L4 宽线走通，彻底避免任何信号跨分割缝。
8. **压差**：3.3V_AON 由 U1 供（25mA 时压差约 15mV，电池 ~3.32V 以下开始跌）；3.3V_SW 由模块 LDO 供（VBAT 2.8V 时轨约 2.74~2.77V，远高于 LC76G PA 的 2.55V 下限，低电余量较 L76K 的 2.7V 明显更充裕）。
9. **测试点**：3.3V_AON、3.3V_SW、VBAT、GPS_RST、ACC_INT1、GND 各留焊盘。

### 6.5 ESD

不做额外加固（沿用 v1：GPS 侧未加 TVS 且长期正常）：天线在壳内、走线全在板内，主要 ESD 入口 USB 在模块上且自带保护。

---

## 7. 装配与选项

| 位号 | 装配 | 说明 |
| --- | --- | --- |
| **U2A** | **装** | 首板主选（LIS2DW12TR，地址 0x19，WHO_AM_I = 0x44，0.38µA 超低功耗） |
| **U2B** | **DNP** | 保留焊盘备选（库存 LIS3DHTR） |
| **U4** | **装** | Quectel LC76G (PA)（必选 PA 后缀；外圈 18 脚 Pin-to-Pin 兼容 L76K） |
| R8 / R9 | 装 | 板上 I²C 上拉，不依赖模块来料；兼作断轨泄放路径 |
| R10 / R11 / R12 | 装 | Flash 空闲脚定电平 |
| R14 | 装 | `GPS_TX` 1kΩ 限流串阻 |
| C13 | 装 | Flash 擦除峰值 25mA |

> ⚠ **U2A / U2B 绝不可同时贴装**（同址 0x19 → 双 ACK、WHO_AM_I 读回 0x00、总线不可用）。

---

## 8. 手册依据（关键条目）

1. **LIS2DW12**：SDO/SA0 内部上拉不可关闭（手册未给阻值，3.3V 约 22kΩ），接 GND 持续漏 ~140µA，掉电电流仅 50nA → 接 3.3V_AON；退耦 100nF + 10µF 紧贴 pin9；`RES(pin7) 必须接 GND`；INT1/INT2 默认推挽、不可加上拉。
2. **LIS3DHTR**：SA0 接 3.3V_AON = 0x19（内部上拉不可关，接 GND 估计漏 ~150µA）；VDD 与 VDD_IO 均接 3.3V_AON；`RES(pin10) 必须接 GND`；INT1/INT2 默认推挽、不可加上拉。
3. **W25Q128JV**：DPD 1µA typ / 20µA max、待机 10µA typ / 60µA max；/CS 上电期须跟随 VCC；DPD 退出必须先发 `0xAB`；`Q` 后缀 QE 固定=1 → pin3/pin7 为 IO2/IO3；JV 无 QPI 指令；`S` = SOIC-8 208mil。
4. **RT9080 / RT9080N**：EN 不可悬空、可直连 VIN；输出电容「有效 ≥1µF」无上限；Iq 2µA typ / 4µA max；dropout 0.31V@600mA。**pin4**：非 N 版为 NC，N 版为 SNS（必须接 VOUT，内部链路 550nA，SNS 电位 = 该料号标称 VOUT）。
5. **Quectel LC76G (PA)**：VCC 2.55–3.6V（typ 3.3V）、V_BCKP 1.65–3.6V（typ 13µA，**不得晚于 VCC 上电**）；连续追踪 10mA、ALP 低功耗 5.5mA；默认 115200 bps，`$PAIR` 协议；Pin 5 为 RESERVED（禁止驱动，仅 L76K 为 WAKEUP）；无 WAKEUP 脚，通过 `$PAIR650,0*25` 进 Backup、`RESET_N` 拉低 ≥100ms 唤醒；支持离线 3 天 EASY™ 与 EPO（MediaTek EPO 服务器需向移远申请 vendor/project/device_id 凭证）；外圈 18 脚与 L76K Pin-to-Pin 兼容（L76K 备选：VCC 2.7–3.4V、29mA、backup 8µA）。
6. **模块板载 LDO（丝印 `S2TK`）**：`S2` 是 **ME6211C33M5G** 的丝印前缀（`S2` + 两位批号，如 S2WI/S2TK），**不是**参考图上标的 ME6217。两者 SOT23-5 引脚相同（1=VIN 2=GND 3=EN 4=NC 5=VOUT）；Iq 分别是 ≈30~55µA（ME6211）与 100µA typ / 130µA max（ME6217）。**已实测确认：P0.13 拉低后 3V3 焊盘为 0V，LDO 确实关断** → 50µA 不是 LDO 的，来源见 §9.3。
7. **ME6217 / TP4054 / BAT60B**：ME6217 Iq **100µA typ / 130µA max**（关断 0.1/1.0µA，CE 禁止悬空），**无主动输出放电**（仅内部几百 kΩ 被动泄放）；TP4054 无 VBUS 时 BAT 睡眠电流 **3µA typ / 5µA max**；BAT60B 反漏在 VBUS 浮空时被自限到 nA~亚µA，**但给 VBUS 加下拉会变成 5~15µA（高温数百 µA）**。
8. **ProMicro（nologo）**：P0.13 低 → 关断 3.3V/VCC；BOOST 短接 → 充电 100→300mA（电池须 >500mAh）；待机 ~20µA；电池接口 B+/B−；板载 `VBUS`（`USB+`）已连至 nRF52840 `AD2`（VBUS）脚，支持通过 `POWER.USBREGSTATUS.VBUSDETECT` 检测 USB 接入。

---

## 9. 实现状态与首板验证清单

### 9.1 原理图状态

四页：**PWR / AON / SW / MCU**。现状：**35 个器件（其中 DNP 1 个：U2B）、26 个网络、零匿名网络**，原理图与 `PCB1.epcb2` 已按 v2.1 Review 意见更新，并逐 pad 校验一致（0 处网络不符）。`U4` 外圈 `LCC-18` 焊盘与 `LC76G (PA)` Pin-to-Pin 兼容，器件腹下绿油完整覆盖、无裸露焊盘或开窗过孔。悬空引脚全部为设计不接项（NC / ADC1-3 / RESERVED / P0.09 / P0.29 / 排针固定脚）。电源域端点与 §4 一致。

### 9.2 已知取舍（不是缺陷，需知情）

| 项 | 说明 |
| --- | --- |
| **M1 符号/封装** | 用真实器件 `PROMICRO NRF52840 方形焊盘-BBB`（符号 26 脚 + 封装 26 焊盘，v1 已打样验证），已存入本工程库 `project`，保存不会因引用校验被剪 |
| **无泄放电阻** | 断轨后靠 `OLED_SCL/SDA` 驱动低约 200ms 泄放，随后切回高阻，零 BOM |
| **RF 无 π 匹配** | 无 VNA、沿用 v1 直连方案（v1 同板宽与天线已实机验证正常） |
| **V_BCKP 架构上不可断电** | R1 直连 AON，LC76G (PA) 的 13µA 是硬地板（年耗 ≈114mAh ≈ 电池 7.6%），换来热启动与 EASY 星历保留 |
| **J1 无反接保护** | JST 有防呆槽，但引线极性取决于压接；接反则 U1 VIN 承受负压而损坏 |
| **GNSS 断电下降速率** | `3.3V_SW` 靠 OLED SCL/SDA 拉低 200ms 泄放至 `<100mV`；LC76G 进深睡前已先发 `$PAIR650,0*25` 再断轨 |

### 9.3 首板必须实测

| # | 项 | 判据 / 动作 |
| --- | --- | --- |
| 1 | **U1 输出** | VOUT 3.23~3.37V；pin4↔pin5 通断 <几 Ω（§3.2） |
| 2 | **nRF `VDD` 电压（已实测 OK）** | 已实测模块 RST = 3.3V，确认芯片 `VDD = 3.3V`，U1 沿用 3.3V 档（`RT9080(N)-33GJ5`）即可；低电量段（`VBAT < 3.4V`）时顺带复测低压压差 |
| 3 | **AON 深睡电流（2026-12 首板实测闭环）** | 实测 `R1 (100Ω)` 压降 `1.5mV` ⇒ `LC76G V_BCKP = 15µA`（OK）；`W25Q128` 进 `0xB9` DPD 省 `7µA`（OK）；**关键固件要求：`3.3V_AON` 上的 `W25Q128` `SCK (P0.17)` / `MOSI (P0.20)` 无外部上下拉，睡眠期必须驱动 `Output LOW` 而非 Hi-Z**（悬空漂移至中点会额外漏 `110~160µA`）。首板淘宝假 `RT9080`（`Iq ≈ 65µA`）测得 System OFF `85µA` / Embassy 空载 `87µA`；**2026-12-19 换正品 LDO 后 `power-breakdown`（3.7 V，µA 档）实测：真 `System OFF = 17µA`、纯底噪 + Embassy `RTC1` = `21µA`、+ 睡眠 IMU/WDT/MPSL 空载 = `23µA`、+ BLE 双广播（`REG1_DCDC=1` 已实测可用）= `23 ↔ ~120µA`（均值 ~50µA）**，优于理论账本 `23.9µA` |
| 4 | **3.3V_SW 关断** | P0.13 拉低且 OLED SCL/SDA 拉低 200ms 后 `<100mV`，且断电保持 **≥1000ms（1 s）**（LC76G 手册 §3.5 / `caps.rs` `sw_rail_min_off_ms = 1000`） |
| 4b | **P0.13 门控有效性（已验证 OK）** | 实测：P0.13 拉低后 **3V3 焊盘 = 0V**，模块 LDO 确实关断。本设计的 3.3V_SW 门控成立，无需在载板另加 load switch |
| 5 | **P0.13 门控语义** | ① 焊盘 5 是否真到 0V/高阻 ② MCU 是否仍活（SWD/BLE）③ 整模块静电流 ④ 复位默认态轨道通断 |
| 6 | **模块 LDO Iq** | `S2TK` 实测确认（ME6211 ~30~55µA vs 参考图 ME6217 100µA，直接影响亮屏 S_on） |
| 7 | **模块静态电流（已定位）** | 实测：P0.13 拉低、3V3 焊盘 = 0V、引脚全高阻、HFCLK/LFCLK 已停、`wfi` 下，**`VBAT > 3.4V` 时仅 ≈5µA**（与手册一致）；当 `VBAT ≤ 3.4V` 进入 `REG0` 3.3V 压差区后升至 ≈50µA。 |
| 8 | **B+/RAW 短接** | ① 断电量 pad1↔pad2 <1Ω ② **只插 USB** 量 pad2：若 ≈4.6~5.0V 立即拆短接 ③ 电池+USB 时 pad2 ≤4.25V |
| 9 | **模块内部电池分压（P0.04）** | 参考图显示分压在 **P0.04**（BAT—R(NC)—004—R(NC)—GND），两颗均 **NC**，零电流。来料可用万用表量 P0.04↔VDDH 与 P0.04↔GND 阻抗确认 |
| 10 | **LGA 封装 pin1 朝向** | 1:1 打印或 3D 比对，确认 U2A/U2B 的 pad1/9/12/14 与封装一致（**唯一能毁板的项**） |
| 11 | **V_BCKP 上电时序** | 双通道示波器抓电池插入瞬间 V_BCKP vs 3.3V_SW，V_BCKP 不得晚于 VCC |
| 12 | **低压端 GPS** | VBAT 2.8V 时测 3.3V_SW（应 2.74~2.77V，高于 LC76G PA 2.55V 下限）；实测 LC76G PA 2.75V 搜星正常；固件可设 VBAT<2.80V 禁高负载（受限于 W25Q128 2.7V） |
| 13 | **电量精度** | 未标定 ±4.5%（4.2V 时 ±190mV）→ 两点标定或只用分档阈值 |
| 14 | **VCC 上限余量 & Backup 唤醒** | LC76G (PA) VCC 上限 3.6V（余量充裕，不再像 L76K 逼近 3.4V）；实测 `$PAIR650,0*25` 断轨 + `GPS_RST` 拉低 ≥100ms 唤醒与 ALP（`$PAIR732,1*21`）电流 |
| 15 | **OLED 模块上拉** | 断电测 J2.3/J2.4 ↔ J2.2 应为 4.7~10k（与 R8/R9 并联后 3.2k） |

### 9.4 低电量策略

3.3V_AON 在电池 < ~3.32V 时随电池跌落，整机低压瓶颈为 **W25Q128 最低工作电压 2.7V**（LC76G PA 可低至 2.55V）：

- 电池 < **2.80V**：禁止开 GPS/OLED 高负载（防止负载压降把 `3.3V_AON` 与电池拉近 `W25Q128` 2.7V 红线）
- 电池 < **2.75V**：软件禁止 Flash 擦写并停止记录，避免半写损坏扇区（`W25Q128JVSIQ` 因 `QE=1` 禁用 `/WP` 引脚，故不在欠压临界点写非易失状态寄存器 `SRP/SRL`）
