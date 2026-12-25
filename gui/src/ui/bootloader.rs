//! UEFI menu page.
//!
//! Reads which loaders the selected drive boots with (engine `status`) and
//! switches its UEFI menu between GRUB, systemd-boot, Limine and rEFInd
//! (engine `bootloader`). The payload menu itself is always GRUB, and BIOS
//! boot is always GRUB.

use iced::widget::{self, button, column, container, row, text};
use iced::{Alignment, Command, Element, Font, Length, Padding};

use super::{disk_path, Ctx};
use crate::core::engine::{self, DriveStatus, EngineEvent, Job};
use crate::core::sudo::CancelHandle;
use crate::core::Bootloader;
use crate::theme::Palette;

#[derive(Default)]
pub struct BootloaderPage {
    pub status: Option<DriveStatus>,
    /// Device the status was read from.
    pub status_disk: Option<String>,
    pub loading: bool,
    pub running: Option<Bootloader>,
    pub message: String,
    pub error: Option<String>,
    cancel: Option<CancelHandle>,
}

#[derive(Debug, Clone)]
pub enum BootloaderMessage {
    RefreshStatus,
    StatusLoaded(String, std::result::Result<DriveStatus, String>),
    Install(Bootloader),
    Cancel,
    Engine(EngineEvent),
}

impl BootloaderMessage {
    pub fn needs_root(&self) -> bool {
        matches!(
            self,
            BootloaderMessage::RefreshStatus | BootloaderMessage::Install(_)
        )
    }
}

impl BootloaderPage {
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub fn cancel(&mut self) {
        if let Some(h) = &self.cancel {
            h.cancel();
            self.message = "Stopping…".into();
        }
    }

    pub fn disk_changed(&mut self) {
        self.status = None;
        self.status_disk = None;
        self.error = None;
        if !self.is_running() {
            self.message.clear();
        }
    }

    fn refresh(&mut self, ctx: &Ctx) -> Command<BootloaderMessage> {
        let Some(dev) = disk_path(ctx.disk) else {
            return Command::none();
        };
        if self.is_running() || ctx.busy {
            return Command::none();
        }
        self.loading = true;
        let sudo = ctx.sudo.clone();
        Command::perform(
            async move {
                let r = engine::status(&sudo, &dev).await.map_err(|e| e.to_string());
                (dev, r)
            },
            |(dev, r)| BootloaderMessage::StatusLoaded(dev, r),
        )
    }

    pub fn update(&mut self, msg: BootloaderMessage, ctx: &Ctx) -> Command<BootloaderMessage> {
        match msg {
            BootloaderMessage::RefreshStatus => return self.refresh(ctx),
            BootloaderMessage::StatusLoaded(dev, res) => {
                self.loading = false;
                if disk_path(ctx.disk).as_deref() != Some(dev.as_str()) {
                    return Command::none();
                }
                match res {
                    Ok(s) => {
                        self.status = Some(s);
                        self.status_disk = Some(dev);
                        self.error = None;
                    }
                    Err(e) => {
                        self.status = None;
                        self.error = Some(e);
                    }
                }
            }
            BootloaderMessage::Install(bl) => {
                let Some(dev) = disk_path(ctx.disk) else {
                    return Command::none();
                };
                let ready = self.status.as_ref().is_some_and(|s| s.grub_cfg)
                    && self.status_disk.as_deref() == Some(dev.as_str());
                if !ready || self.is_running() || ctx.busy || !bl.available() {
                    return Command::none();
                }
                self.running = Some(bl);
                self.error = None;
                self.message = format!("Installing {} as the UEFI menu…", bl.label());
                return Command::run(
                    engine::run(ctx.sudo, Job::new("bootloader", &dev).arg(bl.engine_name())),
                    BootloaderMessage::Engine,
                );
            }
            BootloaderMessage::Cancel => self.cancel(),
            BootloaderMessage::Engine(ev) => match ev {
                EngineEvent::Started(h) => self.cancel = Some(h),
                EngineEvent::Progress(..) => {}
                EngineEvent::Log(line) => {
                    if let Some(step) = line.strip_prefix("[*] ") {
                        self.message = step.to_string();
                    }
                }
                EngineEvent::Done(res) => {
                    let bl = self.running.take();
                    self.cancel = None;
                    match res {
                        Ok(()) => {
                            self.message = format!(
                                "{} is now the UEFI menu.",
                                bl.map(|b| b.label()).unwrap_or("The loader")
                            )
                        }
                        Err(e) if e == engine::CANCELLED => self.message =
                            "Stopped. Check the status below; run the change again to finish it."
                                .into(),
                        Err(e) => {
                            self.message.clear();
                            self.error = Some(e);
                        }
                    }
                    return self.refresh(&Ctx {
                        busy: false,
                        ..*ctx
                    });
                }
            },
        }
        Command::none()
    }

    pub fn view(&self, ctx: &Ctx) -> Element<'_, BootloaderMessage> {
        let title = text("UEFI MENU")
            .size(16.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));

        let intro = text(
            "GRUB boots the payloads (it is the only loader that can open ISO files) and is \
             always the BIOS loader. On UEFI the drive can start with another menu, which \
             then starts the DriveStage GRUB menu.",
        )
        .size(12.0)
        .style(iced::theme::Text::Color(Palette::FG_MUTED));

        let current = self
            .status
            .as_ref()
            .filter(|_| self.status_disk == disk_path(ctx.disk))
            .and_then(|s| Bootloader::from_engine_name(&s.uefi));

        let status_line = match (&self.status, ctx.disk) {
            (_, None) => "Select a drive in the DEVICES panel.".to_string(),
            (None, Some(_)) if self.loading => "Reading the drive…".into(),
            (None, Some(_)) => "Press Refresh to read the drive.".into(),
            (Some(s), Some(_)) if !s.grub_cfg => {
                "This is not a DriveStage drive yet: run Setup first.".into()
            }
            (Some(s), Some(_)) => format!(
                "UEFI: {}   BIOS: {}   DriveStage GRUB for chainloading: {}",
                s.uefi,
                s.bios,
                if s.chain { "present" } else { "not installed" }
            ),
        };

        let header = row![
            text(status_line)
                .size(12.0)
                .font(Font::MONOSPACE)
                .style(iced::theme::Text::Color(Palette::FG_BRIGHT))
                .width(Length::Fill),
            button(
                text(if self.loading {
                    "Reading…"
                } else {
                    "Refresh"
                })
                .size(12.0)
            )
            .on_press_maybe(
                (ctx.disk.is_some() && !ctx.busy && !self.loading)
                    .then_some(BootloaderMessage::RefreshStatus)
            )
            .padding(Padding::new(6.0))
            .style(super::widgets::secondary()),
        ]
        .spacing(8.0)
        .align_items(Alignment::Center);

        let ready = self.status.as_ref().is_some_and(|s| s.grub_cfg)
            && self.status_disk == disk_path(ctx.disk);
        let cards: Vec<Element<BootloaderMessage>> = Bootloader::all()
            .iter()
            .map(|bl| self.view_bl_card(*bl, current == Some(*bl), ready && !ctx.busy))
            .collect();

        let mut col = column![title, intro, header, column(cards).spacing(8.0)].spacing(12.0);
        if !self.message.is_empty() {
            let mut r = row![text(self.message.clone())
                .size(11.0)
                .font(Font::MONOSPACE)
                .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT))
                .width(Length::Fill)]
            .align_items(Alignment::Center);
            if self.is_running() {
                r = r.push(
                    button(text("Cancel").size(12.0))
                        .on_press(BootloaderMessage::Cancel)
                        .padding(Padding::new(6.0))
                        .style(super::widgets::secondary()),
                );
            }
            col = col.push(r);
        }
        if let Some(e) = &self.error {
            col = col.push(
                text(format!("Error: {}", e))
                    .size(11.0)
                    .style(iced::theme::Text::Color(Palette::DANGER)),
            );
        }
        col.into()
    }

    fn view_bl_card(
        &self,
        bl: Bootloader,
        in_use: bool,
        can_install: bool,
    ) -> Element<'_, BootloaderMessage> {
        let brand_color = match bl {
            Bootloader::Grub2 => Palette::GRUB,
            Bootloader::SystemdBoot => Palette::SYSTEMD,
            Bootloader::Limine => Palette::LIMINE,
            Bootloader::Refind => Palette::REFIND,
        };
        let available = bl.available();

        let name = text(bl.label())
            .size(14.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_BRIGHT));
        let desc = text(bl.description())
            .size(11.0)
            .style(iced::theme::Text::Color(Palette::FG_MUTED));

        let badge = if in_use {
            text("● IN USE").style(iced::theme::Text::Color(Palette::OK))
        } else if available {
            text("○ available").style(iced::theme::Text::Color(Palette::FG_DIM))
        } else {
            text(format!("✕ {}", bl.requirement())).style(iced::theme::Text::Color(Palette::DANGER))
        }
        .size(10.0)
        .font(Font::MONOSPACE);

        let label = if self.running == Some(bl) {
            "Installing…"
        } else {
            "Use"
        };
        let enabled = can_install && available && !in_use && self.running.is_none();
        let btn = button(
            text(label)
                .size(12.0)
                .style(iced::theme::Text::Color(if enabled {
                    Palette::BG_DEEP
                } else {
                    Palette::FG_DIM
                })),
        )
        .on_press_maybe(enabled.then_some(BootloaderMessage::Install(bl)))
        .padding(Padding::new(6.0))
        .style(if enabled {
            super::widgets::branded(brand_color)
        } else {
            super::widgets::secondary()
        });

        container(
            column![
                row![name, widget::horizontal_space(), badge].align_items(Alignment::Center),
                row![desc.width(Length::Fill), btn]
                    .spacing(8.0)
                    .align_items(Alignment::Center),
            ]
            .spacing(6.0)
            .padding(Padding::new(10.0)),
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
}
