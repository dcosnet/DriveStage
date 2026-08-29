//! drivestage-gui — modern Linux GUI for building DriveStage drives.
//!
//! Inspired by Easy2Boot and RMPrepUSB; built from scratch for the ext4/UEFI era.
//! Rust + Iced, dark tech utility aesthetic. Wraps the bundled blkstage.sh
//! bash script for partitioning, formatting, and GRUB install; native Rust
//! handles disk discovery and UI state.
//!
//! Author: Jeremy Anderson <info@dcos.net>

// Dead code is permitted in modules that expose a public API surface for
// future use (error variants, helper functions, struct fields reserved
// for upcoming features). Individual items that are genuinely unused
// should be removed; these are intentional API reservations.
#![allow(dead_code)]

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
            ..Default::default()
        },
        default_text_size: iced::Pixels(13.0),
        antialiasing: true,
        fonts: Vec::new(),
        ..Default::default()
    })
}
