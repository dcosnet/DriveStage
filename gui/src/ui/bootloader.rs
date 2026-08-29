//! Bootloader switcher page.
//!
//! Shows the current bootloader status on the selected drive and lets the
//! user install/replace GRUB2, systemd-boot, Limine, or rEFInd.

use iced::widget::{self, button, column, container, row, text};
use iced::{Alignment, Command, Element, Font, Length, Padding};

use crate::core::{BlockDevice, Bootloader, SudoSession};
use crate::theme::Palette;

pub struct BootloaderPage {
    pub current: Option<Bootloader>,
    pub available: Vec<(Bootloader, bool)>, // (bl, is_installed_on_system)
    pub installing: bool,
    pub install_log: String,
    pub last_target: Option<Bootloader>,
}

#[derive(Debug, Clone)]
pub enum BootloaderMessage {
    RefreshStatus(String),
    StatusLoaded(Vec<(Bootloader, bool)>),
    Install(Bootloader),
    InstallFinished(std::result::Result<(), String>),
}

impl Default for BootloaderPage {
    fn default() -> Self {
        Self {
            current: None,
            available: Bootloader::all().iter().map(|bl| (*bl, false)).collect(),
            installing: false,
            install_log: String::new(),
            last_target: None,
        }
    }
}

impl BootloaderPage {
    pub fn update(
        &mut self,
        msg: BootloaderMessage,
        disk: Option<&BlockDevice>,
        sudo: &SudoSession,
    ) -> (
        Option<Command<BootloaderMessage>>,
        Option<super::Effect<BootloaderMessage>>,
    ) {
        match msg {
            BootloaderMessage::RefreshStatus(_dev) => {
                let available = Bootloader::all()
                    .iter()
                    .map(|bl| (*bl, crate::core::bootloader::check_available(*bl)))
                    .collect();
                self.available = available;
                return (None, None);
            }
            BootloaderMessage::StatusLoaded(avail) => {
                self.available = avail;
            }
            BootloaderMessage::Install(bl) => {
                if self.installing {
                    return (None, None);
                }
                let dev = match disk {
                    Some(d) => d.path.to_string_lossy().into_owned(),
                    None => return (None, None),
                };
                let sudo = sudo.clone();
                self.installing = true;
                self.last_target = Some(bl);
                self.install_log.clear();

                let effect: super::Effect<BootloaderMessage> = Box::pin(async move {
                    use crate::core::bootloader::{install, InstallRequest};
                    let req = InstallRequest {
                        bootloader: bl,
                        target_disk: dev.clone(),
                        esp_mount: "/mnt/drivestage/payload/boot/efi".into(),
                        boot_mount: "/mnt/drivestage/payload/boot".into(),
                        payload_mount: "/mnt/drivestage/payload".into(),
                        install_bios: true,
                        install_uefi: true,
                    };
                    match install(&sudo, &req, |_| {}).await {
                        Ok(_) => BootloaderMessage::InstallFinished(Ok(())),
                        Err(e) => BootloaderMessage::InstallFinished(Err(e.to_string())),
                    }
                });
                return (None, Some(effect));
            }
            BootloaderMessage::InstallFinished(res) => {
                self.installing = false;
                if let Err(e) = res {
                    self.install_log = format!("Error: {}", e);
                } else {
                    self.current = self.last_target;
                    // Config generation is now automatic for non-GRUB2 bootloaders.
                    self.install_log = match self.last_target {
                        Some(Bootloader::Grub2) => "Install completed. GRUB2 uses boot-time auto-scan.".into(),
                        Some(bl) => format!("Install completed. {} config files generated from discovered payloads.", bl.label()),
                        None => "Install completed.".into(),
                    };
                }
            }
        }
        (None, None)
    }

    pub fn view(&self, _disk: Option<&BlockDevice>) -> Element<'_, BootloaderMessage> {
        let title = text("BOOTLOADER MANAGER")
            .size(16.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));

        let current_label = self.current.map(|b| b.label()).unwrap_or("Not installed");
        let current = text(format!("Current: {}", current_label))
            .size(12.0)
            .style(iced::theme::Text::Color(Palette::FG_MUTED));

        let cards: Vec<Element<BootloaderMessage>> = self
            .available
            .iter()
            .map(|(bl, available)| self.view_bl_card(*bl, *available))
            .collect();

        let log = if !self.install_log.is_empty() {
            text(self.install_log.clone())
                .size(11.0)
                .font(Font::MONOSPACE)
                .style(iced::theme::Text::Color(Palette::FG_MUTED))
        } else {
            text("").size(11.0)
        };

        column![title, current, column(cards).spacing(8.0), log,]
            .spacing(12.0)
            .into()
    }

    fn view_bl_card(&self, bl: Bootloader, available: bool) -> Element<'_, BootloaderMessage> {
        let brand_color = match bl {
            Bootloader::Grub2 => Palette::GRUB,
            Bootloader::SystemdBoot => Palette::SYSTEMD,
            Bootloader::Limine => Palette::LIMINE,
            Bootloader::Refind => Palette::REFIND,
        };

        let name = text(bl.label())
            .size(14.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_BRIGHT));
        let desc = text(bl.description())
            .size(11.0)
            .style(iced::theme::Text::Color(Palette::FG_MUTED));

        let targets_label = match (bl.supports_bios(), bl.supports_uefi()) {
            (true, true) => "BIOS + UEFI",
            (true, false) => "BIOS only",
            (false, true) => "UEFI only",
            (false, false) => "—",
        };
        let targets = text(targets_label)
            .size(10.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_DIM));

        let status_badge = if available {
            text("● AVAILABLE")
                .size(10.0)
                .font(Font::MONOSPACE)
                .style(iced::theme::Text::Color(Palette::OK))
        } else {
            text("● MISSING")
                .size(10.0)
                .font(Font::MONOSPACE)
                .style(iced::theme::Text::Color(Palette::DANGER))
        };

        let install_btn = if available && !self.installing {
            button(
                text("Install")
                    .size(12.0)
                    .style(iced::theme::Text::Color(Palette::BG_DEEP)),
            )
            .on_press(BootloaderMessage::Install(bl))
            .padding(Padding::new(6.0))
            .style(super::widgets::branded(brand_color))
        } else if self.installing && self.last_target == Some(bl) {
            button(
                text("Installing...")
                    .size(12.0)
                    .style(iced::theme::Text::Color(Palette::FG_DIM)),
            )
            .padding(Padding::new(6.0))
        } else {
            button(
                text("Install")
                    .size(12.0)
                    .style(iced::theme::Text::Color(Palette::FG_DIM)),
            )
            .padding(Padding::new(6.0))
        };

        container(
            column![
                row![name, widget::horizontal_space(), status_badge,]
                    .align_items(Alignment::Center),
                desc,
                row![targets, widget::horizontal_space(), install_btn,]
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
