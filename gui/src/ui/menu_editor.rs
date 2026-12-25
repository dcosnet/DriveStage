//! Custom menu entry editor.
//!
//! Edits boot/grub/custom.cfg on the selected drive. GRUB sources it after
//! the auto-scan entries. Load reads it through the engine (`read-custom`);
//! Save writes the text to a file in the user's private 0700 directory and
//! has the engine check it with grub-script-check and install it
//! (`write-custom`), so a file with GRUB syntax errors is never saved.

use iced::widget::text_editor::Content;
use iced::widget::{self, button, column, container, row, text, text_editor};
use iced::{Alignment, Command, Element, Font, Length, Padding};

use super::{disk_path, Ctx};
use crate::core::engine::{self, Job};
use crate::core::SudoSession;
use crate::theme::Palette;

pub struct MenuEditorPage {
    pub content: Content,
    /// Disk the file was loaded from; Save writes back to this disk.
    pub loaded_disk: Option<String>,
    pub dirty: bool,
    pub loading: bool,
    pub saving: bool,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum MenuEditorMessage {
    Load,
    Loaded(String, std::result::Result<String, String>),
    Edit(text_editor::Action),
    Save,
    Saved(std::result::Result<(), String>),
}

impl MenuEditorMessage {
    pub fn needs_root(&self) -> bool {
        matches!(self, MenuEditorMessage::Load | MenuEditorMessage::Save)
    }
}

impl Default for MenuEditorPage {
    fn default() -> Self {
        Self {
            content: Content::new(),
            loaded_disk: None,
            dirty: false,
            loading: false,
            saving: false,
            status: "Not loaded.".into(),
            error: None,
        }
    }
}

async fn save_custom(
    sudo: SudoSession,
    dev: String,
    body: String,
) -> std::result::Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let dir =
        crate::core::script::private_dir().ok_or("no private directory for the temporary file")?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("custom-{}.cfg", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(body.as_bytes()).and_then(|_| f.sync_all()));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    let job = Job::new("write-custom", &dev).arg(tmp.to_string_lossy());
    let res = engine::capture_output(&sudo, job).await;
    let _ = std::fs::remove_file(&tmp);
    let out = res.map_err(|e| e.to_string())?;
    if out.code == 0 {
        return Ok(());
    }
    // grub-script-check's own messages, then the engine's verdict.
    let detail: Vec<String> = out
        .stderr
        .lines()
        .chain(out.stdout.lines())
        .map(crate::core::sudo::strip_ansi)
        .filter(|l| !l.trim().is_empty() && !l.starts_with("[*]") && !l.starts_with("[+]"))
        .collect();
    Err(if detail.is_empty() {
        format!("save failed (status {})", out.code)
    } else {
        detail.join(" | ")
    })
}

impl MenuEditorPage {
    pub fn update(&mut self, msg: MenuEditorMessage, ctx: &Ctx) -> Command<MenuEditorMessage> {
        match msg {
            MenuEditorMessage::Load => {
                let Some(dev) = disk_path(ctx.disk) else {
                    self.status = "Select a drive in the DEVICES panel first.".into();
                    return Command::none();
                };
                if ctx.busy || self.loading || self.saving {
                    return Command::none();
                }
                self.loading = true;
                self.error = None;
                let sudo = ctx.sudo.clone();
                return Command::perform(
                    async move {
                        let r = engine::capture(&sudo, Job::new("read-custom", &dev))
                            .await
                            .map(|o| o.stdout)
                            .map_err(|e| e.to_string());
                        (dev, r)
                    },
                    |(dev, r)| MenuEditorMessage::Loaded(dev, r),
                );
            }
            MenuEditorMessage::Loaded(dev, res) => {
                self.loading = false;
                match res {
                    Ok(s) => {
                        let fresh = s.trim().is_empty();
                        self.content =
                            Content::with_text(if fresh { DEFAULT_CUSTOM_CFG } else { &s });
                        self.loaded_disk = Some(dev.clone());
                        self.dirty = false;
                        self.status = if fresh {
                            format!("{} has no custom.cfg yet: showing a template.", dev)
                        } else {
                            format!("Loaded custom.cfg from {}.", dev)
                        };
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            MenuEditorMessage::Edit(action) => {
                if action.is_edit() {
                    self.dirty = true;
                }
                self.content.perform(action);
            }
            MenuEditorMessage::Save => {
                let Some(dev) = self.loaded_disk.clone() else {
                    return Command::none();
                };
                if ctx.busy || self.saving || self.loading {
                    return Command::none();
                }
                self.saving = true;
                self.error = None;
                self.status = format!("Checking and saving to {}…", dev);
                let body = self.content.text();
                return Command::perform(
                    save_custom(ctx.sudo.clone(), dev, body),
                    MenuEditorMessage::Saved,
                );
            }
            MenuEditorMessage::Saved(res) => {
                self.saving = false;
                match res {
                    Ok(()) => {
                        self.dirty = false;
                        self.status = format!(
                            "Saved to {}.",
                            self.loaded_disk.as_deref().unwrap_or("the drive")
                        );
                    }
                    Err(e) => {
                        self.status = "Not saved.".into();
                        self.error = Some(e);
                    }
                }
            }
        }
        Command::none()
    }

    pub fn view(&self, ctx: &Ctx) -> Element<'_, MenuEditorMessage> {
        let title = text("CUSTOM MENU ENTRY EDITOR")
            .size(16.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));

        let path = match (&self.loaded_disk, disk_path(ctx.disk)) {
            (Some(l), Some(cur)) if *l != cur => format!(
                "{}: boot/grub/custom.cfg  (Save writes to {}, not the selected {})",
                l, l, cur
            ),
            (Some(l), _) => format!("{}: boot/grub/custom.cfg", l),
            (None, _) => "(not loaded)".into(),
        };
        let path_label = text(format!("File: {}", path))
            .size(11.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_MUTED));

        let dirty_badge = if self.dirty {
            text("● unsaved")
                .size(10.0)
                .font(Font::MONOSPACE)
                .style(iced::theme::Text::Color(Palette::WARN))
        } else if self.loaded_disk.is_some() {
            text("○ saved")
                .size(10.0)
                .font(Font::MONOSPACE)
                .style(iced::theme::Text::Color(Palette::OK))
        } else {
            text("")
        };

        let actions = row![
            button(text(if self.loading { "Loading…" } else { "Load" }).size(13.0))
                .on_press_maybe(
                    (ctx.disk.is_some() && !ctx.busy && !self.loading && !self.saving)
                        .then_some(MenuEditorMessage::Load)
                )
                .padding(Padding::new(8.0))
                .style(super::widgets::secondary()),
            button(
                text(if self.saving { "Saving…" } else { "Save" })
                    .size(13.0)
                    .style(iced::theme::Text::Color(Palette::BG_DEEP))
            )
            .on_press_maybe(
                (self.loaded_disk.is_some() && !ctx.busy && !self.saving && !self.loading)
                    .then_some(MenuEditorMessage::Save)
            )
            .padding(Padding::new(8.0))
            .style(super::widgets::primary()),
            widget::horizontal_space(),
            dirty_badge,
        ]
        .spacing(8.0)
        .align_items(Alignment::Center);

        let editor = container(
            text_editor(&self.content)
                .on_action(MenuEditorMessage::Edit)
                .font(Font::MONOSPACE)
                .padding(Padding::new(8.0)),
        )
        .style(|_t: &iced::Theme| widget::container::Appearance {
            background: Some(iced::Background::Color(Palette::BG_DEEP)),
            border: iced::Border {
                color: Palette::BORDER,
                width: 1.0,
                radius: 4.0.into(),
            },
            ..Default::default()
        })
        .height(Length::Fill)
        .width(Length::Fill);

        let status = text(self.status.clone())
            .size(11.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_MUTED));

        let mut col = column![title, path_label, actions, editor, status]
            .spacing(10.0)
            .height(Length::Fill);
        if let Some(e) = &self.error {
            col = col.push(
                text(format!("Error: {}", e))
                    .size(11.0)
                    .font(Font::MONOSPACE)
                    .style(iced::theme::Text::Color(Palette::DANGER)),
            );
        }
        col.into()
    }
}

const DEFAULT_CUSTOM_CFG: &str = r#"# /boot/grub/custom.cfg
# Custom menu entries — sourced AFTER auto-scan entries.
# Use this to add distros that the auto-scan can't detect, or to
# override kernel arguments for a specific ISO.

# Example: boot a kernel + initrd stored on the payload partition
# menuentry "My Custom Linux" {
#     search --no-floppy --fs-uuid --set=root $ds_payload_uuid
#     linux /payloads/mylinux/vmlinuz root=UUID=<root-fs-uuid> rw
#     initrd /payloads/mylinux/initrd.img
# }

# Example: chainload another bootloader
# menuentry "Chainload to NTFS" {
#     set root=(hd0,1)
#     chainloader +1
# }
"#;
