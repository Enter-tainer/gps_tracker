//! Host-side behavioral simulator importing pure-Rust modules directly from `firmware/src/`.
//!
//! `gnss`, `imu` and `storage` live in their own module files (`src/gnss.rs`, …)
//! because a `#[path]` inside an inline module resolves against a base directory
//! that changed between Rust versions; see `gnss.rs`.

#[path = "../../../firmware/src/board/caps.rs"]
pub mod board_caps;

#[path = "../../../firmware/src/power/core.rs"]
pub mod power_core;

#[path = "../../../firmware/src/battery.rs"]
pub mod battery;

#[path = "../../../firmware/src/ble_mux.rs"]
pub mod ble_mux;

#[path = "../../../firmware/src/casic.rs"]
pub mod casic;

#[path = "../../../firmware/src/display_brightness.rs"]
pub mod display_brightness;

pub mod gnss;
pub mod imu;
pub mod storage;
