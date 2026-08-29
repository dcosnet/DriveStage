//! Main application state, Message enum, update + view functions.

use iced::widget::{self, button, column, container, row, text};
use iced::{Alignment, Color, Command, Element, Font, Length, Padding, Theme};
use std::future::Future;
use std::pin::Pin;

use crate::core::{self, BlockDevice, SudoSession};
use crate::theme::Palette;
use crate::ui;

/// Type alias for an async effect returned by page update functions.
pub type Effect = Pin<Box<dyn Future<Output = core::Result<()>> + Send>>;

/// Top-level app state.
pub struct App {
    pub sudo: SudoSession,
    pub sudo_password: String,

    pub tab: Tab,

    pub devices: Vec<BlockDevice>,
    pub selected_device: Option<usize>,
    pub scanning: bool,
    pub last_error: Option<String>,

    pub log_lines: Vec<LogLine>,

    pub setup: ui::SetupPage,
    pub payload_mgr: ui::PayloadPage,
    pub diagnostics: ui::DiagnosticsPage,
    pub bootloader_page: ui::BootloaderPage,
    pub menu_editor: ui::MenuEditorPage,

    pub password_prompt_open: bool,
    pub about_open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tab {
    Setup,
    Payloads,
    Bootloader,
    MenuEditor,
    Diagnostics,
}

#[derive(Debug, Clone)]
pub enum Message {
    TabChanged(Tab),
    RefreshDevices,
    DevicesLoaded(Vec<BlockDevice>),
    SelectDevice(usize),
    SudoPasswordChanged(String),
    SudoPasswordSubmitted,
    SudoPasswordCancelled,
    OpenPasswordPrompt,
    OpenAbout,
    CloseAbout,
    Log(String),
    OperationStarted(String),
    OperationFinished(Result<(), String>),
    Error(String),
    DismissError,

    SetupMsg(ui::SetupMessage),
    PayloadMsg(ui::PayloadMessage),
    BootloaderMsg(ui::BootloaderMessage),
    MenuEditorMsg(ui::MenuEditorMessage),
    DiagnosticsMsg(ui::DiagnosticsMessage),
}

#[derive(Debug, Clone)]
pub struct LogLine {
    pub text: String,
    pub level: LogLevel,
    pub ts: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Success,
    Warn,
    Error,
}

impl iced::Application for App {
    type Executor = iced::executor::Default;
    type Message = Message;
    type Theme = Theme;
    type Flags = ();

    fn new(_flags: Self::Flags) -> (Self, Command<Message>) {
        let app = App {
            sudo: SudoSession::new(),
            sudo_password: String::new(),
            tab: Tab::Setup,
            devices: Vec::new(),
            selected_device: None,
            scanning: false,
            last_error: None,
            log_lines: Vec::new(),
            setup: ui::SetupPage::default(),
            payload_mgr: ui::PayloadPage::default(),
            diagnostics: ui::DiagnosticsPage::default(),
            bootloader_page: ui::BootloaderPage::default(),
            menu_editor: ui::MenuEditorPage::default(),
            password_prompt_open: false,
            about_open: false,
        };
        (app, Command::perform(async {}, |_| Message::RefreshDevices))
    }

    fn title(&self) -> String {
        "DriveStage — Linux GUI".into()
    }

    fn update(&mut self, msg: Message) -> Command<Message> {
        match msg {
            Message::TabChanged(t) => {
                self.tab = t;
                match self.tab {
                    Tab::Payloads => {
                        return Command::perform(async {}, |_| {
                            Message::PayloadMsg(ui::PayloadMessage::Refresh)
                        })
                    }
                    Tab::Diagnostics => {
                        if let Some(d) = self.selected_disk() {
                            let path = d.path.to_string_lossy().into_owned();
                            return Command::perform(async move { path }, |p| {
                                Message::DiagnosticsMsg(ui::DiagnosticsMessage::RefreshRequested(p))
                            });
                        }
                    }
                    Tab::Bootloader => {
                        if let Some(d) = self.selected_disk() {
                            let p = d.path.to_string_lossy().into_owned();
                            return Command::perform(async move { p }, |p| {
                                Message::BootloaderMsg(ui::BootloaderMessage::RefreshStatus(p))
                            });
                        }
                    }
                    Tab::MenuEditor => {
                        return Command::perform(async {}, |_| {
                            Message::MenuEditorMsg(ui::MenuEditorMessage::Load)
                        })
                    }
                    _ => {}
                }
            }
            Message::RefreshDevices => {
                self.scanning = true;
                let sudo = self.sudo.clone();
                return Command::perform(
                    async move { core::list_block_devices(&sudo).await },
                    |res| match res {
                        Ok(devs) => Message::DevicesLoaded(devs),
                        Err(e) => Message::Error(e.to_string()),
                    },
                );
            }
            Message::DevicesLoaded(devs) => {
                self.devices = filter_safe_devices(devs);
                self.scanning = false;
                self.push_log(
                    &format!("Found {} block device(s)", self.devices.len()),
                    LogLevel::Info,
                );
                if let Some(i) = self.selected_device {
                    if i >= self.devices.len() {
                        self.selected_device = None;
                    }
                }
            }
            Message::SelectDevice(i) => {
                self.selected_device = Some(i);
                if let Some(d) = self.devices.get(i) {
                    self.push_log(
                        &format!("Selected: {} ({})", d.path.display(), d.size_human()),
                        LogLevel::Info,
                    );
                }
            }
            Message::SudoPasswordChanged(pw) => {
                self.sudo_password = pw;
            }
            Message::SudoPasswordSubmitted => {
                let pw = self.sudo_password.clone();
                self.password_prompt_open = false;
                let sudo = self.sudo.clone();
                return Command::perform(
                    async move {
                        sudo.set_password(pw).await;
                    },
                    |_| Message::RefreshDevices,
                );
            }
            Message::SudoPasswordCancelled => {
                self.password_prompt_open = false;
                self.sudo_password.clear();
            }
            Message::OpenPasswordPrompt => {
                self.password_prompt_open = true;
            }
            Message::OpenAbout => {
                self.about_open = true;
            }
            Message::CloseAbout => {
                self.about_open = false;
            }
            Message::Log(line) => {
                let level = if line.contains("[ERROR]") || line.contains("error") {
                    LogLevel::Error
                } else if line.contains("[WARN]") || line.contains("warning") {
                    LogLevel::Warn
                } else if line.contains("done") || line.contains("[+]") {
                    LogLevel::Success
                } else {
                    LogLevel::Info
                };
                self.push_log(&line, level);
            }
            Message::OperationStarted(name) => {
                self.push_log(&format!("--- Starting: {} ---", name), LogLevel::Info);
            }
            Message::OperationFinished(res) => match res {
                Ok(()) => self.push_log("--- Operation completed ---", LogLevel::Success),
                Err(e) => {
                    self.push_log(&format!("Operation failed: {}", e), LogLevel::Error);
                    self.last_error = Some(e);
                }
            },
            Message::Error(e) => {
                self.push_log(&e, LogLevel::Error);
                self.last_error = Some(e);
                self.scanning = false;
            }
            Message::DismissError => {
                self.last_error = None;
            }

            Message::SetupMsg(m) => {
                let disk = self.selected_disk().cloned();
                let (cmd, effect) = self.setup.update(m, disk.as_ref(), &self.sudo);
                if let Some(effect) = effect {
                    return Command::perform(effect, Message::SetupMsg);
                }
                if let Some(cmd) = cmd {
                    return cmd.map(Message::SetupMsg);
                }
            }
            Message::PayloadMsg(m) => {
                let disk = self.selected_disk().cloned();
                let (cmd, effect) = self.payload_mgr.update(m, disk.as_ref(), &self.sudo);
                if let Some(effect) = effect {
                    return Command::perform(effect, Message::PayloadMsg);
                }
                if let Some(cmd) = cmd {
                    return cmd.map(Message::PayloadMsg);
                }
            }
            Message::BootloaderMsg(m) => {
                let disk = self.selected_disk().cloned();
                let (cmd, effect) = self.bootloader_page.update(m, disk.as_ref(), &self.sudo);
                if let Some(effect) = effect {
                    return Command::perform(effect, Message::BootloaderMsg);
                }
                if let Some(cmd) = cmd {
                    return cmd.map(Message::BootloaderMsg);
                }
            }
            Message::MenuEditorMsg(m) => {
                let disk = self.selected_disk().cloned();
                let (cmd, effect) = self.menu_editor.update(m, disk.as_ref(), &self.sudo);
                if let Some(effect) = effect {
                    return Command::perform(effect, Message::MenuEditorMsg);
                }
                if let Some(cmd) = cmd {
                    return cmd.map(Message::MenuEditorMsg);
                }
            }
            Message::DiagnosticsMsg(m) => {
                let disk = self.selected_disk().cloned();
                let (cmd, effect) = self.diagnostics.update(m, disk.as_ref(), &self.sudo);
                if let Some(effect) = effect {
                    return Command::perform(effect, Message::DiagnosticsMsg);
                }
                if let Some(cmd) = cmd {
                    return cmd.map(Message::DiagnosticsMsg);
                }
            }
        }
        Command::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let header = self.view_header();
        let tabs = self.view_tabs();
        let content = match self.tab {
            Tab::Setup => {
                let d = self.selected_disk().cloned();
                self.setup.view(d.as_ref()).map(Message::SetupMsg)
            }
            Tab::Payloads => {
                let d = self.selected_disk().cloned();
                self.payload_mgr.view(d.as_ref()).map(Message::PayloadMsg)
            }
            Tab::Bootloader => {
                let d = self.selected_disk().cloned();
                self.bootloader_page
                    .view(d.as_ref())
                    .map(Message::BootloaderMsg)
            }
            Tab::MenuEditor => {
                let d = self.selected_disk().cloned();
                self.menu_editor
                    .view(d.as_ref())
                    .map(Message::MenuEditorMsg)
            }
            Tab::Diagnostics => {
                let d = self.selected_disk().cloned();
                self.diagnostics
                    .view(d.as_ref())
                    .map(Message::DiagnosticsMsg)
            }
        };
        let log_panel = self.view_log_panel();

        let main = column![
            header,
            tabs,
            container(content)
                .padding(Padding::new(20.0))
                .width(Length::Fill)
                .height(Length::Fill),
            log_panel,
        ]
        .spacing(0);

        if self.about_open {
            let about = self.view_about_modal();
            iced_aw::modal(main, Some(about)).into()
        } else {
            main.into()
        }
    }
}

impl App {
    fn push_log(&mut self, text: &str, level: LogLevel) {
        self.log_lines.push(LogLine {
            text: text.to_string(),
            level,
            ts: chrono::Utc::now(),
        });
        if self.log_lines.len() > 500 {
            let drop_n = self.log_lines.len() - 500;
            self.log_lines.drain(0..drop_n);
        }
    }

    fn selected_disk(&self) -> Option<&BlockDevice> {
        self.selected_device.and_then(|i| self.devices.get(i))
    }

    fn view_header(&self) -> Element<'_, Message> {
        let title = text("DRIVESTAGE")
            .size(20.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));
        let subtitle = text("Linux-native multi-payload USB builder")
            .size(11.0)
            .style(iced::theme::Text::Color(Palette::FG_MUTED));

        let status_dot = if self.sudo.has_password_sync() {
            "● ROOT"
        } else {
            "○ USER"
        };
        let status_color = if self.sudo.has_password_sync() {
            Palette::OK
        } else {
            Palette::WARN
        };
        let status = text(status_dot)
            .size(11.0)
            .font(Font::MONOSPACE)
            .style(status_color);

        let refresh_btn = button(text("Refresh").size(13.0))
            .on_press(Message::RefreshDevices)
            .padding(iced::Padding {
                top: 10.0,
                bottom: 10.0,
                left: 12.0,
                right: 12.0,
            })
            .style(super::ui::widgets::secondary());

        let elevate_btn = if self.sudo.has_password_sync() {
            button(text("Clear sudo").size(13.0))
                .on_press(Message::OpenPasswordPrompt)
                .padding(iced::Padding {
                    top: 10.0,
                    bottom: 10.0,
                    left: 12.0,
                    right: 12.0,
                })
                .style(super::ui::widgets::secondary())
        } else {
            button(text("Authenticate").size(13.0))
                .on_press(Message::OpenPasswordPrompt)
                .padding(iced::Padding {
                    top: 10.0,
                    bottom: 10.0,
                    left: 12.0,
                    right: 12.0,
                })
                .style(super::ui::widgets::primary())
        };

        let about_btn = button(text("About").size(13.0))
            .on_press(Message::OpenAbout)
            .padding(iced::Padding {
                top: 10.0,
                bottom: 10.0,
                left: 12.0,
                right: 12.0,
            })
            .style(super::ui::widgets::secondary());

        container(
            row![
                column![title, subtitle].spacing(2.0),
                widget::horizontal_space(),
                status,
                refresh_btn,
                elevate_btn,
                about_btn,
            ]
            .align_items(Alignment::Center)
            .spacing(12.0)
            .padding(iced::Padding {
                top: 12.0,
                bottom: 12.0,
                left: 14.0,
                right: 14.0,
            }),
        )
        .style(|_t: &iced::Theme| container::Appearance {
            background: Some(iced::Background::Color(Palette::BG_SURFACE)),
            border: iced::Border {
                color: Palette::BORDER_DIM,
                width: 0.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        })
        .width(Length::Fill)
        .into()
    }

    fn view_tabs(&self) -> Element<'_, Message> {
        let make = |label: &'static str, tab: Tab| -> Element<Message> {
            let active = self.tab == tab;
            let txt = text(label).size(13.0).font(Font::MONOSPACE);
            let variant = if active {
                super::ui::widgets::primary()
            } else {
                super::ui::widgets::secondary()
            };
            button(txt)
                .on_press(Message::TabChanged(tab))
                .padding(iced::Padding {
                    top: 12.0,
                    bottom: 12.0,
                    left: 14.0,
                    right: 14.0,
                })
                .style(variant)
                .into()
        };

        container(
            row![
                make("Setup", Tab::Setup),
                make("Payloads", Tab::Payloads),
                make("Bootloader", Tab::Bootloader),
                make("Menu Editor", Tab::MenuEditor),
                make("Diagnostics", Tab::Diagnostics),
            ]
            .spacing(8.0),
        )
        .style(|_t: &iced::Theme| container::Appearance {
            background: Some(iced::Background::Color(Palette::BG_DEEP)),
            border: iced::Border {
                color: Palette::BORDER_DIM,
                width: 0.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        })
        .padding(Padding::new(8.0))
        .width(Length::Fill)
        .into()
    }

    fn view_log_panel(&self) -> Element<'_, Message> {
        let lines: Vec<Element<Message>> = self
            .log_lines
            .iter()
            .rev()
            .take(8)
            .map(|l| {
                let color = match l.level {
                    LogLevel::Info => Palette::FG_MUTED,
                    LogLevel::Success => Palette::OK,
                    LogLevel::Warn => Palette::WARN,
                    LogLevel::Error => Palette::DANGER,
                };
                let ts = l.ts.format("%H:%M:%S").to_string();
                row![
                    text(ts)
                        .size(10.0)
                        .font(Font::MONOSPACE)
                        .style(iced::theme::Text::Color(Palette::FG_DIM)),
                    text(l.text.clone())
                        .size(11.0)
                        .font(Font::MONOSPACE)
                        .style(color),
                ]
                .spacing(8.0)
                .into()
            })
            .collect();

        container(column(lines).spacing(2.0).padding(Padding::new(8.0)))
            .style(|_t: &iced::Theme| container::Appearance {
                background: Some(iced::Background::Color(Palette::BG_SURFACE)),
                border: iced::Border {
                    color: Palette::BORDER_DIM,
                    width: 0.0,
                    radius: 0.0.into(),
                },
                ..Default::default()
            })
            .width(Length::Fill)
            .height(Length::Fixed(140.0))
            .into()
    }

    fn view_about_modal(&self) -> Element<'_, Message> {
        // Title row: app name + version, close button on right
        let title = text("drivestage")
            .size(22.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));
        let version = text("0.4.0")
            .size(13.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_MUTED));
        let close_btn = button(text("×").size(18.0))
            .on_press(Message::CloseAbout)
            .padding(iced::Padding {
                top: 4.0,
                bottom: 4.0,
                left: 10.0,
                right: 10.0,
            })
            .style(super::ui::widgets::secondary());

        // Description
        let desc = text("A modern, Linux-native multi-payload USB builder.")
            .size(13.0)
            .style(iced::theme::Text::Color(Palette::FG_BRIGHT));
        let desc2 =
            text("Inspired by Easy2Boot and RMPrepUSB. Built from scratch for the ext4/UEFI era.")
                .size(12.0)
                .style(iced::theme::Text::Color(Palette::FG_MUTED));

        // Label-value pairs
        let row_kv = |k: &str, v: &str, v_color: iced::Color| -> Element<Message> {
            row![
                text(k)
                    .size(12.0)
                    .font(Font::MONOSPACE)
                    .style(iced::theme::Text::Color(Palette::FG_DIM))
                    .width(Length::Fixed(90.0)),
                text(v)
                    .size(12.0)
                    .font(Font::MONOSPACE)
                    .style(iced::theme::Text::Color(v_color)),
            ]
            .spacing(8.0)
            .into()
        };

        let author_row = row_kv(
            "Author",
            "Jeremy Anderson <info@dcos.net>",
            Palette::FG_BRIGHT,
        );
        let website_row = row_kv("Website", "https://dcos.net", Palette::ACCENT_BRIGHT);
        let license_row = row_kv("License", "MIT", Palette::FG_BRIGHT);
        let repo_row = row_kv(
            "Repository",
            "git.dcos.net/dcosnet/DriveStage",
            Palette::ACCENT_BRIGHT,
        );

        // Divider
        let divider =
            widget::horizontal_rule(1).style(|_t: &iced::Theme| iced::widget::rule::Appearance {
                color: Palette::BORDER_DIM,
                width: 1,
                radius: 0.0.into(),
                fill_mode: iced::widget::rule::FillMode::Full,
            });

        // Footer
        let built_with = text("Built with Rust, Iced, tokio, and bash.")
            .size(11.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_DIM));
        let copyright = text("Copyright © 2026 Jeremy Anderson <info@dcos.net>.")
            .size(11.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_DIM));

        container(
            column![
                row![
                    column![title, version].spacing(2.0),
                    widget::horizontal_space(),
                    close_btn,
                ]
                .align_items(Alignment::Center),
                column![desc, desc2].spacing(4.0),
                column![author_row, website_row, license_row, repo_row].spacing(6.0),
                divider,
                column![built_with, copyright].spacing(2.0),
            ]
            .spacing(16.0)
            .padding(iced::Padding {
                top: 24.0,
                bottom: 24.0,
                left: 28.0,
                right: 28.0,
            })
            .width(Length::Fixed(440.0)),
        )
        .style(|_t: &iced::Theme| container::Appearance {
            background: Some(iced::Background::Color(Palette::BG_ELEVATED)),
            border: iced::Border {
                color: Palette::ACCENT,
                width: 1.0,
                radius: 8.0.into(),
            },
            shadow: iced::Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.5),
                offset: iced::Vector::new(0.0, 8.0),
                blur_radius: 24.0,
            },
            ..Default::default()
        })
        .into()
    }
}

/// Filter to only show removable devices that are safe to wipe (excluding OS disks).
fn filter_safe_devices(devs: Vec<BlockDevice>) -> Vec<BlockDevice> {
    devs.into_iter()
        .filter(|d| d.is_whole_disk() && d.is_removable() && core::is_disk_safe_to_wipe(d))
        .collect()
}
