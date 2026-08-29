//! Core logic — disk I/O, bootloader dispatch, payload management, sudo.

pub mod bootloader;
pub mod config_gen;
pub mod disk;
pub mod error;
pub mod payload;
pub mod script;
pub mod sudo;

pub use bootloader::Bootloader;
#[allow(unused_imports)]
pub use config_gen::{generate_configs, GeneratedConfig};
pub use disk::{is_disk_safe_to_wipe, list_block_devices, BlockDevice};
pub use error::{AppError, Result};
pub use payload::{deploy as deploy_payload, list_payloads, Payload, PayloadKind};
pub use sudo::SudoSession;
