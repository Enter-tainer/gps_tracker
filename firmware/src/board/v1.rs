use embassy_nrf::{peripherals, Peri};

/// Hardware resource mapping for v1 (ProMicro nRF52840 + SD card + L76K + LIS3DH + BMP280).
pub struct Board {
    pub led: Peri<'static, peripherals::P0_15>,
    pub button: Peri<'static, peripherals::P1_00>,

    // GPS (L76K on UARTE0)
    pub gps_uart_rx: Peri<'static, peripherals::P0_22>,
    pub gps_uart_tx: Peri<'static, peripherals::P0_20>,
    pub gps_en: Peri<'static, peripherals::P0_24>,
    pub uarte0: Peri<'static, peripherals::UARTE0>,

    // Shared I2C bus (LIS3DH + BMP280 + OLED)
    pub i2c_sda: Peri<'static, peripherals::P1_04>,
    pub i2c_scl: Peri<'static, peripherals::P0_11>,
    pub twispi0: Peri<'static, peripherals::TWISPI0>,

    // SD Card SPI (SPI2 at 8 MHz on hardware to avoid nRF52840 SPIM3 Errata 195; SPI3 under `sim` for LabWired)
    pub spi_miso: Peri<'static, peripherals::P0_02>,
    pub spi_mosi: Peri<'static, peripherals::P1_15>,
    pub spi_sck: Peri<'static, peripherals::P1_11>,
    pub spi_cs: Peri<'static, peripherals::P1_13>,
    #[cfg(not(feature = "sim"))]
    pub sd_spi: Peri<'static, peripherals::SPI2>,
    #[cfg(feature = "sim")]
    pub sd_spi: Peri<'static, peripherals::SPI3>,

    // Unused / extra UART pins on v1 carrier
    pub serial2_rx: Peri<'static, peripherals::P0_06>,
    pub serial2_tx: Peri<'static, peripherals::P0_08>,

    // Battery ADC
    pub battery_adc: Peri<'static, peripherals::P0_31>,
    pub saadc: Peri<'static, peripherals::SAADC>,

    // 3.3V_EN
    pub v3v3_en: Peri<'static, peripherals::P0_13>,

    // USBD
    pub usbd: Peri<'static, peripherals::USBD>,

    // Timer/PPI for BufferedUarte
    pub timer1: Peri<'static, peripherals::TIMER1>,
    pub ppi_ch8: Peri<'static, peripherals::PPI_CH8>,
    pub ppi_ch9: Peri<'static, peripherals::PPI_CH9>,
    pub ppi_group1: Peri<'static, peripherals::PPI_GROUP1>,

    // Hardware Watchdog
    pub wdt: Peri<'static, peripherals::WDT>,

    // BLE / MPSL resources. Absent when the `ble` feature is off (simulator build),
    // because MPSL and SDC are not linked in at all.
    #[cfg(feature = "ble")]
    pub rng: Peri<'static, peripherals::RNG>,
    #[cfg(feature = "ble")]
    pub mpsl: nrf_mpsl::Peripherals<'static>,
    #[cfg(feature = "ble")]
    pub sdc: nrf_sdc::Peripherals<'static>,
}

impl Board {
    pub fn new(p: embassy_nrf::Peripherals) -> Self {
        Self {
            led: p.P0_15,
            button: p.P1_00,
            gps_uart_rx: p.P0_22,
            gps_uart_tx: p.P0_20,
            gps_en: p.P0_24,
            uarte0: p.UARTE0,
            i2c_sda: p.P1_04,
            i2c_scl: p.P0_11,
            twispi0: p.TWISPI0,
            spi_miso: p.P0_02,
            spi_mosi: p.P1_15,
            spi_sck: p.P1_11,
            spi_cs: p.P1_13,
            #[cfg(not(feature = "sim"))]
            sd_spi: p.SPI2,
            #[cfg(feature = "sim")]
            sd_spi: p.SPI3,
            serial2_rx: p.P0_06,
            serial2_tx: p.P0_08,
            battery_adc: p.P0_31,
            saadc: p.SAADC,
            v3v3_en: p.P0_13,
            usbd: p.USBD,
            timer1: p.TIMER1,
            ppi_ch8: p.PPI_CH8,
            ppi_ch9: p.PPI_CH9,
            ppi_group1: p.PPI_GROUP1,
            wdt: p.WDT,
            #[cfg(feature = "ble")]
            rng: p.RNG,
            #[cfg(feature = "ble")]
            mpsl: nrf_mpsl::Peripherals::new(
                p.RTC0,
                p.TIMER0,
                p.TEMP,
                p.PPI_CH19,
                p.PPI_CH30,
                p.PPI_CH31,
            ),
            #[cfg(feature = "ble")]
            sdc: nrf_sdc::Peripherals::new(
                p.PPI_CH17,
                p.PPI_CH18,
                p.PPI_CH20,
                p.PPI_CH21,
                p.PPI_CH22,
                p.PPI_CH23,
                p.PPI_CH24,
                p.PPI_CH25,
                p.PPI_CH26,
                p.PPI_CH27,
                p.PPI_CH28,
                p.PPI_CH29,
            ),
        }
    }
}
