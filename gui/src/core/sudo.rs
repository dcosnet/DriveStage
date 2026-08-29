//! sudo wrapper for running privileged commands with live stdout streaming.
//!
//! Strategy: spawn `sudo -S -p '' -- <cmd>` and feed the password via stdin.
//! First attempts `sudo -n` (non-interactive) to use cached credentials.
//! Uses password-based auth when cached creds are unavailable.
//!
//! Security: the password is stored in a `Zeroizing<String>` and zeroized
//! from heap memory on clear() or drop.

use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex;
use zeroize::Zeroize;

use crate::core::error::{AppError, Result};

/// Holds the cached sudo password for the duration of the session.
/// The password is stored in a `Zeroizing<String>` and zeroized on drop.
#[derive(Clone, Default)]
pub struct SudoSession {
    password: Arc<Mutex<Option<zeroize::Zeroizing<String>>>>,
    has_password: Arc<std::sync::atomic::AtomicBool>,
}

impl SudoSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn set_password(&self, pw: String) {
        *self.password.lock().await = Some(zeroize::Zeroizing::new(pw));
        self.has_password
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub async fn clear(&self) {
        let mut guard = self.password.lock().await;
        if let Some(mut pw) = guard.take() {
            pw.zeroize();
        }
        self.has_password
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// Non-async check (best-effort) for use in the view layer.
    pub fn has_password_sync(&self) -> bool {
        self.has_password.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Run a privileged command, streaming stdout line-by-line to a callback.
    /// Returns the exit code.
    pub async fn run_streaming<F>(&self, argv: &[&str], on_line: F) -> Result<i32>
    where
        F: Fn(String) + Send + Sync + 'static,
    {
        let on_line = Arc::new(on_line);

        // First try non-interactive sudo (cached creds)
        match self.try_run_nointeractive(argv, on_line.clone()).await {
            Ok(code) => return Ok(code),
            Err(AppError::SudoAuthRequired) => {}
            Err(e) => return Err(e),
        }

        // Need password — read it from cache.
        let pw_guard = self.password.lock().await;
        let pw = pw_guard
            .as_ref()
            .ok_or(AppError::SudoAuthRequired)?
            .as_str()
            .to_owned();
        drop(pw_guard);

        self.run_with_password(argv, &pw, on_line).await
    }

    /// Try `sudo -n` first — non-interactive. Works if creds are cached.
    async fn try_run_nointeractive(
        &self,
        argv: &[&str],
        on_line: Arc<impl Fn(String) + Send + Sync + 'static>,
    ) -> Result<i32> {
        let mut cmd = Command::new("sudo");
        cmd.arg("-n");
        cmd.arg("--");
        cmd.args(argv);
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd.stdin(Stdio::null());

        let mut child = cmd.spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AppError::Other("stdout pipe failed".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| AppError::Other("stderr pipe failed".into()))?;

        let out_on = on_line.clone();
        let err_on = on_line;
        let mut out_reader = BufReader::new(stdout).lines();
        let mut err_reader = BufReader::new(stderr).lines();

        let mut saw_password_required = false;

        loop {
            tokio::select! {
                line = out_reader.next_line() => {
                    match line? {
                        Some(l) => out_on(l),
                        None => break,
                    }
                }
                line = err_reader.next_line() => {
                    if let Some(l) = line? {
                        if l.contains("a password is required") {
                            saw_password_required = true;
                        }
                        err_on(l);
                    }
                }
            }
        }

        let status = child.wait().await?;
        let code = status.code().unwrap_or(-1);

        if saw_password_required || (code == 1 && !self.has_password_sync()) {
            Err(AppError::SudoAuthRequired)
        } else {
            Ok(code)
        }
    }

    /// Run with a password supplied via stdin.
    async fn run_with_password(
        &self,
        argv: &[&str],
        password: &str,
        on_line: Arc<impl Fn(String) + Send + Sync + 'static>,
    ) -> Result<i32> {
        let mut cmd = Command::new("sudo");
        cmd.arg("-S");
        cmd.arg("-p");
        cmd.arg("");
        cmd.arg("--");
        cmd.args(argv);
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd.stdin(Stdio::piped());

        let mut child = cmd.spawn()?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| AppError::Other("stdin pipe failed".into()))?;
        stdin.write_all(password.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        drop(stdin);

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AppError::Other("stdout pipe failed".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| AppError::Other("stderr pipe failed".into()))?;

        let out_on = on_line.clone();
        let err_on = on_line;
        let mut out_reader = BufReader::new(stdout).lines();
        let mut err_reader = BufReader::new(stderr).lines();

        let mut auth_failed = false;

        loop {
            tokio::select! {
                line = out_reader.next_line() => {
                    match line? {
                        Some(l) => out_on(l),
                        None => break,
                    }
                }
                line = err_reader.next_line() => {
                    if let Some(l) = line? {
                        if l.contains("incorrect password") || l.contains("Sorry, try again") {
                            auth_failed = true;
                        }
                        err_on(l);
                    }
                }
            }
        }

        let status = child.wait().await?;
        let code = status.code().unwrap_or(-1);

        if auth_failed {
            self.clear().await;
            return Err(AppError::SudoAuthFailed);
        }

        Ok(code)
    }

    /// One-shot run: collect all stdout into a String.
    /// Properly propagates the exit code (GUI-4 fix).
    pub async fn run_capture(&self, argv: &[&str]) -> Result<String> {
        let output_buf: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let buf = output_buf.clone();
        let code = self
            .run_streaming(argv, move |line: String| {
                if let Ok(mut g) = buf.try_lock() {
                    g.push_str(&line);
                    g.push('\n');
                }
            })
            .await?;

        let out = output_buf.lock().await.clone();

        if code != 0 {
            return Err(AppError::CommandFailed {
                cmd: argv.join(" "),
                code,
                output: out,
            });
        }
        Ok(out)
    }

    /// Quick check: are we already root?
    pub fn is_root() -> bool {
        // Use nix crate instead of raw FFI (GUI-8 / CERT compliance)
        nix::unistd::getuid().is_root()
    }
}
