//! Drive setup page.
//!
//! Workflow:
//!   1. Pick a removable device in the sidebar
//!   2. Set the partition layout (ESP size, BIOS boot size, payload size or
//!      fill disk, labels), boot targets and the UEFI menu
//!   3. Check the layout preview (validated against the disk's capacity)
//!   4. Confirm by typing the device name
//!   5. Run setup: the engine partitions, formats, installs GRUB (and the
//!      chosen UEFI menu) and writes the boot menu, reporting progress
//!      that drives the bar; Cancel stops it.

use iced::widget::{
    self, button, checkbox, column, container, progress_bar, row, text, text_input,
};
use iced::{Alignment, Command, Element, Font, Length, Padding};

use super::Ctx;
use crate::core::engine::{self, EngineEvent, Job};
use crate::core::sudo::CancelHandle;
use crate::core::{BlockDevice, Bootloader};
use crate::theme::Palette;

pub struct SetupPage {
    /// Raw text inputs, kept as strings so partial typing does not snap
    /// back to a default.
    pub esp_size_input: String,
    pub bios_size_input: String,
    pub payload_fill_disk: bool,
    pub payload_size_input: String,
    pub payload_label: String,
    pub esp_label: String,
    pub install_bios: bool,
    pub install_uefi: bool,
    pub bootloader: Bootloader,
    pub confirm_text: String,
    pub running: bool,
    pub progress: f32,
    pub progress_label: String,
    pub last_step: String,
    pub cancel: Option<CancelHandle>,
    pub cancelling: bool,
}

#[derive(Debug, Clone)]
pub enum SetupMessage {
    EspSizeChanged(String),
    BiosSizeChanged(String),
    PayloadFillToggled(bool),
    PayloadSizeChanged(String),
    PayloadLabelChanged(String),
    EspLabelChanged(String),
    ToggleBios(bool),
    ToggleUefi(bool),
    BootloaderPicked(Bootloader),
    ConfirmTextChanged(String),
    StartSetup,
    Cancel,
    Engine(EngineEvent),
}

impl SetupMessage {
    pub fn needs_root(&self) -> bool {
        matches!(self, SetupMessage::StartSetup)
    }
}

impl Default for SetupPage {
    fn default() -> Self {
        Self::new()
    }
}

impl SetupPage {
    pub fn new() -> Self {
        Self {
            esp_size_input: "512".into(),
            bios_size_input: "1".into(),
            payload_fill_disk: true,
            payload_size_input: "8".into(),
            payload_label: "DRIVESTAGE".into(),
            esp_label: "DSTAGE-EFI".into(),
            install_bios: true,
            install_uefi: true,
            bootloader: Bootloader::Grub2,
            confirm_text: String::new(),
            running: false,
            progress: 0.0,
            progress_label: String::new(),
            last_step: String::new(),
            cancel: None,
            cancelling: false,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn cancel(&mut self) {
        if let Some(h) = &self.cancel {
            h.cancel();
            self.cancelling = true;
            self.progress_label = "Stopping…".into();
        }
    }

    /// Check every input; Err carries the message to show.
    fn validate(&self, disk: &BlockDevice) -> std::result::Result<LayoutPlan, String> {
        let plan = compute_layout(
            disk.size_bytes() / (1024 * 1024),
            &self.esp_size_input,
            &self.bios_size_input,
            self.payload_fill_disk,
            &self.payload_size_input,
        );
        if let Some(e) = &plan.error {
            return Err(e.clone());
        }
        validate_labels(&self.esp_label, &self.payload_label)?;
        validate_targets(self.install_uefi, self.install_bios, self.bootloader)?;
        if !Bootloader::Grub2.available() {
            return Err("grub-install is not installed on this computer.".into());
        }
        if !self.bootloader.available() {
            return Err(format!(
                "{}: {}.",
                self.bootloader.label(),
                self.bootloader.requirement()
            ));
        }
        Ok(plan)
    }

    pub fn update(&mut self, msg: SetupMessage, ctx: &Ctx) -> Command<SetupMessage> {
        match msg {
            SetupMessage::EspSizeChanged(s) => self.esp_size_input = s,
            SetupMessage::BiosSizeChanged(s) => self.bios_size_input = s,
            SetupMessage::PayloadFillToggled(b) => self.payload_fill_disk = b,
            SetupMessage::PayloadSizeChanged(s) => self.payload_size_input = s,
            SetupMessage::PayloadLabelChanged(s) => self.payload_label = s,
            SetupMessage::EspLabelChanged(s) => self.esp_label = s,
            SetupMessage::ToggleBios(b) => self.install_bios = b,
            SetupMessage::ToggleUefi(b) => self.install_uefi = b,
            SetupMessage::BootloaderPicked(b) => self.bootloader = b,
            SetupMessage::ConfirmTextChanged(s) => self.confirm_text = s,
            SetupMessage::Cancel => self.cancel(),
            SetupMessage::StartSetup => {
                if self.running || ctx.busy {
                    return Command::none();
                }
                let Some(disk) = ctx.disk else {
                    return Command::none();
                };
                if self.confirm_text != device_name(disk) {
                    return Command::none();
                }
                let plan = match self.validate(disk) {
                    Ok(p) => p,
                    Err(e) => {
                        self.progress = 0.0;
                        self.progress_label = e;
                        return Command::none();
                    }
                };
                let flag = |b: bool| if b { "1" } else { "0" };
                let job = Job::new("setup", &disk.path.to_string_lossy())
                    .env("ESP_SIZE_MB", plan.esp_mb.to_string())
                    .env("BIOS_BOOT_SIZE_MB", plan.bios_mb.to_string())
                    .env(
                        "PAYLOAD_SIZE_MB",
                        if plan.payload_fixed {
                            plan.payload_mb
                        } else {
                            0
                        }
                        .to_string(),
                    )
                    .env("PAYLOAD_LABEL", self.payload_label.clone())
                    .env("ESP_LABEL", self.esp_label.clone())
                    .env("GRUB_UEFI", flag(self.install_uefi))
                    .env("GRUB_BIOS", flag(self.install_bios))
                    .env("UEFI_MENU", self.bootloader.engine_name());
                self.running = true;
                self.cancelling = false;
                self.progress = 0.0;
                self.progress_label = "Starting setup…".into();
                self.last_step.clear();
                // Bring the progress bar (at the bottom of the page) into view.
                return Command::batch([
                    iced::widget::scrollable::snap_to(
                        scroll_id(),
                        iced::widget::scrollable::RelativeOffset::END,
                    ),
                    Command::run(engine::run(ctx.sudo, job), SetupMessage::Engine),
                ]);
            }
            SetupMessage::Engine(ev) => match ev {
                EngineEvent::Started(h) => self.cancel = Some(h),
                EngineEvent::Progress(f, label) => {
                    self.progress = f;
                    if !self.cancelling {
                        self.progress_label = label;
                    }
                }
                EngineEvent::Log(line) => {
                    if line.starts_with("[*]") || line.starts_with("[+]") {
                        self.last_step = line;
                    }
                }
                EngineEvent::Done(res) => {
                    self.running = false;
                    self.cancel = None;
                    self.cancelling = false;
                    self.confirm_text.clear();
                    match res {
                        Ok(()) => {
                            self.progress = 1.0;
                            self.progress_label =
                                "Setup complete. Add payloads on the Payloads tab.".into();
                        }
                        Err(e) if e == engine::CANCELLED => {
                            self.progress_label =
                                "Setup stopped. The drive is incomplete: run setup again before using it.".into();
                        }
                        Err(e) => self.progress_label = format!("Setup failed: {}", e),
                    }
                }
            },
        }
        Command::none()
    }

    pub fn view(&self, ctx: &Ctx) -> Element<'_, SetupMessage> {
        let disk = ctx.disk;
        let title = text("DRIVE SETUP WIZARD")
            .size(16.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));

        let disk_card = match disk {
            Some(d) => self.view_disk_card(d),
            None => container(
                text("No device selected — pick a drive from the DEVICES panel on the left.")
                    .style(iced::theme::Text::Color(Palette::FG_DIM)),
            )
            .padding(Padding::new(20.0))
            .into(),
        };

        let opts = self.view_options();
        let preview = self.view_layout_preview(disk);
        let confirm = self.view_confirm(disk);
        let actions = self.view_actions(disk, ctx.busy);

        let progress_section: Element<SetupMessage> =
            if self.running || !self.progress_label.is_empty() {
                column![
                    text(self.progress_label.clone())
                        .size(12.0)
                        .font(Font::MONOSPACE)
                        .style(iced::theme::Text::Color(Palette::FG_MUTED)),
                    progress_bar(0.0..=1.0, self.progress).height(Length::Fixed(8.0)),
                    text(self.last_step.clone())
                        .size(11.0)
                        .font(Font::MONOSPACE)
                        .style(iced::theme::Text::Color(Palette::FG_DIM)),
                ]
                .spacing(4.0)
                .into()
            } else {
                row!().into()
            };

        column![
            title,
            disk_card,
            opts,
            preview,
            confirm,
            actions,
            progress_section,
        ]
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
        let section_title = text("PARTITION LAYOUT")
            .size(11.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_DIM));

        let esp_size_input = row![
            text("ESP size (MiB)")
                .size(12.0)
                .style(iced::theme::Text::Color(Palette::FG_MUTED))
                .width(Length::Fixed(150.0)),
            text_input("512", &self.esp_size_input)
                .on_input(SetupMessage::EspSizeChanged)
                .size(13.0)
                .width(Length::Fixed(110.0)),
            text("UEFI system partition (FAT32)")
                .size(11.0)
                .style(iced::theme::Text::Color(Palette::FG_DIM)),
        ]
        .spacing(8.0)
        .align_items(Alignment::Center);

        let bios_size_input = row![
            text("BIOS boot (MiB)")
                .size(12.0)
                .style(iced::theme::Text::Color(Palette::FG_MUTED))
                .width(Length::Fixed(150.0)),
            text_input("1", &self.bios_size_input)
                .on_input(SetupMessage::BiosSizeChanged)
                .size(13.0)
                .width(Length::Fixed(110.0)),
            text("GRUB i386-pc embedding (unformatted)")
                .size(11.0)
                .style(iced::theme::Text::Color(Palette::FG_DIM)),
        ]
        .spacing(8.0)
        .align_items(Alignment::Center);

        let payload_fixed_input = row![
            text("Payload size (GiB)")
                .size(12.0)
                .style(iced::theme::Text::Color(Palette::FG_MUTED))
                .width(Length::Fixed(150.0)),
            text_input("8", &self.payload_size_input)
                .on_input(SetupMessage::PayloadSizeChanged)
                .size(13.0)
                .width(Length::Fixed(110.0)),
            text("rest of the disk stays unallocated")
                .size(11.0)
                .style(iced::theme::Text::Color(Palette::FG_DIM)),
        ]
        .spacing(8.0)
        .align_items(Alignment::Center);

        let payload_row = row![
            text("Payload size")
                .size(12.0)
                .style(iced::theme::Text::Color(Palette::FG_MUTED))
                .width(Length::Fixed(150.0)),
            checkbox("Use all remaining disk space", self.payload_fill_disk)
                .on_toggle(SetupMessage::PayloadFillToggled)
                .size(13.0),
        ]
        .spacing(8.0)
        .align_items(Alignment::Center);

        let payload_label_input = row![
            text("Payload label")
                .size(12.0)
                .style(iced::theme::Text::Color(Palette::FG_MUTED))
                .width(Length::Fixed(150.0)),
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
                .width(Length::Fixed(150.0)),
            text_input("DSTAGE-EFI (max 11)", &self.esp_label)
                .on_input(SetupMessage::EspLabelChanged)
                .size(13.0)
                .width(Length::Fixed(200.0)),
        ]
        .spacing(8.0)
        .align_items(Alignment::Center);

        let bootloader_pick = row![
            text("UEFI menu")
                .size(12.0)
                .style(iced::theme::Text::Color(Palette::FG_MUTED))
                .width(Length::Fixed(150.0)),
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
            checkbox("BIOS boot (GRUB i386-pc)", self.install_bios)
                .on_toggle(SetupMessage::ToggleBios)
                .size(13.0),
            checkbox("UEFI boot (x86_64-efi)", self.install_uefi)
                .on_toggle(SetupMessage::ToggleUefi)
                .size(13.0),
        ]
        .spacing(20.0);

        let mut content =
            column![section_title, esp_size_input, bios_size_input, payload_row,].spacing(10.0);

        if !self.payload_fill_disk {
            content = content.push(payload_fixed_input);
        }
        content = content.push(payload_label_input);
        content = content.push(esp_label_input);
        content = content.push(bootloader_pick);
        content = content.push(bl_desc);
        content = content.push(targets);

        container(content.padding(Padding::new(12.0)))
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

    /// Visual stacked-bar preview of the GPT layout the engine will write,
    /// with a legend and validation against the selected disk's capacity.
    fn view_layout_preview(&self, disk: Option<&BlockDevice>) -> Element<'_, SetupMessage> {
        let section_title = text("LAYOUT PREVIEW")
            .size(11.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_DIM));

        let disk_mb = disk.map(|d| d.size_bytes() / (1024 * 1024)).unwrap_or(0);
        let plan = compute_layout(
            disk_mb,
            &self.esp_size_input,
            &self.bios_size_input,
            self.payload_fill_disk,
            &self.payload_size_input,
        );

        let body: Element<SetupMessage> = if disk.is_none() {
            text("Select a drive to preview the layout.")
                .size(12.0)
                .style(iced::theme::Text::Color(Palette::FG_DIM))
                .into()
        } else if let Some(err) = &plan.error {
            text(err.clone())
                .size(12.0)
                .style(iced::theme::Text::Color(Palette::DANGER))
                .into()
        } else {
            let mut col = column![self.view_layout_bar(&plan)].spacing(8.0);
            col = col.push(self.view_layout_legend(&plan));
            if let Some(warn) = &plan.warning {
                col = col.push(
                    text(warn.clone())
                        .size(11.0)
                        .style(iced::theme::Text::Color(Palette::WARN)),
                );
            }
            col.into()
        };

        container(
            column![section_title, body]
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

    /// Proportional horizontal bar: ESP | BIOS boot | PAYLOADS | (free).
    fn view_layout_bar(&self, plan: &LayoutPlan) -> Element<'_, SetupMessage> {
        // Scale MiB values into u16 portion units (FillPortion limit is 65535;
        // large disks would overflow without scaling).
        let max_mb = plan.disk_mb.max(1);
        let scale = ((max_mb as f64) / 20000.0).ceil().max(1.0);
        let portion = |mb: u64| -> u16 {
            if mb == 0 {
                0
            } else {
                (((mb as f64) / scale).ceil() as u16).max(1)
            }
        };

        let seg =
            |mb: u64, color: iced::Color, label: &'static str| -> Element<'static, SetupMessage> {
                let units = portion(mb);
                if units == 0 {
                    return row!().into();
                }
                // Only label segments wide enough to hold the text.
                let show_label = (mb as f64) >= (plan.disk_mb as f64) * 0.10;
                let content = if show_label {
                    column![
                        text(label)
                            .size(10.0)
                            .font(Font::MONOSPACE)
                            .style(iced::theme::Text::Color(Palette::BG_DEEP)),
                        text(mib_human(mb))
                            .size(9.0)
                            .font(Font::MONOSPACE)
                            .style(iced::theme::Text::Color(Palette::BG_DEEP)),
                    ]
                    .spacing(1.0)
                    .align_items(Alignment::Center)
                } else {
                    column![]
                };
                container(container(content).center_x().center_y())
                    .width(Length::FillPortion(units))
                    .height(Length::Fixed(34.0))
                    .style(move |_t: &iced::Theme| widget::container::Appearance {
                        background: Some(iced::Background::Color(color)),
                        border: iced::Border {
                            color: Palette::BG_DEEP,
                            width: 1.0,
                            radius: 0.0.into(),
                        },
                        ..Default::default()
                    })
                    .into()
            };

        let free_seg = || -> Element<'static, SetupMessage> {
            let units = portion(plan.free_mb);
            if units == 0 {
                return row!().into();
            }
            container(
                column![
                    text("FREE")
                        .size(10.0)
                        .font(Font::MONOSPACE)
                        .style(iced::theme::Text::Color(Palette::FG_DIM)),
                    text(mib_human(plan.free_mb))
                        .size(9.0)
                        .font(Font::MONOSPACE)
                        .style(iced::theme::Text::Color(Palette::FG_DIM)),
                ]
                .spacing(1.0)
                .align_items(Alignment::Center),
            )
            .width(Length::FillPortion(units))
            .height(Length::Fixed(34.0))
            .style(|_t: &iced::Theme| widget::container::Appearance {
                background: Some(iced::Background::Color(Palette::BG_ELEVATED)),
                border: iced::Border {
                    color: Palette::BORDER_DIM,
                    width: 1.0,
                    radius: 0.0.into(),
                },
                ..Default::default()
            })
            .into()
        };

        row![
            seg(plan.esp_mb, Palette::ACCENT, "ESP"),
            seg(plan.bios_mb, Palette::WARN, "BIOS"),
            seg(plan.payload_mb, Palette::OK, "PAYLOADS"),
            free_seg(),
        ]
        .width(Length::Fill)
        .into()
    }

    fn view_layout_legend(&self, plan: &LayoutPlan) -> Element<'_, SetupMessage> {
        let item = |color: iced::Color, label: String| -> Element<'static, SetupMessage> {
            row![
                text("■")
                    .size(11.0)
                    .font(Font::MONOSPACE)
                    .style(iced::theme::Text::Color(color)),
                text(label)
                    .size(11.0)
                    .font(Font::MONOSPACE)
                    .style(iced::theme::Text::Color(Palette::FG_MUTED)),
            ]
            .spacing(4.0)
            .into()
        };

        let mut legend = row![
            item(Palette::ACCENT, format!("ESP — {}", mib_human(plan.esp_mb))),
            item(
                Palette::WARN,
                format!("BIOS boot — {}", mib_human(plan.bios_mb))
            ),
            item(
                Palette::OK,
                format!("Payloads (ext4) — {}", mib_human(plan.payload_mb))
            ),
        ]
        .spacing(16.0);

        if plan.free_mb > 0 {
            legend = legend.push(item(
                Palette::FG_DIM,
                format!("Unallocated — {}", mib_human(plan.free_mb)),
            ));
        }
        legend.into()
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

    fn view_actions(&self, disk: Option<&BlockDevice>, busy: bool) -> Element<'_, SetupMessage> {
        let confirmed = disk
            .is_some_and(|d| !self.confirm_text.is_empty() && self.confirm_text == device_name(d));
        let problem = disk.and_then(|d| self.validate(d).err());
        let can_start = confirmed && !self.running && !busy && problem.is_none();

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

        let mut r = row![setup_btn].spacing(12.0).align_items(Alignment::Center);
        if self.running {
            r = r.push(
                button(
                    text(if self.cancelling {
                        "Stopping…"
                    } else {
                        "Cancel"
                    })
                    .size(13.0),
                )
                .on_press_maybe((!self.cancelling).then_some(SetupMessage::Cancel))
                .padding(Padding::new(12.0))
                .style(super::widgets::secondary()),
            );
        } else if let Some(p) = problem {
            r = r.push(
                text(p)
                    .size(11.0)
                    .style(iced::theme::Text::Color(Palette::DANGER)),
            );
        } else if busy {
            r = r.push(
                text("Another job is running.")
                    .size(11.0)
                    .style(iced::theme::Text::Color(Palette::FG_DIM)),
            );
        }
        r.into()
    }
}

/// Id of the scrollable that holds this page (set by the app).
pub fn scroll_id() -> iced::widget::scrollable::Id {
    iced::widget::scrollable::Id::new("setup-page")
}

fn device_name(d: &BlockDevice) -> String {
    d.path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// One computed partition layout, ready for preview and execution.
#[derive(Debug, Clone)]
pub struct LayoutPlan {
    pub disk_mb: u64,
    pub esp_mb: u64,
    pub bios_mb: u64,
    pub payload_mb: u64,
    /// True when the payload partition was given an explicit size (as
    /// opposed to filling the remaining disk).
    pub payload_fixed: bool,
    pub free_mb: u64,
    pub valid: bool,
    pub error: Option<String>,
    pub warning: Option<String>,
}

/// Parse + validate the layout inputs against a disk capacity (MiB).
/// Pure function so it's unit-testable without a live BlockDevice.
pub fn compute_layout(
    disk_mb: u64,
    esp_input: &str,
    bios_input: &str,
    payload_fill: bool,
    payload_input: &str,
) -> LayoutPlan {
    let mut plan = LayoutPlan {
        disk_mb,
        esp_mb: 512,
        bios_mb: 1,
        payload_mb: 0,
        payload_fixed: !payload_fill,
        free_mb: 0,
        valid: false,
        error: None,
        warning: None,
    };

    // --- ESP size ---
    match esp_input.trim().parse::<u64>() {
        Ok(v) if (33..=16384).contains(&v) => plan.esp_mb = v,
        Ok(_) => {
            plan.error = Some("ESP size must be 33–16384 MiB (FAT32 minimum is 33 MiB).".into());
            return plan;
        }
        Err(_) => {
            plan.error = Some("ESP size must be a whole number of MiB.".into());
            return plan;
        }
    }

    // --- BIOS boot size ---
    match bios_input.trim().parse::<u64>() {
        Ok(v) if (1..=64).contains(&v) => plan.bios_mb = v,
        Ok(_) => {
            plan.error = Some("BIOS boot partition must be 1–64 MiB.".into());
            return plan;
        }
        Err(_) => {
            plan.error = Some("BIOS boot size must be a whole number of MiB.".into());
            return plan;
        }
    }

    // --- Payload size ---
    let overhead = plan.esp_mb + plan.bios_mb;
    if payload_fill {
        if disk_mb > 0 && disk_mb < overhead + 16 {
            plan.error = Some(format!(
                "Disk ({} MiB) is too small for an ESP of {} MiB + {} MiB BIOS boot.",
                disk_mb, plan.esp_mb, plan.bios_mb
            ));
            return plan;
        }
        if disk_mb >= overhead {
            plan.payload_mb = disk_mb - overhead;
        }
    } else {
        let gib = match payload_input.trim().parse::<f64>() {
            Ok(v) if v > 0.0 => v,
            _ => {
                plan.error = Some("Payload size must be a positive number of GiB.".into());
                return plan;
            }
        };
        let payload_mb = (gib * 1024.0).round() as u64;
        if payload_mb < 1 {
            plan.error = Some("Payload size is too small.".into());
            return plan;
        }
        if disk_mb > 0 && overhead + payload_mb > disk_mb {
            plan.error = Some(format!(
                "Layout ({} MiB ESP + {} MiB BIOS boot + {} MiB payload) exceeds disk capacity ({} MiB).",
                plan.esp_mb, plan.bios_mb, payload_mb, disk_mb
            ));
            return plan;
        }
        plan.payload_mb = payload_mb;
        if disk_mb > overhead + payload_mb {
            plan.free_mb = disk_mb - overhead - payload_mb;
        }
    }

    if plan.esp_mb < 128 {
        plan.warning = Some("ESP under 128 MiB may be tight for some bootloader setups.".into());
    }

    plan.valid = true;
    plan
}

/// Human-readable MiB value: "512 MiB" or "7.5 GiB".
fn mib_human(mb: u64) -> String {
    if mb >= 1024 {
        format!("{:.1} GiB", mb as f64 / 1024.0)
    } else {
        format!("{} MiB", mb)
    }
}

/// Filesystem label limits, checked before anything touches the disk:
/// FAT32 labels are at most 11 characters, ext4 labels at most 16 bytes.
/// (The old 14-character default "DRIVESTAGE-EFI" made mkfs.fat fail
/// half-way through every setup.)
pub fn validate_labels(esp: &str, payload: &str) -> std::result::Result<(), String> {
    if esp.is_empty() || esp.len() > 11 {
        return Err(format!(
            "ESP label '{}' must be 1-11 characters (FAT32 limit).",
            esp
        ));
    }
    if !esp
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!(
            "ESP label '{}' may only use letters, digits, '-' and '_'.",
            esp
        ));
    }
    if payload.is_empty() || payload.len() > 16 {
        return Err(format!(
            "Payload label '{}' must be 1-16 bytes (ext4 limit).",
            payload
        ));
    }
    Ok(())
}

/// At least one boot target, and the non-GRUB UEFI menus need UEFI.
pub fn validate_targets(
    uefi: bool,
    bios: bool,
    menu: Bootloader,
) -> std::result::Result<(), String> {
    if !uefi && !bios {
        return Err("Pick at least one boot target (UEFI or BIOS).".into());
    }
    if menu != Bootloader::Grub2 && !uefi {
        return Err(format!(
            "{} is a UEFI menu: enable UEFI boot or pick GRUB.",
            menu.label()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_targets() {
        assert!(validate_targets(true, true, Bootloader::Grub2).is_ok());
        assert!(validate_targets(false, true, Bootloader::Grub2).is_ok());
        assert!(validate_targets(true, false, Bootloader::SystemdBoot).is_ok());
        assert!(validate_targets(false, false, Bootloader::Grub2).is_err());
        assert!(validate_targets(false, true, Bootloader::Limine).is_err());
    }

    #[test]
    fn test_validate_labels() {
        assert!(validate_labels("DSTAGE-EFI", "DRIVESTAGE").is_ok());
        assert!(validate_labels("DRIVESTAGE-EFI", "DRIVESTAGE").is_err()); // 14 > 11
        assert!(validate_labels("", "DRIVESTAGE").is_err());
        assert!(validate_labels("EFI BOOT", "DRIVESTAGE").is_err());
        assert!(validate_labels("DSTAGE-EFI", "A-VERY-LONG-PAYLOAD-LABEL").is_err());
    }

    #[test]
    fn test_fill_layout_defaults() {
        let plan = compute_layout(31744, "512", "1", true, "8"); // 32 GB stick
        assert!(plan.valid);
        assert_eq!(plan.esp_mb, 512);
        assert_eq!(plan.bios_mb, 1);
        assert_eq!(plan.payload_mb, 31744 - 513);
        assert_eq!(plan.free_mb, 0);
    }

    #[test]
    fn test_fixed_layout_with_free_space() {
        let plan = compute_layout(31744, "512", "1", false, "8");
        assert!(plan.valid);
        assert_eq!(plan.payload_mb, 8192);
        assert_eq!(plan.free_mb, 31744 - 513 - 8192);
        assert!(plan.warning.is_none());
    }

    #[test]
    fn test_fixed_layout_exceeding_disk_rejected() {
        let plan = compute_layout(31744, "512", "1", false, "40");
        assert!(!plan.valid);
        assert!(plan.error.is_some());
    }

    #[test]
    fn test_esp_fat32_minimum_enforced() {
        let plan = compute_layout(31744, "16", "1", true, "");
        assert!(!plan.valid);
        let plan = compute_layout(31744, "33", "1", true, "");
        assert!(plan.valid);
    }

    #[test]
    fn test_invalid_numbers_rejected() {
        assert!(!compute_layout(31744, "abc", "1", true, "").valid);
        assert!(!compute_layout(31744, "512", "0", true, "").valid);
        assert!(!compute_layout(31744, "512", "1", false, "-3").valid);
        assert!(!compute_layout(31744, "", "1", true, "").valid);
    }

    #[test]
    fn test_small_disk_rejected_when_too_small() {
        // 100 MiB disk cannot hold 512 MiB ESP + 1 MiB BIOS boot.
        let plan = compute_layout(100, "512", "1", true, "");
        assert!(!plan.valid);
    }

    #[test]
    fn test_esp_warning_for_tiny_esp() {
        let plan = compute_layout(31744, "64", "1", true, "");
        assert!(plan.valid);
        assert!(plan.warning.is_some());
    }

    #[test]
    fn test_mib_human() {
        assert_eq!(mib_human(512), "512 MiB");
        assert_eq!(mib_human(1024), "1.0 GiB");
        assert_eq!(mib_human(7680), "7.5 GiB");
    }
}
