//! GNSS modules imported from the firmware tree.
//!
//! These live in their own module files rather than an inline `mod gnss { … }`
//! block: a `#[path]` inside an inline module resolves against a base directory
//! that changed between Rust versions (CI's stable rejected the `../../../../`
//! spelling that older toolchains accepted). In a non-`mod.rs` module file the
//! base is the directory named after the file (`src/gnss/`) in every version.

#[path = "../../../firmware/src/gnss/agnss_core.rs"]
pub mod agnss_core;

#[path = "../../../firmware/src/gnss/caps.rs"]
pub mod caps;

#[path = "../../../firmware/src/gnss/nmea_stream.rs"]
pub mod nmea_stream;

#[path = "../../../firmware/src/gnss/nmea_tap.rs"]
pub mod nmea_tap;

#[path = "../../../firmware/src/gnss/driver.rs"]
pub mod driver;

#[path = "../../../firmware/src/gnss/epo_codec.rs"]
pub mod epo_codec;

#[path = "../../../firmware/src/gnss/epo_frame.rs"]
pub mod epo_frame;

#[path = "../../../firmware/src/gnss/state_machine.rs"]
pub mod state_machine;


