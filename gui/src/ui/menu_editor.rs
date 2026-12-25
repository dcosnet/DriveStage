//! Custom menuentry editor.
//!
//! Loads /boot/grub/custom.cfg from the selected drive into a text editor,
//! lets the user edit it with syntax-highlighted preview, then saves back.
//!
//! For v1 we use a plain text_input + a separate preview pane showing the
//! raw text. Full syntect highlighting requires a custom Iced widget which
//! is out of scope for v1.

use iced::widget::text_editor::Content;
use iced::widget::{self, button, column, container, row, text, text_editor};
use iced::{Alignment, Command, Element, Font, Length, Padding};

use crate::core::{BlockDevice, SudoSession};
use crate::theme::Palette;

pub struct MenuEditorPage {
    pub content: Content,
    pub loaded_path: Option<String>,
    /// Disk the file was loaded from, re-mounted before Save.
    pub loaded_disk: Option<String>,
    pub dirty: bool,
    pub loading: bool,
    pub saving: bool,
    pub status: String,
}

#[derive(Debug, Clone)]
pub enum MenuEditorMessage {
    Load,
    Loaded(std::result::Result<String, String>),
    Edit(text_editor::Action),
    Save,
    Saved(std::result::Result<(), String>),
}

impl Default for MenuEditorPage {
    fn default() -> Self {
        Self {
            content: Content::new(),
            loaded_path: None,
            loaded_disk: None,
            dirty: false,
            loading: false,
            saving: false,
            status: "Idle".into(),
        }
    }
}

impl MenuEditorPage {
    pub fn update(
        &mut self,
        msg: MenuEditorMessage,
        disk: Option<&BlockDevice>,
        sudo: &SudoSession,
    ) -> (
        Option<Command<MenuEditorMessage>>,
        Option<super::Effect<MenuEditorMessage>>,
    ) {
        match msg {
            MenuEditorMessage::Load => {
                let (mount, dev) = match disk {
                    Some(d) => (
                        crate::core::payload::PAYLOAD_MOUNT.to_string(),
                        d.path.to_string_lossy().into_owned(),
                    ),
                    None => {
                        self.status =
                            "Select a drive in the DEVICES panel first.".into();
                        return (None, None);
                    }
                };
                self.loading = true;
                let path = format!("{}/boot/grub/custom.cfg", mount);
                self.loaded_path = Some(path.clone());
                self.loaded_disk = Some(dev.clone());
                let sudo = sudo.clone();
                let effect: super::Effect<MenuEditorMessage> = Box::pin(async move {
                    // Without this the editor read (and Save wrote) the empty
                    // host directory under /mnt instead of the USB drive.
                    if let Err(e) = crate::core::payload::mount_drive(&sudo, &dev).await {
                        return MenuEditorMessage::Loaded(Err(e.to_string()));
                    }
                    match tokio::fs::read_to_string(&path).await {
                        Ok(s) => MenuEditorMessage::Loaded(Ok(s)),
                        Err(_) => MenuEditorMessage::Loaded(Ok(DEFAULT_CUSTOM_CFG.to_string())),
                    }
                });
                return (None, Some(effect));
            }
            MenuEditorMessage::Loaded(res) => {
                self.loading = false;
                match res {
                    Ok(s) => {
                        self.content = iced::widget::text_editor::Content::with_text(&s);
                        self.status = "Loaded custom.cfg".into();
                    }
                    Err(e) => {
                        self.status = format!("Load error: {}", e);
                    }
                }
            }
            MenuEditorMessage::Edit(action) => {
                self.content.perform(action);
                self.dirty = true;
            }
            MenuEditorMessage::Save => {
                let path = match &self.loaded_path {
                    Some(p) => p.clone(),
                    None => return (None, None),
                };
                let dev = match &self.loaded_disk {
                    Some(d) => d.clone(),
                    None => return (None, None),
                };
                let text_val = self.content.text().to_string();
                self.saving = true;
                let sudo = sudo.clone();
                let effect: super::Effect<MenuEditorMessage> = Box::pin(async move {
                    // A deploy/scan since Load will have unmounted the drive.
                    if let Err(e) = crate::core::payload::mount_drive(&sudo, &dev).await {
                        return MenuEditorMessage::Saved(Err(e.to_string()));
                    }
                    let tmp = format!("/tmp/ds_custom_{}.cfg", std::process::id());
                    let write_result = tokio::fs::write(&tmp, text_val.as_bytes()).await;
                    if let Err(e) = write_result {
                        return MenuEditorMessage::Saved(Err(e.to_string()));
                    }
                    // Use sudo cp to move into place (the path is root-owned)
                    let argv = ["cp", &tmp, &path];
                    let cp_result = sudo.run_streaming(&argv, |_: String| {}).await;
                    let _ = tokio::fs::remove_file(&tmp).await;
                    match cp_result {
                        Ok(0) => MenuEditorMessage::Saved(Ok(())),
                        Ok(code) => {
                            MenuEditorMessage::Saved(Err(format!("cp exited with code {}", code)))
                        }
                        Err(e) => MenuEditorMessage::Saved(Err(e.to_string())),
                    }
                });
                return (None, Some(effect));
            }
            MenuEditorMessage::Saved(res) => {
                self.saving = false;
                self.dirty = false;
                match res {
                    Ok(()) => self.status = "Saved.".into(),
                    Err(e) => self.status = format!("Save error: {}", e),
                }
            }
        }
        (None, None)
    }

    pub fn view(&self, _disk: Option<&BlockDevice>) -> Element<'_, MenuEditorMessage> {
        let title = text("CUSTOM MENU ENTRY EDITOR")
            .size(16.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));

        let path = self.loaded_path.as_deref().unwrap_or("(not loaded)");
        let path_label = text(format!("File: {}", path))
            .size(11.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_MUTED));

        let dirty_badge = if self.dirty {
            text("● unsaved")
                .size(10.0)
                .style(iced::theme::Text::Color(Palette::WARN))
        } else {
            text("○ saved")
                .size(10.0)
                .style(iced::theme::Text::Color(Palette::OK))
        };

        let actions = row![
            button(text("Load").size(13.0))
                .on_press(MenuEditorMessage::Load)
                .padding(Padding::new(8.0))
                .style(super::widgets::secondary()),
            button(
                text("Save")
                    .size(13.0)
                    .style(iced::theme::Text::Color(Palette::BG_DEEP))
            )
            .on_press(MenuEditorMessage::Save)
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

        column![title, path_label, actions, editor, status,]
            .spacing(10.0)
            .height(Length::Fill)
            .into()
    }
}

const DEFAULT_CUSTOM_CFG: &str = r#"# /boot/grub/custom.cfg
# Custom menu entries — sourced AFTER auto-scan entries.
# Use this to add distros that the auto-scan can't detect, or to
# override kernel arguments for a specific ISO.

# Example: boot a kernel + initrd directly
# menuentry "My Custom Linux" {
#     search --no-floppy --fs-uuid --set=root $ds_payload_uuid
#     linux /payloads/mylinux/boot/vmlinuz root=/dev/sda3 rw
#     initrd /payloads/mylinux/boot/initrd.img
# }

# Example: chainload another bootloader
# menuentry "Chainload to NTFS" {
#     set root=(hd0,1)
#     chainloader +1
# }
"#;
