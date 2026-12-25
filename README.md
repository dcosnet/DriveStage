# DriveStage

> Build multi-payload USB drives on Linux: one ext4 partition of ISOs and
> root filesystems, GRUB that finds them at boot, a bash engine and an
> optional Rust GUI. Inspired by Easy2Boot and RMPrepUSB; written from
> scratch.

**Author:** Jeremy Anderson <info@dcos.net> — [dcos.net](https://dcos.net)

## Project naming

DriveStage is the project. BlkStage is its engine, `scripts/blkstage.sh`,
installed on PATH as `drivestage`. The GUI binary is `drivestage-gui`.

```
 ┌──────────────────────────────────────────────────────────────────────┐
 │  blkstage.sh       →  the engine (BlkStage, one bash script)          │
 │  drivestage-gui    →  optional Rust + Iced app that drives the engine │
 └──────────────────────────────────────────────────────────────────────┘
```

## What it does

Put a dozen live ISOs and a few root filesystems on one stick and boot
any of them from a menu. Adding an ISO is a file copy: GRUB scans the
drive at boot, so there is no menu to regenerate.

### Drive layout

```
[ Drive: /dev/sdX, /dev/nvmeXn1, /dev/mmcblkX ]
├─ Partition 1: ESP        (FAT32, 512 MiB)      UEFI loaders
├─ Partition 2: BIOS boot  (unformatted, 1 MiB)  GRUB i386-pc core image
└─ Partition 3: Payloads   (ext4, the rest)      /payloads/{isos,rootfs,rootfs_tarballs,images}
```

GRUB reads ext4 natively, so payloads live on ext4: no 4 GiB file limit,
no NTFS driver, no contiguous-file requirements.

### Payload types

| Type | Folder | How it boots |
|---|---|---|
| Live ISO | `payloads/isos/` | Found by GRUB at boot. The filename selects distro-specific loopback arguments (30+ families); unknown ISOs use the ISO's own `loopback.cfg`. |
| Root filesystem directory | `payloads/rootfs/<name>/` | Boots its own kernel from `<name>/boot` with a DriveStage initramfs that mounts the payload partition and switch_roots into the directory. Prepared on the host by `deploy` or `scan`. |
| Root filesystem tarball | `payloads/rootfs_tarballs/` | Extracted on the host into `payloads/rootfs/` (GRUB cannot untar), then prepared like a directory. `.tar`, `.tar.gz`, `.tar.xz`, `.tar.zst`, `.tar.bz2`. |
| Disk image | `payloads/images/` | Stored, not booted. A disk image carries its own partition table and bootloader, which a menu entry cannot start. The menu lists them; write one to a disk with `dd`. |

A rootfs needs a kernel in `<dir>/boot` (`vmlinuz-*`, `vmlinuz` or
`bzImage`) and, for a modular kernel, the matching
`<dir>/lib/modules/<version>`. The host needs busybox and cpio to build
the initramfs. Extra kernel arguments go in `<dir>/.drivestage/cmdline`
(appended to `rw`; `"`, `$`, `\` and backquotes are refused because the
line ends up inside a GRUB string). Directory names may use letters,
digits, `.`, `_`, `+` and `-`.

### Boot loaders

GRUB is the only loader that can open ISO files, so GRUB always boots the
payloads and is always the BIOS loader. On UEFI the drive can start with
systemd-boot, Limine (8 or newer) or rEFInd instead; each gets one entry
that chainloads the DriveStage GRUB at `/EFI/drivestage/grubx64.efi`.
Switch at any time with `blkstage.sh bootloader` or the GUI's
Bootloader page.

## Repository layout

```
drivestage/
├── README.md, QUICKSTART.md, BLOG.md, CHANGELOG.md, QA_REPORT.md
├── CONTRIBUTING.md, SECURITY.md, CODE_OF_CONDUCT.md, LICENSE (MIT)
├── Makefile                  build / test / install / dist targets
├── Cargo.toml, Cargo.lock    cargo workspace (member: gui)
├── scripts/
│   ├── blkstage.sh               the engine
│   ├── test_distro_detection.sh  distro filename patterns (no root)
│   ├── test_loop_device.sh       setup/deploy/list/umount on a loop device (root)
│   └── test_qemu_boot.sh         boots a rootfs in QEMU: BIOS, UEFI, UEFI via systemd-boot (root)
└── gui/
    ├── README.md
    ├── assets/blkstage.sh    copy of the engine bundled into the binary
    └── src/
        ├── main.rs, app.rs, theme.rs
        ├── core/             engine runner, sudo, disks, payloads, loaders
        └── ui/               setup, payloads, bootloader, menu editor, diagnostics
```

## Command line

```bash
# Provision a drive (wipes it)
sudo ./scripts/blkstage.sh setup /dev/sdX

# Add payloads
sudo ./scripts/blkstage.sh deploy /dev/sdX ubuntu-24.04-desktop-amd64.iso
sudo ./scripts/blkstage.sh deploy /dev/sdX my-rootfs.tar.zst

# Or copy by hand, then prepare any tarballs/rootfs directories
sudo ./scripts/blkstage.sh mount /dev/sdX
sudo cp debian-live-12.5.0-amd64-gnome.iso /mnt/drivestage/payload/payloads/isos/
sudo ./scripts/blkstage.sh scan /dev/sdX        # only needed for tarballs/rootfs
sudo ./scripts/blkstage.sh umount /dev/sdX

# See what is on it, and which loaders are installed
sudo ./scripts/blkstage.sh list /dev/sdX
sudo ./scripts/blkstage.sh status /dev/sdX

# Use systemd-boot as the UEFI menu (BIOS stays GRUB)
sudo ./scripts/blkstage.sh bootloader /dev/sdX systemd-boot
```

Commands: `setup`, `deploy`, `scan`, `list`, `shell`, `mount`, `umount`,
`bootloader`, `status`, `clean`, and the GUI helpers `inventory`,
`remove`, `read-custom`, `write-custom`. `./scripts/blkstage.sh --help`
documents each one and every environment variable (`ESP_SIZE_MB`,
`BIOS_BOOT_SIZE_MB`, `PAYLOAD_SIZE_MB`, `PAYLOAD_LABEL`, `ESP_LABEL`,
`GRUB_UEFI`, `GRUB_BIOS`, `UEFI_MENU`, `DS_PROGRESS`, `NO_COLOR`,
`MOUNT_BASE`, `CONF_FILE`, `ASSUME_YES`).

Every command except `mount` and `shell` flushes the drive and unmounts
it before exiting, also when interrupted (Ctrl-C or SIGTERM: exit codes
130 and 143). An interrupted copy leaves no partial file.

## GUI

`drivestage-gui` runs every disk operation through the engine, so the
two always agree. Pages: Setup (layout, labels, UEFI menu, typed
confirmation, progress, cancel), Payloads (drag and drop, file picker,
copy progress, cancel, delete, eject), Bootloader (current loaders,
switch the UEFI menu), Menu Editor (`custom.cfg`, checked with
`grub-script-check` before saving) and Diagnostics (properties,
partition table, SMART).

```bash
cargo build --release
./target/release/drivestage-gui
```

See [`gui/README.md`](gui/README.md).

## Safety

- The engine refuses a disk that holds any system mount (`/`, `/boot`,
  `/usr`, `/var`, `/home`, `/etc`, `/efi`, `/opt`, `/srv` or below) or
  active swap, on any partition or device stacked on one (LUKS, LVM).
- Before wiping it unmounts the disk's other mounts and refuses while
  LUKS, LVM, RAID or multipath holders are open.
- Destructive commands ask for confirmation (`ASSUME_YES=1` skips it);
  the GUI asks you to type the device name.
- `grub-install` runs with `--no-nvram` and `bootctl` with
  `--variables=no`: the host's firmware boot entries are never touched.
- The GUI lists only removable drives (loop devices with
  `DRIVESTAGE_ALLOW_LOOP=1`) that are writable and not in use by the
  system.

## Requirements

Engine: bash 4.4+, util-linux (sfdisk, wipefs, lsblk, findmnt, blockdev,
losetup), dosfstools, e2fsprogs, GRUB 2 with the `x86_64-efi` and
`i386-pc` platforms, rsync, tar.

Optional: busybox, cpio, gzip and kmod (rootfs payloads); zstd, xz or
bzip2 (compressed tarballs); smartmontools (Diagnostics); systemd-boot,
Limine 8+ or rEFInd (other UEFI menus); qemu and edk2-ovmf
(`test_qemu_boot.sh`).

GUI: Rust 1.88+, an X11 or Wayland desktop, and sudo (or running as
root).

## Installation

```bash
git clone https://git.dcos.net/dcosnet/DriveStage.git
cd DriveStage
make
sudo make install            # PREFIX=/usr by default; DESTDIR= for packaging
```

This installs `/usr/bin/drivestage` (the engine), `/usr/bin/drivestage-gui`
and `/usr/lib/drivestage/blkstage.sh` (the engine copy the GUI uses).

## Testing

```bash
make test                                         # distro patterns + cargo test
sudo TEST_IMG=/path/to/scratch.img scripts/test_loop_device.sh
sudo TEST_DIR=/path/to/scratch     scripts/test_qemu_boot.sh
```

The root tests work on loop devices backed by files; never point them at
a real disk. `gui/src/core/engine.rs` documents an ignored end-to-end
test of the GUI's engine runner (`live_engine_flow`) for a scratch loop
device.

## Documentation

- [`QUICKSTART.md`](QUICKSTART.md) — first drive in five minutes
- [`BLOG.md`](BLOG.md) — design notes
- [`gui/README.md`](gui/README.md) — GUI build and usage
- [`CONTRIBUTING.md`](CONTRIBUTING.md), [`SECURITY.md`](SECURITY.md),
  [`CHANGELOG.md`](CHANGELOG.md), [`QA_REPORT.md`](QA_REPORT.md)

## Adding a distro

Distro detection lives in two places that must match: the `ds_iso_entry`
function in the `grub.cfg` template (`generate_grub_main_cfg` in
`scripts/blkstage.sh`) and `detect_distro_profile` in the same file. Add
a clause to each and a case to `scripts/test_distro_detection.sh`.

## License

MIT — see [`LICENSE`](LICENSE).

## Attribution

Inspired by Easy2Boot and RMPrepUSB by Steve Si. Independent
implementation; no derived code.
