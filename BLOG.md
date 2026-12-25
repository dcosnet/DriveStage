# A Linux-Native DriveStage for the ext4 Era

> Design rationale and architecture notes for a clean-slate multi-payload
> USB toolkit. Inspired by Easy2Boot and RMPrepUSB. Built from scratch
> for modern Linux.

**Author:** Jeremy Anderson <info@dcos.net> — [dcos.net](https://dcos.net)

## Motivation

Easy2Boot and RMPrepUSB by Steve Si defined the multi-payload USB use
case. They demonstrated that a single USB drive can host dozens of
bootable ISOs and present a selection menu at boot time. That workflow is
the correct workflow. The original implementation, however, targets a
computing era that predates UEFI, ext4, and modern GRUB2.

Easy2Boot originated when:

- **Windows XP was current.** The tooling is Windows batch and .NET.
- **FAT32 was the only viable filesystem.** The 4 GB file size limit
  forced ISO splitting, contiguous-file allocation tricks, and partition
  table patching at boot time.
- **BIOS was the only firmware.** MBR ruled. UEFI did not exist in the
  consumer market.
- **grub4dos was the bootloader.** A branch of an earlier GRUB lineage,
  unmaintained for over a decade.

The accumulated design constraints of that era — NTFS driver loading,
contiguous file defragmentation, `.mnu` sidecar files, a switch utility
that rewrites the partition table on every selection — function in their
niche, but they impose fragility and opacity. On Linux, provisioning a
USB stick through that pipeline requires WINE or a Windows VM. That is
the wrong tool for the job.

This project is an independent implementation of the same use case,
designed for the assumptions that hold today: Linux as the host, UEFI as
the firmware, ext4 as the filesystem, and GRUB2 as the bootloader.

## Project naming

DriveStage is the project. BlkStage is its engine, `scripts/blkstage.sh`,
installed on PATH as `drivestage`. The GUI binary is `drivestage-gui`.

## Architecture

### Partition layout

Three partitions. GPT. Standard-compliant. Deterministic.

```
├─ Partition 1: ESP            (FAT32, 512 MiB)     ← UEFI requirement
├─ Partition 2: BIOS Boot      (unformatted, 1 MiB) ← GRUB GPT embedding
└─ Partition 3: Payloads       (ext4, remainder)    ← all payload data
```

The ESP holds the UEFI loaders. The BIOS Boot partition is a
1 MiB slot for GRUB's `i386-pc` boot code (a GPT requirement for BIOS
booting). Everything else — ISOs, rootfs tarballs, kernel images,
configuration files — resides on the ext4 partition.

**Ext4 by decision.** GRUB2 ships built-in ext2/ext3/ext4 drivers. UEFI
loads GRUB from the FAT32 ESP; GRUB loads its drivers and reads menu
entries and kernels directly from the ext4 partition. There is no FAT32
4 GB file size limit. NTFS drivers are unnecessary.
Contiguous-file defragmentation is unnecessary. Partition table
rewriting is unnecessary. Files reside on the filesystem as files.

### Bootloader

GRUB2. Both targets. Same drive.

```
grub-install --target=x86_64-efi --efi-directory=/mnt/.../boot/efi --removable --no-nvram
grub-install --target=i386-pc    --boot-directory=/mnt/.../boot     /dev/sdX
```

Two commands. The drive boots on a 2024 UEFI machine and a 2008 BIOS
machine without reconfiguration, and `--no-nvram` keeps the host's own
firmware boot entries untouched. GRUB handles ext4, loopback and ISO
boot for every major distribution.

GRUB is also the only common loader that can open an ISO file. People
still ask for systemd-boot, Limine or rEFInd menus, so DriveStage can
install one of them as the UEFI loader with a single entry that
chainloads a second GRUB copy at `/EFI/drivestage/grubx64.efi`. The
payloads are always booted by GRUB; BIOS always uses GRUB directly.
`blkstage.sh status` reads back which loader is where.

### Boot-time auto-discovery

The defining feature. Drop an ISO onto the stick and it appears in the
boot menu. No host-side menu generation. No config file editing. No
`scan` command for ISOs.

GRUB's scripting language is more capable than commonly assumed. It
supports `for` loops, `if/elif/else`, `regexp`, and user-defined
functions. The auto-scan `grub.cfg` performs the following at boot:

1. Locates the payload partition by UUID
2. Iterates over `/payloads/isos/*.iso`
3. For each ISO, runs a `regexp` cascade to identify the distribution from the filename
4. Invokes a function that emits the appropriate `menuentry` with distro-specific kernel arguments
5. Iterates over `/payloads/rootfs/*/` and, for each one prepared on the host, emits an entry from its `boot.cfg`
6. Lists any disk images in `/payloads/images/` in a single information entry

GRUB's `regexp` takes no flags, and its wildcards have no bracket
classes, so case-insensitive matching is spelled out with bracket
classes inside the regular expression, and the ISO loop lists `.iso`,
`.ISO` and `.Iso` separately. The generated file passes
`grub-script-check`.

The result: drop an ISO into the payloads directory, eject the drive,
boot it, and the entry appears in the menu.

A snippet from the auto-scan `grub.cfg`:

```grub
function ds_iso_entry {
    set iso_path="$1"
    set iso_name="$2"
    set distro="unknown"

    if regexp '[uU][bB][uU][nN][tT][uU]' "$iso_name"; then set distro="ubuntu"
    elif regexp '[aA][rR][cC][hH][lL][iI][nN][uU][xX]' "$iso_name"; then set distro="arch"
    elif regexp '[dD][eE][bB][iI][aA][nN].*[lL][iI][vV][eE]' "$iso_name"; then set distro="debian-live"
    # ... 30 more patterns
    fi

    if regexp '^(ubuntu|mint|elementary|popos|kali|parrot|tails)$' "$distro"; then
        # Inside a menuentry body $1 is the entry title; the path is $2.
        menuentry "$iso_name  [casper]" "$iso_path" {
            ...
        }
    elif ...
    fi
}

for f in /payloads/isos/*.iso /payloads/isos/*.ISO /payloads/isos/*.Iso; do
    if [ -f "$f" ]; then
        regexp --set=1:basename '([^/]*)$' "$f"
        ds_iso_entry "$f" "$basename"
    fi
done
```

The complete configuration is written at setup time to embed the
partition UUID; `scan` rewrites it if the drive is repartitioned.

### Root filesystems

A root filesystem in a subdirectory cannot boot with `root=` alone: the
kernel would mount the whole payload partition as `/`. DriveStage
builds a small initramfs for each rootfs on the host, from the host's
busybox and the storage and ext4 modules of the rootfs's own kernel
(resolved with `modprobe --show-depends` against the rootfs's module
tree). Its `/init` finds the payload partition by UUID, bind-mounts the
rootfs directory and `switch_root`s into it. The files live beside the
rootfs in `.drivestage/` (`initrd.img`, plus `boot.cfg`, which GRUB
sources for the kernel path and arguments). `scripts/test_qemu_boot.sh`
boots such a rootfs in QEMU under BIOS, UEFI, and UEFI through
systemd-boot.

Disk images are different: they hold a partition table and a
bootloader of their own, and nothing in a GRUB menu entry can start
them from a file. DriveStage stores and lists them and says so in the
menu.

### The engine (BlkStage)

The engine is a single bash file of about 2100 lines:

| Subcommand | Purpose |
|---|---|
| `setup` | Partition, format, install GRUB (and optionally another UEFI menu), write the auto-scan `grub.cfg` |
| `deploy` | Copy a payload with progress; extract tarballs and prepare rootfs on copy |
| `scan` | Extract new tarballs, prepare rootfs directories, refresh `grub.cfg` |
| `list` | Display registered payloads and sizes |
| `bootloader`, `status` | Switch and read back the UEFI menu |
| `shell`, `mount`, `umount` | Work on the mounted drive by hand |
| `clean` | Wipe the partition table and signatures |
| `inventory`, `remove`, `read-custom`, `write-custom` | Machine-readable helpers for the GUI |

The engine refuses any disk that carries a system mount or active swap,
including through LUKS or LVM devices stacked on its partitions, and
refuses to wipe a disk whose LUKS, LVM, RAID or multipath holders are
open. Destructive operations require typed confirmation. It handles
`/dev/sda`, `/dev/nvme0n1p1` and `/dev/mmcblk0p1` naming and waits for
udev to create partition nodes.

Long steps run in their own process group, so Ctrl-C or SIGTERM stops
the copy at once, removes the partial file, flushes the drive and
unmounts it, and the engine exits 130 or 143. Flushing is scoped to the
drive (`sync -f` on the payload filesystem, `blockdev --flushbufs`), so
a busy host disk elsewhere never stalls it.

### The GUI (drivestage-gui)

The engine is the source of truth. The GUI lists drives itself with an
unprivileged `lsblk -J`, and runs everything that touches a drive
through the engine: it streams the engine's output, turns its
`@@progress` lines and rsync's percentages into progress bars, and
cancels by sending SIGTERM to sudo, which passes it on.

The GUI presents five tabs:

1. **Setup** — select a drive, size the partitions, choose labels and the UEFI menu, type the device name to confirm, watch progress, cancel
2. **Payloads** — drop or pick files, queued copies with progress and cancel, delete with confirmation, eject
3. **Bootloader** — what starts the drive on UEFI and BIOS; switch the UEFI menu
4. **Menu editor** — edit `boot/grub/custom.cfg`; saving runs `grub-script-check` first (custom entries appear after the auto-scan entries)
5. **Diagnostics** — properties, partitions with labels and UUIDs, partition table dump, SMART

The visual theme is "dark tech utility" — inspired by btop and htop,
with monospace accents for paths, UUIDs, and sizes. It targets the
sysadmin-tool aesthetic, not the consumer-application aesthetic.

## Design decisions

### What was adopted from Easy2Boot / RMPrepUSB

- **The drop-and-boot workflow.** Files placed in a payload directory appear in the boot menu without explicit registration. This is the correct user experience.
- **The multi-payload USB use case itself.** One stick, many ISOs, selectable at boot.
- **Distro-specific kernel argument injection.** Different distributions require different boot parameters for ISO loopback. Centralizing this knowledge in a pattern-matching dispatcher is the right design.

### What was implemented differently

- **Linux-native host.** No WINE, no Windows VM, no cross-platform shims. The host is Linux; the tooling is Linux.
- **Ext4 payload partition.** Files are files. No contiguous-file allocation, no defragmentation passes, no 4 GB limit.
- **GPT with proper BIOS Boot partition.** Standard-compliant BIOS booting on GPT, no MBR hacks.
- **GRUB2 as the payload loader.** Mature, universally packaged, actively maintained. Both UEFI and BIOS targets installed in two commands; other UEFI menus chainload it.
- **Boot-time auto-discovery via GRUB scripting.** No host-side menu generation required for ISOs. The `grub.cfg` is a program, not a static list.
- **Standard `custom.cfg` mechanism.** Custom menu entries use GRUB's built-in `source` directive. No sidecar `.mnu` format.

### What DriveStage leaves out

- **Contiguous file allocation.** Unnecessary on ext4.
- **`.mnu` sidecar files.** `/boot/grub/custom.cfg`, a standard GRUB mechanism, does the same job.
- **Partition table rewriting at boot.** The partition table is written once at setup time.
- **Booting disk images.** A whole-disk image needs to be written to a disk; it is stored, not booted.
- **Windows support.** Out of scope. This is a Linux-native tool.
- **FAT32 payload partition.** The ESP is FAT32 (UEFI requires it); payloads reside on ext4.

## Outcome

The result is a toolkit that is smaller and more transparent than its
inspirations. The bash engine is about 2100 lines, the Rust GUI about
5400. Together they implement the multi-payload USB workflow on Linux
without the constraints of an older computing era.

Drop in an ISO. Boot. Done.

---

*Read [QUICKSTART.md](QUICKSTART.md) to begin, or examine
[scripts/blkstage.sh](scripts/blkstage.sh) for the implementation.*
