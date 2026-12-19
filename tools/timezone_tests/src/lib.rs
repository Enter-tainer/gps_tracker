// The whole firmware timezone module is compiled here, but the host tests only
// exercise its public lookup API: the remaining constants and helpers are used
// by the firmware build, not by this harness.
#![allow(dead_code)]

#[path = "../../../firmware/src/timezone.rs"]
mod timezone;
