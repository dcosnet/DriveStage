//! Payload management — wraps the bash script's deploy/scan/list subcommands
//! and also parses the payloads/ directory for direct display.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tokio::fs;

use crate::core::error::{AppError, Result};
use crate::core::sudo::SudoSession;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PayloadKind {
    Iso,
    RootfsTarball,
    RootfsDir,
    Image,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Payload {
    pub kind: PayloadKind,
    pub name: String,
    pub path: String, // absolute path on host (e.g. /mnt/.../payloads/isos/x.iso)
    pub size_bytes: u64,
    pub relative_path: String, // path relative to payload partition (e.g. /payloads/isos/x.iso)
}

impl Payload {
    pub fn size_human(&self) -> String {
        bytesize::ByteSize::b(self.size_bytes).to_string_as(true)
    }
}

/// File-predicate signature used by the table-driven payload discovery.
/// Centralized as a type alias so the `file_specs` table stays readable.
pub type FilePredicate = fn(&str) -> bool;

/// List all payloads on a mounted payload partition.
///
/// Scans the four payload subdirectories in table-driven fashion. Each
/// (subdirectory, kind, predicate) tuple produces zero or more Payload
/// records, collected and sorted by kind-then-name at the end.
pub async fn list_payloads(payload_mount: &str) -> Result<Vec<Payload>> {
    let base = PathBuf::from(payload_mount);
    let mut out = Vec::new();

    // Table-driven payload discovery: (subdir, kind, file-predicate).
    // Adding a new payload category requires one row here.
    let file_specs: &[(&str, PayloadKind, FilePredicate)] = &[
        ("payloads/isos", PayloadKind::Iso, |n| n.ends_with(".iso")),
        (
            "payloads/rootfs_tarballs",
            PayloadKind::RootfsTarball,
            is_tarball_ext,
        ),
        ("payloads/images", PayloadKind::Image, |n| {
            n.ends_with(".img") || n.ends_with(".raw")
        }),
    ];

    for (subdir, kind, predicate) in file_specs {
        let dir = base.join(subdir);
        if !dir.exists() {
            continue;
        }
        collect_file_payloads(&dir, *kind, *predicate, subdir, &mut out).await?;
    }

    // Directories (rootfs/) — separate path because dir_size is async.
    let rootfs_dir = base.join("payloads/rootfs");
    if rootfs_dir.exists() {
        collect_dir_payloads(&rootfs_dir, &mut out).await?;
    }

    out.sort_by(|a, b| {
        kind_rank(&a.kind)
            .cmp(&kind_rank(&b.kind))
            .then_with(|| a.name.cmp(&b.name))
    });

    Ok(out)
}

/// Walk a subdirectory and collect file payloads matching `predicate`.
async fn collect_file_payloads(
    dir: &std::path::Path,
    kind: PayloadKind,
    predicate: fn(&str) -> bool,
    subdir: &str,
    out: &mut Vec<Payload>,
) -> Result<()> {
    let mut entries = fs::read_dir(dir).await?;
    while let Some(e) = entries.next_entry().await? {
        let meta = match e.metadata().await {
            Ok(m) if m.is_file() => m,
            _ => continue,
        };
        let name = e.file_name().to_string_lossy().into_owned();
        if !predicate(&name.to_lowercase()) {
            continue;
        }
        out.push(Payload {
            kind,
            name: name.clone(),
            path: e.path().to_string_lossy().into_owned(),
            size_bytes: meta.len(),
            relative_path: format!("/{}/{}", subdir, name),
        });
    }
    Ok(())
}

/// Walk the rootfs/ subdirectory and collect directory payloads.
async fn collect_dir_payloads(dir: &std::path::Path, out: &mut Vec<Payload>) -> Result<()> {
    let mut entries = fs::read_dir(dir).await?;
    while let Some(e) = entries.next_entry().await? {
        let meta = match e.metadata().await {
            Ok(m) if m.is_dir() => m,
            _ => continue,
        };
        let _ = meta; // metadata confirmed is_dir; size computed separately
        let name = e.file_name().to_string_lossy().into_owned();
        let size = dir_size(&e.path()).await;
        out.push(Payload {
            kind: PayloadKind::RootfsDir,
            name: name.clone(),
            path: e.path().to_string_lossy().into_owned(),
            size_bytes: size,
            relative_path: format!("/payloads/rootfs/{}", name),
        });
    }
    Ok(())
}

/// Predicate: filename has a tarball extension.
fn is_tarball_ext(lower: &str) -> bool {
    const TARBALL_EXTS: &[&str] = &[".tar", ".tar.gz", ".tgz", ".tar.xz", ".tar.zst", ".tar.bz2"];
    TARBALL_EXTS.iter().any(|ext| lower.ends_with(ext))
}

fn kind_rank(k: &PayloadKind) -> u8 {
    match k {
        PayloadKind::Iso => 0,
        PayloadKind::RootfsDir => 1,
        PayloadKind::RootfsTarball => 2,
        PayloadKind::Image => 3,
        PayloadKind::Unknown => 4,
    }
}

async fn dir_size(path: &std::path::Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if let Ok(mut entries) = fs::read_dir(&dir).await {
            while let Ok(Some(e)) = entries.next_entry().await {
                let meta = match e.metadata().await {
                    Ok(m) => m,
                    Err(_) => continue,
                };
                if meta.is_dir() {
                    stack.push(e.path());
                } else {
                    total += meta.len();
                }
            }
        }
    }
    total
}

/// Deploy a payload file (local path) to the mounted USB payload partition.
pub async fn deploy(
    sudo: &SudoSession,
    disk: &str,
    src: &str,
    on_line: impl Fn(String) + Send + Sync + 'static,
) -> Result<i32> {
    let script = crate::core::script::script_path()?;
    let argv = ["bash", script.as_str(), "deploy", disk, src];
    let code = sudo.run_streaming(&argv, on_line).await?;
    if code != 0 {
        return Err(AppError::Payload(format!("deploy failed (exit {})", code)));
    }
    Ok(code)
}

/// Delete a payload file from the USB.
pub async fn delete_payload(sudo: &SudoSession, payload_path: &str) -> Result<()> {
    let argv = ["rm", "-rf", payload_path];
    let code = sudo.run_streaming(&argv, |_: String| {}).await?;
    if code != 0 {
        return Err(AppError::Payload(format!("rm failed (exit {})", code)));
    }
    Ok(())
}

/// Where the engine mounts the payload partition (its default MOUNT_BASE).
pub const PAYLOAD_MOUNT: &str = "/mnt/drivestage/payload";

/// Mount the drive's payload partition at [`PAYLOAD_MOUNT`] and its ESP
/// below it, via the engine's `mount` subcommand (which knows the sda3 /
/// nvme0n1p3 / loop0p3 naming and leaves the mounts in place).
///
/// Every engine command (deploy, scan, list...) unmounts the drive when it
/// exits, so callers that read or write files on the drive must call this
/// first — otherwise they silently use the empty host directory instead.
pub async fn mount_drive(sudo: &SudoSession, disk: &str) -> Result<()> {
    let script = crate::core::script::script_path()?;
    let out = sudo
        .run_capture(&["bash", script.as_str(), "mount", disk])
        .await?;
    let mounted_at = out
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with('/'))
        .unwrap_or("");
    check_mountpoint(mounted_at)
}

fn check_mountpoint(mounted_at: &str) -> Result<()> {
    if mounted_at == PAYLOAD_MOUNT {
        Ok(())
    } else if mounted_at.is_empty() {
        Err(AppError::Payload("engine did not report a payload mountpoint".into()))
    } else {
        Err(AppError::Payload(format!(
            "payload partition is already mounted at {}; unmount it there first",
            mounted_at
        )))
    }
}

/// Unmount everything DriveStage mounted for a disk (engine `umount`).
pub async fn unmount_disk(sudo: &SudoSession, disk: &str) -> Result<()> {
    let script = crate::core::script::script_path()?;
    let code = sudo
        .run_streaming(&["bash", script.as_str(), "umount", disk], |_: String| {})
        .await?;
    if code != 0 {
        return Err(AppError::Payload(format!("unmount failed (exit {})", code)));
    }
    let _ = sudo.run_streaming(&["sync"], |_: String| {}).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_check_mountpoint() {
        assert!(check_mountpoint(PAYLOAD_MOUNT).is_ok());
        assert!(check_mountpoint("").is_err());
        assert!(check_mountpoint("/media/user/DRIVESTAGE").is_err());
    }

    #[test]
    fn test_is_tarball_ext() {
        assert!(is_tarball_ext("rootfs.tar"));
        assert!(is_tarball_ext("rootfs.tar.gz"));
        assert!(is_tarball_ext("rootfs.tgz"));
        assert!(is_tarball_ext("rootfs.tar.xz"));
        assert!(is_tarball_ext("rootfs.tar.zst"));
        assert!(is_tarball_ext("rootfs.tar.bz2"));
        assert!(!is_tarball_ext("rootfs.iso"));
        assert!(!is_tarball_ext("rootfs.img"));
        assert!(!is_tarball_ext("rootfs.tar.txt"));
        assert!(!is_tarball_ext(""));
    }

    #[test]
    fn test_kind_rank_ordering() {
        assert!(kind_rank(&PayloadKind::Iso) < kind_rank(&PayloadKind::RootfsDir));
        assert!(kind_rank(&PayloadKind::RootfsDir) < kind_rank(&PayloadKind::RootfsTarball));
        assert!(kind_rank(&PayloadKind::RootfsTarball) < kind_rank(&PayloadKind::Image));
        assert!(kind_rank(&PayloadKind::Image) < kind_rank(&PayloadKind::Unknown));
    }

    #[test]
    fn test_payload_size_human() {
        let p = Payload {
            kind: PayloadKind::Iso,
            name: "test.iso".into(),
            path: "/test.iso".into(),
            size_bytes: 1024 * 1024 * 1024 * 4, // 4 GB
            relative_path: "/payloads/isos/test.iso".into(),
        };
        let human = p.size_human();
        assert!(human.contains("GB") || human.contains("GiB"));
    }
}
