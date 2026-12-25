//! UI pages, one module per tab.

pub mod bootloader;
pub mod diagnostics;
pub mod menu_editor;
pub mod payload;
pub mod setup;
pub mod widgets;

pub use bootloader::{BootloaderMessage, BootloaderPage};
pub use diagnostics::{DiagnosticsMessage, DiagnosticsPage};
pub use menu_editor::{MenuEditorMessage, MenuEditorPage};
pub use payload::{PayloadMessage, PayloadPage};
pub use setup::{SetupMessage, SetupPage};

use crate::core::{BlockDevice, SudoSession};

/// What every page gets from the app.
pub struct Ctx<'a> {
    pub disk: Option<&'a BlockDevice>,
    pub sudo: &'a SudoSession,
    /// Some page is running an engine job (only one runs at a time).
    pub busy: bool,
}

/// The selected disk's device path, e.g. "/dev/sdb".
pub fn disk_path(disk: Option<&BlockDevice>) -> Option<String> {
    disk.map(|d| d.path.to_string_lossy().into_owned())
}
