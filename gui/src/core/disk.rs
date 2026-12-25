//! Block device discovery and partition inspection.
//!
//! Wraps `lsblk -J` (JSON output) for reliable parsing. We use lsblk rather
//! than reading /sys directly because lsblk already handles nvme/mmc/loop
//! naming, partition nesting, mount points, and filesystem detection.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Command;

use crate::core::error::Result;
use crate::core::sudo::SudoSession;

/// Top-level lsblk JSON output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LsblkOutput {
    pub blockdevices: Vec<BlockDevice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockDevice {
    pub name: String,
    #[serde(default)]
    pub kname: String,
    #[serde(default)]
    pub path: PathBuf,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub vendor: Option<String>,
    #[serde(default)]
    pub serial: Option<String>,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub fstype: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub uuid: Option<String>,
    #[serde(default)]
    pub pttype: Option<String>, // gpt, dos, etc.
    #[serde(default)]
    pub ptuuid: Option<String>,
    #[serde(default)]
    pub rota: Option<bool>, // rotational? true = HDD
    #[serde(default)]
    pub rm: Option<bool>, // removable?
    #[serde(default)]
    pub hotplug: Option<bool>,
    #[serde(default)]
    pub tran: Option<String>, // usb, sata, nvme, mmc
    #[serde(default)]
    pub children: Vec<BlockDevice>, // partitions
    #[serde(default)]
    pub mountpoints: Vec<String>,
    #[serde(default)]
    pub log_sec: Option<u64>, // logical sector size
    #[serde(default)]
    pub phy_sec: Option<u64>, // physical sector size
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
}

impl BlockDevice {
    /// Is this a whole disk (not a partition)?
    pub fn is_whole_disk(&self) -> bool {
        // Children present AND no fstype/uuid means it's a disk, not a partition.
        // lsblk gives partitions a fstype or marks them as children.
        // Simplest heuristic: if name has no digit suffix (sda vs sda1), it's a disk.
        // But nvme0n1 vs nvme0n1p1 breaks this — use 'children' presence instead.
        !self.children.is_empty() || (self.fstype.is_none() && self.uuid.is_none())
    }

    /// True if the device is removable (USB stick, SD card).
    pub fn is_removable(&self) -> bool {
        self.rm == Some(true)
            || self.tran.as_deref() == Some("usb")
            || self.tran.as_deref() == Some("mmc")
    }

    /// True if this is an NVMe or SSD (no moving parts).
    pub fn is_ssd(&self) -> bool {
        self.rota == Some(false)
    }

    /// Human-readable transport: "USB", "NVMe", "SATA SSD", "HDD", etc.
    pub fn transport_label(&self) -> &'static str {
        match self.tran.as_deref() {
            Some("usb") => "USB",
            Some("nvme") => "NVMe",
            Some("mmc") => "SD/eMMC",
            Some("sata") if self.is_ssd() => "SATA SSD",
            Some("sata") => "SATA HDD",
            Some("sas") => "SAS",
            _ if self.is_ssd() => "SSD",
            _ => "Disk",
        }
    }

    /// True if any partition is mounted.
    pub fn has_mounts(&self) -> bool {
        !self.mountpoints.is_empty() || self.children.iter().any(|c| !c.mountpoints.is_empty())
    }

    /// Total size in bytes (from size_bytes if present, else parse size string).
    pub fn size_bytes(&self) -> u64 {
        if let Some(b) = self.size_bytes {
            return b;
        }
        if let Some(s) = &self.size {
            return parse_lsblk_size(s);
        }
        0
    }

    /// Human-readable size (e.g. "32 GB").
    pub fn size_human(&self) -> String {
        bytesize::ByteSize::b(self.size_bytes()).to_string_as(true)
    }

    /// Find the ESP partition (FAT32, type EFI System) if present.
    pub fn esp_partition(&self) -> Option<&BlockDevice> {
        self.children.iter().find(|c| {
            // lsblk doesn't show partition type codes; we rely on fstype + label
            c.fstype.as_deref() == Some("vfat")
                && (c.label.as_deref() == Some("DSTAGE-EFI")
                    || c.label.as_deref() == Some("DRIVESTAGE-EFI")
                    || c.label.as_deref() == Some("EFI System")
                    || c.label.as_deref() == Some("ESP")
                    || c.name.ends_with('1'))
        })
    }

    /// Find the payload (ext4) partition if present.
    pub fn payload_partition(&self) -> Option<&BlockDevice> {
        self.children.iter().find(|c| {
            c.fstype.as_deref() == Some("ext4")
                && (c.label.as_deref() == Some("DRIVESTAGE")
                    || c.label.as_deref() == Some("PAYLOADS"))
        })
    }
}

/// Parse lsblk size strings like "32G", "500M", "1T" into bytes.
fn parse_lsblk_size(s: &str) -> u64 {
    let s = s.trim();
    if s.is_empty() {
        return 0;
    }
    let (num_part, unit) = s.split_at(
        s.find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(s.len()),
    );
    let num: f64 = num_part.parse().unwrap_or(0.0);
    let mult: f64 = match unit.trim() {
        "" => 1.0,
        "B" => 1.0,
        "K" | "KB" | "KiB" => 1024.0,
        "M" | "MB" | "MiB" => 1024.0 * 1024.0,
        "G" | "GB" | "GiB" => 1024.0 * 1024.0 * 1024.0,
        "T" | "TB" | "TiB" => 1024.0_f64.powi(4),
        "P" | "PB" | "PiB" => 1024.0_f64.powi(5),
        _ => 1.0,
    };
    (num * mult) as u64
}

/// Run `lsblk -J -o +...` and parse the result.
/// This is read-only and doesn't strictly need sudo, but we route through
/// the sudo session so it works in environments where /sys/block is locked
/// down (some hardened distros).
pub async fn list_block_devices(sudo: &SudoSession) -> Result<Vec<BlockDevice>> {
    let argv = &[
        "lsblk", "-J", "-b",
        "-o", "NAME,KNAME,PATH,MODEL,VENDOR,SERIAL,SIZE,FSTYPE,LABEL,UUID,PTTYPE,PTUUID,ROTA,RM,HOTPLUG,TRAN,CHILDREN,MOUNTPOINTS,LOG-SEC,PHY-SEC,STATE,GROUP",
    ];
    let output = sudo.run_capture(argv).await?;
    let parsed: LsblkOutput = serde_json::from_str(&output)?;
    Ok(parsed.blockdevices)
}

/// Filter to candidate "writeable USB" disks: removable OR explicitly USB transport.
pub fn filter_removable(devices: &[BlockDevice]) -> Vec<BlockDevice> {
    devices
        .iter()
        .filter(|d| d.is_whole_disk() && d.is_removable())
        .cloned()
        .collect()
}

/// Check whether a disk is "safe" to wipe — i.e., does NOT contain / or /boot.
///
/// Single-expression iterator chain replaces the nested for/if pattern:
///   children → mountpoints → critical-prefix check.
/// Returns false on the first critical mount encountered.
pub fn is_disk_safe_to_wipe(disk: &BlockDevice) -> bool {
    const CRITICAL_MOUNTS: &[&str] = &["/", "/boot", "/boot/efi", "/usr", "/var", "/home", "/etc"];

    !disk
        .children
        .iter()
        .flat_map(|c| c.mountpoints.iter())
        .any(|m| {
            CRITICAL_MOUNTS
                .iter()
                .any(|cm| m == cm || m.starts_with(&format!("{}/", cm)))
        })
}

/// Run `smartctl -a` on a device and return raw output for the diagnostics page.
pub async fn read_smart(sudo: &SudoSession, dev_path: &str) -> Result<String> {
    sudo.run_capture(&["smartctl", "-a", dev_path]).await
}

/// Run `sfdisk -d` to dump the partition table for display.
pub async fn dump_partition_table(sudo: &SudoSession, dev_path: &str) -> Result<String> {
    sudo.run_capture(&["sfdisk", "-d", dev_path]).await
}

/// Synchronous variant of list_block_devices — used in tests / non-async contexts.
pub fn list_block_devices_sync() -> Result<Vec<BlockDevice>> {
    let output = Command::new("lsblk")
        .args(["-J", "-b", "-o", "NAME,KNAME,PATH,MODEL,VENDOR,SERIAL,SIZE,FSTYPE,LABEL,UUID,PTTYPE,PTUUID,ROTA,RM,HOTPLUG,TRAN,CHILDREN,MOUNTPOINTS,LOG-SEC,PHY-SEC,STATE,GROUP"])
        .output()?;
    let parsed: LsblkOutput = serde_json::from_slice(&output.stdout)?;
    Ok(parsed.blockdevices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_size() {
        assert_eq!(parse_lsblk_size("32G"), 32 * 1024_u64.pow(3));
        assert_eq!(parse_lsblk_size("500M"), 500 * 1024_u64.pow(2));
        assert_eq!(parse_lsblk_size("1T"), 1024_u64.pow(4));
        assert_eq!(parse_lsblk_size(""), 0);
        assert_eq!(parse_lsblk_size("1024"), 1024);
        assert_eq!(parse_lsblk_size("1.5G"), 1610612736);
    }

    #[test]
    fn test_parse_size_units() {
        assert_eq!(parse_lsblk_size("1K"), 1024);
        assert_eq!(parse_lsblk_size("1KB"), 1024);
        assert_eq!(parse_lsblk_size("1KiB"), 1024);
        assert_eq!(parse_lsblk_size("1P"), 1024_u64.pow(5));
    }

    #[test]
    fn test_parse_lsblk_json() {
        let json = r#"{
            "blockdevices": [{
                "name": "sdb",
                "kname": "sdb",
                "path": "/dev/sdb",
                "model": "Flash Drive",
                "size": "32G",
                "size_bytes": 34359738368,
                "rm": true,
                "rota": false,
                "tran": "usb",
                "children": [],
                "mountpoints": []
            }]
        }"#;
        let parsed: LsblkOutput = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.blockdevices.len(), 1);
        let d = &parsed.blockdevices[0];
        assert!(d.is_removable());
        assert!(d.is_ssd());
        assert_eq!(d.transport_label(), "USB");
        assert_eq!(d.size_bytes(), 34359738368);
    }

    #[test]
    fn test_parse_lsblk_nvme_json() {
        let json = r#"{
            "blockdevices": [{
                "name": "nvme0n1",
                "kname": "nvme0n1",
                "path": "/dev/nvme0n1",
                "model": "Samsung SSD 970",
                "size": "500G",
                "size_bytes": 536870912000,
                "rm": false,
                "rota": false,
                "tran": "nvme",
                "children": [
                    {"name": "nvme0n1p1", "kname": "nvme0n1p1", "path": "/dev/nvme0n1p1",
                     "size": "512M", "size_bytes": 536870912, "fstype": "vfat",
                     "children": [], "mountpoints": ["/boot/efi"]}
                ],
                "mountpoints": []
            }]
        }"#;
        let parsed: LsblkOutput = serde_json::from_str(json).unwrap();
        let d = &parsed.blockdevices[0];
        assert!(!d.is_removable());
        assert_eq!(d.transport_label(), "NVMe");
        assert_eq!(d.children.len(), 1);
        assert!(d.has_mounts());
    }

    #[test]
    fn test_is_disk_safe_to_wipe_clean_disk() {
        let dev = BlockDevice {
            name: "sdb".into(),
            kname: "sdb".into(),
            path: "/dev/sdb".into(),
            model: None,
            vendor: None,
            serial: None,
            size: None,
            size_bytes: None,
            fstype: None,
            label: None,
            uuid: None,
            pttype: None,
            ptuuid: None,
            rota: Some(false),
            rm: Some(true),
            hotplug: None,
            tran: Some("usb".into()),
            children: vec![],
            mountpoints: vec![],
            log_sec: None,
            phy_sec: None,
            state: None,
            group: None,
        };
        assert!(is_disk_safe_to_wipe(&dev));
    }

    #[test]
    fn test_is_disk_safe_to_wipe_root_mount() {
        let dev = BlockDevice {
            name: "sda".into(),
            kname: "sda".into(),
            path: "/dev/sda".into(),
            model: None,
            vendor: None,
            serial: None,
            size: None,
            size_bytes: None,
            fstype: None,
            label: None,
            uuid: None,
            pttype: None,
            ptuuid: None,
            rota: Some(true),
            rm: Some(false),
            hotplug: None,
            tran: Some("sata".into()),
            children: vec![BlockDevice {
                name: "sda2".into(),
                kname: "sda2".into(),
                path: "/dev/sda2".into(),
                model: None,
                vendor: None,
                serial: None,
                size: None,
                size_bytes: None,
                fstype: Some("ext4".into()),
                label: None,
                uuid: None,
                pttype: None,
                ptuuid: None,
                rota: None,
                rm: None,
                hotplug: None,
                tran: None,
                children: vec![],
                mountpoints: vec!["/".into()],
                log_sec: None,
                phy_sec: None,
                state: None,
                group: None,
            }],
            mountpoints: vec![],
            log_sec: None,
            phy_sec: None,
            state: None,
            group: None,
        };
        assert!(!is_disk_safe_to_wipe(&dev));
    }
}
