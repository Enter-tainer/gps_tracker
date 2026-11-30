#![no_std]
#![no_main]

use defmt_rtt as _;
use embassy_time::Timer;
use panic_probe as _;

#[embassy_executor::main]
async fn main(_spawner: embassy_executor::Spawner) {
    let _p = embassy_nrf::init(Default::default());
    defmt::info!("rtc probe boot");
    let mut ticks: u32 = 0;
    loop {
        Timer::after_millis(100).await;
        ticks += 1;
        defmt::info!("rtc probe tick {}", ticks);
    }
}
