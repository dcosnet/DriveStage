//! Drive setup wizard page.
//!
//! Workflow:
//!   1. Pick a removable/USB device from the list (filtered, safe-only)
//!   2. Configure: ESP size, payload label, bootloader
//!   3. Confirm (type the device name)
//!   4. Run setup — partition + format + install bootloader + scan
//!   5. Live progress bar + log streaming

use iced::widget::{
    self, button, checkbox, column, container, progress_bar, row, text, text_input,
};
use iced::{Alignment, Command, Element, Font, Length, Padding};
use std::sync::Arc;
use tokio::sync::Mutex;

use super::Effect;
use crate::core::{error::Result, BlockDevice, Bootloader, SudoSession};
use crate::theme::Palette;

#[derive(Default)]
pub struct SetupPage {
    pub esp_size_mb: u32,
    pub payload_label: String,
    pub esp_label: String,
    pub install_bios: bool,
    pub install_uefi: bool,
    pub bootloader: Bootloader,
    pub confirm_text: String,
    pub running: bool,
    pub progress: f32,
    pub progress_label: String,
    pub log_buffer: Arc<Mutex<Vec<String>>>,
}

#[derive(Debug, Clone)]
pub enum SetupMessage {
    EspSizeChanged(String),
    PayloadLabelChanged(String),
    EspLabelChanged(String),
    ToggleBios(bool),
    ToggleUefi(bool),
    BootloaderPicked(Bootloader),
    ConfirmTextChanged(String),
    StartSetup,
    Progress(f32, String),
    LogLine(String),
    SetupComplete(std::result::Result<(), String>),
}

impl SetupPage {
    pub fn new() -> Self {
        Self {
            esp_size_mb: 512,
            payload_label: "DRIVESTAGE".into(),
            esp_label: "DRIVESTAGE-EFI".into(),
            install_bios: true,
            install_uefi: true,
            bootloader: Bootloader::Grub2,
            confirm_text: String::new(),
            running: false,
            progress: 0.0,
            progress_label: "Idle".into(),
            log_buffer: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn update(
        &mut self,
        msg: SetupMessage,
        disk: Option<&BlockDevice>,
        sudo: &SudoSession,
    ) -> (Option<Command<SetupMessage>>, Option<Effect<SetupMessage>>) {
        match msg {
            SetupMessage::EspSizeChanged(s) => {
                self.esp_size_mb = s.parse().unwrap_or(512);
            }
            SetupMessage::PayloadLabelChanged(s) => self.payload_label = s,
            SetupMessage::EspLabelChanged(s) => self.esp_label = s,
            SetupMessage::ToggleBios(b) => self.install_bios = b,
            SetupMessage::ToggleUefi(b) => self.install_uefi = b,
            SetupMessage::BootloaderPicked(b) => self.bootloader = b,
            SetupMessage::ConfirmTextChanged(s) => self.confirm_text = s,
            SetupMessage::Progress(p, label) => {
                self.progress = p;
                self.progress_label = label;
            }
            SetupMessage::LogLine(line) => {
                let buf = self.log_buffer.clone();
                tokio::spawn(async move {
                    let mut g = buf.lock().await;
                    g.push(line);
                    let len = g.len();
                    if len > 200 {
                        g.drain(0..len - 200);
                    }
                });
            }
            SetupMessage::StartSetup => {
                if self.running {
                    return (None, None);
                }
                let dev = match disk {
                    Some(d) => d.path.to_string_lossy().into_owned(),
                    None => return (None, None),
                };

                let dev_basename = std::path::Path::new(&dev)
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if self.confirm_text != dev_basename {
                    return (None, None);
                }

                self.running = true;
                self.progress = 0.05;
                self.progress_label = "Starting setup...".into();

                let sudo = sudo.clone();
                let esp_size = self.esp_size_mb;
                let payload_label = self.payload_label.clone();
                let esp_label = self.esp_label.clone();
                let bootloader = self.bootloader;
                let install_bios = self.install_bios;
                let install_uefi = self.install_uefi;

                let effect: Effect<SetupMessage> = Box::pin(async move {
                    match run_setup(
                        &sudo,
                        &dev,
                        SetupOpts {
                            esp_size_mb: esp_size,
                            payload_label,
                            esp_label,
                            bootloader,
                            install_bios,
                            install_uefi,
                        },
                    )
                    .await
                    {
                        Ok(()) => SetupMessage::SetupComplete(Ok(())),
                        Err(e) => SetupMessage::SetupComplete(Err(e.to_string())),
                    }
                });
                return (None, Some(effect));
            }
            SetupMessage::SetupComplete(res) => {
                self.running = false;
                self.progress = if res.is_ok() { 1.0 } else { 0.0 };
                self.progress_label = match &res {
                    Ok(()) => "Setup complete.".into(),
                    Err(e) => format!("Setup failed: {}", e),
                };
            }
        }
        (None, None)
    }

    pub fn view(&self, disk: Option<&BlockDevice>) -> Element<'_, SetupMessage> {
        let title = text("DRIVE SETUP WIZARD")
            .size(16.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));

        let disk_card = match disk {
            Some(d) => self.view_disk_card(d),
            None => container(
                text("No device selected. Go to the device list →")
                    .style(iced::theme::Text::Color(Palette::FG_DIM)),
            )
            .padding(Padding::new(20.0))
            .into(),
        };

        let opts = self.view_options();
        let confirm = self.view_confirm(disk);
        let actions = self.view_actions(disk);

        let progress_section: Element<SetupMessage> = if self.running || self.progress > 0.0 {
            column![
                text(self.progress_label.clone())
                    .size(12.0)
                    .font(Font::MONOSPACE)
                    .style(iced::theme::Text::Color(Palette::FG_MUTED)),
                progress_bar(0.0..=1.0, self.progress).height(Length::Fixed(8.0)),
            ]
            .spacing(4.0)
            .into()
        } else {
            row!().into()
        };

        column![title, disk_card, opts, confirm, actions, progress_section,]
            .spacing(16.0)
            .padding(Padding::new(0.0))
            .into()
    }

    fn view_disk_card(&self, d: &BlockDevice) -> Element<'_, SetupMessage> {
        let name = text(d.path.display().to_string())
            .size(18.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_BRIGHT));
        let model = text(d.model.clone().unwrap_or_else(|| "Unknown".into()))
            .size(13.0)
            .style(iced::theme::Text::Color(Palette::FG_MUTED));
        let size = text(d.size_human())
            .size(13.0)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));
        let tran = text(d.transport_label())
            .size(11.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::INFO));

        container(
            column![
                row![name, widget::horizontal_space(), size].align_items(Alignment::Center),
                row![model, widget::horizontal_space(), tran].align_items(Alignment::Center),
            ]
            .spacing(4.0)
            .padding(Padding::new(12.0)),
        )
        .style(|_t: &iced::Theme| widget::container::Appearance {
            background: Some(iced::Background::Color(Palette::BG_SURFACE)),
            border: iced::Border {
                color: Palette::BORDER,
                width: 1.0,
                radius: 4.0.into(),
            },
            ..Default::default()
        })
        .width(Length::Fill)
        .into()
    }

    fn view_options(&self) -> Element<'_, SetupMessage> {
        let section_title = text("OPTIONS")
            .size(11.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_DIM));

        let esp_size_input = row![
            text("ESP size (MB)")
                .size(12.0)
                .style(iced::theme::Text::Color(Palette::FG_MUTED))
                .width(Length::Fixed(140.0)),
            text_input("512", &self.esp_size_mb.to_string())
                .on_input(SetupMessage::EspSizeChanged)
                .size(13.0)
                .width(Length::Fixed(120.0)),
        ]
        .spacing(8.0)
        .align_items(Alignment::Center);

        let payload_label_input = row![
            text("Payload label")
                .size(12.0)
                .style(iced::theme::Text::Color(Palette::FG_MUTED))
                .width(Length::Fixed(140.0)),
            text_input("DRIVESTAGE", &self.payload_label)
                .on_input(SetupMessage::PayloadLabelChanged)
                .size(13.0)
                .width(Length::Fixed(200.0)),
        ]
        .spacing(8.0)
        .align_items(Alignment::Center);

        let esp_label_input = row![
            text("ESP label")
                .size(12.0)
                .style(iced::theme::Text::Color(Palette::FG_MUTED))
                .width(Length::Fixed(140.0)),
            text_input("DRIVESTAGE-EFI", &self.esp_label)
                .on_input(SetupMessage::EspLabelChanged)
                .size(13.0)
                .width(Length::Fixed(200.0)),
        ]
        .spacing(8.0)
        .align_items(Alignment::Center);

        let bootloader_pick = row![
            text("Bootloader")
                .size(12.0)
                .style(iced::theme::Text::Color(Palette::FG_MUTED))
                .width(Length::Fixed(140.0)),
            widget::pick_list(
                Bootloader::all(),
                Some(self.bootloader),
                SetupMessage::BootloaderPicked,
            )
            .text_size(13.0)
            .padding(Padding::new(6.0)),
        ]
        .spacing(8.0)
        .align_items(Alignment::Center);

        let bl_desc = text(self.bootloader.description())
            .size(11.0)
            .style(iced::theme::Text::Color(Palette::FG_DIM));

        let targets = row![
            checkbox("BIOS (i386-pc)", self.install_bios)
                .on_toggle(SetupMessage::ToggleBios)
                .size(13.0),
            checkbox("UEFI (x86_64-efi)", self.install_uefi)
                .on_toggle(SetupMessage::ToggleUefi)
                .size(13.0),
        ]
        .spacing(20.0);

        container(
            column![
                section_title,
                esp_size_input,
                payload_label_input,
                esp_label_input,
                bootloader_pick,
                bl_desc,
                targets,
            ]
            .spacing(10.0)
            .padding(Padding::new(12.0)),
        )
        .style(|_t: &iced::Theme| widget::container::Appearance {
            background: Some(iced::Background::Color(Palette::BG_SURFACE)),
            border: iced::Border {
                color: Palette::BORDER,
                width: 1.0,
                radius: 4.0.into(),
            },
            ..Default::default()
        })
        .width(Length::Fill)
        .into()
    }

    fn view_confirm(&self, disk: Option<&BlockDevice>) -> Element<'_, SetupMessage> {
        let dev_name = disk
            .map(|d| {
                d.path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .unwrap_or_default();

        let warn = text(format!(
            "Type the device name ({}) to confirm. ALL DATA WILL BE LOST.",
            dev_name
        ))
        .size(12.0)
        .style(iced::theme::Text::Color(Palette::WARN));

        let input = text_input(&dev_name, &self.confirm_text)
            .on_input(SetupMessage::ConfirmTextChanged)
            .size(14.0)
            .font(Font::MONOSPACE)
            .width(Length::Fixed(240.0));

        container(
            column![warn, input]
                .spacing(8.0)
                .padding(Padding::new(12.0)),
        )
        .style(|_t: &iced::Theme| widget::container::Appearance {
            background: Some(iced::Background::Color(Palette::BG_SURFACE)),
            border: iced::Border {
                color: Palette::WARN,
                width: 1.0,
                radius: 4.0.into(),
            },
            ..Default::default()
        })
        .width(Length::Fill)
        .into()
    }

    fn view_actions(&self, disk: Option<&BlockDevice>) -> Element<'_, SetupMessage> {
        let dev_name = disk
            .map(|d| {
                d.path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        let confirmed = !self.confirm_text.is_empty() && self.confirm_text == dev_name;
        let can_start = confirmed && !self.running && disk.is_some();

        let setup_btn = if can_start {
            button(
                text("PROVISION DRIVE")
                    .size(13.0)
                    .style(iced::theme::Text::Color(Palette::BG_DEEP)),
            )
            .on_press(SetupMessage::StartSetup)
            .padding(Padding::new(12.0))
            .style(super::widgets::destructive())
        } else {
            button(
                text("PROVISION DRIVE")
                    .size(13.0)
                    .style(iced::theme::Text::Color(Palette::FG_DIM)),
            )
            .padding(Padding::new(12.0))
            .style(super::widgets::secondary())
        };

        row![setup_btn].into()
    }
}

#[derive(Debug, Clone)]
pub struct SetupOpts {
    pub esp_size_mb: u32,
    pub payload_label: String,
    pub esp_label: String,
    pub bootloader: Bootloader,
    pub install_bios: bool,
    pub install_uefi: bool,
}

async fn run_setup(sudo: &SudoSession, dev: &str, opts: SetupOpts) -> Result<()> {
    use crate::core::script::script_path;

    let script = script_path()?;

    // GUI-2: Pass user-configured options as env vars to the bash script.
    // Use `env` prefix so sudo preserves them (sudo strips env by default).
    let esp_size_str = opts.esp_size_mb.to_string();
    let argv: Vec<String> = vec![
        "env".into(),
        format!("ESP_SIZE_MB={}", esp_size_str),
        format!("PAYLOAD_LABEL={}", opts.payload_label),
        format!("ESP_LABEL={}", opts.esp_label),
        "ASSUME_YES=1".into(),
        "bash".into(),
        script,
        "setup".into(),
        dev.into(),
    ];
    let argv_refs: Vec<&str> = argv.iter().map(|s| s.as_str()).collect();

    let log_buf: std::sync::Arc<tokio::sync::Mutex<String>> =
        std::sync::Arc::new(tokio::sync::Mutex::new(String::new()));
    let log_for_cb = log_buf.clone();
    let code = sudo
        .run_streaming(&argv_refs, move |line: String| {
            if let Ok(mut g) = log_for_cb.try_lock() {
                g.push_str(&line);
                g.push('\n');
            }
        })
        .await?;
    let log = log_buf.lock().await.clone();

    if code != 0 {
        return Err(crate::core::AppError::CommandFailed {
            cmd: argv_refs.join(" "),
            code,
            output: log,
        });
    }

    // If bootloader != GRUB2, also install it (the bash script installs GRUB2 by default)
    if opts.bootloader != Bootloader::Grub2 {
        use crate::core::bootloader::{install, InstallRequest};

        let payload_mount = "/mnt/drivestage/payload";
        let esp_mount = format!("{}/boot/efi", payload_mount);
        let boot_mount = format!("{}/boot", payload_mount);

        let req = InstallRequest {
            bootloader: opts.bootloader,
            target_disk: dev.to_string(),
            esp_mount,
            boot_mount,
            payload_mount: payload_mount.to_string(),
            install_bios: opts.install_bios,
            install_uefi: opts.install_uefi,
        };

        install(sudo, &req, |_| {}).await?;
    }

    Ok(())
}
