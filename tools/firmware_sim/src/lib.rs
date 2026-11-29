//! Host-side behavioral simulator importing pure-Rust modules directly from `firmware/src/`.

#[path = "../../../firmware/src/board/caps.rs"]
pub mod board_caps;

#[path = "../../../firmware/src/power/core.rs"]
pub mod power_core;

#[path = "../../../firmware/src/battery.rs"]
pub mod battery;

pub mod gnss {
    #[path = "../../../../firmware/src/gnss/caps.rs"]
    pub mod caps;

    #[path = "../../../../firmware/src/gnss/nmea_stream.rs"]
    pub mod nmea_stream;

    #[path = "../../../../firmware/src/gnss/driver.rs"]
    pub mod driver;

    #[path = "../../../../firmware/src/gnss/state_machine.rs"]
    pub mod state_machine;
}

pub mod imu {
    #[path = "../../../../firmware/src/imu/filter.rs"]
    pub mod filter;

    #[path = "../../../../firmware/src/imu/lis2dw12.rs"]
    pub mod lis2dw12;
}

pub mod storage {
    #[path = "../../../../firmware/src/storage/gpz.rs"]
    pub mod gpz;

    #[path = "../../../../firmware/src/storage/nor_w25q128.rs"]
    pub mod nor_w25q128;

    #[path = "../../../../firmware/src/storage/lfs_store.rs"]
    pub mod lfs_store;

    #[path = "../../../../firmware/src/storage/gpsl0_compact.rs"]
    pub mod gpsl0_compact;
}
