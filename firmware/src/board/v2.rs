use embassy_nrf::{Peri, peripherals};

/// Pins and peripheral for `3.3V_SW` GNSS (`UARTE0` + Timer/PPI for `BufferedUarte`).
pub struct SwGpsPeripherals {
    pub uarte: Peri<'static, peripherals::UARTE0>,
    pub rx: Peri<'static, peripherals::P0_08>,
    pub tx: Peri<'static, peripherals::P0_06>,
    pub rst_n: Peri<'static, peripherals::P0_02>,
    pub en_pin5: Peri<'static, peripherals::P1_13>,
    pub timer1: Peri<'static, peripherals::TIMER1>,
    pub ppi_ch8: Peri<'static, peripherals::PPI_CH8>,
    pub ppi_ch9: Peri<'static, peripherals::PPI_CH9>,
    pub ppi_group1: Peri<'static, peripherals::PPI_GROUP1>,
}

/// Pins and peripheral for `3.3V_SW` OLED (`TWISPI1`).
pub struct SwOledPeripherals {
    pub twi: Peri<'static, peripherals::TWISPI1>,
    pub sda: Peri<'static, peripherals::P1_04>,
    pub scl: Peri<'static, peripherals::P0_11>,
}

/// Pins and peripheral for `3.3V_AON` NOR Flash W25Q128 (`SPI2`).
pub struct AonFlashPeripherals {
    pub spi: Peri<'static, peripherals::SPI2>,
    pub sck: Peri<'static, peripherals::P0_17>,
    pub mosi: Peri<'static, peripherals::P0_20>,
    pub miso: Peri<'static, peripherals::P0_22>,
    pub cs: Peri<'static, peripherals::P1_06>,
}

/// Pins and peripheral for `3.3V_AON` IMU (`TWISPI0`).
pub struct AonImuPeripherals {
    pub twi: Peri<'static, peripherals::TWISPI0>,
    pub sda: Peri<'static, peripherals::P1_00>,
    pub scl: Peri<'static, peripherals::P0_24>,
    pub int1: Peri<'static, peripherals::P1_15>,
    pub int2: Peri<'static, peripherals::P0_10>,
}

/// Hardware resource mapping for v2.1 (`docs/design-v2.1-final.md`).
pub struct Board {
    pub led: Peri<'static, peripherals::P0_15>,
    pub button: Peri<'static, peripherals::P1_11>,
    pub v3v3_sw_en: Peri<'static, peripherals::P0_13>,

    pub gps: SwGpsPeripherals,
    pub oled: SwOledPeripherals,
    pub flash: AonFlashPeripherals,
    pub imu: AonImuPeripherals,

    // Unused pins explicitly kept Hi-Z
    pub unused_p0_29: Peri<'static, peripherals::P0_29>,
    pub unused_p0_09: Peri<'static, peripherals::P0_09>,

    // Battery ADC (P0.31 / AIN7, 1M/1M divider)
    pub bat_adc: Peri<'static, peripherals::P0_31>,
    pub saadc: Peri<'static, peripherals::SAADC>,

    // Hardware Watchdog
    pub wdt: Peri<'static, peripherals::WDT>,

    // USB Device (CDC-ACM console when VBUS detected)
    pub usbd: Peri<'static, peripherals::USBD>,

    // BLE / MPSL resources. Absent when the `ble` feature is off (simulator build),
    // because MPSL and SDC are not linked in at all.
    #[cfg(feature = "ble")]
    pub rng: Peri<'static, peripherals::RNG>,
    #[cfg(feature = "ble")]
    pub nvmc: Peri<'static, peripherals::NVMC>,
    #[cfg(feature = "ble")]
    pub mpsl: nrf_mpsl::Peripherals<'static>,
    #[cfg(feature = "ble")]
    pub sdc: nrf_sdc::Peripherals<'static>,
}

impl Board {
    pub fn new(p: embassy_nrf::Peripherals) -> Self {
        Self {
            led: p.P0_15,
            button: p.P1_11,
            v3v3_sw_en: p.P0_13,
            gps: SwGpsPeripherals {
                uarte: p.UARTE0,
                rx: p.P0_08,
                tx: p.P0_06,
                rst_n: p.P0_02,
                en_pin5: p.P1_13,
                timer1: p.TIMER1,
                ppi_ch8: p.PPI_CH8,
                ppi_ch9: p.PPI_CH9,
                ppi_group1: p.PPI_GROUP1,
            },
            oled: SwOledPeripherals {
                twi: p.TWISPI1,
                sda: p.P1_04,
                scl: p.P0_11,
            },
            flash: AonFlashPeripherals {
                spi: p.SPI2,
                sck: p.P0_17,
                mosi: p.P0_20,
                miso: p.P0_22,
                cs: p.P1_06,
            },
            imu: AonImuPeripherals {
                twi: p.TWISPI0,
                sda: p.P1_00,
                scl: p.P0_24,
                int1: p.P1_15,
                int2: p.P0_10,
            },
            unused_p0_29: p.P0_29,
            unused_p0_09: p.P0_09,
            bat_adc: p.P0_31,
            saadc: p.SAADC,
            wdt: p.WDT,
            usbd: p.USBD,
            #[cfg(feature = "ble")]
            rng: p.RNG,
            #[cfg(feature = "ble")]
            nvmc: p.NVMC,
            #[cfg(feature = "ble")]
            mpsl: nrf_mpsl::Peripherals::new(
                p.RTC0, p.TIMER0, p.TEMP, p.PPI_CH19, p.PPI_CH30, p.PPI_CH31,
            ),
            #[cfg(feature = "ble")]
            sdc: nrf_sdc::Peripherals::new(
                p.PPI_CH17, p.PPI_CH18, p.PPI_CH20, p.PPI_CH21, p.PPI_CH22, p.PPI_CH23, p.PPI_CH24,
                p.PPI_CH25, p.PPI_CH26, p.PPI_CH27, p.PPI_CH28, p.PPI_CH29,
            ),
        }
    }
}
