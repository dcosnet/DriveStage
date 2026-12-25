//! Payloads on a DriveStage drive, as listed by `blkstage.sh inventory`.

use serde::{Deserialize, Serialize};

use crate::core::engine::{self, Job};
use crate::core::error::Result;
use crate::core::sudo::SudoSession;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PayloadKind {
    Iso,
    /// A rootfs directory with its DriveStage boot files.
    RootfsDir,
    /// A rootfs directory that has no kernel (or was not prepared).
    RootfsUnprepared,
    RootfsTarball,
    /// A disk image: stored, not bootable from the menu.
    Image,
}

impl PayloadKind {
    fn from_engine(s: &str) -> Option<PayloadKind> {
        Some(match s {
            "iso" => PayloadKind::Iso,
            "rootfs" => PayloadKind::RootfsDir,
            "rootfs-unprepared" => PayloadKind::RootfsUnprepared,
            "tarball" => PayloadKind::RootfsTarball,
            "image" => PayloadKind::Image,
            _ => return None,
        })
    }

    fn rank(self) -> u8 {
        match self {
            PayloadKind::Iso => 0,
            PayloadKind::RootfsDir => 1,
            PayloadKind::RootfsUnprepared => 2,
            PayloadKind::RootfsTarball => 3,
            PayloadKind::Image => 4,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Payload {
    pub kind: PayloadKind,
    pub name: String,
    pub size_bytes: u64,
    /// Path on the payload partition, e.g. /payloads/isos/x.iso.
    pub relative_path: String,
}

impl Payload {
    pub fn size_human(&self) -> String {
        bytesize::ByteSize::b(self.size_bytes).to_string_as(true)
    }
}

/// Parse inventory lines: kind<TAB>bytes<TAB>relative path.
pub fn parse_inventory(out: &str) -> Vec<Payload> {
    let mut v: Vec<Payload> = out
        .lines()
        .filter_map(|line| {
            let mut it = line.splitn(3, '\t');
            let kind = PayloadKind::from_engine(it.next()?)?;
            let size_bytes = it.next()?.trim().parse().ok()?;
            let rel = it.next()?.to_string();
            if !rel.starts_with("/payloads/") {
                return None;
            }
            let name = rel.rsplit('/').next().unwrap_or("").to_string();
            Some(Payload {
                kind,
                name,
                size_bytes,
                relative_path: rel,
            })
        })
        .collect();
    v.sort_by(|a, b| {
        a.kind
            .rank()
            .cmp(&b.kind.rank())
            .then_with(|| a.name.cmp(&b.name))
    });
    v
}

pub async fn list_payloads(sudo: &SudoSession, device: &str) -> Result<Vec<Payload>> {
    let out = engine::capture(sudo, Job::new("inventory", device)).await?;
    Ok(parse_inventory(&out.stdout))
}

/// File types the payload page accepts (lower-case suffixes).
pub fn is_deployable(path: &std::path::Path) -> bool {
    const EXTS: &[&str] = &[
        ".iso", ".tar", ".tar.gz", ".tgz", ".tar.xz", ".tar.zst", ".tar.bz2", ".img", ".raw",
    ];
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    path.is_file() && EXTS.iter().any(|e| name.ends_with(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_parses_and_sorts() {
        let out = "image\t10\t/payloads/images/disk.img\n\
                   iso\t4294967296\t/payloads/isos/b distro.iso\n\
                   [*] Unmounting partitions on /dev/sdx...\n\
                   rootfs-unprepared\t5\t/payloads/rootfs/bare\n\
                   iso\t1\t/payloads/isos/a.iso\n\
                   rootfs\t99\t/payloads/rootfs/alpine\n\
                   tarball\t7\t/payloads/rootfs_tarballs/x.tar.zst\n\
                   iso\tNaN\t/payloads/isos/bad.iso\n\
                   iso\t1\t/etc/passwd\n";
        let v = parse_inventory(out);
        let names: Vec<&str> = v.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "a.iso",
                "b distro.iso",
                "alpine",
                "bare",
                "x.tar.zst",
                "disk.img"
            ]
        );
        assert_eq!(v[1].size_bytes, 4294967296);
        assert_eq!(v[1].relative_path, "/payloads/isos/b distro.iso");
        assert_eq!(v[3].kind, PayloadKind::RootfsUnprepared);
        assert!(v[1].size_human().contains("GiB") || v[1].size_human().contains("GB"));
    }

    #[test]
    fn deployable_types() {
        let dir = std::env::temp_dir().join(format!("ds-deployable-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["a.ISO", "r.tar.zst", "d.img", "notes.txt"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        assert!(is_deployable(&dir.join("a.ISO")));
        assert!(is_deployable(&dir.join("r.tar.zst")));
        assert!(is_deployable(&dir.join("d.img")));
        assert!(!is_deployable(&dir.join("notes.txt")));
        assert!(!is_deployable(&dir.join("missing.iso")));
        assert!(!is_deployable(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
