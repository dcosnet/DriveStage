//! Drive diagnostics page.
//!
//! Shows:
//!   - properties from lsblk: model, serial, transport, sector sizes, and
//!     every partition and stacked device with its filesystem, label and UUID
//!   - the partition table (`sfdisk -d`)
//!   - SMART data (`smartctl -a`), including the partial output smartctl
//!     prints when it reports warning bits

use iced::widget::{self, button, column, container, row, scrollable, text};
use iced::{Alignment, Command, Element, Font, Length, Padding};

use super::{disk_path, Ctx};
use crate::core::{BlockDevice, SudoSession};
use crate::theme::Palette;

pub struct DiagnosticsPage {
    pub smart_output: String,
    pub sfdisk_output: String,
    pub loading_smart: bool,
    pub loading_sfdisk: bool,
    pub loaded_disk: Option<String>,
    pub active_view: DiagView,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagView {
    Smart,
    Partitions,
    Properties,
}

#[derive(Debug, Clone)]
pub enum DiagnosticsMessage {
    RefreshRequested,
    SetView(DiagView),
    SmartLoaded(String, String),
    SfdiskLoaded(String, String),
}

impl DiagnosticsMessage {
    pub fn needs_root(&self) -> bool {
        matches!(self, DiagnosticsMessage::RefreshRequested)
    }
}

impl Default for DiagnosticsPage {
    fn default() -> Self {
        Self {
            smart_output: String::new(),
            sfdisk_output: String::new(),
            loading_smart: false,
            loading_sfdisk: false,
            loaded_disk: None,
            active_view: DiagView::Properties,
        }
    }
}

/// smartctl's exit status is a bit mask (smartctl(8) "RETURN VALUES").
pub fn smart_status_note(code: i32) -> Option<String> {
    if code == 0 {
        return None;
    }
    const BITS: [&str; 8] = [
        "command line did not parse",
        "device open failed, or it does not support SMART (common for USB sticks)",
        "a SMART command failed or the data has a checksum error",
        "SMART status: DISK FAILING",
        "prefail attributes at or below threshold",
        "attributes were at or below threshold in the past",
        "the error log has entries",
        "the self-test log has errors",
    ];
    let notes: Vec<&str> = (0..8)
        .filter(|b| code & (1 << b) != 0)
        .map(|b| BITS[b])
        .collect();
    Some(format!("smartctl status {}: {}", code, notes.join("; ")))
}

async fn read_smart(sudo: SudoSession, dev: String) -> String {
    let argv = vec!["smartctl".to_string(), "-a".into(), dev];
    if which::which("smartctl").is_err() {
        return "smartctl is not installed (package smartmontools).".into();
    }
    match sudo.capture(&argv).await {
        Ok(out) => {
            let mut s = String::new();
            if let Some(note) = smart_status_note(out.code) {
                s.push_str(&note);
                s.push_str("\n\n");
            }
            s.push_str(out.stdout.trim_end());
            if !out.stderr.trim().is_empty() {
                s.push('\n');
                s.push_str(out.stderr.trim_end());
            }
            s
        }
        Err(e) => format!("Error: {}", e),
    }
}

async fn read_partition_table(sudo: SudoSession, dev: String) -> String {
    let argv = vec!["sfdisk".to_string(), "-d".into(), dev];
    match sudo.capture(&argv).await {
        Ok(out) if out.code == 0 => out.stdout,
        Ok(out)
            if out
                .stderr
                .contains("does not contain a recognized partition table") =>
        {
            "The disk has no partition table (blank, or a whole-disk filesystem).".into()
        }
        Ok(out) => format!("sfdisk failed (status {}): {}", out.code, out.stderr.trim()),
        Err(e) => format!("Error: {}", e),
    }
}

impl DiagnosticsPage {
    pub fn disk_changed(&mut self) {
        self.smart_output.clear();
        self.sfdisk_output.clear();
        self.loaded_disk = None;
    }

    pub fn update(&mut self, msg: DiagnosticsMessage, ctx: &Ctx) -> Command<DiagnosticsMessage> {
        match msg {
            DiagnosticsMessage::RefreshRequested => {
                let Some(dev) = disk_path(ctx.disk) else {
                    return Command::none();
                };
                self.loading_smart = true;
                self.loading_sfdisk = true;
                let (s1, s2, d1, d2) = (ctx.sudo.clone(), ctx.sudo.clone(), dev.clone(), dev);
                return Command::batch([
                    Command::perform(
                        async move { (d1.clone(), read_smart(s1, d1).await) },
                        |(d, out)| DiagnosticsMessage::SmartLoaded(d, out),
                    ),
                    Command::perform(
                        async move { (d2.clone(), read_partition_table(s2, d2).await) },
                        |(d, out)| DiagnosticsMessage::SfdiskLoaded(d, out),
                    ),
                ]);
            }
            DiagnosticsMessage::SetView(v) => self.active_view = v,
            DiagnosticsMessage::SmartLoaded(dev, out) => {
                self.loading_smart = false;
                if disk_path(ctx.disk).as_deref() == Some(dev.as_str()) {
                    self.smart_output = out;
                    self.loaded_disk = Some(dev);
                }
            }
            DiagnosticsMessage::SfdiskLoaded(dev, out) => {
                self.loading_sfdisk = false;
                if disk_path(ctx.disk).as_deref() == Some(dev.as_str()) {
                    self.sfdisk_output = out;
                    self.loaded_disk = Some(dev);
                }
            }
        }
        Command::none()
    }

    pub fn view(&self, ctx: &Ctx) -> Element<'_, DiagnosticsMessage> {
        let disk = ctx.disk;
        let title = text("DRIVE DIAGNOSTICS")
            .size(16.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));

        let refresh_btn = button(
            text("Read SMART + partition table")
                .size(12.0)
                .font(Font::MONOSPACE),
        )
        .on_press_maybe(disk.map(|_| DiagnosticsMessage::RefreshRequested))
        .padding(Padding::new(8.0))
        .style(super::widgets::secondary());

        let tabs = row![
            self.view_tab_button("Properties", DiagView::Properties),
            self.view_tab_button("Partition Table", DiagView::Partitions),
            self.view_tab_button("SMART", DiagView::Smart),
            widget::horizontal_space(),
            refresh_btn,
        ]
        .spacing(4.0)
        .align_items(Alignment::Center);

        let content = match self.active_view {
            DiagView::Properties => self.view_properties(disk),
            DiagView::Partitions => self.view_text_block(&self.sfdisk_output, self.loading_sfdisk),
            DiagView::Smart => self.view_text_block(&self.smart_output, self.loading_smart),
        };

        column![title, tabs, content].spacing(12.0).into()
    }

    fn view_tab_button(&self, label: &str, view: DiagView) -> Element<'_, DiagnosticsMessage> {
        let active = self.active_view == view;
        let variant = if active {
            super::widgets::primary()
        } else {
            super::widgets::secondary()
        };
        let txt_color = if active {
            Palette::BG_DEEP
        } else {
            Palette::FG_MUTED
        };
        button(
            text(label)
                .size(12.0)
                .font(Font::MONOSPACE)
                .style(txt_color),
        )
        .style(variant)
        .on_press(DiagnosticsMessage::SetView(view))
        .padding(Padding::new(8.0))
        .into()
    }

    fn view_properties(&self, disk: Option<&BlockDevice>) -> Element<'_, DiagnosticsMessage> {
        let d = match disk {
            Some(d) => d,
            None => {
                return container(
                    text("No device selected").style(iced::theme::Text::Color(Palette::FG_DIM)),
                )
                .padding(Padding::new(20.0))
                .into()
            }
        };

        let row_kv = |k: &str, v: String| -> Element<DiagnosticsMessage> {
            row![
                text(k)
                    .size(12.0)
                    .font(Font::MONOSPACE)
                    .style(iced::theme::Text::Color(Palette::FG_DIM))
                    .width(Length::Fixed(180.0)),
                text(v)
                    .size(12.0)
                    .font(Font::MONOSPACE)
                    .style(iced::theme::Text::Color(Palette::FG_BRIGHT)),
            ]
            .spacing(8.0)
            .into()
        };

        let rows = vec![
            row_kv("Device", d.path.display().to_string()),
            row_kv("Model", d.model.clone().unwrap_or_else(|| "—".into())),
            row_kv("Vendor", d.vendor.clone().unwrap_or_else(|| "—".into())),
            row_kv("Serial", d.serial.clone().unwrap_or_else(|| "—".into())),
            row_kv("Size", d.size_human()),
            row_kv("Transport", d.transport_label().to_string()),
            row_kv("Removable", d.rm.unwrap_or(false).to_string()),
            row_kv("Rotational", d.rota.unwrap_or(false).to_string()),
            row_kv(
                "Partition table",
                d.pttype.clone().unwrap_or_else(|| "none".into()),
            ),
            row_kv("PT UUID", d.ptuuid.clone().unwrap_or_else(|| "—".into())),
            row_kv(
                "Logical sector",
                format!("{} bytes", d.log_sec.unwrap_or(512)),
            ),
            row_kv(
                "Physical sector",
                format!("{} bytes", d.phy_sec.unwrap_or(512)),
            ),
            row_kv("State", d.state.clone().unwrap_or_else(|| "—".into())),
            row_kv("Read-only", d.ro.unwrap_or(false).to_string()),
        ];

        let mut col_items: Vec<Element<DiagnosticsMessage>> = Vec::new();
        for r in rows {
            col_items.push(r);
        }

        let parts = d.descendants();
        if !parts.is_empty() {
            col_items.push(
                text("PARTITIONS AND STACKED DEVICES")
                    .size(11.0)
                    .font(Font::MONOSPACE)
                    .style(iced::theme::Text::Color(Palette::FG_DIM))
                    .into(),
            );
            for c in parts {
                let cell = |s: String, w: f32, color: iced::Color| {
                    text(s)
                        .size(11.0)
                        .font(Font::MONOSPACE)
                        .style(iced::theme::Text::Color(color))
                        .width(Length::Fixed(w))
                };
                col_items.push(
                    row![
                        cell(c.path.display().to_string(), 170.0, Palette::ACCENT_BRIGHT),
                        cell(
                            c.dev_type.clone().unwrap_or_default(),
                            50.0,
                            Palette::FG_DIM
                        ),
                        cell(
                            c.fstype.clone().unwrap_or_else(|| "—".into()),
                            70.0,
                            Palette::FG_MUTED
                        ),
                        cell(
                            c.label.clone().unwrap_or_else(|| "—".into()),
                            120.0,
                            Palette::FG_MUTED
                        ),
                        cell(c.size_human(), 90.0, Palette::FG_MUTED),
                        cell(
                            c.uuid.clone().unwrap_or_else(|| "—".into()),
                            300.0,
                            Palette::FG_MUTED
                        ),
                        cell(c.mountpoints.join(", "), 200.0, Palette::WARN),
                    ]
                    .spacing(8.0)
                    .into(),
                );
            }
        }

        container(scrollable(
            column(col_items).spacing(4.0).padding(Padding::new(12.0)),
        ))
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
        .height(Length::Fill)
        .into()
    }

    fn view_text_block(&self, content: &str, loading: bool) -> Element<'_, DiagnosticsMessage> {
        if loading {
            return container(
                text("Loading...").style(iced::theme::Text::Color(Palette::FG_MUTED)),
            )
            .padding(Padding::new(20.0))
            .into();
        }
        let text_el = if content.is_empty() {
            text("(not read yet: press Read SMART + partition table)")
                .style(iced::theme::Text::Color(Palette::FG_DIM))
        } else {
            text(content.to_string())
                .size(11.0)
                .font(Font::MONOSPACE)
                .style(iced::theme::Text::Color(Palette::FG_MUTED))
        };
        container(scrollable(text_el).width(Length::Fill))
            .style(|_t: &iced::Theme| widget::container::Appearance {
                background: Some(iced::Background::Color(Palette::BG_DEEP)),
                border: iced::Border {
                    color: Palette::BORDER,
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..Default::default()
            })
            .padding(Padding::new(12.0))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_status_bits_are_explained() {
        assert_eq!(smart_status_note(0), None);
        let n = smart_status_note(2).unwrap();
        assert!(n.contains("does not support SMART"));
        let n = smart_status_note(8 | 64).unwrap();
        assert!(n.contains("DISK FAILING") && n.contains("error log"));
    }
}
