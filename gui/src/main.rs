//! drivestage-gui — modern Linux GUI for building DriveStage drives.
//!
//! Inspired by Easy2Boot and RMPrepUSB; built from scratch for the ext4/UEFI era.
//! Rust + Iced. Every change to a drive runs through the blkstage.sh engine
//! as root; the GUI handles device discovery, input checks, progress and
//! cancellation.
//!
//! Author: Jeremy Anderson <info@dcos.net>

mod app;
mod core;
mod theme;
mod ui;

use iced::application::Application;
use iced::window::Settings as WindowSettings;
use iced::{Settings, Size};

use crate::app::App;

fn main() -> iced::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp_secs()
        .init();

    log::info!("drivestage-gui starting up");

    App::run(Settings {
        id: Some("dev.drivestage.gui".into()),
        window: WindowSettings {
            size: Size::new(1280.0, 820.0),
            min_size: Some(Size::new(960.0, 640.0)),
            resizable: true,
            decorations: true,
            transparent: false,
            // CloseRequested is handled by the app: a running job is
            // stopped (and the drive unmounted) before the window closes.
            exit_on_close_request: false,
            ..Default::default()
        },
        default_text_size: iced::Pixels(13.0),
        antialiasing: true,
        fonts: Vec::new(),
        ..Default::default()
    })
}
