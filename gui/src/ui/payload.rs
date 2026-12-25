//! Payload manager page.
//!
//! Lists the payloads on the selected drive (engine `inventory`) and
//! supports:
//!   - adding files with the file picker or by dropping them on the window
//!     (several files are queued and copied one after another)
//!   - live copy progress, and Cancel
//!   - deleting a payload, after a confirmation (engine `remove`)
//!   - Eject (engine `umount` + sync)

use iced::widget::{self, button, column, container, progress_bar, row, scrollable, text};
use iced::{Alignment, Command, Element, Font, Length, Padding};
use std::collections::VecDeque;
use std::path::PathBuf;

use super::{disk_path, Ctx};
use crate::core::engine::{self, EngineEvent, Job};
use crate::core::payload::{is_deployable, list_payloads};
use crate::core::sudo::CancelHandle;
use crate::core::{Payload, PayloadKind};
use crate::theme::Palette;

#[derive(Debug, Clone)]
enum Op {
    Deploy(String),
    Remove(String),
    Eject,
}

#[derive(Default)]
pub struct PayloadPage {
    pub payloads: Vec<Payload>,
    /// Device the list was read from.
    pub listed_disk: Option<String>,
    pub selected: Option<usize>,
    pub loading: bool,
    pub confirm_delete: Option<usize>,
    pub queue: VecDeque<PathBuf>,
    pub hovering: bool,
    pub progress: f32,
    pub status: String,
    pub error: Option<String>,
    op: Option<Op>,
    cancel: Option<CancelHandle>,
}

#[derive(Debug, Clone)]
pub enum PayloadMessage {
    Refresh,
    Loaded(String, std::result::Result<Vec<Payload>, String>),
    Select(usize),
    AddFilesClick,
    FilesPicked(Vec<PathBuf>),
    FileDropped(PathBuf),
    AskDelete,
    ConfirmDelete,
    CancelDelete,
    Eject,
    Cancel,
    Engine(EngineEvent),
}

impl PayloadMessage {
    pub fn needs_root(&self) -> bool {
        matches!(
            self,
            PayloadMessage::Refresh
                | PayloadMessage::FilesPicked(_)
                | PayloadMessage::FileDropped(_)
                | PayloadMessage::ConfirmDelete
                | PayloadMessage::Eject
        )
    }
}

impl PayloadPage {
    pub fn is_running(&self) -> bool {
        self.op.is_some()
    }

    pub fn cancel(&mut self) {
        self.queue.clear();
        if let Some(h) = &self.cancel {
            h.cancel();
            self.status = "Stopping…".into();
        }
    }

    /// The selected disk changed: drop the list that belonged to the old one.
    pub fn disk_changed(&mut self) {
        self.payloads.clear();
        self.listed_disk = None;
        self.selected = None;
        self.confirm_delete = None;
        self.error = None;
        if !self.is_running() {
            self.status.clear();
        }
    }

    fn enqueue(&mut self, paths: Vec<PathBuf>) {
        let mut rejected = Vec::new();
        for p in paths {
            if is_deployable(&p) {
                if !self.queue.contains(&p) {
                    self.queue.push_back(p);
                }
            } else {
                rejected.push(
                    p.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                );
            }
        }
        if !rejected.is_empty() {
            self.error = Some(format!(
                "Not added (not an ISO, rootfs tarball or disk image): {}",
                rejected.join(", ")
            ));
        }
    }

    /// Start the next queued copy if nothing runs.
    fn next(&mut self, ctx: &Ctx) -> Command<PayloadMessage> {
        if self.is_running() || ctx.busy {
            return Command::none();
        }
        let Some(dev) = disk_path(ctx.disk) else {
            self.queue.clear();
            self.error = Some("Select a drive first.".into());
            return Command::none();
        };
        let Some(src) = self.queue.pop_front() else {
            return Command::none();
        };
        let name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.op = Some(Op::Deploy(name.clone()));
        self.progress = 0.0;
        self.status = format!("Copying {}…", name);
        Command::run(
            engine::run(
                ctx.sudo,
                Job::new("deploy", &dev).arg(src.to_string_lossy()),
            ),
            PayloadMessage::Engine,
        )
    }

    fn refresh(&mut self, ctx: &Ctx) -> Command<PayloadMessage> {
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
                let r = list_payloads(&sudo, &dev).await.map_err(|e| e.to_string());
                (dev, r)
            },
            |(dev, r)| PayloadMessage::Loaded(dev, r),
        )
    }

    pub fn update(&mut self, msg: PayloadMessage, ctx: &Ctx) -> Command<PayloadMessage> {
        match msg {
            PayloadMessage::Refresh => return self.refresh(ctx),
            PayloadMessage::Loaded(dev, res) => {
                self.loading = false;
                if disk_path(ctx.disk).as_deref() != Some(dev.as_str()) {
                    return Command::none();
                }
                match res {
                    Ok(p) => {
                        self.payloads = p;
                        self.listed_disk = Some(dev);
                        self.error = None;
                        if self.selected.is_some_and(|i| i >= self.payloads.len()) {
                            self.selected = None;
                        }
                    }
                    Err(e) => {
                        self.payloads.clear();
                        self.listed_disk = None;
                        self.error = Some(e);
                    }
                }
            }
            PayloadMessage::Select(i) => {
                self.selected = Some(i);
                self.confirm_delete = None;
            }
            PayloadMessage::AddFilesClick => {
                return Command::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .set_title("Add payloads")
                            .add_filter(
                                "Payloads",
                                &["iso", "tar", "gz", "tgz", "xz", "zst", "bz2", "img", "raw"],
                            )
                            .pick_files()
                            .await
                            .unwrap_or_default()
                            .into_iter()
                            .map(|h| h.path().to_path_buf())
                            .collect::<Vec<_>>()
                    },
                    PayloadMessage::FilesPicked,
                );
            }
            PayloadMessage::FilesPicked(paths) => {
                if paths.is_empty() {
                    return Command::none();
                }
                self.error = None;
                self.enqueue(paths);
                return self.next(ctx);
            }
            PayloadMessage::FileDropped(p) => {
                self.hovering = false;
                if ctx.disk.is_none() {
                    self.error = Some("Select a drive before dropping files.".into());
                    return Command::none();
                }
                self.enqueue(vec![p]);
                return self.next(ctx);
            }
            PayloadMessage::AskDelete => self.confirm_delete = self.selected,
            PayloadMessage::CancelDelete => self.confirm_delete = None,
            PayloadMessage::ConfirmDelete => {
                let Some(i) = self.confirm_delete.take() else {
                    return Command::none();
                };
                let (Some(p), Some(dev)) = (self.payloads.get(i).cloned(), disk_path(ctx.disk))
                else {
                    return Command::none();
                };
                if self.listed_disk.as_deref() != Some(dev.as_str())
                    || self.is_running()
                    || ctx.busy
                {
                    return Command::none();
                }
                self.op = Some(Op::Remove(p.name.clone()));
                self.status = format!("Removing {}…", p.name);
                return Command::run(
                    engine::run(ctx.sudo, Job::new("remove", &dev).arg(p.relative_path)),
                    PayloadMessage::Engine,
                );
            }
            PayloadMessage::Eject => {
                let Some(dev) = disk_path(ctx.disk) else {
                    return Command::none();
                };
                if self.is_running() || ctx.busy {
                    return Command::none();
                }
                self.op = Some(Op::Eject);
                self.status = "Unmounting…".into();
                return Command::run(
                    engine::run(ctx.sudo, Job::new("umount", &dev)),
                    PayloadMessage::Engine,
                );
            }
            PayloadMessage::Cancel => self.cancel(),
            PayloadMessage::Engine(ev) => match ev {
                EngineEvent::Started(h) => self.cancel = Some(h),
                EngineEvent::Progress(f, label) => {
                    self.progress = f;
                    if let Some(Op::Deploy(name)) = &self.op {
                        self.status = format!("{} — {}", name, label);
                    }
                }
                EngineEvent::Log(line) => {
                    if let (Some(Op::Deploy(name)), Some(step)) =
                        (&self.op, line.strip_prefix("[*] "))
                    {
                        if step.starts_with("Extracting") || step.starts_with("Flushing") {
                            self.status = format!("{} — {}", name, step);
                        }
                    }
                }
                EngineEvent::Done(res) => {
                    let op = self.op.take();
                    self.cancel = None;
                    match (&op, res) {
                        (Some(Op::Deploy(name)), Ok(())) => {
                            self.status = format!("Added {}.", name);
                            self.progress = 1.0;
                        }
                        (Some(Op::Remove(name)), Ok(())) => {
                            self.status = format!("Removed {}.", name);
                            self.selected = None;
                        }
                        (Some(Op::Eject), Ok(())) => {
                            self.status = "Unmounted. The drive can be unplugged.".into();
                            return Command::none();
                        }
                        (_, Err(e)) if e == engine::CANCELLED => {
                            self.queue.clear();
                            self.status = "Stopped. An unfinished copy is removed; the list shows what is on the drive.".into();
                        }
                        (_, Err(e)) => {
                            self.queue.clear();
                            self.status.clear();
                            self.error = Some(e);
                        }
                        (None, Ok(())) => {}
                    }
                    if !self.queue.is_empty() {
                        return self.next(&Ctx {
                            busy: false,
                            ..*ctx
                        });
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

    pub fn view(&self, ctx: &Ctx) -> Element<'_, PayloadMessage> {
        let disk = ctx.disk;
        let idle = !self.is_running() && !ctx.busy;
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

        let has_disk = disk.is_some();
        let actions = row![
            button(
                text(if self.loading {
                    "Reading…"
                } else {
                    "Refresh"
                })
                .size(13.0)
            )
            .on_press_maybe((has_disk && idle && !self.loading).then_some(PayloadMessage::Refresh))
            .padding(Padding::new(8.0))
            .style(super::widgets::secondary()),
            button(
                text("Add files…")
                    .size(13.0)
                    .style(iced::theme::Text::Color(Palette::BG_DEEP))
            )
            .on_press_maybe(has_disk.then_some(PayloadMessage::AddFilesClick))
            .padding(Padding::new(8.0))
            .style(super::widgets::primary()),
            button(text("Delete").size(13.0))
                .on_press_maybe(
                    (self.selected.is_some() && idle).then_some(PayloadMessage::AskDelete)
                )
                .padding(Padding::new(8.0))
                .style(super::widgets::destructive()),
            widget::horizontal_space(),
            button(text("Eject").size(13.0))
                .on_press_maybe((has_disk && idle).then_some(PayloadMessage::Eject))
                .padding(Padding::new(8.0))
                .style(super::widgets::secondary()),
        ]
        .spacing(8.0)
        .align_items(Alignment::Center);

        let mut col = column![title, disk_info, actions].spacing(12.0);

        if let Some(i) = self.confirm_delete {
            if let Some(p) = self.payloads.get(i) {
                col = col.push(
                    container(
                        row![
                            text(format!(
                                "Delete {} ({}) from the drive?",
                                p.name,
                                p.size_human()
                            ))
                            .size(12.0)
                            .style(iced::theme::Text::Color(Palette::WARN))
                            .width(Length::Fill),
                            button(text("Cancel").size(12.0))
                                .on_press(PayloadMessage::CancelDelete)
                                .padding(Padding::new(6.0))
                                .style(super::widgets::secondary()),
                            button(text("Delete").size(12.0))
                                .on_press(PayloadMessage::ConfirmDelete)
                                .padding(Padding::new(6.0))
                                .style(super::widgets::destructive()),
                        ]
                        .spacing(8.0)
                        .align_items(Alignment::Center),
                    )
                    .padding(Padding::new(10.0))
                    .style(|_t: &iced::Theme| widget::container::Appearance {
                        background: Some(iced::Background::Color(Palette::BG_SURFACE)),
                        border: iced::Border {
                            color: Palette::WARN,
                            width: 1.0,
                            radius: 4.0.into(),
                        },
                        ..Default::default()
                    }),
                );
            }
        }

        let list: Element<PayloadMessage> = if self.payloads.is_empty() {
            let msg = if self.listed_disk.is_some() {
                "No payloads yet. Drop ISOs, rootfs tarballs or disk images on this window, or click Add files."
            } else if has_disk {
                "Press Refresh to read the drive, or drop files on this window to add them."
            } else {
                "Select a drive in the DEVICES panel."
            };
            container(
                column![
                    text(msg)
                        .size(13.0)
                        .style(iced::theme::Text::Color(Palette::FG_DIM)),
                    text("GRUB finds the payloads at boot time; no scan is needed after copying.")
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
            scrollable(column(rows).spacing(2.0))
                .height(Length::Fill)
                .into()
        };

        let border = if self.hovering {
            Palette::ACCENT
        } else {
            Palette::BORDER_DIM
        };
        col = col.push(
            container(list)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(Padding::new(4.0))
                .style(move |_t: &iced::Theme| widget::container::Appearance {
                    border: iced::Border {
                        color: border,
                        width: if border == Palette::ACCENT { 2.0 } else { 1.0 },
                        radius: 4.0.into(),
                    },
                    ..Default::default()
                }),
        );

        if self.is_running() || !self.status.is_empty() {
            let mut status_row = row![text(self.status.clone())
                .size(11.0)
                .font(Font::MONOSPACE)
                .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT))
                .width(Length::Fill)]
            .spacing(8.0)
            .align_items(Alignment::Center);
            if !self.queue.is_empty() {
                status_row = status_row.push(
                    text(format!("{} queued", self.queue.len()))
                        .size(11.0)
                        .style(iced::theme::Text::Color(Palette::FG_DIM)),
                );
            }
            if self.is_running() {
                status_row = status_row.push(
                    button(text("Cancel").size(12.0))
                        .on_press(PayloadMessage::Cancel)
                        .padding(Padding::new(6.0))
                        .style(super::widgets::secondary()),
                );
            }
            col = col.push(status_row);
            if matches!(self.op, Some(Op::Deploy(_))) {
                col = col.push(progress_bar(0.0..=1.0, self.progress).height(Length::Fixed(6.0)));
            }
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

    fn view_payload_row(&self, i: usize, p: &Payload) -> Element<'_, PayloadMessage> {
        let is_selected = self.selected == Some(i);
        let (kind_label, kind_color, note) = match p.kind {
            PayloadKind::Iso => ("ISO", Palette::ACCENT, ""),
            PayloadKind::RootfsDir => ("ROOTFS", Palette::OK, ""),
            PayloadKind::RootfsUnprepared => {
                ("ROOTFS", Palette::WARN, "no kernel in /boot: not bootable")
            }
            PayloadKind::RootfsTarball => ("TAR", Palette::WARN, "source of a rootfs"),
            PayloadKind::Image => ("IMG", Palette::INFO, "stored only (write with dd)"),
        };

        let kind_box = container(
            text(kind_label)
                .size(10.0)
                .font(Font::MONOSPACE)
                .style(iced::theme::Text::Color(Palette::BG_DEEP)),
        )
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
        let note = text(note)
            .size(10.0)
            .style(iced::theme::Text::Color(Palette::FG_DIM));
        let size = text(p.size_human())
            .size(11.0)
            .style(iced::theme::Text::Color(Palette::FG_MUTED));

        button(
            container(
                row![kind_box, name, note, widget::horizontal_space(), size]
                    .spacing(10.0)
                    .align_items(Alignment::Center),
            )
            .padding(Padding::new(8.0)),
        )
        .on_press(PayloadMessage::Select(i))
        .style(super::widgets::device_card(is_selected))
        .width(Length::Fill)
        .into()
    }
}
