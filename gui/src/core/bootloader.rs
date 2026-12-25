//! Bootloader installation dispatcher.
//!
//! Supports four bootloaders per the v1 spec:
//!   - GRUB2         (BIOS + UEFI dual-target, matches the bash script)
//!   - systemd-boot  (UEFI only, simpler config, UKI-friendly)
//!   - Limine        (modern, BIOS+UEFI, custom binary protocol)
//!   - rEFInd        (UEFI only, GUI-ish, great for Macs and multi-OS)
//!
//! For each, we either shell out to the appropriate installer binary
//! (grub-install, bootctl, limine deploy, refind-install) or fall back to
//! a helper snippet in the bundled bash script.

use serde::{Deserialize, Serialize};

use crate::core::error::{AppError, Result};
use crate::core::sudo::SudoSession;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Bootloader {
    #[default]
    Grub2,
    SystemdBoot,
    Limine,
    Refind,
}

impl Bootloader {
    pub fn all() -> &'static [Bootloader] {
        &[
            Bootloader::Grub2,
            Bootloader::SystemdBoot,
            Bootloader::Limine,
            Bootloader::Refind,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Bootloader::Grub2 => "GRUB2 (BIOS + UEFI)",
            Bootloader::SystemdBoot => "systemd-boot (UEFI only, experimental)",
            Bootloader::Limine => "Limine (BIOS + UEFI, experimental)",
            Bootloader::Refind => "rEFInd (UEFI only, experimental)",
        }
    }

    /// Only GRUB2 can loop-mount ISO files, so only GRUB2 boots the
    /// payloads DriveStage deploys. The others install, but the entries
    /// generated for them point at kernels inside ISOs that they cannot
    /// open (and systemd-boot cannot read the ext4 payload partition).
    pub fn is_experimental(self) -> bool {
        !matches!(self, Bootloader::Grub2)
    }

    pub fn short_name(self) -> &'static str {
        match self {
            Bootloader::Grub2 => "grub2",
            Bootloader::SystemdBoot => "systemd-boot",
            Bootloader::Limine => "limine",
            Bootloader::Refind => "rEFInd",
        }
    }
}

impl std::fmt::Display for Bootloader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

impl Bootloader {
    pub fn supports_bios(self) -> bool {
        matches!(self, Bootloader::Grub2 | Bootloader::Limine)
    }

    pub fn supports_uefi(self) -> bool {
        matches!(
            self,
            Bootloader::Grub2 | Bootloader::SystemdBoot | Bootloader::Limine | Bootloader::Refind
        )
    }

    pub fn description(self) -> &'static str {
        match self {
            Bootloader::Grub2 => "Recommended. The only loader here that boots ISO files directly (loopback); auto-scans payloads at boot.",
            Bootloader::SystemdBoot => "EXPERIMENTAL: cannot open ISO files or the ext4 payload partition, so deployed ISOs will not boot.",
            Bootloader::Limine => "EXPERIMENTAL: cannot loop-mount ISO files; generated entries do not boot deployed ISOs.",
            Bootloader::Refind => "EXPERIMENTAL: cannot loop-mount ISO files; generated entries do not boot deployed ISOs.",
        }
    }

    /// Required external binaries for this bootloader.
    pub fn required_binaries(self) -> &'static [&'static str] {
        match self {
            Bootloader::Grub2 => &["grub-install", "grub-mkimage"],
            Bootloader::SystemdBoot => &["bootctl"],
            Bootloader::Limine => &["limine"],
            Bootloader::Refind => &["refind-install"],
        }
    }
}

/// Configuration for a bootloader install operation.
#[derive(Debug, Clone)]
pub struct InstallRequest {
    pub bootloader: Bootloader,
    pub target_disk: String,   // /dev/sdX
    pub esp_mount: String,     // /mnt/.../boot/efi
    pub boot_mount: String,    // /mnt/.../boot
    pub payload_mount: String, // /mnt/...
    pub install_bios: bool,
    pub install_uefi: bool,
}

/// Result of an install operation.
#[derive(Debug, Clone)]
pub struct InstallResult {
    pub bootloader: Bootloader,
    pub exit_code: i32,
    pub log: String,
}

/// Check whether all required binaries for `bl` are on PATH.
pub fn check_available(bl: Bootloader) -> bool {
    bl.required_binaries()
        .iter()
        .all(|b| which::which(b).is_ok())
}

/// Dispatch to the appropriate installer.
///
/// Step-down order (Unix philosophy — one job per branch, early return):
///   1. GRUB2          — dual-target install via two grub-install calls.
///   2. systemd-boot   — UEFI-only, bootctl install.
///   3. Limine         — BIOS+UEFI, limine deploy.
///   4. rEFInd         — UEFI-only, refind-install.
///   5. After a successful non-GRUB2 install, generate the bootloader-
///      specific config files (GRUB2 uses the bash engine's boot-time
///      auto-scan and needs no host-side config generation).
pub async fn install(
    sudo: &SudoSession,
    req: &InstallRequest,
    on_line: impl Fn(String) + Send + Sync + 'static,
) -> Result<InstallResult> {
    let log_buf: std::sync::Arc<tokio::sync::Mutex<String>> =
        std::sync::Arc::new(tokio::sync::Mutex::new(String::new()));
    let log_for_cb = log_buf.clone();
    let on_line_arc = std::sync::Arc::new(on_line);

    let on_line_wrapper = move |line: String| {
        if let Ok(mut g) = log_for_cb.try_lock() {
            g.push_str(&line);
            g.push('\n');
        }
        on_line_arc(line);
    };

    // Step 0: everything below writes to the drive's partitions; make sure
    // they are mounted where `req` says (the engine unmounts on exit).
    crate::core::payload::mount_drive(sudo, &req.target_disk).await?;

    // Step 1: GRUB2 dispatches to its dedicated dual-target helper.
    if req.bootloader == Bootloader::Grub2 {
        return install_grub2(sudo, req, &log_buf).await;
    }

    // Step 2-4: resolve the argv for the requested bootloader. Each arm
    // validates its preconditions and returns the argv vector, or fails
    // early with a typed error.
    let argv: Vec<&str> = resolve_install_argv(req)?;

    let code = sudo.run_streaming(&argv, on_line_wrapper).await?;
    let log = log_buf.lock().await.clone();

    // Step 5: generate non-GRUB2 config files. Failures here are non-fatal —
    // the bootloader binary is installed; configs can be re-generated from
    // the GUI after payloads are added.
    if code == 0 {
        if let Err(e) = generate_and_write_configs(sudo, req).await {
            log::warn!("Config generation failed (non-fatal): {}", e);
        }
    }

    Ok(InstallResult {
        bootloader: req.bootloader,
        exit_code: code,
        log,
    })
}

/// GRUB2 dual-target install: UEFI (x86_64-efi) and BIOS (i386-pc) via
/// two grub-install calls. Resolves `grub-install` vs `grub2-install`
/// naming (Debian vs Fedora) via `resolve_grub_binary`.
async fn install_grub2(
    sudo: &SudoSession,
    req: &InstallRequest,
    log_buf: &std::sync::Arc<tokio::sync::Mutex<String>>,
) -> Result<InstallResult> {
    let grub_bin = resolve_grub_binary();
    let mut code = 0;

    if req.install_uefi {
        let argv: Vec<&str> = vec![
            grub_bin.as_str(),
            "--target=x86_64-efi",
            "--efi-directory",
            req.esp_mount.as_str(),
            "--boot-directory",
            req.boot_mount.as_str(),
            "--removable",
            // never add a boot entry to the HOST's firmware NVRAM
            "--no-nvram",
            "--recheck",
        ];
        code = sudo.run_streaming(&argv, |_: String| {}).await?;
        if code != 0 {
            let log = log_buf.lock().await.clone();
            return Ok(InstallResult {
                bootloader: req.bootloader,
                exit_code: code,
                log,
            });
        }
    }

    if req.install_bios {
        let argv: Vec<&str> = vec![
            grub_bin.as_str(),
            "--target=i386-pc",
            "--boot-directory",
            req.boot_mount.as_str(),
            "--recheck",
            req.target_disk.as_str(),
        ];
        code = sudo.run_streaming(&argv, |_: String| {}).await?;
    }

    let log = log_buf.lock().await.clone();
    Ok(InstallResult {
        bootloader: req.bootloader,
        exit_code: code,
        log,
    })
}

/// Resolve the argv for a non-GRUB2 bootloader install. Each branch
/// validates preconditions and returns the ready-to-run argv, or fails
/// early with a typed `AppError::UnsupportedBootloader`.
fn resolve_install_argv<'a>(req: &'a InstallRequest) -> Result<Vec<&'a str>> {
    match req.bootloader {
        Bootloader::SystemdBoot if !req.install_uefi => Err(AppError::UnsupportedBootloader(
            "systemd-boot requires UEFI target".into(),
        )),
        Bootloader::SystemdBoot => Ok(vec![
            "bootctl",
            "install",
            "--esp-path",
            req.esp_mount.as_str(),
            "--boot-path",
            req.boot_mount.as_str(),
        ]),

        Bootloader::Limine => {
            // Step-down on (BIOS, UEFI) flags: both → no flag; one →
            // limit to that target; neither → error.
            let mut v: Vec<&'a str> = vec!["limine", "deploy", req.target_disk.as_str()];
            match (req.install_bios, req.install_uefi) {
                (true, true) => Ok(v),
                (true, false) => {
                    v.push("--bios-only");
                    Ok(v)
                }
                (false, true) => {
                    v.push("--uefi-only");
                    Ok(v)
                }
                (false, false) => Err(AppError::UnsupportedBootloader(
                    "Limine requires at least one of BIOS/UEFI".into(),
                )),
            }
        }

        Bootloader::Refind if !req.install_uefi => Err(AppError::UnsupportedBootloader(
            "rEFInd requires UEFI target".into(),
        )),
        Bootloader::Refind => Ok(vec![
            "refind-install",
            "--root",
            req.payload_mount.as_str(),
            "--alldrivers",
        ]),

        // GRUB2 is dispatched earlier in install(); reaching here is a bug.
        Bootloader::Grub2 => unreachable!("GRUB2 is handled by install_grub2"),
    }
}

/// Generate bootloader config files and write them to the payload partition.
/// Discovers current payloads and produces loader.conf / limine.conf / refind.conf.
async fn generate_and_write_configs(sudo: &SudoSession, req: &InstallRequest) -> Result<()> {
    use crate::core::config_gen::generate_configs;
    use crate::core::payload::list_payloads;

    // Read the payload partition UUID via blkid
    let p3 = derive_payload_partition(&req.target_disk);
    let uuid_argv = ["blkid", "-s", "UUID", "-o", "value", &p3];
    let uuid_output = sudo.run_capture(&uuid_argv).await?;
    let payload_uuid = uuid_output.trim().to_string();

    // Discover payloads
    let payloads = list_payloads(&req.payload_mount).await.unwrap_or_default();

    // Generate config files
    let configs = generate_configs(req.bootloader, &payloads, &payload_uuid);

    // Write each config file under <payload_mount>/boot/
    for cfg in &configs {
        let full_path = format!("{}/boot/{}", req.payload_mount, cfg.path);
        // Ensure parent directory exists
        if let Some(parent) = std::path::Path::new(&full_path).parent() {
            tokio::fs::create_dir_all(parent).await.ok();
        }
        // Write via sudo (the path is root-owned after setup)
        let tmp_path = format!("/tmp/ds_cfg_{}.conf", std::process::id());
        tokio::fs::write(&tmp_path, cfg.content.as_bytes()).await?;
        let cp_argv = ["cp", &tmp_path, &full_path];
        let _ = sudo.run_streaming(&cp_argv, |_: String| {}).await;
        let _ = tokio::fs::remove_file(&tmp_path).await;
    }

    Ok(())
}

/// Derive the payload partition device path from a whole-disk path.
/// /dev/sda -> /dev/sda3, /dev/nvme0n1 -> /dev/nvme0n1p3
fn derive_payload_partition(disk: &str) -> String {
    if disk.starts_with("/dev/nvme")
        || disk.starts_with("/dev/mmcblk")
        || disk.starts_with("/dev/loop")
    {
        format!("{}p3", disk)
    } else {
        format!("{}3", disk)
    }
}

/// Resolve the GRUB install binary name: `grub-install` on Debian/Ubuntu,
/// `grub2-install` on Fedora/RHEL.
fn resolve_grub_binary() -> String {
    if which::which("grub-install").is_ok() {
        "grub-install".into()
    } else if which::which("grub2-install").is_ok() {
        "grub2-install".into()
    } else {
        "grub-install".into() // let it fail with a clear error
    }
}

/// Render the bootloader-specific config file (grub.cfg, systemd-boot entries,
/// limine.conf, refind.conf) — basic stub, content is generated by the bash
/// script's auto-scan.
pub fn config_file_name(bl: Bootloader) -> &'static str {
    match bl {
        Bootloader::Grub2 => "grub/grub.cfg",
        Bootloader::SystemdBoot => "loader/loader.conf",
        Bootloader::Limine => "limine/limine.conf",
        Bootloader::Refind => "refind/refind.conf",
    }
}

/// Which subdirectory under /boot/ holds this bootloader's config.
pub fn config_subdir(bl: Bootloader) -> &'static str {
    match bl {
        Bootloader::Grub2 => "grub",
        Bootloader::SystemdBoot => "loader",
        Bootloader::Limine => "limine",
        Bootloader::Refind => "refind",
    }
}
