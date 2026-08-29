//! Central error types for the app.

use thiserror::Error;

pub type Result<T> = std::result::Result<T, AppError>;

#[derive(Error, Debug)]
pub enum AppError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("sudo authentication required (no cached credentials)")]
    SudoAuthRequired,

    #[error("sudo authentication failed (wrong password)")]
    SudoAuthFailed,

    #[error("command failed ({code}): {cmd}\nOutput: {output}")]
    CommandFailed {
        cmd: String,
        code: i32,
        output: String,
    },

    #[error("device not found: {0}")]
    DeviceNotFound(String),

    #[error("not a block device: {0}")]
    NotABlockDevice(String),

    #[error("refused: target disk contains mounted OS partition ({0})")]
    UnsafeDisk(String),

    #[error("bash script not found at {0}. Reinstall the package or set DRIVESTAGE_SH.")]
    ScriptMissing(String),

    #[error("operation cancelled by user")]
    Cancelled,

    #[error("unsupported bootloader: {0}")]
    UnsupportedBootloader(String),

    #[error("partition operation failed: {0}")]
    PartitionFailed(String),

    #[error("payload error: {0}")]
    Payload(String),

    #[error("other: {0}")]
    Other(String),
}
