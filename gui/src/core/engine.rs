//! Bridge to the blkstage.sh engine.
//!
//! All drive changes run through the engine as root: it validates the
//! target (refuses OS disks, open LUKS/LVM holders), mounts, works and
//! unmounts again, and stops cleanly on SIGTERM. The GUI runs it with
//! `ASSUME_YES=1` (the GUI asks for confirmation itself), `DS_PROGRESS=1`
//! (machine-readable "@@progress N T label" lines) and `NO_COLOR=1`.

use futures::stream::{Stream, StreamExt};

use crate::core::error::{AppError, Result};
use crate::core::script::script_path;
use crate::core::sudo::{CancelHandle, Output, RunEvent, SudoSession};

/// One engine invocation: `blkstage.sh <command> <device> [arg]`.
#[derive(Debug, Clone)]
pub struct Job {
    pub command: &'static str,
    pub device: String,
    pub arg: Option<String>,
    pub env: Vec<(String, String)>,
}

impl Job {
    pub fn new(command: &'static str, device: &str) -> Self {
        Self {
            command,
            device: device.to_string(),
            arg: None,
            env: Vec::new(),
        }
    }

    pub fn arg(mut self, a: impl Into<String>) -> Self {
        self.arg = Some(a.into());
        self
    }

    pub fn env(mut self, k: &str, v: impl Into<String>) -> Self {
        self.env.push((k.to_string(), v.into()));
        self
    }

    /// The full argv, starting with `env` so sudo passes the variables on.
    pub fn argv(&self, script: &str) -> Vec<String> {
        let mut v = vec![
            "env".to_string(),
            "ASSUME_YES=1".into(),
            "DS_PROGRESS=1".into(),
            "NO_COLOR=1".into(),
        ];
        v.extend(self.env.iter().map(|(k, val)| format!("{}={}", k, val)));
        v.push("bash".into());
        v.push(script.to_string());
        v.push(self.command.into());
        v.push(self.device.clone());
        if let Some(a) = &self.arg {
            v.push(a.clone());
        }
        v
    }
}

/// What a running engine job reports to a page.
#[derive(Debug, Clone)]
pub enum EngineEvent {
    Started(CancelHandle),
    /// A log line for the log panel.
    Log(String),
    /// Overall progress 0.0–1.0 and what is happening.
    Progress(f32, String),
    /// Finished: Ok, or the reason it failed ("Cancelled" when stopped).
    Done(std::result::Result<(), String>),
}

/// Text of the error a cancelled job finishes with.
pub const CANCELLED: &str = "Cancelled";

/// Run a job, streaming its progress and log lines.
pub fn run(sudo: &SudoSession, job: Job) -> impl Stream<Item = EngineEvent> + Send + 'static {
    let argv = match script_path() {
        Ok(script) => Ok(job.argv(&script)),
        Err(e) => Err(e.to_string()),
    };
    let sudo = sudo.clone();
    async_stream::stream! {
        let argv = match argv {
            Ok(a) => a,
            Err(e) => {
                yield EngineEvent::Done(Err(e));
                return;
            }
        };
        let mut last_error: Option<String> = None;
        let mut events = Box::pin(sudo.stream(argv));
        while let Some(ev) = events.next().await {
            match ev {
                RunEvent::Started(h) => yield EngineEvent::Started(h),
                RunEvent::Line(line) => {
                    if let Some((frac, label)) = parse_progress(&line) {
                        yield EngineEvent::Progress(frac, label);
                        continue;
                    }
                    if let Some(pct) = parse_copy_percent(&line) {
                        yield EngineEvent::Progress(pct, format!("Copying… {:.0}%", pct * 100.0));
                        continue;
                    }
                    if is_dot_line(&line) {
                        continue;
                    }
                    if let Some(rest) = line.strip_prefix("[-]") {
                        last_error = Some(rest.trim().to_string());
                    }
                    yield EngineEvent::Log(line);
                }
                RunEvent::Exit(0) => yield EngineEvent::Done(Ok(())),
                RunEvent::Exit(130) | RunEvent::Exit(143) => {
                    yield EngineEvent::Done(Err(CANCELLED.into()))
                }
                RunEvent::Exit(code) => {
                    let msg = last_error
                        .clone()
                        .unwrap_or_else(|| format!("engine exited with status {}", code));
                    yield EngineEvent::Done(Err(msg));
                }
                RunEvent::Failed(e) => yield EngineEvent::Done(Err(e)),
            }
        }
    }
}

/// Run a job to the end and return its output, whatever the exit status.
pub async fn capture_output(sudo: &SudoSession, job: Job) -> Result<Output> {
    let script = script_path()?;
    sudo.capture(&job.argv(&script)).await
}

/// Run a job to the end and return its output. A nonzero exit is an error
/// carrying the engine's last "[-]" message.
pub async fn capture(sudo: &SudoSession, job: Job) -> Result<Output> {
    let out = capture_output(sudo, job).await?;
    if out.code != 0 {
        let msg = out
            .stderr
            .lines()
            .chain(out.stdout.lines())
            .filter_map(|l| {
                crate::core::sudo::strip_ansi(l)
                    .strip_prefix("[-]")
                    .map(|s| s.trim().to_string())
            })
            .next_back()
            .unwrap_or_else(|| format!("exit status {}", out.code));
        return Err(AppError::Engine(msg));
    }
    Ok(out)
}

/// "@@progress 3 7 Formatting" -> (3/7, "Formatting").
pub fn parse_progress(line: &str) -> Option<(f32, String)> {
    let rest = line.trim().strip_prefix("@@progress ")?;
    let mut it = rest.splitn(3, ' ');
    let n: f32 = it.next()?.parse().ok()?;
    let t: f32 = it.next()?.parse().ok()?;
    if t <= 0.0 || n < 0.0 || n > t {
        return None;
    }
    Some((n / t, it.next().unwrap_or("").to_string()))
}

/// rsync --info=progress2 line ("  1.12G  71%  1.12GB/s  0:00:00 ...") ->
/// 0.71.
pub fn parse_copy_percent(line: &str) -> Option<f32> {
    if !line.contains("/s") {
        return None;
    }
    line.split_whitespace().find_map(|tok| {
        let n: f32 = tok.strip_suffix('%')?.parse().ok()?;
        (0.0..=100.0).contains(&n).then_some(n / 100.0)
    })
}

/// tar's checkpoint dots ("....") carry no text worth logging.
fn is_dot_line(line: &str) -> bool {
    let t = line.trim();
    !t.is_empty() && t.chars().all(|c| c == '.')
}

/// Installed loaders, from `blkstage.sh status`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DriveStatus {
    pub uefi: String,
    pub bios: String,
    /// The DriveStage GRUB exists at /EFI/drivestage (chainload target).
    pub chain: bool,
    /// boot/grub/grub.cfg exists: this is a DriveStage drive.
    pub grub_cfg: bool,
}

pub fn parse_status(out: &str) -> DriveStatus {
    let mut s = DriveStatus::default();
    for line in out.lines() {
        match line.trim().split_once('=') {
            Some(("uefi", v)) => s.uefi = v.to_string(),
            Some(("bios", v)) => s.bios = v.to_string(),
            Some(("chain", v)) => s.chain = v == "yes",
            Some(("grub_cfg", v)) => s.grub_cfg = v == "yes",
            _ => {}
        }
    }
    s
}

pub async fn status(sudo: &SudoSession, device: &str) -> Result<DriveStatus> {
    let out = capture(sudo, Job::new("status", device)).await?;
    Ok(parse_status(&out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argv_passes_env_through_env() {
        let j = Job::new("setup", "/dev/sdx")
            .env("GRUB_BIOS", "0")
            .arg("/tmp/a b.iso");
        let v = j.argv("/usr/lib/drivestage/blkstage.sh");
        assert_eq!(v[0], "env");
        assert!(v.contains(&"ASSUME_YES=1".to_string()));
        assert!(v.contains(&"DS_PROGRESS=1".to_string()));
        assert!(v.contains(&"GRUB_BIOS=0".to_string()));
        let tail: Vec<&str> = v[v.len() - 5..].iter().map(String::as_str).collect();
        assert_eq!(
            tail,
            [
                "bash",
                "/usr/lib/drivestage/blkstage.sh",
                "setup",
                "/dev/sdx",
                "/tmp/a b.iso"
            ]
        );
    }

    #[test]
    fn progress_lines_parse() {
        assert_eq!(
            parse_progress("@@progress 3 7 Formatting"),
            Some((3.0 / 7.0, "Formatting".into()))
        );
        assert_eq!(
            parse_progress("@@progress 7 7 Done"),
            Some((1.0, "Done".into()))
        );
        assert_eq!(parse_progress("@@progress 8 7 x"), None);
        assert_eq!(parse_progress("@@progress a 7 x"), None);
        assert_eq!(parse_progress("[*] Formatting"), None);
    }

    #[test]
    fn rsync_progress2_lines_parse() {
        let p = parse_copy_percent("          1.12GB  71%   1.12GB/s    0:00:00").unwrap();
        assert!((p - 0.71).abs() < 1e-6);
        assert_eq!(
            parse_copy_percent("  644MB 100%  1.06GB/s  0:00:00 (xfr#1, to-chk=0/1)"),
            Some(1.0)
        );
        assert_eq!(parse_copy_percent("[*] 50% of the way"), None);
        assert_eq!(parse_copy_percent("sending incremental file list"), None);
    }

    #[test]
    fn dot_lines_are_skipped() {
        assert!(is_dot_line("......"));
        assert!(!is_dot_line("[*] Extracting"));
        assert!(!is_dot_line(""));
    }

    #[test]
    fn status_output_parses() {
        let s =
            parse_status("uefi=systemd-boot\nbios=grub\nchain=yes\ngrub_cfg=yes\n[*] Unmounting\n");
        assert_eq!(
            s,
            DriveStatus {
                uefi: "systemd-boot".into(),
                bios: "grub".into(),
                chain: true,
                grub_cfg: true
            }
        );
        assert_eq!(parse_status(""), DriveStatus::default());
    }
}

/// End-to-end run of the GUI's runner and the engine on a scratch loop
/// device, through sudo. Never point it at a real disk: setup wipes it.
///
///   sudo losetup -fP --show /path/to/scratch.img      # e.g. /dev/loop7
///   DS_TEST_DEVICE=/dev/loop7 DS_TEST_DIR=/path/to/scratch-dir \
///   DRIVESTAGE_SH=$PWD/assets/blkstage.sh cargo test -- --ignored live_engine
#[cfg(test)]
mod live {
    use super::*;
    use crate::core::payload::{list_payloads, PayloadKind};

    async fn run_all(sudo: &SudoSession, job: Job) -> Vec<EngineEvent> {
        run(sudo, job).collect().await
    }

    fn done(evs: &[EngineEvent]) -> std::result::Result<(), String> {
        match evs.last() {
            Some(EngineEvent::Done(r)) => r.clone(),
            other => panic!("no Done event: {:?}", other),
        }
    }

    #[tokio::test]
    #[ignore]
    async fn live_engine_flow() {
        let dev = std::env::var("DS_TEST_DEVICE").expect("DS_TEST_DEVICE=/dev/loopN");
        assert!(
            dev.starts_with("/dev/loop"),
            "only loop devices are allowed here"
        );
        let dir = std::path::PathBuf::from(std::env::var("DS_TEST_DIR").expect("DS_TEST_DIR"));
        let sudo = SudoSession::new();
        assert!(sudo.privilege().await.can_run(), "needs sudo -n or root");

        // setup: ordered progress up to 1.0
        let evs = run_all(&sudo, Job::new("setup", &dev)).await;
        assert_eq!(done(&evs), Ok(()), "{:?}", evs);
        let prog: Vec<f32> = evs
            .iter()
            .filter_map(|e| {
                if let EngineEvent::Progress(f, _) = e {
                    Some(*f)
                } else {
                    None
                }
            })
            .collect();
        assert!(
            prog.len() >= 7 && prog.windows(2).all(|w| w[0] <= w[1]) && prog.last() == Some(&1.0),
            "{:?}",
            prog
        );
        assert!(evs.iter().any(|e| matches!(e, EngineEvent::Started(_))));

        // deploy a small ISO-named file: copy progress reaches 100%
        let small = dir.join("small test.iso");
        std::fs::write(&small, vec![7u8; 4 << 20]).unwrap();
        let evs = run_all(&sudo, Job::new("deploy", &dev).arg(small.to_string_lossy())).await;
        assert_eq!(done(&evs), Ok(()), "{:?}", evs);
        assert!(evs
            .iter()
            .any(|e| matches!(e, EngineEvent::Progress(f, _) if *f >= 1.0)));

        // cancel a large copy: Done(Cancelled), nothing partial left
        let big = dir.join("big.iso");
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&big).unwrap();
            let chunk = vec![0x5au8; 1 << 20];
            for _ in 0..1200 {
                f.write_all(&chunk).unwrap();
            }
        }
        let mut stream = Box::pin(run(
            &sudo,
            Job::new("deploy", &dev).arg(big.to_string_lossy()),
        ));
        let mut handle = None;
        let mut result = None;
        while let Some(ev) = stream.next().await {
            match ev {
                EngineEvent::Started(h) => handle = Some(h),
                EngineEvent::Log(l) if l.contains("Copying big.iso") => {
                    if let Some(h) = handle.take() {
                        h.cancel();
                    }
                }
                EngineEvent::Done(r) => result = Some(r),
                _ => {}
            }
        }
        assert_eq!(result, Some(Err(CANCELLED.to_string())));

        let list = list_payloads(&sudo, &dev).await.unwrap();
        let names: Vec<&str> = list.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["small test.iso"], "{:?}", list);
        assert_eq!(list[0].kind, PayloadKind::Iso);
        assert_eq!(list[0].size_bytes, 4 << 20);

        // UEFI menu switch and status
        let st = status(&sudo, &dev).await.unwrap();
        assert!(
            st.grub_cfg && st.uefi == "grub" && st.bios == "grub",
            "{:?}",
            st
        );
        if which::which("bootctl").is_ok() {
            let evs = run_all(&sudo, Job::new("bootloader", &dev).arg("systemd-boot")).await;
            assert_eq!(done(&evs), Ok(()), "{:?}", evs);
            let st = status(&sudo, &dev).await.unwrap();
            assert!(
                st.uefi == "systemd-boot" && st.chain && st.bios == "grub",
                "{:?}",
                st
            );
            let evs = run_all(&sudo, Job::new("bootloader", &dev).arg("grub")).await;
            assert_eq!(done(&evs), Ok(()), "{:?}", evs);
            assert_eq!(status(&sudo, &dev).await.unwrap().uefi, "grub");
        }

        // custom.cfg: errors refused, valid text stored verbatim
        let bad = dir.join("bad.cfg");
        std::fs::write(&bad, "menuentry \"x\" {\n").unwrap();
        let out = capture_output(
            &sudo,
            Job::new("write-custom", &dev).arg(bad.to_string_lossy()),
        )
        .await
        .unwrap();
        assert_ne!(out.code, 0);
        let good_text = "# t\n\nmenuentry \"x\" {\n    echo hi\n}\n";
        let good = dir.join("good.cfg");
        std::fs::write(&good, good_text).unwrap();
        capture(
            &sudo,
            Job::new("write-custom", &dev).arg(good.to_string_lossy()),
        )
        .await
        .unwrap();
        let back = capture(&sudo, Job::new("read-custom", &dev)).await.unwrap();
        assert_eq!(back.stdout, good_text);

        // remove; traversal refused
        let err = capture(&sudo, Job::new("remove", &dev).arg("/payloads/../boot")).await;
        assert!(err.is_err());
        capture(
            &sudo,
            Job::new("remove", &dev).arg("/payloads/isos/small test.iso"),
        )
        .await
        .unwrap();
        assert!(list_payloads(&sudo, &dev).await.unwrap().is_empty());

        for f in [&small, &big, &bad, &good] {
            let _ = std::fs::remove_file(f);
        }
    }
}
