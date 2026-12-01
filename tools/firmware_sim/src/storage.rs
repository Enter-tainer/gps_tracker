//! Storage modules imported from the firmware tree (see `gnss.rs` for why these
//! are separate module files instead of inline module blocks).

#[path = "../../../firmware/src/storage/gpz.rs"]
pub mod gpz;

#[path = "../../../firmware/src/storage/nor_w25q128.rs"]
pub mod nor_w25q128;

#[path = "../../../firmware/src/storage/lfs_store.rs"]
pub mod lfs_store;

#[path = "../../../firmware/src/storage/gpsl0_compact.rs"]
pub mod gpsl0_compact;

