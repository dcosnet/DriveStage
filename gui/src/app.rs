//! Main application state, Message enum, update + view functions.

use iced::widget::{self, button, column, container, row, scrollable, text};
use iced::{
    event, window, Alignment, Color, Command, Element, Event, Font, Length, Padding, Subscription,
    Theme,
};
use std::time::Duration;
use zeroize::Zeroizing;

use crate::core::engine::EngineEvent;
use crate::core::{self, BlockDevice, Privilege, SudoSession};
use crate::theme::Palette;
use crate::ui::{self, Ctx};

/// Top-level app state.
pub struct App {
    pub sudo: SudoSession,
    pub privilege: Privilege,
    pub sudo_password: Zeroizing<String>,
    pub auth_error: Option<String>,
    pub authenticating: bool,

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
    /// The window was asked to close while a job ran: close once it stops.
    pub closing: bool,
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
    Tick,
    DevicesLoaded(Vec<BlockDevice>),
    SelectDevice(usize),
    PrivilegeChecked(Privilege),
    SudoPasswordChanged(String),
    SudoPasswordSubmitted,
    AuthFinished(Result<(), String>),
    SudoPasswordCancelled,
    OpenPasswordPrompt,
    ClearSudo,
    OpenAbout,
    CloseAbout,
    Error(String),
    DismissError,
    FileHovered,
    FilesHoveredLeft,
    FileDropped(std::path::PathBuf),
    CloseRequested,

    SetupMsg(ui::SetupMessage),
    PayloadMsg(ui::PayloadMessage),
    BootloaderMsg(ui::BootloaderMessage),
    MenuEditorMsg(ui::MenuEditorMessage),
    DiagnosticsMsg(ui::DiagnosticsMessage),
}

impl Message {
    /// Messages that run something as root.
    fn needs_root(&self) -> bool {
        match self {
            Message::SetupMsg(m) => m.needs_root(),
            Message::PayloadMsg(m) => m.needs_root(),
            Message::BootloaderMsg(m) => m.needs_root(),
            Message::MenuEditorMsg(m) => m.needs_root(),
            Message::DiagnosticsMsg(m) => m.needs_root(),
            _ => false,
        }
    }

    fn engine_event(&self) -> Option<&EngineEvent> {
        match self {
            Message::SetupMsg(ui::SetupMessage::Engine(e))
            | Message::PayloadMsg(ui::PayloadMessage::Engine(e))
            | Message::BootloaderMsg(ui::BootloaderMessage::Engine(e)) => Some(e),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LogLine {
    pub text: String,
    pub level: LogLevel,
    pub ts: chrono::DateTime<chrono::Local>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Success,
    Warn,
    Error,
}

/// Engine log prefixes: "[+]" done, "[!]" warning, "[-]" error.
pub fn classify(line: &str) -> LogLevel {
    let t = line.trim_start();
    if t.starts_with("[-]") {
        LogLevel::Error
    } else if t.starts_with("[!]") {
        LogLevel::Warn
    } else if t.starts_with("[+]") {
        LogLevel::Success
    } else {
        LogLevel::Info
    }
}

fn check_privilege(sudo: &SudoSession) -> Command<Message> {
    let sudo = sudo.clone();
    Command::perform(
        async move { sudo.privilege().await },
        Message::PrivilegeChecked,
    )
}

fn list_devices() -> Command<Message> {
    Command::perform(core::list_block_devices(), |res| match res {
        Ok(devs) => Message::DevicesLoaded(devs),
        Err(e) => Message::Error(format!("Reading block devices failed: {}", e)),
    })
}

impl iced::Application for App {
    type Executor = iced::executor::Default;
    type Message = Message;
    type Theme = Theme;
    type Flags = ();

    fn new(_flags: Self::Flags) -> (Self, Command<Message>) {
        let app = App {
            sudo: SudoSession::new(),
            privilege: Privilege::None,
            sudo_password: Zeroizing::new(String::new()),
            auth_error: None,
            authenticating: false,
            tab: Tab::Setup,
            devices: Vec::new(),
            selected_device: None,
            scanning: true,
            last_error: None,
            log_lines: Vec::new(),
            setup: ui::SetupPage::new(),
            payload_mgr: ui::PayloadPage::default(),
            diagnostics: ui::DiagnosticsPage::default(),
            bootloader_page: ui::BootloaderPage::default(),
            menu_editor: ui::MenuEditorPage::default(),
            password_prompt_open: false,
            about_open: false,
            closing: false,
        };
        let cmd = Command::batch([list_devices(), check_privilege(&app.sudo)]);
        (app, cmd)
    }

    fn title(&self) -> String {
        format!("DriveStage {}", env!("CARGO_PKG_VERSION"))
    }

    fn theme(&self) -> Theme {
        crate::theme::build_theme()
    }

    fn subscription(&self) -> Subscription<Message> {
        let events = event::listen_with(|ev, _status| match ev {
            Event::Window(_, window::Event::FileHovered(_)) => Some(Message::FileHovered),
            Event::Window(_, window::Event::FilesHoveredLeft) => Some(Message::FilesHoveredLeft),
            Event::Window(_, window::Event::FileDropped(p)) => Some(Message::FileDropped(p)),
            Event::Window(_, window::Event::CloseRequested) => Some(Message::CloseRequested),
            _ => None,
        });
        // Hot-plug: re-read the device list while nothing runs.
        if self.busy() || self.scanning {
            events
        } else {
            Subscription::batch([
                events,
                iced::time::every(Duration::from_secs(3)).map(|_| Message::Tick),
            ])
        }
    }

    fn update(&mut self, msg: Message) -> Command<Message> {
        if msg.needs_root() && !self.privilege.can_run() {
            self.password_prompt_open = true;
            self.auth_error = None;
            self.push_log(
                "Authenticate first: this action runs as root.",
                LogLevel::Warn,
            );
            return Command::none();
        }
        if let Some(ev) = msg.engine_event() {
            match ev {
                EngineEvent::Log(line) => self.push_log(line, classify(line)),
                EngineEvent::Done(Ok(())) => self.push_log("Job finished.", LogLevel::Success),
                EngineEvent::Done(Err(e)) if e == core::engine::CANCELLED => {
                    self.push_log("Job stopped.", LogLevel::Warn)
                }
                EngineEvent::Done(Err(e)) => {
                    let e = e.clone();
                    self.push_log(&format!("Job failed: {}", e), LogLevel::Error);
                    self.last_error = Some(e);
                }
                _ => {}
            }
        }
        let done = matches!(msg.engine_event(), Some(EngineEvent::Done(_)));
        let logged = self.log_lines.len();
        let mut cmd = self.dispatch(msg);
        if self.log_lines.len() != logged || self.log_lines.len() == LOG_LIMIT {
            cmd = Command::batch([
                cmd,
                scrollable::snap_to(log_scroll_id(), scrollable::RelativeOffset::END),
            ]);
        }
        if done {
            let mut cmds = vec![cmd, list_devices()];
            if self.closing && !self.busy() {
                cmds.push(window::close(window::Id::MAIN));
            }
            return Command::batch(cmds);
        }
        cmd
    }

    fn view(&self) -> Element<'_, Message> {
        let ctx = self.ctx();
        let content = match self.tab {
            Tab::Setup => self.setup.view(&ctx).map(Message::SetupMsg),
            Tab::Payloads => self.payload_mgr.view(&ctx).map(Message::PayloadMsg),
            Tab::Bootloader => self.bootloader_page.view(&ctx).map(Message::BootloaderMsg),
            Tab::MenuEditor => self.menu_editor.view(&ctx).map(Message::MenuEditorMsg),
            Tab::Diagnostics => self.diagnostics.view(&ctx).map(Message::DiagnosticsMsg),
        };
        let error_banner: Element<Message> = match &self.last_error {
            Some(e) => self.view_error_banner(e),
            None => row!().into(),
        };

        let main = column![
            self.view_header(),
            self.view_tabs(),
            error_banner,
            row![self.view_device_panel(), self.view_page(content),]
                .spacing(0)
                .width(Length::Fill)
                .height(Length::Fill),
            self.view_log_panel(),
        ]
        .spacing(0);

        if self.password_prompt_open {
            iced_aw::modal(main, Some(self.view_password_modal())).into()
        } else if self.about_open {
            iced_aw::modal(main, Some(self.view_about_modal())).into()
        } else {
            main.into()
        }
    }
}

impl App {
    /// The tall Setup page scrolls as a whole; the other pages fill the
    /// height and scroll their own lists.
    fn view_page<'a>(&self, content: Element<'a, Message>) -> Element<'a, Message> {
        let padded = container(content)
            .padding(Padding::new(20.0))
            .width(Length::Fill);
        if self.tab == Tab::Setup {
            container(scrollable(padded).id(ui::setup::scroll_id()))
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            padded.height(Length::Fill).into()
        }
    }

    fn busy(&self) -> bool {
        self.setup.is_running()
            || self.payload_mgr.is_running()
            || self.bootloader_page.is_running()
    }

    fn ctx(&self) -> Ctx<'_> {
        Ctx {
            disk: self.selected_disk(),
            sudo: &self.sudo,
            busy: self.busy(),
        }
    }

    fn cancel_all(&mut self) {
        self.setup.cancel();
        self.payload_mgr.cancel();
        self.bootloader_page.cancel();
    }

    fn disk_changed(&mut self) {
        self.payload_mgr.disk_changed();
        self.bootloader_page.disk_changed();
        self.diagnostics.disk_changed();
    }

    /// The command that loads the current tab's data, when it needs root
    /// only if privileges are available (no password prompt on tab switch).
    fn load_tab(&self) -> Command<Message> {
        if self.selected_disk().is_none() {
            return Command::none();
        }
        let msg = match self.tab {
            Tab::Payloads => Message::PayloadMsg(ui::PayloadMessage::Refresh),
            Tab::Bootloader => Message::BootloaderMsg(ui::BootloaderMessage::RefreshStatus),
            Tab::MenuEditor if self.menu_editor.loaded_disk.is_none() => {
                Message::MenuEditorMsg(ui::MenuEditorMessage::Load)
            }
            _ => return Command::none(),
        };
        if !self.privilege.can_run() || self.busy() {
            return Command::none();
        }
        Command::perform(async {}, move |_| msg.clone())
    }

    fn dispatch(&mut self, msg: Message) -> Command<Message> {
        match msg {
            Message::TabChanged(t) => {
                self.tab = t;
                return self.load_tab();
            }
            Message::RefreshDevices | Message::Tick => {
                if msg_is_manual(&msg) {
                    self.scanning = true;
                }
                return list_devices();
            }
            Message::DevicesLoaded(devs) => {
                let manual = self.scanning;
                self.scanning = false;
                let prev_path = self.selected_disk().map(|d| d.path.clone());
                let before: Vec<_> = self.devices.iter().map(|d| d.path.clone()).collect();
                self.devices = devs.into_iter().filter(core::disk::candidate).collect();
                let after: Vec<_> = self.devices.iter().map(|d| d.path.clone()).collect();
                self.selected_device = prev_path
                    .as_ref()
                    .and_then(|p| self.devices.iter().position(|d| &d.path == p));
                if let (Some(p), None) = (&prev_path, self.selected_device) {
                    self.push_log(&format!("{} was removed.", p.display()), LogLevel::Warn);
                    if self.busy() {
                        self.push_log("The running job will fail and stop.", LogLevel::Warn);
                    }
                    self.disk_changed();
                }
                if manual || before != after {
                    self.push_log(
                        &format!("Found {} removable device(s)", self.devices.len()),
                        LogLevel::Info,
                    );
                }
            }
            Message::SelectDevice(i) => {
                if self.busy() || self.selected_device == Some(i) {
                    return Command::none();
                }
                self.selected_device = Some(i);
                self.disk_changed();
                if let Some(d) = self.devices.get(i) {
                    let line = format!("Selected: {} ({})", d.path.display(), d.size_human());
                    self.push_log(&line, LogLevel::Info);
                }
                return self.load_tab();
            }
            Message::PrivilegeChecked(p) => {
                let was = self.privilege;
                self.privilege = p;
                if !was.can_run() && p.can_run() {
                    return self.load_tab();
                }
            }
            Message::SudoPasswordChanged(pw) => self.sudo_password = Zeroizing::new(pw),
            Message::SudoPasswordSubmitted => {
                if self.authenticating || self.sudo_password.is_empty() {
                    return Command::none();
                }
                self.authenticating = true;
                self.auth_error = None;
                let pw = std::mem::replace(&mut self.sudo_password, Zeroizing::new(String::new()));
                let sudo = self.sudo.clone();
                return Command::perform(
                    async move { sudo.authenticate(pw).await.map_err(|e| e.to_string()) },
                    Message::AuthFinished,
                );
            }
            Message::AuthFinished(res) => {
                self.authenticating = false;
                match res {
                    Ok(()) => {
                        self.password_prompt_open = false;
                        self.push_log("Authenticated.", LogLevel::Success);
                        return check_privilege(&self.sudo);
                    }
                    Err(e) => self.auth_error = Some(e),
                }
            }
            Message::SudoPasswordCancelled => {
                self.password_prompt_open = false;
                self.sudo_password = Zeroizing::new(String::new());
                self.auth_error = None;
            }
            Message::OpenPasswordPrompt => {
                self.password_prompt_open = true;
                self.auth_error = None;
            }
            Message::ClearSudo => {
                self.sudo.clear();
                self.sudo_password = Zeroizing::new(String::new());
                self.push_log("Stored password cleared.", LogLevel::Info);
                return check_privilege(&self.sudo);
            }
            Message::OpenAbout => self.about_open = true,
            Message::CloseAbout => self.about_open = false,
            Message::Error(e) => {
                self.push_log(&e, LogLevel::Error);
                self.last_error = Some(e);
                self.scanning = false;
            }
            Message::DismissError => self.last_error = None,
            Message::FileHovered => {
                self.payload_mgr.hovering = true;
            }
            Message::FilesHoveredLeft => {
                self.payload_mgr.hovering = false;
            }
            Message::FileDropped(p) => {
                self.tab = Tab::Payloads;
                let msg = Message::PayloadMsg(ui::PayloadMessage::FileDropped(p));
                if !self.privilege.can_run() {
                    self.payload_mgr.hovering = false;
                    self.password_prompt_open = true;
                    self.push_log("Authenticate, then drop the files again.", LogLevel::Warn);
                    return Command::none();
                }
                return self.dispatch(msg);
            }
            Message::CloseRequested => {
                if self.busy() {
                    self.closing = true;
                    self.push_log("Stopping the running job before closing…", LogLevel::Warn);
                    self.cancel_all();
                } else {
                    return window::close(window::Id::MAIN);
                }
            }

            Message::SetupMsg(m) => {
                let ctx = self.ctx_owned();
                return self
                    .setup
                    .update(m, &ctx.as_ctx(&self.sudo))
                    .map(Message::SetupMsg);
            }
            Message::PayloadMsg(m) => {
                let ctx = self.ctx_owned();
                return self
                    .payload_mgr
                    .update(m, &ctx.as_ctx(&self.sudo))
                    .map(Message::PayloadMsg);
            }
            Message::BootloaderMsg(m) => {
                let ctx = self.ctx_owned();
                return self
                    .bootloader_page
                    .update(m, &ctx.as_ctx(&self.sudo))
                    .map(Message::BootloaderMsg);
            }
            Message::MenuEditorMsg(m) => {
                let ctx = self.ctx_owned();
                return self
                    .menu_editor
                    .update(m, &ctx.as_ctx(&self.sudo))
                    .map(Message::MenuEditorMsg);
            }
            Message::DiagnosticsMsg(m) => {
                let ctx = self.ctx_owned();
                return self
                    .diagnostics
                    .update(m, &ctx.as_ctx(&self.sudo))
                    .map(Message::DiagnosticsMsg);
            }
        }
        Command::none()
    }

    /// A copy of the context that does not borrow the pages, so a page can
    /// be updated mutably while it reads the context.
    fn ctx_owned(&self) -> OwnedCtx {
        OwnedCtx {
            disk: self.selected_disk().cloned(),
            busy: self.busy(),
        }
    }
}

struct OwnedCtx {
    disk: Option<BlockDevice>,
    busy: bool,
}

impl OwnedCtx {
    fn as_ctx<'a>(&'a self, sudo: &'a SudoSession) -> Ctx<'a> {
        Ctx {
            disk: self.disk.as_ref(),
            sudo,
            busy: self.busy,
        }
    }
}

fn msg_is_manual(m: &Message) -> bool {
    matches!(m, Message::RefreshDevices)
}

impl App {
    fn push_log(&mut self, text: &str, level: LogLevel) {
        self.log_lines.push(LogLine {
            text: text.to_string(),
            level,
            ts: chrono::Local::now(),
        });
        if self.log_lines.len() > LOG_LIMIT {
            let drop_n = self.log_lines.len() - LOG_LIMIT;
            self.log_lines.drain(0..drop_n);
        }
    }

    fn selected_disk(&self) -> Option<&BlockDevice> {
        self.selected_device.and_then(|i| self.devices.get(i))
    }

    /// Left sidebar listing the candidate drives. Click to select; the
    /// selected entry is highlighted and all pages operate on it.
    fn view_device_panel(&self) -> Element<'_, Message> {
        let header = row![
            text("DEVICES")
                .size(11.0)
                .font(Font::MONOSPACE)
                .style(iced::theme::Text::Color(Palette::FG_DIM)),
            widget::horizontal_space(),
            text(format!("{}", self.devices.len()))
                .size(11.0)
                .font(Font::MONOSPACE)
                .style(iced::theme::Text::Color(Palette::FG_DIM)),
        ];

        let body: Element<Message> = if self.devices.is_empty() {
            let msg = if self.scanning {
                "Scanning for drives…"
            } else {
                "No removable drives found.\n\nOnly removable USB / SD devices are \
                 listed; internal disks and disks holding system filesystems are \
                 hidden for safety.\n\nPlug in a drive: the list updates by itself."
            };
            container(
                text(msg)
                    .size(12.0)
                    .style(iced::theme::Text::Color(Palette::FG_DIM)),
            )
            .padding(Padding::new(12.0))
            .width(Length::Fill)
            .into()
        } else {
            let cards: Vec<Element<Message>> = self
                .devices
                .iter()
                .enumerate()
                .map(|(i, d)| self.view_device_card(i, d))
                .collect();
            scrollable(column(cards).spacing(6.0))
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };

        container(
            column![header, body]
                .spacing(10.0)
                .padding(Padding::new(10.0)),
        )
        .style(|_t: &iced::Theme| container::Appearance {
            background: Some(iced::Background::Color(Palette::BG_DEEP)),
            border: iced::Border {
                color: Palette::BORDER_DIM,
                width: 1.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        })
        .width(Length::Fixed(320.0))
        .height(Length::Fill)
        .into()
    }

    fn view_device_card(&self, i: usize, d: &BlockDevice) -> Element<'_, Message> {
        let selected = self.selected_device == Some(i);

        let path = text(d.path.display().to_string())
            .size(14.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_BRIGHT));
        let size = text(d.size_human())
            .size(12.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));
        let model = text(d.model.clone().unwrap_or_else(|| "Unknown model".into()))
            .size(11.0)
            .style(iced::theme::Text::Color(Palette::FG_MUTED));
        let tran = text(format!("● {}", d.transport_label()))
            .size(10.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::INFO));

        let mut inner = column![
            row![path, widget::horizontal_space(), size].align_items(Alignment::Center),
            row![model, widget::horizontal_space(), tran].align_items(Alignment::Center),
        ]
        .spacing(3.0);

        if d.has_mounts() {
            inner = inner.push(
                text("⚠ partitions mounted")
                    .size(10.0)
                    .font(Font::MONOSPACE)
                    .style(iced::theme::Text::Color(Palette::WARN)),
            );
        }

        button(container(inner).padding(Padding::new(10.0)))
            .width(Length::Fill)
            .on_press_maybe((!self.busy()).then_some(Message::SelectDevice(i)))
            .style(super::ui::widgets::device_card(selected))
            .into()
    }

    fn view_error_banner(&self, err: &str) -> Element<'_, Message> {
        container(
            row![
                text("⚠")
                    .size(14.0)
                    .font(Font::MONOSPACE)
                    .style(iced::theme::Text::Color(Palette::DANGER)),
                text(err.to_string()).size(12.0).width(Length::Fill),
                button(text("Dismiss").size(11.0))
                    .on_press(Message::DismissError)
                    .padding(iced::Padding {
                        top: 4.0,
                        bottom: 4.0,
                        left: 8.0,
                        right: 8.0,
                    })
                    .style(super::ui::widgets::secondary()),
            ]
            .spacing(10.0)
            .align_items(Alignment::Center)
            .padding(Padding::new(10.0)),
        )
        .style(|_t: &iced::Theme| container::Appearance {
            background: Some(iced::Background::Color(Color::from_rgba(
                0.95, 0.42, 0.46, 0.10,
            ))),
            border: iced::Border {
                color: Palette::DANGER,
                width: 1.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        })
        .width(Length::Fill)
        .into()
    }

    fn view_header(&self) -> Element<'_, Message> {
        let title = text("DRIVESTAGE")
            .size(20.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));
        let subtitle = text("Linux-native multi-payload USB builder")
            .size(11.0)
            .style(iced::theme::Text::Color(Palette::FG_MUTED));

        let status_color = if self.privilege.can_run() {
            Palette::OK
        } else {
            Palette::WARN
        };
        let status = text(self.privilege.label())
            .size(11.0)
            .font(Font::MONOSPACE)
            .style(status_color);

        let refresh_btn = if self.scanning {
            button(
                text("Scanning…")
                    .size(13.0)
                    .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT)),
            )
            .padding(iced::Padding {
                top: 10.0,
                bottom: 10.0,
                left: 12.0,
                right: 12.0,
            })
            .style(super::ui::widgets::secondary())
        } else {
            button(text("Refresh").size(13.0))
                .on_press(Message::RefreshDevices)
                .padding(iced::Padding {
                    top: 10.0,
                    bottom: 10.0,
                    left: 12.0,
                    right: 12.0,
                })
                .style(super::ui::widgets::secondary())
        };

        let pad = iced::Padding {
            top: 10.0,
            bottom: 10.0,
            left: 12.0,
            right: 12.0,
        };
        let elevate_btn: Element<Message> = match self.privilege {
            Privilege::Password => button(text("Clear password").size(13.0))
                .on_press(Message::ClearSudo)
                .padding(pad)
                .style(super::ui::widgets::secondary())
                .into(),
            Privilege::None => button(text("Authenticate").size(13.0))
                .on_press(Message::OpenPasswordPrompt)
                .padding(pad)
                .style(super::ui::widgets::primary())
                .into(),
            Privilege::Root | Privilege::Passwordless => row!().into(),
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
            .take(200)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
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

        container(
            scrollable(column(lines).spacing(2.0).padding(Padding::new(8.0)))
                .id(log_scroll_id())
                .width(Length::Fill),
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
        .height(Length::Fixed(140.0))
        .into()
    }

    /// Password prompt overlay — the only way to feed the sudo session on
    /// machines without cached credentials. Masked input; Enter submits.
    fn view_password_modal(&self) -> Element<'_, Message> {
        let title = text("SUDO AUTHENTICATION")
            .size(16.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));
        let desc = text(
            "Enter your password to run privileged disk operations.\nsudo checks it \
             now; it stays in memory for this session only and is wiped on Clear \
             password or exit.",
        )
        .size(12.0)
        .style(iced::theme::Text::Color(Palette::FG_MUTED));

        let input = widget::text_input("Password", self.sudo_password.as_str())
            .secure(true)
            .on_input(Message::SudoPasswordChanged)
            .on_submit(Message::SudoPasswordSubmitted)
            .size(14.0)
            .font(Font::MONOSPACE)
            .width(Length::Fill);

        let cancel_btn = button(text("Cancel").size(13.0))
            .on_press(Message::SudoPasswordCancelled)
            .padding(iced::Padding {
                top: 8.0,
                bottom: 8.0,
                left: 14.0,
                right: 14.0,
            })
            .style(super::ui::widgets::secondary());
        let submit_btn = button(
            text(if self.authenticating {
                "Checking…"
            } else {
                "Unlock"
            })
            .size(13.0)
            .style(iced::theme::Text::Color(Palette::BG_DEEP)),
        )
        .on_press_maybe((!self.authenticating).then_some(Message::SudoPasswordSubmitted))
        .padding(iced::Padding {
            top: 8.0,
            bottom: 8.0,
            left: 14.0,
            right: 14.0,
        })
        .style(super::ui::widgets::primary());

        container(
            column![
                title,
                desc,
                input,
                text(self.auth_error.clone().unwrap_or_default())
                    .size(12.0)
                    .style(iced::theme::Text::Color(Palette::DANGER)),
                row![widget::horizontal_space(), cancel_btn, submit_btn]
                    .spacing(8.0)
                    .align_items(Alignment::Center)
            ]
            .spacing(14.0)
            .padding(iced::Padding {
                top: 24.0,
                bottom: 24.0,
                left: 28.0,
                right: 28.0,
            })
            .width(Length::Fixed(420.0)),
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

    fn view_about_modal(&self) -> Element<'_, Message> {
        // Title row: app name + version, close button on right
        let title = text("drivestage")
            .size(22.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::ACCENT_BRIGHT));
        let version = text(env!("CARGO_PKG_VERSION"))
            .size(13.0)
            .font(Font::MONOSPACE)
            .style(iced::theme::Text::Color(Palette::FG_MUTED));
        let close_btn = button(text("×").size(18.0).font(Font::MONOSPACE))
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

const LOG_LIMIT: usize = 500;

fn log_scroll_id() -> scrollable::Id {
    scrollable::Id::new("log")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_lines_are_classified() {
        assert_eq!(classify("[-] Refusing: x"), LogLevel::Error);
        assert_eq!(classify("[!] Free space low"), LogLevel::Warn);
        assert_eq!(classify("[+] Done. 'a.iso' deployed."), LogLevel::Success);
        assert_eq!(classify("[*] Copying a.iso"), LogLevel::Info);
        assert_eq!(classify("an error happened inside a name"), LogLevel::Info);
    }
}
