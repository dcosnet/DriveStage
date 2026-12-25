//! Locates the blkstage.sh engine the GUI runs as root.
//!
//! Resolution order:
//!   1. `$DRIVESTAGE_SH` (developer override; must be an existing file)
//!   2. `/usr/lib/drivestage/blkstage.sh` (system install, root-owned)
//!   3. the copy built into this binary, written to a private 0700
//!      directory (`$XDG_RUNTIME_DIR/drivestage`, else the user cache dir)
//!
//! The current directory is never searched: a stray `assets/blkstage.sh`
//! there must not end up running as root.

use std::path::{Path, PathBuf};

use crate::core::error::{AppError, Result};

/// The engine this GUI was built with.
pub const BUNDLED_SCRIPT: &str = include_str!("../../assets/blkstage.sh");

pub const SYSTEM_SCRIPT: &str = "/usr/lib/drivestage/blkstage.sh";

pub fn script_path() -> Result<String> {
    if let Ok(p) = std::env::var("DRIVESTAGE_SH") {
        if Path::new(&p).is_file() {
            return Ok(p);
        }
        return Err(AppError::ScriptMissing(format!(
            "DRIVESTAGE_SH={} (no such file)",
            p
        )));
    }
    if Path::new(SYSTEM_SCRIPT).is_file() {
        return Ok(SYSTEM_SCRIPT.to_string());
    }
    let dir = private_dir().ok_or_else(|| {
        AppError::ScriptMissing("no runtime or cache directory for the built-in engine".into())
    })?;
    write_bundled(&dir).map(|p| p.to_string_lossy().into_owned())
}

/// A per-user directory only the user can enter (0700 once created).
pub fn private_dir() -> Option<PathBuf> {
    if let Some(rt) = std::env::var_os("XDG_RUNTIME_DIR") {
        let p = PathBuf::from(rt);
        if p.is_dir() {
            return Some(p.join("drivestage"));
        }
    }
    directories::ProjectDirs::from("net", "dcos", "drivestage").map(|d| d.cache_dir().to_path_buf())
}

/// Write the built-in engine to `<dir>/blkstage.sh` (dir 0700, file 0644),
/// rewriting it when the content differs.
fn write_bundled(dir: &Path) -> Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    let path = dir.join("blkstage.sh");
    let current = std::fs::read_to_string(&path).ok();
    if current.as_deref() != Some(BUNDLED_SCRIPT) {
        let tmp = dir.join(".blkstage.sh.new");
        std::fs::write(&tmp, BUNDLED_SCRIPT)?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_engine_is_the_current_one() {
        assert!(BUNDLED_SCRIPT.starts_with("#!/usr/bin/env bash"));
        assert!(BUNDLED_SCRIPT.contains("DS_VERSION=\"0.6.0\""));
        assert!(BUNDLED_SCRIPT.contains("print_inventory()"));
    }

    #[test]
    fn bundled_copy_is_written_private_and_refreshed() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("ds-script-test-{}", std::process::id()));
        let dir = base.join("drivestage");
        let p = write_bundled(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), BUNDLED_SCRIPT);
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        std::fs::write(&p, "stale").unwrap();
        write_bundled(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), BUNDLED_SCRIPT);
        std::fs::remove_dir_all(&base).unwrap();
    }
}
