//! The drive's UEFI menu.
//!
//! GRUB is the only loader that can loop-mount ISO files, so GRUB always
//! does the payload booting, and BIOS boot is always GRUB. For UEFI the
//! drive can instead start with systemd-boot, Limine or rEFInd: the engine
//! then installs that loader as EFI/BOOT/BOOTX64.EFI with a single entry
//! that chainloads the DriveStage GRUB (EFI/drivestage/grubx64.efi).

use serde::{Deserialize, Serialize};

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
            Bootloader::Grub2 => "GRUB",
            Bootloader::SystemdBoot => "systemd-boot",
            Bootloader::Limine => "Limine",
            Bootloader::Refind => "rEFInd",
        }
    }

    /// The name the engine takes (`UEFI_MENU=`, `bootloader <dev> <name>`)
    /// and prints in `status` (`uefi=<name>`).
    pub fn engine_name(self) -> &'static str {
        match self {
            Bootloader::Grub2 => "grub",
            Bootloader::SystemdBoot => "systemd-boot",
            Bootloader::Limine => "limine",
            Bootloader::Refind => "refind",
        }
    }

    pub fn from_engine_name(s: &str) -> Option<Bootloader> {
        Bootloader::all()
            .iter()
            .copied()
            .find(|b| b.engine_name() == s)
    }

    pub fn description(self) -> &'static str {
        match self {
            Bootloader::Grub2 => "GRUB is the UEFI and BIOS loader and shows the payload menu directly.",
            Bootloader::SystemdBoot => "systemd-boot menu with an entry that starts the DriveStage GRUB menu. BIOS boot stays GRUB.",
            Bootloader::Limine => "Limine (8 or newer) menu with an entry that starts the DriveStage GRUB menu. BIOS boot stays GRUB.",
            Bootloader::Refind => "rEFInd menu with an entry that starts the DriveStage GRUB menu. BIOS boot stays GRUB.",
        }
    }

    /// Is what the engine needs for this menu present on this host?
    pub fn available(self) -> bool {
        match self {
            Bootloader::Grub2 => {
                which::which("grub-install").is_ok() || which::which("grub2-install").is_ok()
            }
            Bootloader::SystemdBoot => which::which("bootctl").is_ok(),
            Bootloader::Limine => which::which("limine").is_ok(),
            Bootloader::Refind => [
                "/usr/share/refind/refind",
                "/usr/share/refind",
                "/usr/lib/refind",
            ]
            .iter()
            .any(|d| std::path::Path::new(d).join("refind_x64.efi").is_file()),
        }
    }

    /// What to install when [`available`](Self::available) is false.
    pub fn requirement(self) -> &'static str {
        match self {
            Bootloader::Grub2 => "needs grub-install",
            Bootloader::SystemdBoot => "needs bootctl (systemd)",
            Bootloader::Limine => "needs limine 8+",
            Bootloader::Refind => "needs rEFInd (refind_x64.efi)",
        }
    }
}

impl std::fmt::Display for Bootloader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_names_round_trip() {
        for b in Bootloader::all() {
            assert_eq!(Bootloader::from_engine_name(b.engine_name()), Some(*b));
        }
        assert_eq!(Bootloader::from_engine_name("none"), None);
    }
}
