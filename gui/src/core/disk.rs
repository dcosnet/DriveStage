//! Block device discovery.
//!
//! Wraps `lsblk -J -b` (JSON). lsblk reads sysfs and udev data, which needs
//! no privileges, so discovery runs as the desktop user. The parser accepts
//! both current and older lsblk output: sizes as numbers or strings,
//! booleans as true/false or "0"/"1", and `[null]` mountpoint lists.

use serde::{Deserialize, Deserializer, Serialize};
use std::path::PathBuf;

use crate::core::error::{AppError, Result};

const LSBLK_COLUMNS: &str = "NAME,KNAME,PATH,TYPE,MODEL,VENDOR,SERIAL,SIZE,FSTYPE,LABEL,UUID,\
PTTYPE,PTUUID,ROTA,RM,HOTPLUG,TRAN,MOUNTPOINTS,LOG-SEC,PHY-SEC,STATE,RO";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LsblkOutput {
    pub blockdevices: Vec<BlockDevice>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BlockDevice {
    pub name: String,
    #[serde(default)]
    pub kname: String,
    #[serde(default)]
    pub path: PathBuf,
    #[serde(default, rename = "type")]
    pub dev_type: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub vendor: Option<String>,
    #[serde(default)]
    pub serial: Option<String>,
    #[serde(default, deserialize_with = "de_size")]
    pub size: Option<u64>,
    #[serde(default)]
    pub fstype: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub uuid: Option<String>,
    #[serde(default)]
    pub pttype: Option<String>,
    #[serde(default)]
    pub ptuuid: Option<String>,
    #[serde(default, deserialize_with = "de_bool")]
    pub rota: Option<bool>,
    #[serde(default, deserialize_with = "de_bool")]
    pub rm: Option<bool>,
    #[serde(default, deserialize_with = "de_bool")]
    pub hotplug: Option<bool>,
    #[serde(default, deserialize_with = "de_bool")]
    pub ro: Option<bool>,
    #[serde(default)]
    pub tran: Option<String>,
    #[serde(default)]
    pub children: Vec<BlockDevice>,
    #[serde(default, deserialize_with = "de_mountpoints")]
    pub mountpoints: Vec<String>,
    #[serde(default, rename = "log-sec", deserialize_with = "de_size")]
    pub log_sec: Option<u64>,
    #[serde(default, rename = "phy-sec", deserialize_with = "de_size")]
    pub phy_sec: Option<u64>,
    #[serde(default)]
    pub state: Option<String>,
}

fn de_size<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<u64>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Number(n) => n.as_u64(),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    })
}

fn de_bool<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<bool>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Bool(b) => Some(b),
        serde_json::Value::String(s) => match s.trim() {
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => None,
        },
        serde_json::Value::Number(n) => n.as_u64().map(|v| v != 0),
        _ => None,
    })
}

fn de_mountpoints<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<String>, D::Error> {
    let v: Option<Vec<Option<String>>> = Option::deserialize(d)?;
    Ok(v.unwrap_or_default().into_iter().flatten().collect())
}

impl BlockDevice {
    /// A whole disk (or, when loop devices are allowed, a loop device).
    pub fn is_whole_disk(&self) -> bool {
        matches!(self.dev_type.as_deref(), Some("disk") | Some("loop"))
    }

    /// True if the device is removable (USB stick, SD card).
    pub fn is_removable(&self) -> bool {
        self.rm == Some(true)
            || self.hotplug == Some(true)
            || matches!(self.tran.as_deref(), Some("usb") | Some("mmc"))
    }

    pub fn is_loop(&self) -> bool {
        self.dev_type.as_deref() == Some("loop")
    }

    pub fn is_ssd(&self) -> bool {
        self.rota == Some(false)
    }

    pub fn transport_label(&self) -> &'static str {
        match self.tran.as_deref() {
            Some("usb") => "USB",
            Some("nvme") => "NVMe",
            Some("mmc") => "SD/eMMC",
            Some("sata") if self.is_ssd() => "SATA SSD",
            Some("sata") => "SATA HDD",
            Some("sas") => "SAS",
            _ if self.is_loop() => "Loop",
            _ if self.is_ssd() => "SSD",
            _ => "Disk",
        }
    }

    /// This device and everything below it (partitions, LUKS, LVM...).
    fn walk(&self) -> Vec<&BlockDevice> {
        let mut out = vec![self];
        for c in &self.children {
            out.extend(c.walk());
        }
        out
    }

    /// True if anything on the device is mounted or used as swap.
    pub fn has_mounts(&self) -> bool {
        self.walk().iter().any(|d| !d.mountpoints.is_empty())
    }

    pub fn size_bytes(&self) -> u64 {
        self.size.unwrap_or(0)
    }

    pub fn size_human(&self) -> String {
        bytesize::ByteSize::b(self.size_bytes()).to_string_as(true)
    }

    /// Partitions and stacked devices with their UUIDs, for diagnostics.
    pub fn descendants(&self) -> Vec<&BlockDevice> {
        self.walk().into_iter().skip(1).collect()
    }
}

/// List disks with `lsblk` (no privileges needed). Loop devices are
/// included when `DRIVESTAGE_ALLOW_LOOP=1` (testing with image files).
pub async fn list_block_devices() -> Result<Vec<BlockDevice>> {
    let out = tokio::process::Command::new("lsblk")
        .args(["-J", "-b", "-o", LSBLK_COLUMNS])
        .output()
        .await?;
    if !out.status.success() {
        return Err(AppError::Other(format!(
            "lsblk failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let parsed: LsblkOutput = serde_json::from_slice(&out.stdout)?;
    let allow_loop = std::env::var("DRIVESTAGE_ALLOW_LOOP").as_deref() == Ok("1");
    Ok(parsed
        .blockdevices
        .into_iter()
        .filter(|d| match d.dev_type.as_deref() {
            Some("disk") => true,
            Some("loop") => allow_loop && d.size_bytes() > 0,
            _ => false,
        })
        .collect())
}

/// Candidates shown in the device panel: removable disks (and loop devices
/// when allowed) that hold no system filesystem and are writable.
pub fn candidate(d: &BlockDevice) -> bool {
    d.is_whole_disk()
        && (d.is_removable() || d.is_loop())
        && d.ro != Some(true)
        && is_disk_safe_to_wipe(d)
}

/// False when the disk, a partition, or anything stacked on them (LUKS,
/// LVM, md) holds a system mount or active swap. The engine runs the same
/// check as root before every command.
pub fn is_disk_safe_to_wipe(disk: &BlockDevice) -> bool {
    const CRITICAL: &[&str] = &[
        "/",
        "/boot",
        "/boot/efi",
        "/efi",
        "/usr",
        "/var",
        "/home",
        "/etc",
        "/opt",
        "/srv",
    ];
    !disk
        .walk()
        .iter()
        .flat_map(|d| d.mountpoints.iter())
        .any(|m| {
            m == "[SWAP]"
                || CRITICAL
                    .iter()
                    .any(|c| m == c || (*c != "/" && m.starts_with(&format!("{}/", c))))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, mounts: &[&str], children: Vec<BlockDevice>) -> BlockDevice {
        BlockDevice {
            name: name.into(),
            path: format!("/dev/{}", name).into(),
            dev_type: Some(
                if children.is_empty() && name.chars().last().is_some_and(|c| c.is_ascii_digit()) {
                    "part".into()
                } else {
                    "disk".into()
                },
            ),
            mountpoints: mounts.iter().map(|s| s.to_string()).collect(),
            children,
            ..Default::default()
        }
    }

    #[test]
    fn parses_current_lsblk_json() {
        let json = r#"{"blockdevices": [{
            "name": "sdb", "kname": "sdb", "path": "/dev/sdb", "type": "disk",
            "model": "Flash Drive", "size": 34359738368, "rm": true, "rota": false,
            "hotplug": true, "ro": false, "tran": "usb", "log-sec": 512, "phy-sec": 4096,
            "mountpoints": [null],
            "children": [{"name": "sdb1", "path": "/dev/sdb1", "type": "part",
                          "size": 1048576, "fstype": "vfat", "uuid": "ABCD-1234",
                          "mountpoints": ["/run/media/u/STICK"]}]
        }]}"#;
        let d = &serde_json::from_str::<LsblkOutput>(json)
            .unwrap()
            .blockdevices[0];
        assert!(d.is_whole_disk() && d.is_removable() && d.is_ssd());
        assert_eq!(d.size_bytes(), 34359738368);
        assert_eq!(d.phy_sec, Some(4096));
        assert!(d.mountpoints.is_empty());
        assert!(d.has_mounts());
        assert!(candidate(d));
        assert_eq!(d.descendants()[0].uuid.as_deref(), Some("ABCD-1234"));
    }

    #[test]
    fn parses_older_lsblk_json() {
        let json = r#"{"blockdevices": [{"name": "sdc", "type": "disk", "size": "1000",
            "rm": "1", "rota": "0", "ro": "0", "mountpoint": null}]}"#;
        let d = &serde_json::from_str::<LsblkOutput>(json)
            .unwrap()
            .blockdevices[0];
        assert_eq!(d.size_bytes(), 1000);
        assert_eq!(d.rm, Some(true));
        assert_eq!(d.rota, Some(false));
    }

    #[test]
    fn system_disk_is_refused_even_through_luks_and_lvm() {
        let lvm_root = dev("vg-root", &["/"], vec![]);
        let luks = dev("luks", &[], vec![lvm_root]);
        let p2 = BlockDevice {
            dev_type: Some("part".into()),
            ..dev("nvme0n1p2", &[], vec![luks])
        };
        let disk = dev("nvme0n1", &[], vec![p2]);
        assert!(!is_disk_safe_to_wipe(&disk));
    }

    #[test]
    fn swap_and_home_subdirs_are_refused_media_is_not() {
        assert!(!is_disk_safe_to_wipe(&dev(
            "sdx",
            &[],
            vec![dev("sdx1", &["[SWAP]"], vec![])]
        )));
        assert!(!is_disk_safe_to_wipe(&dev(
            "sdx",
            &[],
            vec![dev("sdx1", &["/home/u/data"], vec![])]
        )));
        assert!(is_disk_safe_to_wipe(&dev(
            "sdx",
            &[],
            vec![dev("sdx1", &["/run/media/u/X"], vec![])]
        )));
        assert!(is_disk_safe_to_wipe(&dev(
            "sdx",
            &[],
            vec![dev("sdx1", &["/mnt/drivestage/payload"], vec![])]
        )));
    }

    #[test]
    fn read_only_and_fixed_disks_are_not_candidates() {
        let mut d = dev("sdy", &[], vec![]);
        d.rm = Some(true);
        assert!(candidate(&d));
        d.ro = Some(true);
        assert!(!candidate(&d));
        let mut fixed = dev("sdz", &[], vec![]);
        fixed.tran = Some("sata".into());
        assert!(!candidate(&fixed));
    }

    /// Parses this machine's real lsblk output (run with --ignored).
    #[tokio::test]
    #[ignore]
    async fn live_lsblk_parses() {
        let v = list_block_devices().await.unwrap();
        assert!(!v.is_empty());
    }
}
