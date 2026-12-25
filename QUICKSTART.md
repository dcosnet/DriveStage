# QUICKSTART — DriveStage in 5 Minutes

**Author:** Jeremy Anderson <info@dcos.net> — [dcos.net](https://dcos.net)

This guide makes a bootable DriveStage stick and puts a first ISO on it.

**You need:**
- a Linux machine with `sudo`
- a USB drive (8 GB or larger) whose contents you can lose

---

## Step 1 — Install the tools

### Debian / Ubuntu

```bash
sudo apt install -y dosfstools e2fsprogs grub-pc-bin grub-efi-amd64-bin \
    util-linux rsync tar busybox-static cpio smartmontools
```

### Fedora

```bash
sudo dnf install -y dosfstools e2fsprogs grub2-pc grub2-efi-x64-modules \
    grub2-tools util-linux rsync tar busybox cpio smartmontools
```

### Arch Linux

```bash
sudo pacman -S --needed dosfstools e2fsprogs grub util-linux rsync tar \
    busybox cpio smartmontools
```

busybox and cpio are only needed for root filesystem payloads,
smartmontools only for the GUI's SMART view.

---

## Step 2 — Get DriveStage

```bash
tar xzf drivestage-0.6.0.tar.gz
cd drivestage-0.6.0
```

or

```bash
git clone https://git.dcos.net/dcosnet/DriveStage.git
cd DriveStage
```

---

## Step 3 — Find the USB drive

```bash
lsblk -o NAME,SIZE,TRAN,RM,MODEL,MOUNTPOINTS
```

Pick the line whose size, `usb` transport and model match your stick,
for example `sdb`. **Check it twice: the next step erases it.** The
engine refuses disks that hold your system's mounts or swap, but it
cannot tell one USB stick from another.

---

## Step 4 — Provision the drive

```bash
sudo ./scripts/blkstage.sh setup /dev/sdX
```

The engine:

1. asks you to type the device name (`sdb`) to confirm;
2. unmounts the drive and wipes its signatures;
3. creates a GPT with an ESP (FAT32, 512 MiB), a BIOS boot partition
   (1 MiB) and the payload partition (ext4, the rest);
4. installs GRUB for UEFI (`x86_64-efi`) and BIOS (`i386-pc`) without
   touching your machine's firmware boot entries;
5. writes the auto-scan `grub.cfg` and the payload folders;
6. flushes and unmounts the drive.

Sizes, labels and the UEFI menu can be changed with environment
variables; see `./scripts/blkstage.sh --help`.

---

## Step 5 — Add payloads

### With `deploy`

```bash
sudo ./scripts/blkstage.sh deploy /dev/sdX ~/Downloads/ubuntu-24.04-desktop-amd64.iso
sudo ./scripts/blkstage.sh deploy /dev/sdX ~/Downloads/archlinux-2026.08.01-x86_64.iso
sudo ./scripts/blkstage.sh deploy /dev/sdX ~/Downloads/my-rootfs.tar.zst
```

`deploy` checks free space, shows progress, extracts tarballs and
prepares root filesystems for boot. Ctrl-C stops it cleanly: the
partial file is removed and the drive unmounted.

### By hand

```bash
sudo ./scripts/blkstage.sh mount /dev/sdX
sudo cp ~/Downloads/*.iso /mnt/drivestage/payload/payloads/isos/
sudo ./scripts/blkstage.sh scan /dev/sdX     # only for tarballs and rootfs directories
sudo ./scripts/blkstage.sh umount /dev/sdX
```

### Folders on the payload partition

```
payloads/
├── isos/              .iso files, found by GRUB at boot
├── rootfs/            root filesystem directories (own kernel in boot/)
├── rootfs_tarballs/   .tar, .tar.gz, .tar.xz, .tar.zst, .tar.bz2 (extracted into rootfs/)
└── images/            .img / .raw disk images: stored and listed, not booted
```

---

## Step 6 — Check what is on it

```bash
sudo ./scripts/blkstage.sh list /dev/sdX
```

```
[*] Registered payloads on this drive:

  ISOs:
    ubuntu-24.04-desktop-amd64.iso      5.7G
    archlinux-2026.08.01-x86_64.iso     1.2G

  RootFS Tarballs:
    my-rootfs.tar.zst                   310M

  Extracted RootFS:
    my-rootfs                           1.1G
```

---

## Step 7 — Boot

Every command has already unmounted the drive, so you can unplug it.
Boot a machine from it (BIOS or UEFI). The menu looks like this:

```
  ====================================================
    DriveStage  —  Auto-Scan Payload Menu
    Partition UUID: a1b2c3d4-5678-90ef-1234-567890abcdef
  ====================================================

  archlinux-2026.08.01-x86_64.iso  [arch]
  ubuntu-24.04-desktop-amd64.iso  [casper]
  my-rootfs  [rootfs]
  UEFI firmware settings
  Reboot system
  Halt system
```

Press `c` at the menu for the GRUB command line.

---

## Optional — the GUI

```bash
cargo build --release          # Rust 1.88 or newer
./target/release/drivestage-gui
```

Setup, Payloads (drag and drop), Bootloader, Menu Editor and
Diagnostics pages. It asks for your sudo password when it needs it. See
[`gui/README.md`](gui/README.md).

---

## Troubleshooting

### "Refusing: '/dev/sdX' backs mounted filesystem ..."

That disk carries one of your system's mounts. Run `lsblk` again and
pick the USB drive.

### "Refusing ... holds active swap" or "... is open"

The disk has active swap, or a LUKS/LVM/RAID device built on it. Close
it (`swapoff`, `cryptsetup close`, `vgchange -an`) or pick another
drive.

### An ISO is missing from the menu

It must be directly in `payloads/isos/` and end in `.iso`, `.ISO` or `.Iso`.
`list` shows what the drive holds.

### An ISO does not boot

DriveStage recognises 30+ distro families by filename; others boot
through the ISO's own `loopback.cfg`. If neither works, add an entry to
`boot/grub/custom.cfg` (the GUI's Menu Editor checks it with
`grub-script-check` before saving). Alpine ISOs cannot boot from a file
on another filesystem; their entry says so.

### A rootfs shows "[rootfs: not prepared]"

It has no kernel in `<dir>/boot`, or was copied by hand: run `scan`.
Directory names may only use letters, digits, `.`, `_`, `+` and `-`.

### Mac

GRUB is installed as `/EFI/BOOT/BOOTX64.EFI`. Hold Option at startup
and choose "EFI Boot".

---

## Next steps

- [`README.md`](README.md) — features, safety, layout
- [`BLOG.md`](BLOG.md) — design notes
- `./scripts/blkstage.sh --help` — every command and variable
