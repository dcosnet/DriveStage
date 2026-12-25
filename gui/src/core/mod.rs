//! Core logic: device discovery, the engine bridge, privileged runs.

pub mod bootloader;
pub mod disk;
pub mod engine;
pub mod error;
pub mod payload;
pub mod script;
pub mod sudo;

pub use bootloader::Bootloader;
pub use disk::{list_block_devices, BlockDevice};
pub use payload::{Payload, PayloadKind};
pub use sudo::{Privilege, SudoSession};
