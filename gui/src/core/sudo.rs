//! Privileged process runner.
//!
//! Every privileged action (the engine, smartctl, sfdisk) goes through
//! [`SudoSession`]. How a command is started is decided per run:
//!
//!   - the GUI already runs as root: the command runs directly;
//!   - sudo works without a password (NOPASSWD rule or a cached
//!     timestamp): `sudo -n -- cmd`;
//!   - a password was entered: `sudo -S -k -p '' -- cmd`, with the password
//!     written to stdin and stdin then closed. `-k` makes sudo always read
//!     the password, so it can never reach the command's own stdin.
//!
//! The password lives in a `Zeroizing<String>` and is wiped on
//! [`SudoSession::clear`] or drop.
//!
//! [`SudoSession::stream`] reports output line by line, splitting at '\n'
//! and '\r' (rsync and tar redraw their progress with '\r'), and hands out a
//! [`CancelHandle`] that stops the run with SIGTERM: sudo relays the signal
//! to the command, and the engine's TERM trap stops its child and unmounts.

use futures::stream::Stream;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::mpsc;
use zeroize::Zeroizing;

use crate::core::error::{AppError, Result};

/// How privileged commands can be run right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Privilege {
    /// The GUI itself runs as root.
    Root,
    /// `sudo -n` works (NOPASSWD or cached credentials).
    Passwordless,
    /// A password was entered and accepted by sudo.
    Password,
    /// Nothing yet: the user has to authenticate.
    None,
}

impl Privilege {
    pub fn can_run(self) -> bool {
        !matches!(self, Privilege::None)
    }

    pub fn label(self) -> &'static str {
        match self {
            Privilege::Root => "● ROOT",
            Privilege::Passwordless => "● SUDO",
            Privilege::Password => "● SUDO (password)",
            Privilege::None => "○ USER",
        }
    }
}

/// Holds the sudo password for the session, if one was entered.
#[derive(Clone, Default)]
pub struct SudoSession {
    password: Arc<Mutex<Option<Zeroizing<String>>>>,
}

impl std::fmt::Debug for SudoSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SudoSession")
            .field("has_password", &self.has_password())
            .finish()
    }
}

/// Stops a running command (SIGTERM to the process the runner started).
#[derive(Debug, Clone)]
pub struct CancelHandle {
    pid: u32,
}

impl CancelHandle {
    pub fn cancel(&self) {
        use nix::sys::signal::{kill, Signal};
        use nix::unistd::Pid;
        if let Ok(pid) = i32::try_from(self.pid) {
            match kill(Pid::from_raw(pid), Signal::SIGTERM) {
                Ok(()) => log::info!("cancel: sent SIGTERM to {}", pid),
                Err(e) => log::warn!("cancel: SIGTERM to {} failed: {}", pid, e),
            }
        }
    }
}

/// One event from a streamed run.
#[derive(Debug, Clone)]
pub enum RunEvent {
    Started(CancelHandle),
    /// A line of output (stdout or stderr).
    Line(String),
    /// The command ended with this exit code (128 + signal when killed).
    Exit(i32),
    /// The command could not be started, or sudo refused it.
    Failed(String),
}

/// Output of a captured run.
#[derive(Debug, Clone)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

const AUTH_REJECTED: &str = "incorrect password attempt";

impl SudoSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_password(&self) -> bool {
        self.password.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    /// Forget the stored password (zeroized).
    pub fn clear(&self) {
        if let Ok(mut g) = self.password.lock() {
            *g = None;
        }
    }

    fn password(&self) -> Option<Zeroizing<String>> {
        self.password.lock().ok().and_then(|g| g.clone())
    }

    /// Work out how privileged commands can be run now.
    pub async fn privilege(&self) -> Privilege {
        if nix::unistd::geteuid().is_root() {
            return Privilege::Root;
        }
        if sudo_noninteractive_works().await {
            return Privilege::Passwordless;
        }
        if self.has_password() {
            Privilege::Password
        } else {
            Privilege::None
        }
    }

    /// Check `pw` with sudo (`sudo -S -k -v`) and keep it when accepted.
    pub async fn authenticate(&self, pw: Zeroizing<String>) -> Result<()> {
        let mut cmd = Command::new("sudo");
        cmd.args(["-S", "-k", "-v", "-p", ""])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(pw.as_bytes()).await?;
            stdin.write_all(b"\n").await?;
        }
        let out = child.wait_with_output().await?;
        if out.status.success() {
            if let Ok(mut g) = self.password.lock() {
                *g = Some(pw);
            }
            Ok(())
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            if err.contains("not in the sudoers") || err.contains("may not run sudo") {
                Err(AppError::Other(format!("sudo refused: {}", err.trim())))
            } else {
                Err(AppError::SudoAuthFailed)
            }
        }
    }

    /// Build the process for `argv` and the password to feed it, if any.
    async fn build(&self, argv: &[String]) -> Result<(Command, Option<Zeroizing<String>>)> {
        let (prog, rest) = argv
            .split_first()
            .ok_or_else(|| AppError::Other("empty command".into()))?;
        match self.privilege().await {
            Privilege::Root => {
                let mut c = Command::new(prog);
                c.args(rest);
                Ok((c, None))
            }
            Privilege::Passwordless => {
                let mut c = Command::new("sudo");
                c.arg("-n").arg("--").args(argv);
                Ok((c, None))
            }
            Privilege::Password => {
                let pw = self.password().ok_or(AppError::SudoAuthRequired)?;
                let mut c = Command::new("sudo");
                c.args(["-S", "-k", "-p", "", "--"]).args(argv);
                Ok((c, Some(pw)))
            }
            Privilege::None => Err(AppError::SudoAuthRequired),
        }
    }

    async fn spawn(&self, argv: &[String]) -> Result<tokio::process::Child> {
        let (mut cmd, pw) = self.build(argv).await?;
        cmd.stdin(if pw.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| AppError::Other(format!("cannot start {}: {}", argv.join(" "), e)))?;
        if let Some(pw) = pw {
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(pw.as_bytes()).await?;
                stdin.write_all(b"\n").await?;
            }
        }
        Ok(child)
    }

    /// Run `argv` with privileges and collect its output.
    pub async fn capture(&self, argv: &[String]) -> Result<Output> {
        let child = self.spawn(argv).await?;
        let out = child.wait_with_output().await?;
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if stderr.contains(AUTH_REJECTED) {
            self.clear();
            return Err(AppError::SudoAuthFailed);
        }
        Ok(Output {
            code: exit_code(out.status),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr,
        })
    }

    /// Run `argv` with privileges, reporting output as it arrives.
    pub fn stream(&self, argv: Vec<String>) -> impl Stream<Item = RunEvent> + Send + 'static {
        let sudo = self.clone();
        async_stream::stream! {
            let mut child = match sudo.spawn(&argv).await {
                Ok(c) => c,
                Err(e) => {
                    yield RunEvent::Failed(e.to_string());
                    return;
                }
            };
            if let Some(pid) = child.id() {
                yield RunEvent::Started(CancelHandle { pid });
            }
            let (tx, mut rx) = mpsc::unbounded_channel::<(String, bool)>();
            if let Some(out) = child.stdout.take() {
                tokio::spawn(read_lines(out, false, tx.clone()));
            }
            if let Some(err) = child.stderr.take() {
                tokio::spawn(read_lines(err, true, tx.clone()));
            }
            drop(tx);
            let mut rejected = false;
            while let Some((line, is_err)) = rx.recv().await {
                if is_err && line.contains(AUTH_REJECTED) {
                    rejected = true;
                }
                yield RunEvent::Line(line);
            }
            match child.wait().await {
                Ok(_) if rejected => {
                    sudo.clear();
                    yield RunEvent::Failed(AppError::SudoAuthFailed.to_string());
                }
                Ok(status) => yield RunEvent::Exit(exit_code(status)),
                Err(e) => yield RunEvent::Failed(e.to_string()),
            }
        }
    }
}

async fn sudo_noninteractive_works() -> bool {
    Command::new("sudo")
        .args(["-n", "true"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .map(|s| s.success())
        .unwrap_or(false)
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

/// Read `src` to the end, sending each line (split at '\n' or '\r').
async fn read_lines<R: AsyncRead + Unpin>(
    mut src: R,
    is_err: bool,
    tx: mpsc::UnboundedSender<(String, bool)>,
) {
    let mut splitter = LineSplitter::default();
    let mut buf = [0u8; 8192];
    loop {
        match src.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                for line in splitter.push(&buf[..n]) {
                    if tx.send((line, is_err)).is_err() {
                        return;
                    }
                }
            }
        }
    }
    if let Some(line) = splitter.finish() {
        let _ = tx.send((line, is_err));
    }
}

/// Splits a byte stream into lines at '\n' and '\r', dropping empty lines
/// and ANSI escape sequences.
#[derive(Default)]
pub struct LineSplitter {
    pending: Vec<u8>,
}

impl LineSplitter {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        for &b in bytes {
            if b == b'\n' || b == b'\r' {
                if let Some(l) = self.take() {
                    out.push(l);
                }
            } else {
                self.pending.push(b);
            }
        }
        out
    }

    pub fn finish(&mut self) -> Option<String> {
        self.take()
    }

    fn take(&mut self) -> Option<String> {
        if self.pending.is_empty() {
            return None;
        }
        let raw = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        let clean = strip_ansi(&raw);
        let trimmed = clean.trim_end();
        if trimmed.trim().is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}

/// Remove ANSI CSI escape sequences (colors) from a line.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitter_handles_cr_lf_and_partial_chunks() {
        let mut s = LineSplitter::default();
        let mut lines = s.push(b"one\r\ntw");
        lines.extend(s.push(b"o\r  1%\r 50%\rthree"));
        lines.extend(s.finish());
        assert_eq!(lines, vec!["one", "two", "  1%", " 50%", "three"]);
    }

    #[test]
    fn splitter_drops_blank_lines() {
        let mut s = LineSplitter::default();
        assert_eq!(s.push(b"\n\n   \r\nx\n"), vec!["x"]);
        assert_eq!(s.finish(), None);
    }

    #[test]
    fn ansi_colors_are_removed() {
        assert_eq!(strip_ansi("\u{1b}[0;32m[+]\u{1b}[0m done"), "[+] done");
        assert_eq!(strip_ansi("plain"), "plain");
    }

    #[test]
    fn exit_code_maps_signals() {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(exit_code(std::process::ExitStatus::from_raw(0)), 0);
        assert_eq!(exit_code(std::process::ExitStatus::from_raw(1 << 8)), 1);
        assert_eq!(exit_code(std::process::ExitStatus::from_raw(15)), 143);
    }

    #[tokio::test]
    async fn read_lines_reports_every_line() {
        let data: &[u8] = b"a\nb\r\nc";
        let (tx, mut rx) = mpsc::unbounded_channel();
        read_lines(data, true, tx).await;
        let mut got = Vec::new();
        while let Some((l, e)) = rx.recv().await {
            assert!(e);
            got.push(l);
        }
        assert_eq!(got, vec!["a", "b", "c"]);
    }
}
