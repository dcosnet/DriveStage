# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.6.0] - 2026-12-25

Verified on loop devices and in QEMU: `test_loop_device.sh` (17 checks),
`test_qemu_boot.sh` (a rootfs payload boots under SeaBIOS, OVMF UEFI, and
OVMF through systemd-boot), the GUI's end-to-end runner test
(`live_engine_flow`) and the edge-case runs listed in `QA_REPORT.md`.

### Added
- Root filesystem payloads boot. `deploy` and `scan` build a DriveStage initramfs per rootfs on the host (host busybox plus the storage/ext4 modules of the rootfs's own kernel); it mounts the payload partition by UUID, bind-mounts the directory and switch_roots into it. GRUB entries come from `<dir>/.drivestage/boot.cfg`; unprepared directories show as "[rootfs: not prepared]" with instructions. Extra kernel arguments: `<dir>/.drivestage/cmdline`, appended to `rw`
- `bootloader <device> <grub|systemd-boot|limine|refind>`: systemd-boot, Limine (8+) and rEFInd become the UEFI menu with one entry that chainloads the DriveStage GRUB at `/EFI/drivestage/grubx64.efi`; `grub` switches back. BIOS boot always stays GRUB. `setup` takes `UEFI_MENU` for the same choice
- `status <device>`: installed UEFI loader, BIOS loader, chainload GRUB and grub.cfg as key=value lines
- GUI helper commands: `inventory` (TSV payload list), `remove` (one payload, confined to the payload folders), `read-custom` / `write-custom` (custom.cfg, checked with `grub-script-check`, installed atomically)
- `DS_PROGRESS=1` prints `@@progress N T label` step lines; `deploy` reports rsync progress
- `GRUB_UEFI` / `GRUB_BIOS` select the GRUB targets; `NO_COLOR` disables colour
- `.tar.bz2` rootfs tarballs; a tarball with a single top-level directory is extracted without it; a tarball newer than its extraction is extracted again
- `scripts/test_qemu_boot.sh`: builds a test rootfs from a host kernel and boots it from a DriveStage loop image in QEMU (BIOS, UEFI, UEFI via systemd-boot); also checks that `cmdline` arguments reach the kernel
- GUI: engine-driven setup with step progress and Cancel; payload queue for dropped and picked files with copy progress and Cancel; delete confirmation; UEFI menu page with live drive status; menu editor shows `grub-script-check` messages; diagnostics partitions table with UUIDs and SMART status bits explained; device list refreshes every 3 s while idle; closing the window cancels a running job and waits for cleanup
- GUI privilege detection: root, passwordless sudo, or a password prompt that is checked before use and reports a wrong password
- `DRIVESTAGE_ALLOW_LOOP=1` lists loop devices in the GUI (testing with image files)

### Changed
- Disk images are stored and listed, not booted: a whole-disk image needs its own partition table and bootloader, which a menu entry cannot start. The menu shows them in one information entry with a `dd` hint, and `deploy` says so
- The engine refuses any disk with a system mount or active swap on any partition or stacked device (LUKS, LVM), and before wiping refuses open LUKS/LVM/RAID/multipath holders and unmounts the disk's other mounts
- Flushing is scoped to the drive (`sync -f` on its filesystem, `blockdev --flushbufs`) instead of a global `sync`, which could stall for minutes behind unrelated host I/O
- `parted` is optional: the partition table is re-read with `partprobe`, else `partx -u`, else `blockdev --rereadpt`
- The GUI runs every drive operation through the engine; its own partitioning, GRUB and config-writing code is gone (`core/config_gen.rs` removed)
- The GUI finds the engine at `$DRIVESTAGE_SH`, `/usr/lib/drivestage/blkstage.sh`, or writes its built-in copy to a private 0700 directory; it never searches the current directory
- Install prefix `/usr` (`make install`: `/usr/bin/drivestage`, `/usr/bin/drivestage-gui`, `/usr/lib/drivestage/blkstage.sh`)
- Minimum Rust 1.88; unused dependencies removed (anyhow, sysinfo, tokio-stream, uuid, once_cell, regex); iced and iced_aw build with only the features used
- The drive README describes rootfs, tarballs and images as they behave; the unused `payloads/overlay/` folder is no longer created
- Help text, README, QUICKSTART, BLOG, gui/README, SECURITY and CONTRIBUTING rewritten against the code

### Fixed
- Ctrl-C or SIGTERM during `deploy` could leave rsync running detached and the drive mounted; children now run in their own process group, are stopped and reaped, the partial file is removed and the drive unmounted (exit 130/143)
- A world-writable `/etc/drivestage.conf` (mode 646/606) passed the safety check and was sourced as root; group- or other-writable files and symlinks are refused
- A failure inside `$(...)` did not stop the engine (bash does not pass `set -e` into command substitutions): when the payload mount failed, the ESP was mounted at the host's `/boot/efi` (empty path + `/boot/efi`). The engine sets `inherit_errexit` (bash 4.4+ is required now) and the ESP mount refuses any payload path that is not a mounted directory
- Operating on one drive unmounted another drive left mounted with `mount`/`shell` (the shared mountpoint was unmounted unconditionally); only the drive's own mounts are released now, and the engine refuses to mount over a mountpoint that holds another drive, naming it
- The concurrent-run message advised deleting the lock file, which would let two runs proceed at once; the lock is released by the kernel when its holder exits
- `rootfs` kernel lookup failed `deploy` under `set -e` when a rootfs had no kernel
- `inventory` and `list` split filenames containing spaces
- `read-custom` exited 1 on a drive without custom.cfg; a comment-only custom.cfg was rejected by `grub-script-check` ("contains no commands")
- `Makefile`: `install` looked for the GUI binary in `gui/target` (the workspace builds into `target/`); `dist` depended on a stale `gui/Cargo.lock`
- GUI: wrapping every page in a scrollable crashed the software renderer; only Setup scrolls, and it scrolls to the progress bar when a run starts
- GUI: the "saved" badge showed before anything was loaded; symbol glyphs render in the monospace font
- CI: MSRV job used Rust 1.75 (the dependencies need 1.88); Dependabot watched `/gui` instead of the workspace lockfile

## [0.5.1] - 2026-12-18

Verified end to end on a loop device and in QEMU (OVMF UEFI and SeaBIOS):
setup → deploy → list → scan → boot GParted Live from its ISO file, both
firmware types. `scripts/test_loop_device.sh` passes all 17 checks.

### Fixed
- `setup` failed on every drive: the default ESP label `DRIVESTAGE-EFI` is 14 characters and FAT32 allows 11, so `mkfs.fat` aborted after partitioning. Default is now `DSTAGE-EFI`; the engine (`check_labels`) and the GUI Setup page reject over-long or invalid labels before touching the disk. Drives made with the old label are still recognized
- GRUB menu was always empty: the boot-time scan used `*.[iI][sS][oO]` globs, but GRUB wildcards have no bracket classes, so nothing matched. Each extension case is now listed explicitly
- Every ISO was detected as "unknown": `regexp --quiet --ignore-case` is not valid GRUB syntax. Detection now uses case-insensitive bracket patterns, and the basename extraction uses GRUB's `--set=1:var` ERE form
- Distro family checks with `[ a ] || [ b ]` were a GRUB syntax error (GRUB's `[` has no `||` chaining) — replaced with single `regexp '^(a|b|c)$'` tests; the generated `grub.cfg` now passes `grub-script-check`
- Menu entries booted the wrong file: inside a `menuentry` body `$1` is the entry title, so `set iso_path="$1"` pointed at the title. Entries now use `$2` (and `$3` for the RHEL-family distro name, which was never passed)
- Mount helpers printed progress to stdout while callers captured stdout as the mountpoint, so `setup`/`deploy`/`scan`/`list`/`shell` built paths from log text. Progress now goes to stderr, and an existing mount is reused at its real location
- `list` aborted under `set -e` on the first payload (`((found++))` with found=0), and `list`/`scan` never counted anything because `globs=($flags)` glob-expanded `*.iso` against the current directory
- `unmount_all` aborted under `pipefail` when a partition was not mounted (findmnt exits 1)
- `shell` unmounted the drive on exit despite the help saying it would not
- UEFI `grub-install` (engine and GUI) wrote a boot entry into the HOST's firmware NVRAM — now `--no-nvram`
- Alpine entries dropped into Alpine's emergency shell: Alpine's initramfs cannot boot from an ISO file on another filesystem. The entry now explains this instead of failing
- "Drop to GRUB command line" ran a bogus `configfile (cmdpath)`; replaced by "UEFI firmware settings" (`fwsetup`, EFI only) — `c` at the menu still opens the command line
- GUI Menu Editor, Bootloader page and Setup's non-GRUB install read and wrote the empty host directory `/mnt/drivestage/payload` (the engine unmounts on exit), so "Saved." could mean "written to the host". They now mount the drive through the engine first and report errors; payload refresh no longer ignores mount failures and handles `loop`/`nvme`/`mmcblk` naming
- GUI Eject used `umount /dev/sdX?*`; it now calls the engine's `umount`
- `make` refused every target ("missing separator"): Makefile recipes were indented with spaces instead of tabs
- `test_loop_device.sh`: attached the image without `-P` (no partition nodes), grepped `boot/grub.cfg` instead of `boot/grub/grub.cfg`, failed `list` checks through SIGPIPE under pipefail, and leaked a mounted loop device on failure

### Added
- Engine `mount <device>` / `umount <device>` subcommands (used by the GUI)
- `test_loop_device.sh` now checks `grub.cfg` with `grub-script-check`, deploys and lists a payload, and exercises `umount`

### Changed
- systemd-boot, Limine and rEFInd are labelled **experimental** in the GUI: none of them can loop-mount ISO files (and systemd-boot cannot read the ext4 payload partition), so their generated entries do not boot deployed ISOs. GRUB2 remains the supported loader
- Rootfs-directory entries are labelled experimental: the kernel mounts the whole payload partition as `/`, so a rootfs in a subdirectory only boots if its initramfs can switch_root into it. Dropped the non-existent `systemd.post_install` option

## [0.5.0] - 2026-11-29 (never released; superseded by 0.5.1)

### Added
- Device selection panel in the GUI — sidebar lists candidate removable drives (path, model, size, transport, mounted warning) and drives every page; selection now survives device refreshes (tracked by path, not list index)
- Partition layout configuration in the Setup page — ESP size, BIOS boot size, and payload partition size (fill remaining disk or fixed GiB), all validated against the selected drive's capacity before provisioning
- Visual layout preview in the Setup page — proportional stacked bar (ESP / BIOS boot / Payloads / unallocated) with legend, validation errors, and a warning for tight ESPs
- `PAYLOAD_SIZE_MB` engine env var — give the payload partition a fixed size (MiB); 0 (default) keeps the previous fill-all-remaining-space behavior; oversubscribed layouts are rejected with a clear error
- 8 unit tests covering layout computation, validation bounds, and size formatting

### Changed
- GUI passes `BIOS_BOOT_SIZE_MB` and `PAYLOAD_SIZE_MB` through to the engine alongside the existing `ESP_SIZE_MB`
- Setup completes with an automatic device-list refresh so the new layout shows up immediately
- Dismissible error banner across the top of the window; Refresh button shows a scanning state
- Size inputs keep partial text while typing (previously any non-numeric input silently reset to 512)

### Fixed
- Sudo password prompt was unreachable — `Authenticate` set the flag but no modal was ever rendered, so machines without cached sudo credentials could not run any privileged operation. Added a masked-password modal (Enter submits, Cancel dismisses); `Clear sudo` now actually clears the session instead of reopening the prompt
- Payload list rows were not clickable — `Select` existed but nothing emitted it, making Delete unusable. Rows are now selectable buttons and Delete is enabled only when a row is selected
- Diagnostics page told users to "click Refresh" with no Refresh button — added one next to the view tabs
- Menu editor no longer silently ignores Load with no drive selected
- `blkstage.sh` now writes partition types as full GPT GUIDs instead of short hex codes (`EF00`/`EF02`/`8300`) — util-linux ≥ 2.42 sfdisk rejects the short forms, which made `setup` fail on current distros
- Ctrl-C during `clean`/`setup` is honored immediately again: signal traps now exit at once, and the EXIT cleanup no longer waits up to 30 s per missing partition node (`unmount_all` on a blank drive used to hang for ~60 s before responding)

### Changed (UI polish)
- Payload / Bootloader / Menu Editor / Diagnostics buttons now use the shared theme styles (primary/secondary/destructive) instead of stock gray
- Deploying payloads shows progress state; stale selection and errors clear on successful refresh

## [0.4.0] - 2026-08-29

### Added
- DriveStage project naming — the prior codename carried a trademark conflict; the rename is deliberate and complete across source, docs, install paths, partition labels, GRUB cfg identifiers, env vars, lock files, and git remote URL
- BlkStage is the formal name for the internal bash backend (the `blkstage.sh` engine)
- Internal `PAYLOAD_CATEGORIES` table in the bash engine — single source of truth for both `list_payloads` and `scan_payloads` summary (eliminates 4 near-duplicate if-compgen+for blocks)
- `is_critical_mount()` helper in the bash engine — single `case` statement replaces the inner `for cm in $critical_mounts; do if [[ ... ]]; fi; done` loop in `guard_root_disk`
- `install_grub2()` and `resolve_install_argv()` helpers in `gui/src/core/bootloader.rs` — step-down dispatch replaces the nested if-then-return + match-with-inline-early-return pattern
- Iterator-chain form of `is_disk_safe_to_wipe()` in `gui/src/core/disk.rs` — single expression replaces nested for-loop+if

### Changed
- Public project name: BootPrep → DriveStage
- Internal backend name: (informal) → BlkStage (formal)
- Engine file: `scripts/bootprep.sh` → `scripts/blkstage.sh` (and `gui/assets/blkstage.sh`)
- GUI binary: `bootprep-gui` → `drivestage-gui`
- Install path: `/usr/local/lib/bootprep/` → `/usr/local/lib/drivestage/`
- Mount base: `/mnt/bootprep` → `/mnt/drivestage`
- Config file: `/etc/bootprep.conf` → `/etc/drivestage.conf`
- Lock file: `/var/lock/bootprep.lock` → `/var/lock/drivestage.lock`
- Env var: `BOOTPREP_SH` → `DRIVESTAGE_SH`
- Partition labels: `BOOTPREP` / `BOOTPREP-EFI` → `DRIVESTAGE` / `DRIVESTAGE-EFI`
- GRUB cfg identifiers: `mb_iso_entry` / `mb_rootfs_entry` / `mb_payload_uuid` → `ds_iso_entry` / `ds_rootfs_entry` / `ds_payload_uuid`
- Extraction marker: `.mb_extracted` → `.ds_extracted`
- iced application id: `dev.bootprep.gui` → `dev.drivestage.gui`
- Git remote URL: `dcosnet/BootPrep` → `dcosnet/DriveStage`
- `check_commands` GRUB binary check uses step-down `command -v ... || command -v ... || missing+=(...)` instead of an `if ! cmd1 && ! cmd2; then` block
- `grub_install_cmd` uses step-down `command -v ... && { printf ...; return; }` instead of `if/elif/else` cascade
- `unmount_all` consolidates inline `p1`/`p3` resolution into a single `for p in` step-down
- `bootloader.rs::install` reordered to a clean step-down sequence: GRUB2 dispatch → resolve argv → run → generate configs
- `is_disk_safe_to_wipe` rewritten as a single iterator-chain expression with `flat_map().any()` instead of nested `for c in &disk.children { for m in &c.mountpoints { if critical_mounts.iter().any(...) { return false; } } }`
- LICENSE extended with a Project Naming section documenting DriveStage + BlkStage
- Author email `info@dcos.net` added to all author references (docs, source comments, Cargo manifests, LICENSE, GUI about panel)
- BLOG.md phrasing updated: "accumulated workarounds" → "accumulated design constraints of that era"

### Removed
- Stale reference to `emit_iso_menuentry` function in README.md (the function was removed in v0.2.0 per QA-8)
- Stale "v0.2.0 experimental" warning in README.md (superseded by v0.4.0)

### Security
- No new findings. The trademark conflict motivating the rename did not involve any code-execution or privilege-escalation vector.

## [0.3.0] - 2026-08-14

### Added
- Bootloader config generation for non-GRUB2 bootloaders — systemd-boot (`loader.conf` + entry stubs), Limine (`limine.conf`), and rEFInd (`refind.conf`) are now automatically generated from discovered payloads after binary install
- New `gui/src/core/config_gen.rs` module — table-driven config generation with distro detection and filename sanitization
- Loop device smoke test (`scripts/test_loop_device.sh`) — end-to-end test on a sparse loop device covering setup → list → clean with partition, mount, grub.cfg, and BOOTX64.EFI verification
- cargo-audit step in CI workflow — security vulnerability scanning via rustsec/audit-check
- Expanded Rust unit test suite — 16 tests across `disk.rs`, `payload.rs`, and `config_gen.rs` covering parse_lsblk_size, NVMe JSON parsing, is_disk_safe_to_wipe, is_tarball_ext, kind_rank ordering, payload size formatting, config generation, and distro detection

### Changed
- Bootloader install now generates config files automatically after binary install for non-GRUB2 bootloaders
- BootloaderPage UI shows config generation status in the install completion message
- GRUB2 install message clarifies it uses boot-time auto-scan (no host-side config needed)

### Fixed
- Non-GRUB2 bootloaders previously installed binaries but generated no config files — now fully functional

## [0.2.0] - 2026-08-14

### Added
- Boot-time auto-scan grub.cfg — GRUB discovers payloads at boot, no host-side scan required for ISOs
- Bootloader switcher in GUI (GRUB2, systemd-boot, Limine, rEFInd)
- Custom menuentry editor in GUI
- Drive diagnostics tab (SMART, partition table, filesystem info)
- `--version` flag on the bash script
- `grub_install_cmd()` resolver — handles grub-install vs grub2-install naming
- LVM/LUKS/mdadm detection in guard_root_disk via lsblk PKNAME chain
- Cleanup trap on EXIT/INT/TERM
- Flock-based concurrent invocation protection
- Free-space check before rsync in deploy_payload
- .mb_extracted idempotency marker for tarball extraction
- test_distro_detection.sh — 30 distro pattern tests
- CI/CD pipeline (GitHub Actions)
- CONTRIBUTING.md, CODE_OF_CONDUCT.md, SECURITY.md, CODEOWNERS
- Makefile with dist/release targets
- Root Cargo.toml workspace manifest

### Changed
- GRUB install failures are now fatal (prevents unbootable drives)
- GRUB regexp cascade is now case-insensitive (--ignore-case)
- unmount_all is now recursive (umount -R)
- ESP no longer sets LegacyBIOSBootable GPT attribute
- check_commands now verifies wipefs, blockdev, partprobe, udevadm
- CONF_FILE sourcing now validates ownership and mode
- Fedora install instructions: added grub2-tools, grub2-common
- Arch install instructions: replaced non-existent pcboot with efibootmgr
- Cargo.toml repository URL corrected to dcosnet/BootPrep (renamed to dcosnet/DriveStage in v0.4.0)
- Rust list_payloads refactored to table-driven approach
- Rust PayloadKind now derives Copy, PartialEq, Eq

### Fixed
- LICENSE typo "grantsofar" → "granted, free of charge"
- GRUB --checkpoint=.100 → --checkpoint=100 --checkpoint-action=dot
- Cargo.toml placeholder repo URL
- Missing test_distro_detection.sh (was referenced in README but didn't exist)

### Security
- guard_root_disk now detects LVM/LUKS/mdadm-backed root filesystems
- CONF_FILE now requires root ownership and mode 0644 or stricter
- Sudo password wrapped in Zeroizing<String> (zeroized on drop)

## [0.1.0] - 2026-08-14

### Added
- Initial release
- Single-file bash engine (bootprep.sh at the time; renamed to blkstage.sh in v0.4.0) with 6 subcommands: setup, deploy, scan, list, shell, clean
- GPT partition layout: ESP (FAT32) + BIOS Boot (1MB) + Payloads (ext4)
- Dual-target GRUB2 install (x86_64-efi + i386-pc)
- Boot-time auto-scan grub.cfg with 30+ distro patterns
- Rust + Iced GUI companion app (experimental)
- Dark tech utility theme
- README.md, QUICKSTART.md, BLOG.md, LICENSE
