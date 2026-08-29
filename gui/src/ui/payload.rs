//! Payload manager page.
//!
//! Lists all payloads on the currently-selected device's payload partition.
//! Supports:
//!   - Drag-and-drop ISOs/tars/images (via iced::event file drop)
//!   - "Add files" button (opens rfd file picker)
//!   - Delete selected payload
//!   - Refresh (re-scan payloads/)
//!   - Eject drive

use iced::widget::{self, button, column, container, row, scrollable, text};
use iced::{Alignment, Command, Element, Font, Length, Padding};
use std::path::PathBuf;

use crate::core::{
    deploy_payload, error::Result, list_payloads, BlockDevice, Payload, PayloadKind, SudoSession,
};
use crate::theme::Palette;

#[derive(Default)]
pub struct PayloadPage {
    pub payloads: Vec<Payload>,
    pub selected: Option<usize>,
    pub refreshing: bool,
    pub deploying: bool,
    pub deploy_progress: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum PayloadMessage {
    Refresh,
    PayloadsLoaded(Vec<Payload>),
    Select(usize),
    AddFilesClick,
    FilesPicked(Vec<PathBuf>),
    DeleteSelected,
    Eject,
    DeployStarted(String),
    DeployProgress(String),
    DeployFinished(std::result::Result<(), String>),
}

impl PayloadPage {
    pub fn update(
        &mut self,
        msg: PayloadMessage,
        disk: Option<&BlockDevice>,
        sudo: &SudoSession,
    ) -> (
        Option<Command<PayloadMessage>>,
        Option<super::Effect<PayloadMessage>>,
    ) {
        match msg {
            PayloadMessage::Refresh => {
                if let Some(d) = disk {
                    self.refreshing = true;
                    let sudo_clone = sudo.clone();
                    let dev = d.path.to_string_lossy().into_owned();
                    let mount = payload_mount_for(d);
                    let effect: super::Effect<PayloadMessage> = Box::pin(async move {
                        let _ = ensure_mounted(&sudo_clone, &dev).await;
                        match list_payloads(&mount).await {
                            Ok(payloads) => PayloadMessage::PayloadsLoaded(payloads),
                            Err(e) => PayloadMessage::DeployFinished(Err(e.to_string())),
                        }
                    });
                    return (None, Some(effect));
                }
            }
            PayloadMessage::PayloadsLoaded(p) => {
                self.payloads = p;
                self.refreshing = false;
            }
            PayloadMessage::Select(i) => self.selected = Some(i),
            PayloadMessage::AddFilesClick => {
                return (
                    Some(Command::perform(
                        async {
                            let files = rfd::AsyncFileDialog::new()
                                .add_filter("ISO images", &["iso"])
                                .add_filter("Tarballs", &["tar", "gz", "xz", "zst", "tgz"])
                                .add_filter("Raw images", &["img", "raw"])
                                .pick_files()
                                .await;
                            files
                                .unwrap_or_default()
                                .into_iter()
                                .map(|h| h.path().to_path_buf())
                                .collect::<Vec<_>>()
                        },
                        PayloadMessage::FilesPicked,
                    )),
                    None,
                );
            }
            PayloadMessage::FilesPicked(paths) => {
                if paths.is_empty() {
                    return (None, None);
                }
                let dev = match disk {
                    Some(d) => d.path.to_string_lossy().into_owned(),
                    None => return (None, None),
                };
                let sudo = sudo.clone();
                let _first_name = paths
                    .first()
                    .map(|p| {
                        p.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    })
                    .unwrap_or_default();
                let effect: super::Effect<PayloadMessage> = Box::pin(async move {
                    for p in &paths {
                        if let Err(e) =
                            deploy_payload(&sudo, &dev, &p.to_string_lossy(), |_: String| {}).await
                        {
                            return PayloadMessage::DeployFinished(Err(e.to_string()));
                        }
                    }
                    PayloadMessage::DeployFinished(Ok(()))
                });
                return (None, Some(effect));
            }
            PayloadMessage::DeleteSelected => {
                let idx = match self.selected {
                    Some(i) => i,
                    None => return (None, None),
                };
                let path = match self.payloads.get(idx) {
                    Some(p) => p.path.clone(),
                    None => return (None, None),
                };
                // GUI-5: Validate path is under the payload mount before rm -rf
                if !is_safe_payload_path(&path) {
                    self.error = Some(format!("Refused to delete unsafe path: {}", path));
                    return (None, None);
                }
                let sudo = sudo.clone();
                let effect: super::Effect<PayloadMessage> = Box::pin(async move {
                    match crate::core::payload::delete_payload(&sudo, &path).await {
                        Ok(()) => PayloadMessage::Refresh,
                        Err(e) => PayloadMessage::DeployFinished(Err(e.to_string())),
                    }
                });
                return (None, Some(effect));
            }
            PayloadMessage::Eject => {
                let dev = match disk {
                    Some(d) => d.path.to_string_lossy().into_owned(),
                    None => return (None, None),
                };
                let sudo = sudo.clone();
                let effect: super::Effect<PayloadMessage> = Box::pin(async move {
                    match crate::core::payload::unmount_disk(&sudo, &dev).await {
                        Ok(()) => PayloadMessage::DeployFinished(Ok(())),
                        Err(e) => PayloadMessage::DeployFinished(Err(e.to_string())),
                    }
                });
                return (None, Some(effect));
            }
            PayloadMessage::DeployStarted(name) => {
                self.deploying = true;
                self.deploy_progress = format!("Deploying {}...", name);
            }
            PayloadMessage::DeployProgress(s) => {
                self.deploy_progress = s;
            }
            PayloadMessage::DeployFinished(res) => {
                self.deploying = false;
                if let Err(e) = res {
                    self.error = Some(e);
                } else {
                    self.deploy_progress.clear();
                }
            }
        }
        (None, None)
    }

    pub fn view(&self, disk: Option<&BlockDevice>) -> Element<'_, PayloadMessage> {
        let title = text("PAYLOAD MANAGER")
            .size(16.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));

        let disk_info = match disk {
            Some(d) => text(format!("{} — {}", d.path.display(), d.size_human()))
                .size(12.0)
                .font(Font::MONOSPACE)
                .style(iced::theme::Text::Color(Palette::FG_MUTED)),
            None => text("No device selected")
                .size(12.0)
                .style(iced::theme::Text::Color(Palette::FG_DIM)),
        };

        let actions = row![
            button(text("Refresh").size(13.0))
                .on_press(PayloadMessage::Refresh)
                .padding(Padding::new(8.0)),
            button(text("Add files...").size(13.0))
                .on_press(PayloadMessage::AddFilesClick)
                .padding(Padding::new(8.0)),
            button(
                text("Delete")
                    .size(13.0)
                    .style(iced::theme::Text::Color(Palette::DANGER))
            )
            .on_press(PayloadMessage::DeleteSelected)
            .padding(Padding::new(8.0)),
            widget::horizontal_space(),
            button(text("Eject").size(13.0))
                .on_press(PayloadMessage::Eject)
                .padding(Padding::new(8.0)),
        ]
        .spacing(8.0)
        .align_items(Alignment::Center);

        let payload_list: Element<PayloadMessage> = if self.payloads.is_empty() {
            container(
                column![
                    text("(no payloads — drop ISOs here or click Add files)")
                        .size(13.0)
                        .style(iced::theme::Text::Color(Palette::FG_DIM)),
                    text("GRUB will auto-discover payloads at boot — no scan needed.")
                        .size(11.0)
                        .style(iced::theme::Text::Color(Palette::FG_DIM)),
                ]
                .spacing(6.0),
            )
            .padding(Padding::new(20.0))
            .into()
        } else {
            let rows: Vec<Element<PayloadMessage>> = self
                .payloads
                .iter()
                .enumerate()
                .map(|(i, p)| self.view_payload_row(i, p))
                .collect();
            scrollable(column(rows).spacing(2.0)).into()
        };

        let deploy_status = if self.deploying {
            text(self.deploy_progress.clone())
                .size(11.0)
                .font(Font::MONOSPACE)
                .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT))
        } else if let Some(e) = &self.error {
            text(format!("Error: {}", e))
                .size(11.0)
                .style(iced::theme::Text::Color(Palette::DANGER))
        } else {
            text("").size(11.0)
        };

        column![title, disk_info, actions, payload_list, deploy_status,]
            .spacing(12.0)
            .into()
    }

    fn view_payload_row(&self, i: usize, p: &Payload) -> Element<'_, PayloadMessage> {
        let is_selected = self.selected == Some(i);
        let (kind_label, kind_color) = match p.kind {
            PayloadKind::Iso => ("ISO", Palette::ACCENT),
            PayloadKind::RootfsTarball => ("TAR", Palette::WARN),
            PayloadKind::RootfsDir => ("ROOTFS", Palette::OK),
            PayloadKind::Image => ("IMG", Palette::INFO),
            PayloadKind::Unknown => ("?", Palette::FG_DIM),
        };

        let kind_badge = text(kind_label)
            .size(10.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::BG_DEEP));

        let kind_box = container(kind_badge)
            .style(move |_t: &iced::Theme| widget::container::Appearance {
                background: Some(iced::Background::Color(kind_color)),
                border: iced::Border {
                    color: kind_color,
                    width: 0.0,
                    radius: 2.0.into(),
                },
                ..Default::default()
            })
            .padding(Padding::new(4.0));

        let name = text(p.name.clone())
            .size(13.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_BRIGHT));
        let size = text(p.size_human())
            .size(11.0)
            .style(iced::theme::Text::Color(Palette::FG_MUTED));

        let bg = if is_selected {
            Palette::BG_HOVER
        } else {
            Palette::BG_SURFACE
        };
        let border = if is_selected {
            Palette::ACCENT
        } else {
            Palette::BORDER_DIM
        };

        container(
            row![kind_box, name, widget::horizontal_space(), size,]
                .spacing(10.0)
                .align_items(Alignment::Center)
                .padding(Padding::new(8.0)),
        )
        .style(move |_t: &iced::Theme| widget::container::Appearance {
            background: Some(iced::Background::Color(bg)),
            border: iced::Border {
                color: border,
                width: 1.0,
                radius: 3.0.into(),
            },
            ..Default::default()
        })
        .width(Length::Fill)
        .into()
    }
}

/// Validate that a path is under the payload mount directory and contains
/// no directory traversal. Prevents `rm -rf` on arbitrary paths.
fn is_safe_payload_path(path: &str) -> bool {
    const MOUNT_BASE: &str = "/mnt/drivestage/payload/payloads/";
    path.starts_with(MOUNT_BASE) && !path.contains("/..") && !path.contains("\\")
}

fn payload_mount_for(d: &BlockDevice) -> String {
    // Convention: payload partition is partition 3
    let dev = d.path.to_string_lossy();
    let _p3 = if dev.starts_with("/dev/nvme") || dev.starts_with("/dev/mmcblk") {
        format!("{}p3", dev)
    } else {
        format!("{}3", dev)
    };
    // Default mount base used by the bash script
    "/mnt/drivestage/payload".to_string()
}

async fn ensure_mounted(sudo: &SudoSession, dev: &str) -> Result<()> {
    let p3 = if dev.starts_with("/dev/nvme") || dev.starts_with("/dev/mmcblk") {
        format!("{}p3", dev)
    } else {
        format!("{}3", dev)
    };
    let mountpoint = "/mnt/drivestage/payload";
    let _ = tokio::fs::create_dir_all(mountpoint).await;
    // Check if already mounted
    let already = sudo
        .run_capture(&["findmnt", "-n", "-o", "TARGET", &p3])
        .await;
    match already {
        Ok(out) if !out.trim().is_empty() => return Ok(()),
        _ => {}
    }
    let argv = ["mount", p3.as_str(), mountpoint];
    let _ = sudo.run_streaming(&argv, |_| {}).await;
    Ok(())
}
