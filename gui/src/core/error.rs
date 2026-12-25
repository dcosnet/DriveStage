//! Central error type.

use thiserror::Error;

pub type Result<T> = std::result::Result<T, AppError>;

#[derive(Error, Debug)]
pub enum AppError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("authentication required: press Authenticate and enter your password")]
    SudoAuthRequired,

    #[error("sudo rejected the password")]
    SudoAuthFailed,

    #[error("engine: {0}")]
    Engine(String),

    #[error("engine script not found: {0}. Reinstall the package or set DRIVESTAGE_SH.")]
    ScriptMissing(String),

    #[error("{0}")]
    Other(String),
}
