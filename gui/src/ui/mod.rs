//! UI pages — one module per tab.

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

/// Type alias for an async effect that returns a page-specific Message.
/// This allows pages to dispatch loaded data (payloads, file contents,
/// SMART output, etc.) back into the update loop.
pub type Effect<M> = std::pin::Pin<Box<dyn std::future::Future<Output = M> + Send>>;
