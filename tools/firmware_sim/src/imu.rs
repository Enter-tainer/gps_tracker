//! IMU modules imported from the firmware tree (see `gnss.rs` for why these are
//! separate module files instead of inline module blocks).

#[path = "../../../firmware/src/imu/filter.rs"]
pub mod filter;

#[path = "../../../firmware/src/imu/lis2dw12.rs"]
pub mod lis2dw12;

#[path = "../../../firmware/src/imu/lis3dh.rs"]
pub mod lis3dh;
