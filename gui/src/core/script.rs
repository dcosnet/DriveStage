//! Locates the bundled blkstage.sh script.
//!
//! Resolution order:
//!   1. $DRIVESTAGE_SH env var (developer override)
//!   2. ./assets/blkstage.sh (relative to CWD, dev mode)
//!   3. ~/.local/share/drivestage/blkstage.sh (cargo install layout)
//!   4. /usr/lib/drivestage/blkstage.sh (system install)
//!   5. /usr/local/lib/drivestage/blkstage.sh

use crate::core::error::Result;
use std::path::PathBuf;

pub fn script_path() -> Result<String> {
    // 1. env override
    if let Ok(p) = std::env::var("DRIVESTAGE_SH") {
        if std::path::Path::new(&p).exists() {
            return Ok(p);
        }
    }

    // 2. dev-mode: ./assets/blkstage.sh relative to CWD
    let dev = PathBuf::from("assets/blkstage.sh");
    if dev.exists() {
        return Ok(dev.canonicalize()?.to_string_lossy().into_owned());
    }

    // 3. cargo install layout: ~/.local/share/drivestage/blkstage.sh
    if let Some(proj_dirs) = directories::ProjectDirs::from("dev", "drivestage", "gui") {
        let data_dir = proj_dirs.data_dir();
        let p = data_dir.join("blkstage.sh");
        if p.exists() {
            return Ok(p.to_string_lossy().into_owned());
        }
    }

    // 4. system install
    for prefix in ["/usr/lib/drivestage", "/usr/local/lib/drivestage"] {
        let p = PathBuf::from(prefix).join("blkstage.sh");
        if p.exists() {
            return Ok(p.to_string_lossy().into_owned());
        }
    }

    Err(crate::core::error::AppError::ScriptMissing(
        "assets/blkstage.sh (searched env, CWD, ~/.local/share, /usr/lib, /usr/local/lib)".into(),
    ))
}

/// Bundled script contents — embedded at compile time via include_str!.
/// Used by the "Install script to disk" action in the GUI.
pub const BUNDLED_SCRIPT: &str = include_str!("../../assets/blkstage.sh");
