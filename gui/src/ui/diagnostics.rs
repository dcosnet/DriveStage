//! Drive diagnostics page.
//!
//! Shows:
//!   - SMART attributes (smartctl -a)
//!   - Partition table dump (sfdisk -d)
//!   - Filesystem UUID/label browser (lsblk + blkid)
//!   - Sector size, transport, rotational flag

use iced::widget::{self, button, column, container, row, scrollable, text};
use iced::{Alignment, Command, Element, Font, Length, Padding};

use crate::core::{BlockDevice, SudoSession};
use crate::theme::Palette;

pub struct DiagnosticsPage {
    pub smart_output: String,
    pub sfdisk_output: String,
    pub loading_smart: bool,
    pub loading_sfdisk: bool,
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
    RefreshRequested(String),
    SetView(DiagView),
    SmartLoaded(std::result::Result<String, String>),
    SfdiskLoaded(std::result::Result<String, String>),
}

impl Default for DiagnosticsPage {
    fn default() -> Self {
        Self {
            smart_output: String::new(),
            sfdisk_output: String::new(),
            loading_smart: false,
            loading_sfdisk: false,
            active_view: DiagView::Properties,
        }
    }
}

impl DiagnosticsPage {
    pub fn update(
        &mut self,
        msg: DiagnosticsMessage,
        _disk: Option<&BlockDevice>,
        sudo: &SudoSession,
    ) -> (
        Option<Command<DiagnosticsMessage>>,
        Option<super::Effect<DiagnosticsMessage>>,
    ) {
        match msg {
            DiagnosticsMessage::RefreshRequested(dev) => {
                // Load on demand: SMART for the SMART tab, sfdisk for the Partitions tab.
                // The Properties tab needs no async load.
                self.loading_smart = true;
                self.loading_sfdisk = true;
                let sudo_clone = sudo.clone();
                let dev_clone = dev.clone();
                let effect: super::Effect<DiagnosticsMessage> = Box::pin(async move {
                    let smart = crate::core::disk::read_smart(&sudo_clone, &dev_clone).await;
                    let sfdisk =
                        crate::core::disk::dump_partition_table(&sudo_clone, &dev_clone).await;
                    // Encode both results in the SmartLoaded message:
                    // Ok(smart_output) if both succeeded, Err(combined_error) otherwise.
                    match (smart, sfdisk) {
                        (Ok(s), Ok(sf)) => {
                            // Store sfdisk in the smart output separated by a marker
                            DiagnosticsMessage::SmartLoaded(Ok(format!(
                                "{}\n===SFDISK===\n{}",
                                s, sf
                            )))
                        }
                        (Ok(s), Err(e)) => DiagnosticsMessage::SmartLoaded(Ok(format!(
                            "{}\n===SFDISK===\nError: {}",
                            s, e
                        ))),
                        (Err(e), Ok(sf)) => DiagnosticsMessage::SmartLoaded(Ok(format!(
                            "Error: {}\n===SFDISK===\n{}",
                            e, sf
                        ))),
                        (Err(e1), Err(e2)) => DiagnosticsMessage::SmartLoaded(Err(format!(
                            "SMART: {}; SFDISK: {}",
                            e1, e2
                        ))),
                    }
                });
                return (None, Some(effect));
            }
            DiagnosticsMessage::SetView(v) => {
                self.active_view = v;
            }
            DiagnosticsMessage::SmartLoaded(res) => {
                self.loading_smart = false;
                self.loading_sfdisk = false;
                let combined = res.unwrap_or_else(|e| e);
                // Split the combined output on the SFDISK marker
                if let Some((smart_part, sfdisk_part)) = combined.split_once("\n===SFDISK===\n") {
                    self.smart_output = smart_part.to_string();
                    self.sfdisk_output = sfdisk_part.to_string();
                } else {
                    self.smart_output = combined;
                }
            }
            DiagnosticsMessage::SfdiskLoaded(res) => {
                self.loading_sfdisk = false;
                self.sfdisk_output = res.unwrap_or_else(|e| e);
            }
        }
        (None, None)
    }

    pub fn view(&self, disk: Option<&BlockDevice>) -> Element<'_, DiagnosticsMessage> {
        let title = text("DRIVE DIAGNOSTICS")
            .size(16.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));

        // Refresh re-reads SMART + partition table for the selected disk.
        let refresh_btn = button(text("Refresh").size(12.0).font(Font::MONOSPACE))
            .on_press_maybe(disk.map(|d| {
                DiagnosticsMessage::RefreshRequested(d.path.to_string_lossy().into_owned())
            }))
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

        column![title, tabs, content,].spacing(12.0).into()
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
            row_kv("Children", format!("{}", d.children.len())),
        ];

        let mut col_items: Vec<Element<DiagnosticsMessage>> = Vec::new();
        for r in rows {
            col_items.push(r);
        }

        // Per-partition info
        if !d.children.is_empty() {
            col_items.push(
                text("PARTITIONS")
                    .size(11.0)
                    .font(Font::MONOSPACE)
                    .style(iced::theme::Text::Color(Palette::FG_DIM))
                    .into(),
            );
            for c in &d.children {
                col_items.push(
                    row![
                        text(c.path.display().to_string())
                            .size(11.0)
                            .font(Font::MONOSPACE)
                            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT)),
                        text(c.fstype.clone().unwrap_or_else(|| "—".into()))
                            .size(11.0)
                            .style(iced::theme::Text::Color(Palette::FG_MUTED)),
                        text(c.label.clone().unwrap_or_else(|| "—".into()))
                            .size(11.0)
                            .style(iced::theme::Text::Color(Palette::FG_MUTED)),
                        text(c.size_human())
                            .size(11.0)
                            .style(iced::theme::Text::Color(Palette::FG_MUTED)),
                    ]
                    .spacing(12.0)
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
            text("(no data — click Refresh)").style(iced::theme::Text::Color(Palette::FG_DIM))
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
