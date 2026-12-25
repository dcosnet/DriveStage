#!/usr/bin/env bash
# ============================================================================
# blkstage.sh  —  DriveStage Engine (BlkStage)
# ----------------------------------------------------------------------------
# A Linux-native multi-payload USB toolkit. Inspired by Easy2Boot and RMPrepUSB
# (Steve Si, https://easy2boot.xyz); implemented from scratch for the ext4
# and UEFI era. No code derived from those projects.
#
# Layout created on the target drive:
#   [ Drive: /dev/sdX or /dev/nvmeXn1 ]
#   ├─ Partition 1: ESP            (FAT32, ~512MB)  -> /boot/efi   (UEFI GRUB)
#   ├─ Partition 2: BIOS Boot      (unformatted, 1MB)              (GRUB GPT)
#   └─ Partition 3: Payloads       (ext4, remainder) -> /payloads  (ISOs/tars)
#
# Subcommands:
#   setup    <device>          Partition + format + install GRUB + create dirs
#   deploy   <device> <file>   Copy a .iso / .tar / .img payload (extract tarballs)
#   scan     <device>          Extract tarballs + refresh auto-scan grub.cfg UUID
#   list     <device>          Show registered payloads and sizes
#   shell    <device>          Mount partitions and open a helper shell
#   mount    <device>          Mount payload + ESP and leave them mounted
#   umount   <device>          Release all DriveStage mounts on <device>
#   bootloader <device> <grub|systemd-boot|limine|refind>
#                              Pick the UEFI menu (non-GRUB menus chainload
#                              the DriveStage GRUB, which boots the ISOs)
#   status   <device>          Report the installed UEFI and BIOS loaders
#   inventory/remove/read-custom/write-custom  GUI helpers (see --help)
#   clean    <device>          Wipe partition table (DESTRUCTIVE)
#
# Usage:
#   sudo ./blkstage.sh setup /dev/sdX
#   sudo ./blkstage.sh deploy /dev/sdX ./ubuntu-24.04.iso
#   sudo ./blkstage.sh scan   /dev/sdX
#
# Requires: bash 4.4+, util-linux (sfdisk, wipefs, blkid, findmnt, lsblk,
#           blockdev), mkfs.fat, mkfs.ext4, grub-install, rsync, tar, udevadm
#
# Author: Jeremy Anderson <info@dcos.net>
# License: MIT
# ============================================================================

set -euo pipefail
# Make a failure (including die) inside $(...) stop the caller as well:
# many helpers return paths through command substitution.
shopt -s inherit_errexit
shopt -s nullglob
shopt -s extglob

# ----------------------------------------------------------------------------
# Configuration (override via environment or /etc/drivestage.conf)
# ----------------------------------------------------------------------------
ESP_SIZE_MB="${ESP_SIZE_MB:-512}"
BIOS_BOOT_SIZE_MB="${BIOS_BOOT_SIZE_MB:-1}"
PAYLOAD_LABEL="${PAYLOAD_LABEL:-DRIVESTAGE}"
ESP_LABEL="${ESP_LABEL:-DSTAGE-EFI}"
MOUNT_BASE="${MOUNT_BASE:-/mnt/drivestage}"
CONF_FILE="${CONF_FILE:-/etc/drivestage.conf}"
GRUB_UEFI="${GRUB_UEFI:-1}"
GRUB_BIOS="${GRUB_BIOS:-1}"
UEFI_MENU="${UEFI_MENU:-grub}"
DS_PROGRESS="${DS_PROGRESS:-0}"
DS_VERSION="0.6.0"

# EFI path (on the ESP) of the GRUB that the systemd-boot, Limine and rEFInd
# menus chainload. Only GRUB can loop-mount ISO files, so every UEFI menu
# ends up here.
DS_GRUB_EFI="EFI/drivestage/grubx64.efi"

# Load the optional config only when it is a regular file (not a symlink)
# owned by root and not writable by group or others: it runs as root.
if [[ -r "$CONF_FILE" ]]; then
    _owner="$(stat -c %u "$CONF_FILE" 2>/dev/null || echo 1)"
    _mode="$(stat -c %a "$CONF_FILE" 2>/dev/null || echo 777)"
    if [[ -f "$CONF_FILE" && ! -L "$CONF_FILE" && "$_owner" == 0 \
          && "$_mode" =~ ^[0-7]{3,4}$ ]] && (( (8#$_mode & 8#022) == 0 )); then
        # shellcheck disable=SC1090  # CONF_FILE is intentionally dynamic; validated above.
        source "$CONF_FILE"
    else
        echo "[!] Skipping unsafe config file (owner=$_owner mode=$_mode): $CONF_FILE" >&2
    fi
    unset _owner _mode
fi

# ----------------------------------------------------------------------------
# Logging / pretty output
# ----------------------------------------------------------------------------
if [[ -t 1 && -z "${NO_COLOR:-}" ]]; then
    C_RED=$'\033[0;31m'; C_GREEN=$'\033[0;32m'; C_YELLOW=$'\033[1;33m'
    C_BLUE=$'\033[0;34m'; C_BOLD=$'\033[1m';    C_DIM=$'\033[2m';  C_NC=$'\033[0m'
else
    C_RED=""; C_GREEN=""; C_YELLOW=""; C_BLUE=""; C_BOLD=""; C_DIM=""; C_NC=""
fi

log_info()  { printf '%s[+]%s %s\n' "$C_GREEN" "$C_NC" "$*"; }
log_warn()  { printf '%s[!]%s %s\n' "$C_YELLOW" "$C_NC" "$*"; }
log_error() { printf '%s[-]%s %s\n' "$C_RED" "$C_NC" "$*" >&2; }
log_step()  { printf '%s[*]%s %s\n' "$C_BLUE" "$C_NC" "$*"; }
log_dim()   { printf '%s%s%s\n' "$C_DIM" "$*" "$C_NC"; }

die()  { log_error "$*"; exit 1; }
abort(){ log_error "$*"; exit 130; }

# Machine-readable progress for the GUI (DS_PROGRESS=1): "@@progress N T label".
progress() {
    [[ "$DS_PROGRESS" == 1 ]] && printf '@@progress %s %s %s\n' "$1" "$2" "$3"
    return 0
}

# Run a long child (rsync, tar) in the background and wait for it, so an
# INT/TERM trap runs at once instead of bash deferring it until the child
# finishes. setsid gives the child its own process group: rsync forks helper
# processes, and stop_child signals and waits for all of them, so no process
# keeps a file open on the drive when cleanup unmounts it.
_ds_child=""
run_child() {
    local rc=0
    setsid "$@" &
    _ds_child=$!
    wait "$_ds_child" || rc=$?
    _ds_child=""
    return "$rc"
}

stop_child() {
    # Every background job, not only $_ds_child: a signal that lands between
    # "setsid ... &" and "_ds_child=$!" must still stop the new child.
    local -a pids
    # shellcheck disable=SC2207
    pids=($(jobs -p))
    [[ -n "$_ds_child" ]] && pids+=("$_ds_child")
    (( ${#pids[@]} )) || return 0
    local p wd
    for p in "${pids[@]}"; do
        kill -TERM -- "-$p" 2>/dev/null || kill -TERM "$p" 2>/dev/null || true
    done
    # Reap them; a watchdog kills whatever ignores TERM for 10 seconds.
    ( sleep 10; for p in "${pids[@]}"; do kill -KILL -- "-$p" 2>/dev/null; kill -KILL "$p" 2>/dev/null; done ) &
    wd=$!
    for p in "${pids[@]}"; do
        wait "$p" 2>/dev/null || true
    done
    kill "$wd" 2>/dev/null || true
    wait "$wd" 2>/dev/null || true
    _ds_child=""
    return 0
}

# ----------------------------------------------------------------------------
# Pre-flight checks
# ----------------------------------------------------------------------------
check_root() {
    [[ $EUID -eq 0 ]] || die "Must run as root (try: sudo $0 $*)."
}

# Filesystem labels are validated before anything touches the disk:
# FAT32 allows at most 11 characters, ext4 at most 16 bytes. Checking first
# keeps mkfs.fat from failing half-way through setup and leaving a
# partitioned but unformatted drive.
check_labels() {
    (( ${#ESP_LABEL} >= 1 && ${#ESP_LABEL} <= 11 )) \
        || die "ESP_LABEL '$ESP_LABEL' must be 1-11 characters (FAT32 limit)."
    [[ "$ESP_LABEL" =~ ^[A-Za-z0-9_-]+$ ]] \
        || die "ESP_LABEL '$ESP_LABEL' may only contain letters, digits, '-' and '_'."
    local plen
    plen="$(printf '%s' "$PAYLOAD_LABEL" | wc -c)"
    (( plen >= 1 && plen <= 16 )) \
        || die "PAYLOAD_LABEL '$PAYLOAD_LABEL' must be 1-16 bytes (ext4 limit)."
}

check_commands() {
    # Required utilities — all standard Linux tooling. Anything missing
    # produces a single consolidated error with per-distro install hints.
    local -a required=(
        sfdisk mkfs.fat mkfs.ext4 blkid findmnt lsblk tar rsync
        wipefs blockdev udevadm
    )
    local missing=()
    local cmd
    for cmd in "${required[@]}"; do
        command -v "$cmd" >/dev/null 2>&1 || missing+=("$cmd")
    done

    # GRUB install binary has two names across distros — accept either.
    # Step-down resolution in grub_install_cmd() picks the right one at use time.
    command -v grub-install  >/dev/null 2>&1 \
        || command -v grub2-install >/dev/null 2>&1 \
        || missing+=("grub-install (or grub2-install on Fedora)")

    (( ${#missing[@]} )) || return 0
    die "Missing required commands: ${missing[*]}\n" \
        "  Debian/Ubuntu: apt install dosfstools e2fsprogs grub-pc-bin grub-efi-amd64-bin util-linux rsync tar\n" \
        "  Fedora:        dnf install dosfstools e2fsprogs grub2-pc grub2-efi-x64 grub2-tools util-linux rsync tar\n" \
        "  Arch:          pacman -S dosfstools e2fsprogs grub util-linux rsync tar"
}

# Ask the kernel to re-read <disk>'s partition table and wait for udev.
# Step-down: partprobe (parted), partx (util-linux), then blockdev.
reread_partitions() {
    local disk="$1"
    if command -v partprobe >/dev/null 2>&1 && partprobe "$disk" 2>/dev/null; then
        :
    elif partx -u "$disk" 2>/dev/null; then
        :
    else
        blockdev --rereadpt "$disk" 2>/dev/null || true
    fi
    udevadm settle 2>/dev/null || true
}

# Resolve the correct GRUB install binary name for this system.
# Step-down order: Debian/Ubuntu name first, then Fedora/RHEL, then a
# deterministic default that produces a clear error if neither is present.
grub_install_cmd() {
    command -v grub-install  >/dev/null 2>&1 && { printf 'grub-install';  return; }
    command -v grub2-install >/dev/null 2>&1 && { printf 'grub2-install'; return; }
    printf 'grub-install'   # let it fail with a clear error
}

# ----------------------------------------------------------------------------
# Disk helpers
# ----------------------------------------------------------------------------

# Resolve a device argument to a /dev/XXX block device path.
# Resolution order (step-down, Unix philosophy):
#   1. Accept /dev/* paths as-is.
#   2. Accept /disk/by-{id,uuid,path,partlabel} symlinks via readlink.
#   3. Accept bare names (sdb, nvme0n1) by prepending /dev/.
#   4. Verify the result is a block device; abort otherwise.
resolve_device() {
    local dev="$1"
    case "$dev" in
        /dev/*)  : ;;                          # already a /dev path
        */dev/*) : ;;                          # disk/by-id/... symlink
        *)       dev="/dev/$dev" ;;             # bare name
    esac
    dev="$(readlink -f "$dev")"
    [[ -b "$dev" ]] || die "Not a block device: $dev"
    printf '%s' "$dev"
}

# Is this a whole disk (not a partition)?
is_whole_disk() {
    local dev="$1"
    # /dev/sda, /dev/nvme0n1, /dev/mmcblk0 are whole disks
    # /dev/sda1, /dev/nvme0n1p2 are partitions
    [[ "$dev" =~ ^/dev/(sd[a-z]+|nvme[0-9]+n[0-9]+|mmcblk[0-9]+|vd[a-z]+|loop[0-9]+)$ ]]
}

# Get the partition node naming scheme for a disk.
# /dev/sda      -> /dev/sda1, /dev/sda2  (suffix is just the number)
# /dev/nvme0n1  -> /dev/nvme0n1p1        (suffix is p<number>)
# /dev/mmcblk0  -> /dev/mmcblk0p1        (suffix is p<number>)
part_prefix() {
    local disk="$1"
    case "$disk" in
        /dev/nvme*|/dev/mmcblk*|/dev/loop*) printf '%sp' "$disk" ;;
        *)                                   printf '%s'  "$disk" ;;
    esac
}

# Total size of a block device in megabytes (integer).
disk_size_mb() {
    local disk="$1"
    local bytes
    bytes="$(blockdev --getsize64 "$disk")"
    echo $(( bytes / 1024 / 1024 ))
}

# List candidate removable disks for interactive selection.
list_removable_disks() {
    local name path size_gb
    log_step "Detecting removable/USB candidate disks:"
    printf '  %-12s %-10s %-12s %s\n' "DEVICE" "SIZE" "TRANSPORT" "MODEL"
    printf '  %-12s %-10s %-12s %s\n' "------" "----" "---------" "-----"
    for path in /sys/block/*; do
        name="$(basename "$path")"
        case "$name" in
            loop*|ram*|sr*) continue ;;
        esac
        # Read transport / model / size directly. `cat`/`ls` over /sys is
        # safe here — entries are kernel-controlled and have known shapes.
        local rm tran model size_bytes
        rm="$(cat "$path/removable" 2>/dev/null || echo 0)"
        tran="$(readlink -f "$path/device" 2>/dev/null | sed 's|.*/||' || echo '?')"
        model="$(tr -d ' ' < "$path/device/model" 2>/dev/null || echo '?')"
        size_bytes="$(blockdev --getsize64 "/dev/$name" 2>/dev/null || echo 0)"
        size_gb="$(awk "BEGIN{printf \"%.1f\", $size_bytes/1024/1024/1024}")"
        # Show if removable OR explicitly USB transport
        if [[ "$rm" == 1 || "$tran" == *usb* || "$tran" == *mmc* ]]; then
            printf '  %-12s %-10s %-12s %s\n' "/dev/$name" "${size_gb}GB" "${tran:-?}" "${model:-?}"
        fi
    done
}

# Interactively pick a disk if none provided.
pick_disk_interactive() {
    list_removable_disks
    echo
    read -rp "Enter device to use (e.g. /dev/sdb): " dev
    [[ -n "$dev" ]] || die "No device selected."
    resolve_device "$dev"
}

# ----------------------------------------------------------------------------
# Safety guards
# ----------------------------------------------------------------------------

# Refuse to operate on the running OS disk.
# Detects plain partitions (/dev/sda3), LVM (/dev/mapper/vg-root),
# LUKS (/dev/mapper/cryptroot), mdadm (/dev/md0), and any device-mapper
# descendant by walking lsblk's parent (PKNAME) chain from each mounted
# SOURCE back to a whole-disk ancestor.
#
# Critical-mount check uses a single case statement (step-down) rather
# than a for-loop+if: pattern lists in case are the POSIX-native way to
# express "any of these prefixes match."
is_critical_mount() {
    case "$1" in
        /|/boot|/boot/efi|/usr|/var|/home|/etc|/efi|/opt|/srv) return 0 ;;
        /boot/*|/usr/*|/var/*|/home/*|/etc/*|/efi/*|/opt/*|/srv/*) return 0 ;;
        *)                                                          return 1 ;;
    esac
}

guard_root_disk() {
    local disk="$1" node m sw
    local -a swaps=()
    mapfile -t swaps < <(swapon --noheadings --raw --show=NAME 2>/dev/null || true)
    # lsblk lists the disk, its partitions and everything stacked on them
    # (LUKS, LVM, md), with full paths, so a root filesystem on
    # /dev/mapper/... is traced back to the disk that holds it.
    while read -r node; do
        [[ -n "$node" ]] || continue
        while read -r m; do
            [[ -n "$m" ]] || continue
            if is_critical_mount "$m"; then
                die "Refusing: '$disk' backs mounted filesystem '$m' (likely your OS disk)."
            fi
        done < <(findmnt -nro TARGET --source "$node" 2>/dev/null || true)
        for sw in "${swaps[@]}"; do
            if [[ -n "$sw" && "$(readlink -f "$sw")" == "$(readlink -f "$node")" ]]; then
                die "Refusing: '$disk' holds active swap ($node). Run swapoff first."
            fi
        done
    done < <(lsblk -nrpo NAME "$disk" 2>/dev/null || true)
    return 0
}

# Before a wipe: unmount every filesystem on the disk (desktop automounts
# included) and refuse while LUKS/LVM/RAID devices are still open on it.
release_for_wipe() {
    local disk="$1" node type m
    unmount_all "$disk" 2>/dev/null || true
    while read -r node type; do
        [[ -n "$node" ]] || continue
        case "$type" in
            crypt|lvm|raid*|dm|mpath)
                die "'$node' ($type) is open on $disk. Close it first (cryptsetup close / vgchange -an / mdadm --stop)." ;;
        esac
        while read -r m; do
            [[ -n "$m" ]] || continue
            log_dim "    unmounting $m" >&2
            umount "$m" 2>/dev/null || die "Cannot unmount $m ($node is busy). Close programs using it."
        done < <(findmnt -nro TARGET --source "$node" 2>/dev/null | tac || true)
    done < <(lsblk -nrpo NAME,TYPE "$disk" 2>/dev/null || true)
    return 0
}

confirm_destructive() {
    local disk="$1"
    local action="${2:-format}"
    echo
    log_warn "About to $action device: $disk"
    log_warn "ALL DATA ON $disk WILL BE LOST."
    local size_gb
    size_gb="$(awk "BEGIN{printf \"%.1f\", $(blockdev --getsize64 "$disk")/1024/1024/1024}")"
    printf '  Device : %s\n' "$disk"
    printf '  Size   : %s GB\n' "$size_gb"
    printf '  Model  : %s\n' "$(lsblk -ndo MODEL "$disk" 2>/dev/null || echo '?')"
    echo
    read -rp "Type the device name (e.g. $(basename "$disk")) to confirm: " confirm
    [[ "$confirm" == "$(basename "$disk")" ]] || abort "Aborted (no match)."
}

# ----------------------------------------------------------------------------
# Partitioning
# ----------------------------------------------------------------------------

wipe_signatures() {
    local disk="$1"
    log_step "Wiping existing signatures on $disk..."
    wipefs -af "$disk" 2>/dev/null || die "wipefs failed on $disk (disk may be read-only or in use)"
    dd if=/dev/zero of="$disk" bs=1M count=1 status=none conv=notrunc 2>/dev/null || true
    reread_partitions "$disk"
}

# Create the 3-partition GPT layout using sfdisk.
#   1: ESP            FAT32,  EFI System Partition type (EF00)
#   2: BIOS Boot      1 MiB,  BIOS boot type        (EF02)
#   3: Payloads       ext4,   Linux filesystem type (8300)
# PAYLOAD_SIZE_MB > 0 gives the payload partition a fixed size, leaving the
# remainder of the disk unallocated; 0 (default) fills all remaining space.
create_partitions() {
    local disk="$1"
    local total_mb
    total_mb="$(disk_size_mb "$disk")"

    local esp_sectors=$(( ESP_SIZE_MB * 1024 * 1024 / 512 ))
    local bios_sectors=$(( BIOS_BOOT_SIZE_MB * 1024 * 1024 / 512 ))
    local payload_sectors=0
    local payload_size_field=""

    # Validate sizes fit on the disk before touching the partition table.
    local payload_mb="${PAYLOAD_SIZE_MB:-0}"
    local overhead_mb=$(( ESP_SIZE_MB + BIOS_BOOT_SIZE_MB ))
    if (( payload_mb > 0 )); then
        (( overhead_mb + payload_mb <= total_mb )) || die \
            "Requested layout (${ESP_SIZE_MB} MiB ESP + ${BIOS_BOOT_SIZE_MB} MiB BIOS boot + ${payload_mb} MiB payload = $(( overhead_mb + payload_mb )) MiB) exceeds disk size (${total_mb} MiB)."
        payload_sectors=$(( payload_mb * 1024 * 1024 / 512 ))
        payload_size_field="size=${payload_sectors},"
        log_step "Payload partition: fixed ${payload_mb} MiB ($(( total_mb - overhead_mb - payload_mb )) MiB left unallocated)."
    else
        (( overhead_mb + 16 <= total_mb )) || die \
            "Disk (${total_mb} MiB) is too small for a ${ESP_SIZE_MB} MiB ESP + ${BIOS_BOOT_SIZE_MB} MiB BIOS boot partition."
    fi

    log_step "Creating GPT partition table on $disk (total ${total_mb} MiB)..."
    # Partition types are written as full GPT GUIDs rather than sfdisk's
    # short hex codes (EF00/EF02/8300) — util-linux >= 2.42 rejects the
    # short forms, while full GUIDs are accepted by every sfdisk version.
    #   ESP        C12A7328-F81F-11D2-BA4B-00A0C93EC93B
    #   BIOS boot  21686148-6449-6E6F-744E-656564454649
    #   Linux fs   0FC63DAF-8483-4772-8E79-3D69D8477DE4
    sfdisk "$disk" <<EOF
label: gpt
unit: sectors
first-lba: 2048

# ESP — UEFI System Partition (FAT32)
start=2048, size=${esp_sectors}, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name=ESP

# BIOS Boot Partition (for GRUB i386-pc embedding, unformatted)
start=$(( 2048 + esp_sectors )), size=${bios_sectors}, type=21686148-6449-6E6F-744E-656564454649, name=BIOSBOOT

# Payload Partition (ext4, holds ISOs / rootfs tarballs / images)
# size omitted -> sfdisk fills all remaining space (reserving the backup GPT)
start=$(( 2048 + esp_sectors + bios_sectors )), ${payload_size_field} type=0FC63DAF-8483-4772-8E79-3D69D8477DE4, name=PAYLOADS
EOF

    # Re-read partition table
    reread_partitions "$disk"
    sleep 1
    log_info "Partition table created."
    sfdisk -l "$disk" 2>/dev/null | sed 's/^/    /'
}

# Get the partition device node for slot N on a disk (waits for udev).
get_partition() {
    local disk="$1" n="$2"
    local prefix
    prefix="$(part_prefix "$disk")"
    local p="${prefix}${n}"
    # Wait up to 30s for udev to materialize the node
    local tries=0
    while [[ ! -b "$p" && $tries -lt 300 ]]; do
        sleep 0.1
        tries=$((tries + 1))
    done
    [[ -b "$p" ]] || die "Partition $p not found after 30s. Check dmesg or run 'partx -u $disk' manually."
    printf '%s' "$p"
}

format_partitions() {
    local disk="$1"
    local p1 p3
    p1="$(get_partition "$disk" 1)"
    p3="$(get_partition "$disk" 3)"

    log_step "Formatting ESP ($p1) as FAT32..."
    mkfs.fat -F 32 -n "$ESP_LABEL" "$p1"

    log_step "Formatting payload partition ($p3) as ext4..."
    # -F = force (in case of stale signature), -L = label, -m 1 = 1% reserved blocks
    mkfs.ext4 -F -L "$PAYLOAD_LABEL" -m 1 -O ^64bit "$p3" 2>&1 | sed 's/^/    /'

    log_info "Filesystems created."
}

# ----------------------------------------------------------------------------
# Mounting
# ----------------------------------------------------------------------------

mount_payload_partition() {
    local disk="$1"
    local p3 mnt
    p3="$(get_partition "$disk" 3)"
    mnt="${MOUNT_BASE}/payload"
    mkdir -p "$mnt"
    if findmnt -n --source "$p3" >/dev/null; then
        # Reuse an existing mount wherever it is — callers build paths from
        # the printed mountpoint, so it has to be the real one.
        mnt="$(findmnt -n -o TARGET --source "$p3" | head -n1)"
        log_dim "    $p3 already mounted at $mnt" >&2
    else
        if mountpoint -q "$mnt"; then
            die "$mnt holds another drive ($(findmnt -n -o SOURCE --target "$mnt" | head -n1)). Run 'umount' for that drive first."
        fi
        log_step "Mounting $p3 at $mnt..." >&2
        mount "$p3" "$mnt"
    fi
    printf '%s' "$mnt"
}

mount_esp_partition() {
    local disk="$1" payload_mnt="$2"
    local p1 mnt
    # The ESP nests inside the payload mount; never derive a host path
    # (an empty payload_mnt would give /boot/efi).
    [[ "$payload_mnt" == /* && "$payload_mnt" != / ]] && mountpoint -q "$payload_mnt" \
        || die "Internal error: payload partition is not mounted ('$payload_mnt')."
    p1="$(get_partition "$disk" 1)"
    mnt="${payload_mnt}/boot/efi"
    mkdir -p "$mnt"
    if findmnt -n --source "$p1" >/dev/null; then
        mnt="$(findmnt -n -o TARGET --source "$p1" | head -n1)"
        log_dim "    $p1 already mounted at $mnt" >&2
    else
        log_step "Mounting $p1 at $mnt..." >&2
        mount "$p1" "$mnt"
    fi
    printf '%s' "$mnt"
}

mount_all() {
    local disk="$1"
    local payload_mnt esp_mnt
    payload_mnt="$(mount_payload_partition "$disk")"
    esp_mnt="$(mount_esp_partition "$disk" "$payload_mnt")"
    printf '%s\n%s\n' "$payload_mnt" "$esp_mnt"
}

unmount_all() {
    local disk="$1"
    log_step "Unmounting partitions on $disk..." >&2
    local prefix p src
    prefix="$(part_prefix "$disk")"

    # The shared mountpoint is unmounted recursively (it nests the ESP), but
    # only when it holds this drive: another drive left mounted there by
    # 'mount' or 'shell' is not ours to release.
    src="$(findmnt -n -o SOURCE --mountpoint "$MOUNT_BASE/payload" 2>/dev/null | head -n1 || true)"
    if [[ -n "$src" && ( "$src" == "${prefix}3" || "$src" == "${prefix}1" ) ]]; then
        sync -f "$MOUNT_BASE/payload" 2>/dev/null || true
        # A process that just exited can hold the mount busy for a moment.
        local try
        for try in 1 2 3 4 5; do
            mountpoint -q "$MOUNT_BASE/payload" 2>/dev/null || break
            umount -R "$MOUNT_BASE/payload" 2>/dev/null && break
            sleep 1
        done
    fi

    # Per-partition cleanup, deepest mount first: catches this drive's
    # partitions mounted anywhere else. Nodes are tested with [[ -b ]]
    # rather than get_partition, which waits up to 30 s for a missing node
    # and would stall cleanup of a blank drive.
    for p in "${prefix}1" "${prefix}3"; do
        [[ -b "$p" ]] || continue
        # findmnt exits 1 when $p is not mounted; '|| true' keeps pipefail
        # from aborting unmount_all on an idle drive.
        { findmnt -n -o TARGET --source "$p" 2>/dev/null || true; } \
            | tac \
            | while read -r m; do sync -f "$m" 2>/dev/null || true; umount "$m" 2>/dev/null || true; done
        if findmnt -n --source "$p" >/dev/null 2>&1; then
            log_warn "$p is still mounted (busy). Close programs using it, then run: $(basename "$0") umount $disk" >&2
        fi
    done
    # Only this drive: a plain sync would wait for every filesystem on the host.
    blockdev --flushbufs "$disk" 2>/dev/null || true
}

# ----------------------------------------------------------------------------
# Directory structure
# ----------------------------------------------------------------------------

create_directory_structure() {
    local payload_mnt="$1"
    log_step "Creating payload directory structure..."
    local -a dirs=(
        "$payload_mnt/payloads"
        "$payload_mnt/payloads/isos"
        "$payload_mnt/payloads/rootfs_tarballs"
        "$payload_mnt/payloads/rootfs"
        "$payload_mnt/payloads/images"
        "$payload_mnt/boot/grub"
        "$payload_mnt/boot/grub/conf.d"
        "$payload_mnt/boot/grub/templates"
        "$payload_mnt/boot/efi"
    )
    for d in "${dirs[@]}"; do mkdir -p "$d"; done

    # README drop-zone
    cat > "$payload_mnt/payloads/README.md" <<'EOF'
# DriveStage — Payload Drop Zone

**Just drop files in and boot. No scan command needed.**
GRUB auto-discovers payloads at boot time.

## payloads/isos/          ← Drop .iso files here
Live ISOs are auto-detected at boot. Distro-specific kernel arguments are
applied based on filename pattern matching (ubuntu, arch, debian, fedora,
manjaro, opensuse, kali, alpine, and 20+ more). Unrecognized ISOs fall back
to GRUB's loopback.cfg chainload.

Examples:
  ubuntu-24.04-desktop-amd64.iso
  archlinux-2026.08.01-x86_64.iso
  debian-live-12.5.0-amd64-gnome.iso
  fedora-workstation-live-x86_64-40.iso

## payloads/rootfs/         ← Drop pre-extracted rootfs directories here
A rootfs needs its own kernel in /boot (vmlinuz-*, vmlinuz or bzImage) and,
for a modular kernel, the matching /lib/modules/<version>. Run
`blkstage.sh scan /dev/sdX` after copying one in by hand: scan builds the
DriveStage initramfs in <dir>/.drivestage/, which mounts this partition and
switch_roots into the directory. Directory names may use letters, digits,
'.', '_', '+' and '-'. Extra kernel arguments go in <dir>/.drivestage/cmdline.

## payloads/rootfs_tarballs/  ← Drop .tar(.gz/.xz/.zst/.bz2) here
GRUB cannot untar at boot. `blkstage.sh deploy /dev/sdX rootfs.tar.gz`
extracts on copy and prepares the rootfs; for tarballs copied by hand, run
`blkstage.sh scan /dev/sdX`.

## payloads/images/         ← Disk images (.img/.raw), stored only
A disk image holds a whole disk (partition table + bootloader) and cannot be
booted from the DriveStage menu. Keep images here and write one to a disk
with dd when needed. The menu lists them.

## Adding custom menu entries
Edit /boot/grub/custom.cfg on this partition. It's sourced at boot time
after the auto-scan, so your custom entries appear at the bottom of the menu.

## Workflow summary
1. Drop .iso files into payloads/isos/
2. Eject the USB
3. Boot from it
4. GRUB auto-scans and presents a menu
EOF
    log_info "Directory structure ready."
}

# ----------------------------------------------------------------------------
# GRUB installation
# ----------------------------------------------------------------------------

install_grub() {
    local disk="$1" payload_mnt="$2" esp_mnt="$3"
    local grub_failed=0
    local grub_bin
    grub_bin="$(grub_install_cmd)"
    [[ "$GRUB_UEFI" == 1 || "$GRUB_BIOS" == 1 ]] \
        || die "GRUB_UEFI=0 and GRUB_BIOS=0: at least one boot target is needed."

    if [[ "$GRUB_UEFI" == 1 ]]; then
        log_step "Installing GRUB for UEFI (x86_64-efi)..."
        "$grub_bin" \
            --target=x86_64-efi \
            --efi-directory="$esp_mnt" \
            --boot-directory="${payload_mnt}/boot" \
            --removable \
            --no-nvram \
            --recheck 2>&1 | sed 's/^/    /' || grub_failed=1
        if [[ "$grub_failed" -ne 0 ]]; then
            die "UEFI GRUB install failed. Aborting setup to prevent an unbootable drive."
        fi
    else
        log_dim "    UEFI target skipped (GRUB_UEFI=0)."
    fi

    if [[ "$GRUB_BIOS" == 1 ]]; then
        log_step "Installing GRUB for BIOS (i386-pc)..."
        "$grub_bin" \
            --target=i386-pc \
            --boot-directory="${payload_mnt}/boot" \
            --recheck \
            "$disk" 2>&1 | sed 's/^/    /' || grub_failed=1
        if [[ "$grub_failed" -ne 0 ]]; then
            die "BIOS GRUB install failed. Aborting setup to prevent an unbootable drive."
        fi
    else
        log_dim "    BIOS target skipped (GRUB_BIOS=0)."
    fi

    log_info "GRUB installed (UEFI: $GRUB_UEFI, BIOS: $GRUB_BIOS)."
}

# ----------------------------------------------------------------------------
# UEFI menu choice: systemd-boot, Limine or rEFInd in front of GRUB
# ----------------------------------------------------------------------------
# These loaders cannot loop-mount ISO files, so DriveStage installs them as
# the drive's UEFI menu with one entry that chainloads the DriveStage GRUB at
# /$DS_GRUB_EFI. BIOS boot (the MBR and BIOS boot partition) stays GRUB.

install_grub_chain_target() {
    local payload_mnt="$1" esp_mnt="$2" grub_bin
    grub_bin="$(grub_install_cmd)"
    log_step "Installing the DriveStage GRUB at /$DS_GRUB_EFI (chainload target)..."
    "$grub_bin" \
        --target=x86_64-efi \
        --efi-directory="$esp_mnt" \
        --boot-directory="${payload_mnt}/boot" \
        --bootloader-id=drivestage \
        --no-nvram \
        --recheck 2>&1 | sed 's/^/    /' \
        || die "GRUB install for the chainload target failed."
    [[ -f "$esp_mnt/$DS_GRUB_EFI" ]] || die "grub-install did not create /$DS_GRUB_EFI."
}

# Remove the menu configs this tool writes, so a later choice starts clean.
remove_menu_configs() {
    local esp_mnt="$1"
    rm -f "$esp_mnt/loader/entries/drivestage.conf" "$esp_mnt/loader/loader.conf" \
          "$esp_mnt/limine.conf" "$esp_mnt/EFI/BOOT/refind.conf"
}

install_menu_systemd_boot() {
    local esp_mnt="$1"
    command -v bootctl >/dev/null 2>&1 || die "bootctl (systemd-boot) not found."
    local -a opts=(--esp-path="$esp_mnt")
    # Never touch the HOST's EFI variables (the drive is for other machines).
    if bootctl --help 2>&1 | grep -q -- '--variables='; then
        opts+=(--variables=no --random-seed=no --make-entry-directory=no)
    else
        opts+=(--no-variables)
    fi
    log_step "Installing systemd-boot as the UEFI menu..."
    bootctl install "${opts[@]}" 2>&1 | sed 's/^/    /' || die "bootctl install failed."
    mkdir -p "$esp_mnt/loader/entries"
    cat > "$esp_mnt/loader/loader.conf" <<EOF
default drivestage.conf
timeout 5
console-mode keep
editor no
EOF
    cat > "$esp_mnt/loader/entries/drivestage.conf" <<EOF
title   DriveStage payload menu (GRUB)
efi     /$DS_GRUB_EFI
EOF
}

install_menu_limine() {
    local esp_mnt="$1" datadir major
    command -v limine >/dev/null 2>&1 || die "limine not found."
    major="$(limine --version 2>/dev/null | grep -oE '[0-9]+' | head -n1)"
    [[ -n "$major" && "$major" -ge 8 ]] || die "Limine 8 or newer is needed (limine.conf format); found '${major:-?}'."
    datadir="$(limine --print-datadir 2>/dev/null)" || die "limine --print-datadir failed."
    [[ -f "$datadir/BOOTX64.EFI" ]] || die "$datadir/BOOTX64.EFI not found."
    log_step "Installing Limine as the UEFI menu..."
    mkdir -p "$esp_mnt/EFI/BOOT"
    install -m 0644 "$datadir/BOOTX64.EFI" "$esp_mnt/EFI/BOOT/BOOTX64.EFI"
    cat > "$esp_mnt/limine.conf" <<EOF
timeout: 5

/DriveStage payload menu (GRUB)
    protocol: efi_chainload
    path: boot():/$DS_GRUB_EFI
EOF
}

install_menu_refind() {
    local esp_mnt="$1" src="" d
    for d in /usr/share/refind/refind /usr/share/refind /usr/lib/refind; do
        [[ -f "$d/refind_x64.efi" ]] && { src="$d"; break; }
    done
    [[ -n "$src" ]] || die "rEFInd files (refind_x64.efi) not found; install rEFInd."
    log_step "Installing rEFInd as the UEFI menu..."
    mkdir -p "$esp_mnt/EFI/BOOT"
    install -m 0644 "$src/refind_x64.efi" "$esp_mnt/EFI/BOOT/BOOTX64.EFI"
    if [[ -d "$src/icons" ]]; then
        rm -rf "$esp_mnt/EFI/BOOT/icons"
        cp -r "$src/icons" "$esp_mnt/EFI/BOOT/icons"
    fi
    cat > "$esp_mnt/EFI/BOOT/refind.conf" <<EOF
timeout 5
scanfor manual
menuentry "DriveStage payload menu (GRUB)" {
    loader /$DS_GRUB_EFI
}
EOF
}

# Make <menu> the drive's UEFI menu: grub | systemd-boot | limine | refind.
set_uefi_menu() {
    local disk="$1" payload_mnt="$2" esp_mnt="$3" menu="$4"
    case "$menu" in
        grub)
            remove_menu_configs "$esp_mnt"
            GRUB_BIOS=0 install_grub "$disk" "$payload_mnt" "$esp_mnt"
            ;;
        systemd-boot|limine|refind)
            install_grub_chain_target "$payload_mnt" "$esp_mnt"
            remove_menu_configs "$esp_mnt"
            case "$menu" in
                systemd-boot) install_menu_systemd_boot "$esp_mnt" ;;
                limine)       install_menu_limine "$esp_mnt" ;;
                refind)       install_menu_refind "$esp_mnt" ;;
            esac
            ;;
        *) die "Unknown UEFI menu '$menu' (grub, systemd-boot, limine, refind)." ;;
    esac
    log_info "UEFI menu: $menu. BIOS boot is unchanged (GRUB)."
}

# Which loader an EFI binary is, from the strings it carries.
identify_efi_loader() {
    local f="$1"
    [[ -f "$f" ]] || { printf 'none'; return 0; }
    if grep -aq 'systemd-boot' "$f"; then printf 'systemd-boot'
    elif grep -aq 'rEFInd' "$f"; then printf 'refind'
    elif grep -aq 'Limine' "$f"; then printf 'limine'
    elif grep -aq 'GRUB' "$f"; then printf 'grub'
    else printf 'unknown'
    fi
}

# Print "key=value" lines: uefi=, bios=, chain=, grub_cfg=.
report_status() {
    local disk="$1" payload_mnt="$2" esp_mnt="$3" bios="none"
    if dd if="$disk" bs=440 count=1 status=none 2>/dev/null | grep -aq 'GRUB'; then
        bios="grub"
    fi
    printf 'uefi=%s\n' "$(identify_efi_loader "$esp_mnt/EFI/BOOT/BOOTX64.EFI")"
    printf 'bios=%s\n' "$bios"
    printf 'chain=%s\n' "$([[ -f "$esp_mnt/$DS_GRUB_EFI" ]] && echo yes || echo no)"
    printf 'grub_cfg=%s\n' "$([[ -f "$payload_mnt/boot/grub/grub.cfg" ]] && echo yes || echo no)"
}

# Generate the top-level grub.cfg with BOOT-TIME AUTO-SCAN logic.
# No host-side menu generation required — GRUB discovers payloads at boot.
generate_grub_main_cfg() {
    local payload_mnt="$1"
    local p3 p3_uuid
    p3="$(get_partition "$CURRENT_DISK" 3)"
    p3_uuid="$(blkid -s UUID -o value "$p3")"

    local grub_cfg="${payload_mnt}/boot/grub/grub.cfg"
    log_step "Generating auto-scan $grub_cfg..."

    cat > "$grub_cfg" <<'GRUBEOF'
# ============================================================================
# grub.cfg  —  Boot-time Auto-Scan Version
# ----------------------------------------------------------------------------
# This config AUTO-DISCovers payloads at boot time. Just drop files into
# payloads/{isos,rootfs,images}/ on the ext4 partition and reboot — no
# host-side 'scan' command required.
#
# Recognized payload locations:
#   /payloads/isos/*.iso        -> distro-aware loopback boot
#   /payloads/rootfs/*/         -> rootfs boot via the DriveStage initramfs
#   /payloads/images/*.img      -> listed as stored (not bootable)
#
# Generated by blkstage.sh
# ============================================================================

# --- Payload partition UUID (baked in at setup time) ---
GRUB_EOF_UUID_PLACEHOLDER

# --- Boot timeout / default ---
set timeout=30
set timeout_style=menu
set default=0

# --- Required GRUB modules ---
insmod part_gpt
insmod ext2
insmod fat
insmod loopback
insmod regexp
insmod all_video
insmod gfxterm
insmod normal
insmod test
insmod search
insmod search_fs_uuid
insmod search_label
insmod configfile

# --- Locate the payload partition by UUID ---
search --no-floppy --fs-uuid --set=root $ds_payload_uuid

# ============================================================================
# Helper: emit the correct ISO menuentry based on filename pattern matching.
# Args: $1 = iso_path (full path), $2 = iso_name (basename)
# ============================================================================
function ds_iso_entry {
    # Function arguments: $1 = full path, $2 = basename. (Inside each
    # menuentry body below, $1 is the entry TITLE and $2 the path.)
    set iso_path="$1"
    set iso_name="$2"
    set distro="unknown"

    # --- Distro detection via regexp ---
    # GRUB's regexp takes no flags (no --quiet / --ignore-case); it only
    # sets the exit status. Case-insensitivity comes from bracket classes.
    if regexp '[uU][bB][uU][nN][tT][uU]' "$iso_name"; then set distro="ubuntu"
    elif regexp '[aA][rR][cC][hH][lL][iI][nN][uU][xX]' "$iso_name"; then set distro="arch"
    elif regexp '[aA][rR][cC][hH]-' "$iso_name"; then set distro="arch"
    elif regexp '[dD][eE][bB][iI][aA][nN].*[lL][iI][vV][eE]' "$iso_name"; then set distro="debian-live"
    elif regexp '[dD][eE][bB][iI][aA][nN]-[lL][iI][vV][eE]' "$iso_name"; then set distro="debian-live"
    elif regexp '[dD][eE][bB][iI][aA][nN]' "$iso_name"; then set distro="debian"
    elif regexp '[mM][aA][nN][jJ][aA][rR][oO]' "$iso_name"; then set distro="manjaro"
    elif regexp '[fF][eE][dD][oO][rR][aA]' "$iso_name"; then set distro="fedora"
    elif regexp '[cC][eE][nN][tT][oO][sS]-[sS][tT][rR][eE][aA][mM]' "$iso_name"; then set distro="centos_stream"
    elif regexp '[cC][eE][nN][tT][oO][sS]_[sS][tT][rR][eE][aA][mM]' "$iso_name"; then set distro="centos_stream"
    elif regexp '[cC][eE][nN][tT][oO][sS]' "$iso_name"; then set distro="centos"
    elif regexp '[rR][oO][cC][kK][yY]' "$iso_name"; then set distro="rocky"
    elif regexp '[aA][lL][mM][aA]' "$iso_name"; then set distro="alma"
    elif regexp '[tT][uU][mM][bB][lL][eE][wW][eE][eE][dD]' "$iso_name"; then set distro="opensuse"
    elif regexp '[lL][eE][aA][pP]' "$iso_name"; then set distro="opensuse"
    elif regexp '[oO][pP][eE][nN][sS][uU][sS][eE]' "$iso_name"; then set distro="opensuse"
    elif regexp '[kK][aA][lL][iI]' "$iso_name"; then set distro="kali"
    elif regexp '[pP][aA][rR][rR][oO][tT]' "$iso_name"; then set distro="parrot"
    elif regexp '[tT][aA][iI][lL][sS]' "$iso_name"; then set distro="tails"
    elif regexp '[kK][nN][oO][pP][pP][iI][xX]' "$iso_name"; then set distro="knoppix"
    elif regexp '[sS][yY][sS][tT][eE][mM][rR][eE][sS][cC][uU][eE]' "$iso_name"; then set distro="systemrescue"
    elif regexp '[sS][yY][sS][tT][eE][mM]-[rR][eE][sS][cC][uU][eE]' "$iso_name"; then set distro="systemrescue"
    elif regexp '[aA][lL][pP][iI][nN][eE]' "$iso_name"; then set distro="alpine"
    elif regexp '[vV][oO][iI][dD]' "$iso_name"; then set distro="void"
    elif regexp '[gG][eE][nN][tT][oO][oO]' "$iso_name"; then set distro="gentoo"
    elif regexp '[sS][lL][aA][xX]' "$iso_name"; then set distro="slax"
    elif regexp '[tT][iI][nN][yY][cC][oO][rR][eE]' "$iso_name"; then set distro="tinycore"
    elif regexp '[cC][lL][oO][nN][eE][zZ][iI][lL][lL][aA]' "$iso_name"; then set distro="clonezilla"
    elif regexp '[gG][pP][aA][rR][tT][eE][dD]' "$iso_name"; then set distro="gparted"
    elif regexp '[mM][iI][nN][tT]' "$iso_name"; then set distro="mint"
    elif regexp '[eE][lL][eE][mM][eE][nN][tT][aA][rR][yY]' "$iso_name"; then set distro="elementary"
    elif regexp '[pP][oO][pP]-[oO][sS]' "$iso_name"; then set distro="popos"
    elif regexp '[pP][oO][pP]_[oO][sS]' "$iso_name"; then set distro="popos"
    fi

    # --- Casper family (Ubuntu, Mint, elementary, Pop!_OS, Kali, Parrot, Tails) ---
    if regexp '^(ubuntu|mint|elementary|popos|kali|parrot|tails)$' "$distro"; then
        menuentry "$iso_name  [casper]" "$iso_path" {
            set iso_path="$2"
            search --no-floppy --fs-uuid --set=root $ds_payload_uuid
            loopback loop "$iso_path"
            linux (loop)/casper/vmlinuz boot=casper iso-scan/filename=$iso_path quiet splash ---
            initrd (loop)/casper/initrd
        }
    # --- Live-boot family (Debian Live, Clonezilla, GParted) ---
    elif regexp '^(debian-live|clonezilla|gparted)$' "$distro"; then
        menuentry "$iso_name  [live-boot]" "$iso_path" {
            set iso_path="$2"
            search --no-floppy --fs-uuid --set=root $ds_payload_uuid
            loopback loop "$iso_path"
            linux (loop)/live/vmlinuz boot=live components findiso=$iso_path quiet splash
            initrd (loop)/live/initrd.img
        }
    # --- Debian netinst / DVD (chainload via loopback.cfg) ---
    elif [ "$distro" = "debian" ]; then
        menuentry "$iso_name  [debian chainload]" "$iso_path" {
            set iso_path="$2"
            search --no-floppy --fs-uuid --set=root $ds_payload_uuid
            loopback loop "$iso_path"
            if [ -f (loop)/boot/grub/loopback.cfg ]; then
                configfile (loop)/boot/grub/loopback.cfg
            else
                echo "No loopback.cfg found in this Debian ISO."
                echo "Manual menuentry may be needed in /boot/grub/custom.cfg"
                sleep 5
            fi
        }
    # --- Arch Linux ---
    elif [ "$distro" = "arch" ]; then
        menuentry "$iso_name  [arch]" "$iso_path" {
            set iso_path="$2"
            search --no-floppy --fs-uuid --set=root $ds_payload_uuid
            loopback loop "$iso_path"
            linux (loop)/arch/boot/x86_64/vmlinuz-linux img_dev=/dev/disk/by-uuid/$ds_payload_uuid img_loop=$iso_path
            initrd (loop)/arch/boot/x86_64/initramfs-linux.img
        }
    # --- Manjaro ---
    elif [ "$distro" = "manjaro" ]; then
        menuentry "$iso_name  [manjaro]" "$iso_path" {
            set iso_path="$2"
            search --no-floppy --fs-uuid --set=root $ds_payload_uuid
            loopback loop "$iso_path"
            linux (loop)/boot/manjaro/x86_64/vmlinuz-x86_64 img_dev=/dev/disk/by-uuid/$ds_payload_uuid img_loop=$iso_path driver=free
            initrd (loop)/boot/manjaro/x86_64/initramfs-x86_64.img
        }
    # --- Fedora ---
    elif [ "$distro" = "fedora" ]; then
        menuentry "$iso_name  [fedora]" "$iso_path" {
            set iso_path="$2"
            search --no-floppy --fs-uuid --set=root $ds_payload_uuid
            loopback loop "$iso_path"
            linux (loop)/isolinux/vmlinuz root=live:CDLABEL=Fedora rd.live.image iso-scan/filename=$iso_path
            initrd (loop)/isolinux/initrd.img
        }
    # --- RHEL family (CentOS Stream, Rocky, Alma) ---
    elif regexp '^(centos_stream|rocky|alma)$' "$distro"; then
        menuentry "$iso_name  [$distro]" "$iso_path" "$distro" {
            set iso_path="$2"
            set dname="$3"
            search --no-floppy --fs-uuid --set=root $ds_payload_uuid
            loopback loop "$iso_path"
            linux (loop)/isolinux/vmlinuz root=live:CDLABEL=${dname}-BaseOS-x86_64 rd.live.image iso-scan/filename=$iso_path
            initrd (loop)/isolinux/initrd.img
        }
    # --- CentOS (BIOS-era release) ---
    elif [ "$distro" = "centos" ]; then
        menuentry "$iso_name  [centos]" "$iso_path" {
            set iso_path="$2"
            search --no-floppy --fs-uuid --set=root $ds_payload_uuid
            loopback loop "$iso_path"
            linux (loop)/isolinux/vmlinuz root=live:CDLABEL=CentOS-BaseOS-x86_64 rd.live.image iso-scan/filename=$iso_path
            initrd (loop)/isolinux/initrd.img
        }
    # --- openSUSE ---
    elif [ "$distro" = "opensuse" ]; then
        menuentry "$iso_name  [opensuse]" "$iso_path" {
            set iso_path="$2"
            search --no-floppy --fs-uuid --set=root $ds_payload_uuid
            loopback loop "$iso_path"
            linux (loop)/boot/x86_64/loader/linux isoboot=$iso_path
            initrd (loop)/boot/x86_64/loader/initrd
        }
    # --- SystemRescue ---
    elif [ "$distro" = "systemrescue" ]; then
        menuentry "$iso_name  [systemrescue]" "$iso_path" {
            set iso_path="$2"
            search --no-floppy --fs-uuid --set=root $ds_payload_uuid
            loopback loop "$iso_path"
            linux (loop)/sysresccd/boot/x86_64/vmlinuz img_label=$ds_payload_uuid img_loop=$iso_path archisobasedir=sysresccd
            initrd (loop)/sysresccd/boot/x86_64/sysresccd.img
        }
    # --- Alpine ---
    elif [ "$distro" = "alpine" ]; then
        # Alpine's initramfs (nlplug-findfs) only boots from a block device
        # that carries the Alpine tree; it has no option to loop-mount an ISO
        # file from another filesystem. Say so instead of dropping the user
        # into Alpine's emergency shell.
        menuentry "$iso_name  [alpine: not loop-bootable]" "$iso_path" {
            echo "Alpine cannot boot from an ISO file on another filesystem:"
            echo "its initramfs only searches block devices for its boot media."
            echo "Write the ISO to its own USB stick (dd) instead, or extract it"
            echo "to a FAT partition."
            echo
            echo "Press any key to return to the menu."
            read
        }
    # --- Void Linux ---
    elif [ "$distro" = "void" ]; then
        menuentry "$iso_name  [void]" "$iso_path" {
            set iso_path="$2"
            search --no-floppy --fs-uuid --set=root $ds_payload_uuid
            loopback loop "$iso_path"
            linux (loop)/boot/vmlinuz iso-scan/filename=$iso_path root=live:CDLABEL=VOID_LIVE rd.live.image
            initrd (loop)/boot/initrd
        }
    # --- Unknown: fall back to loopback.cfg chainload ---
    else
        menuentry "$iso_name  [auto-chainload]" "$iso_path" {
            set iso_path="$2"
            search --no-floppy --fs-uuid --set=root $ds_payload_uuid
            loopback loop "$iso_path"
            if [ -f (loop)/boot/grub/loopback.cfg ]; then
                configfile (loop)/boot/grub/loopback.cfg
            elif [ -f (loop)/EFI/BOOT/grub.cfg ]; then
                configfile (loop)/EFI/BOOT/grub.cfg
            else
                echo "No loopback.cfg found in $iso_path."
                echo "This ISO needs a manual menuentry."
                echo "Add one to /boot/grub/custom.cfg on the payload partition."
                sleep 5
            fi
        }
    fi
}

# ============================================================================
# Helper: emit a menuentry for a rootfs directory.
# Args: $1 = rootfs_dir (full path), $2 = name (basename)
# The host side (deploy / scan) writes <dir>/.drivestage/boot.cfg, which
# sets ds_kernel, ds_initrd and ds_args. The initrd is the DriveStage
# rootfs initramfs: it mounts this partition, bind-mounts the directory and
# switch_roots into it, so the rootfs runs with its own /lib, /etc and init.
# ============================================================================
function ds_rootfs_entry {
    set rdir="$1"
    set rname="$2"
    set ds_kernel=""
    set ds_initrd=""
    set ds_args=""
    if [ -f "$rdir/.drivestage/boot.cfg" ]; then
        source "$rdir/.drivestage/boot.cfg"
    fi
    if [ -n "$ds_kernel" -a -f "$ds_kernel" -a -f "$ds_initrd" ]; then
        menuentry "$rname  [rootfs]" "$ds_kernel" "$ds_initrd" "$rdir" "$ds_args" {
            search --no-floppy --fs-uuid --set=root $ds_payload_uuid
            linux "$2" ds_uuid=$ds_payload_uuid ds_dir="$4" $5
            initrd "$3"
        }
    else
        menuentry "$rname  [rootfs: not prepared]" "$rdir" {
            echo "This rootfs has no DriveStage boot files yet ($2/.drivestage)."
            echo "On a Linux host run:  sudo blkstage.sh scan /dev/sdX"
            echo "scan builds the initramfs from the kernel in the rootfs /boot."
            echo
            echo "Press any key to return to the menu."
            read
        }
    fi
}

# ============================================================================
# Boot-time auto-scan
# ============================================================================

# Clear screen and show banner
clear
echo ""
echo "  ===================================================="
echo "    DriveStage  —  Auto-Scan Payload Menu"
echo "    Partition UUID: $ds_payload_uuid"
echo "  ===================================================="
echo ""

# --- Scan ISOs ---
# GRUB wildcards have no [..] classes (a bracket pattern never matches and
# comes back literally), so each extension case is listed; patterns that
# match nothing stay literal and are dropped by the -f test.
for f in /payloads/isos/*.iso /payloads/isos/*.ISO /payloads/isos/*.Iso; do
    if [ -f "$f" ]; then
        # Try to extract basename via regexp; fall back to full path
        set basename=""
        regexp --set=1:basename '([^/]*)$' "$f"
        if [ -z "$basename" ]; then
            set basename="$f"
        fi
        ds_iso_entry "$f" "$basename"
    fi
done

# --- Scan pre-extracted rootfs directories ---
for d in /payloads/rootfs/*; do
    if [ -d "$d" ]; then
        set rname=""
        regexp --set=1:rname '([^/]*)$' "$d"
        if [ -z "$rname" ]; then
            set rname="$d"
        fi
        ds_rootfs_entry "$d" "$rname"
    fi
done

# --- Raw disk images: stored, not bootable from here ---
# A whole-disk image carries its own partition table and bootloader, which
# firmware cannot see inside a file, so GRUB has no way to start it. One
# entry lists them and says how to write one to a disk.
set ds_have_images=0
for f in /payloads/images/*.img /payloads/images/*.IMG /payloads/images/*.raw /payloads/images/*.RAW; do
    if [ -f "$f" ]; then
        set ds_have_images=1
    fi
done
if [ "$ds_have_images" = "1" ]; then
    menuentry "Stored disk images (not bootable from this menu)" {
        search --no-floppy --fs-uuid --set=root $ds_payload_uuid
        echo "Disk images in /payloads/images:"
        ls /payloads/images/
        echo
        echo "An image file holds a whole disk (partition table + bootloader)."
        echo "Write it to a disk from a running Linux system, for example:"
        echo "  dd if=IMAGE of=/dev/sdX bs=4M conv=fsync status=progress"
        echo
        echo "Press any key to return to the menu."
        read
    }
fi

# --- Source custom user entries if present ---
if [ -f /boot/grub/custom.cfg ]; then
    source /boot/grub/custom.cfg
fi

# --- Utility entries ---
# (Press 'c' at the menu for a GRUB command line.)
if [ "$grub_platform" = "efi" ]; then
    menuentry "UEFI firmware settings" {
        fwsetup
    }
fi

menuentry "Reboot system" {
    reboot
}

menuentry "Halt system" {
    halt
}
GRUBEOF

    # Substitute the UUID placeholder (done outside the heredoc to keep
    # the rest of the GRUB script untouched by bash expansion).
    sed -i "s|^GRUB_EOF_UUID_PLACEHOLDER$|set ds_payload_uuid=\"${p3_uuid}\"|" "$grub_cfg"

    log_info "Auto-scan grub.cfg written. Drop ISOs into payloads/isos/ and reboot."
}

# ----------------------------------------------------------------------------
# Distro detection — bash-side pure function for testing
# ----------------------------------------------------------------------------
# This function mirrors the GRUB-side regexp cascade in ds_iso_entry (inside
# generate_grub_main_cfg's heredoc). It exists as a testable bash interface —
# the GRUB auto-scan uses its own inline matching since GRUB cannot call bash
# functions. Keep both in sync when adding distros.
# Returns "unknown" if no pattern matches.
detect_distro_profile() {
    local filename="$1" lower
    lower="$(printf '%s' "$filename" | tr '[:upper:]' '[:lower:]')"

    case "$lower" in
        *ubuntu*)                                printf 'ubuntu' ;;
        *debian*live*|*debian*netinst*) printf 'debian' ;;
        *debian*)                                printf 'debian' ;;
        *archlinux*|*arch-*)                     printf 'arch' ;;
        *manjaro*)                               printf 'manjaro' ;;
        *fedora*)                                printf 'fedora' ;;
        *centos*stream*)                       printf 'centos_stream' ;;
        *centos*)                                printf 'centos' ;;
        *rocky*)                                 printf 'rocky' ;;
        *alma*)                                  printf 'alma' ;;
        *opensuse*|*tumbleweed*|*leap*)          printf 'opensuse' ;;
        *kali*)                                  printf 'kali' ;;
        *parrot*)                                printf 'parrot' ;;
        *tails*)                                 printf 'tails' ;;
        *knoppix*)                               printf 'knoppix' ;;
        *systemrescue*|*system-rescue*)          printf 'systemrescue' ;;
        *alpine*)                                printf 'alpine' ;;
        *void*)                                  printf 'void' ;;
        *gentoo*)                                printf 'gentoo' ;;
        *slax*)                                  printf 'slax' ;;
        *tinycore*)                              printf 'tinycore' ;;
        *clonezilla*)                            printf 'clonezilla' ;;
        *gparted*)                               printf 'gparted' ;;
        *mint*.iso)                              printf 'mint' ;;
        *elementary*.iso)                        printf 'elementary' ;;
        *pop_os*|*pop-os*)                       printf 'popos' ;;
        *)                                       printf 'unknown' ;;
    esac
}

# ----------------------------------------------------------------------------
# Rootfs boot preparation (host side)
# ----------------------------------------------------------------------------
# A rootfs directory boots with its own kernel and a small initramfs built
# here: busybox from the host plus the storage/ext4 modules of the rootfs's
# kernel. Its /init mounts the payload partition (ds_uuid=), bind-mounts the
# directory (ds_dir=) and switch_roots into it. Files go to <dir>/.drivestage/:
#   initrd.img  the initramfs
#   boot.cfg    GRUB variables ds_kernel, ds_initrd, ds_args
#   cmdline     optional, user-written extra kernel arguments (kept)

# Modules loaded (when present as modules) before looking for the partition.
DS_ROOTFS_MODULES=(
    ext4 crc32c_generic crc32c_intel
    usb_storage uas sd_mod scsi_mod
    xhci_pci xhci_hcd ehci_pci ehci_hcd ohci_pci uhci_hcd
    ahci nvme mmc_block sdhci_pci sdhci_acpi
    virtio_pci virtio_blk virtio_scsi
)

# Newest kernel image in <rootfs>/boot.
rootfs_kernel() {
    local r="$1" k
    k="$(find "$r/boot" -maxdepth 1 \( -name 'vmlinuz-*' -o -name 'vmlinuz' -o -name 'bzImage' \) \
          \( -type f -o -type l \) -printf '%f\n' 2>/dev/null | sort -V | tail -n1)"
    [[ -n "$k" ]] && printf '%s/boot/%s' "$r" "$k"
    return 0
}

# Extract a rootfs tarball into <dir>. A tarball whose content sits in one
# top-level directory (name/boot, name/etc...) is unpacked one level up so
# <dir> is the root either way.
extract_rootfs_tarball() {
    local tarball="$1" target_dir="$2"
    rm -rf "${target_dir:?}"
    mkdir -p "$target_dir"
    run_child tar -xf "$tarball" -C "$target_dir" --numeric-owner --checkpoint=100 --checkpoint-action=dot
    echo
    local -a top=()
    local e
    for e in "$target_dir"/* "$target_dir"/.[!.]*; do [[ -e "$e" ]] && top+=("$e"); done
    if (( ${#top[@]} == 1 )) && [[ -d "${top[0]}" && ! -L "${top[0]}" && ! -d "$target_dir/boot" ]]; then
        local inner="${top[0]}" tmp="$target_dir/.ds-strip.$$"
        mv "$inner" "$tmp"
        for e in "$tmp"/* "$tmp"/.[!.]*; do [[ -e "$e" || -L "$e" ]] && mv "$e" "$target_dir/"; done
        rmdir "$tmp"
        log_dim "    unpacked the single top-level directory $(basename "$inner")/"
    fi
    touch "$target_dir/.ds_extracted"
}

# Module directory version matching the kernel image, or "" if none.
rootfs_kver() {
    local r="$1" kernel="$2" base v
    base="$(basename "$kernel")"
    v="${base#vmlinuz-}"
    if [[ "$base" == vmlinuz-* && -d "$r/lib/modules/$v" ]]; then
        printf '%s' "$v"; return 0
    fi
    local -a dirs=()
    for v in "$r"/lib/modules/*/; do [[ -d "$v" ]] && dirs+=("$(basename "$v")"); done
    (( ${#dirs[@]} == 1 )) && printf '%s' "${dirs[0]}"
    return 0
}

# Copy a host binary and the shared libraries it needs into <dest>.
copy_with_libs() {
    local bin="$1" dest="$2" lib
    install -D -m 0755 "$bin" "$dest$bin"
    while read -r lib; do
        [[ -f "$lib" ]] && install -D -m 0755 "$(readlink -f "$lib")" "$dest$lib"
    done < <(ldd "$bin" 2>/dev/null | grep -oE '/[^ ]+' || true)
}

prepare_rootfs() {
    local rdir="$1"
    local name kernel kver ds ir mod path n=0
    name="$(basename "$rdir")"
    if [[ ! "$name" =~ ^[A-Za-z0-9._+-]+$ ]]; then
        log_warn "  ROOT: '$name' skipped: rename it to letters, digits, '.', '_', '+', '-' (it goes on the kernel command line)."
        return 0
    fi
    kernel="$(rootfs_kernel "$rdir")"
    if [[ -z "$kernel" ]]; then
        log_warn "  ROOT: '$name' has no kernel in /boot (vmlinuz*, bzImage); it will show as not prepared."
        return 0
    fi
    local bb
    bb="$(command -v busybox || true)"
    [[ -n "$bb" ]] || die "busybox is needed on the host to build rootfs initramfs images."
    command -v cpio >/dev/null 2>&1 || die "cpio is needed on the host to build rootfs initramfs images."

    ds="$rdir/.drivestage"
    mkdir -p "$ds"
    ir="$(mktemp -d "${TMPDIR:-/tmp}/ds-initramfs.XXXXXX")"
    mkdir -p "$ir"/{bin,dev,proc,sys,mnt,newroot,lib/modules}
    copy_with_libs "$bb" "$ir"
    [[ "$bb" == /bin/busybox ]] || ln -sf "$bb" "$ir/bin/busybox"

    kver="$(rootfs_kver "$rdir" "$kernel")"
    : > "$ir/lib/modules/order"
    if [[ -n "$kver" ]]; then
        [[ -f "$rdir/lib/modules/$kver/modules.dep" ]] || depmod -b "$rdir" "$kver" 2>/dev/null || true
        local -A seen=()
        for mod in "${DS_ROOTFS_MODULES[@]}"; do
            while read -r path; do
                [[ -n "$path" && -z "${seen[$path]:-}" ]] || continue
                seen[$path]=1
                n=$((n + 1))
                local out
                out="$ir/lib/modules/$(printf '%03d' "$n")-$(basename "${path%%.ko*}").ko"
                case "$path" in
                    *.ko.zst) zstd -qdc "$path" > "$out" ;;
                    *.ko.xz)  xz -dc "$path" > "$out" ;;
                    *.ko.gz)  gzip -dc "$path" > "$out" ;;
                    *)        cp "$path" "$out" ;;
                esac
                basename "$out" >> "$ir/lib/modules/order"
            done < <(modprobe -d "$rdir" -S "$kver" --show-depends "$mod" 2>/dev/null \
                       | awk '$1 == "insmod" {print $2}')
        done
    fi

    cat > "$ir/init" <<'INITEOF'
#!/bin/busybox sh
# DriveStage rootfs initramfs: mount the payload partition, bind-mount the
# rootfs directory named by ds_dir= and switch_root into it.
/bin/busybox --install -s /bin
export PATH=/bin
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev 2>/dev/null
rescue() { echo "DriveStage: $*"; echo "Dropping to a rescue shell."; exec sh; }
for m in $(cat /lib/modules/order); do insmod "/lib/modules/$m" 2>/dev/null; done
ds_uuid=""; ds_dir=""; ds_init=""
for arg in $(cat /proc/cmdline); do
    case "$arg" in
        ds_uuid=*) ds_uuid="${arg#ds_uuid=}" ;;
        ds_dir=*)  ds_dir="${arg#ds_dir=}" ;;
        ds_init=*) ds_init="${arg#ds_init=}" ;;
    esac
done
[ -n "$ds_uuid" ] && [ -n "$ds_dir" ] || rescue "ds_uuid= or ds_dir= missing on the kernel command line."
dev=""; tries=0
while [ -z "$dev" ] && [ $tries -lt 300 ]; do
    dev="$(findfs "UUID=$ds_uuid" 2>/dev/null)"
    [ -n "$dev" ] || { sleep 0.1; tries=$((tries + 1)); }
done
[ -n "$dev" ] || rescue "payload partition UUID=$ds_uuid not found after 30s."
mount -t ext4 -o rw "$dev" /mnt || rescue "cannot mount $dev."
[ -d "/mnt$ds_dir" ] || rescue "$ds_dir not found on $dev."
mount --bind "/mnt$ds_dir" /newroot || rescue "cannot bind-mount $ds_dir."
if [ -z "$ds_init" ]; then
    for i in /sbin/init /lib/systemd/systemd /usr/lib/systemd/systemd /bin/init /init; do
        if [ -e "/newroot$i" ] || [ -L "/newroot$i" ]; then ds_init="$i"; break; fi
    done
fi
[ -n "$ds_init" ] || rescue "no init found in $ds_dir (tried /sbin/init, systemd, /bin/init, /init)."
for d in dev proc sys; do
    if [ -d "/newroot/$d" ]; then mount --move "/$d" "/newroot/$d"; else umount "/$d"; fi
done
exec switch_root /newroot "$ds_init"
INITEOF
    chmod 0755 "$ir/init"

    ( cd "$ir" && find . -print0 | cpio --null -o -H newc --quiet ) | gzip -9 > "$ds/initrd.img.new"
    mv -f "$ds/initrd.img.new" "$ds/initrd.img"
    rm -rf "${ir:?}"

    # Extra arguments are appended to "rw". They land inside a quoted GRUB
    # string, so characters GRUB would interpret there are refused.
    local args="rw" extra=""
    if [[ -f "$ds/cmdline" ]]; then
        extra="$(tr '\n\t' '  ' < "$ds/cmdline" | tr -s ' ' | sed 's/^ //; s/ $//')"
        case "$extra" in
            *[\"\$\\\`]*)
                log_warn "$name/.drivestage/cmdline contains \", \$, \\ or \`; ignoring it."
                extra="" ;;
        esac
    fi
    [[ -n "$extra" ]] && args+=" $extra"
    local rel_dir="/payloads/rootfs/$name"
    cat > "$ds/boot.cfg" <<EOF
# Written by blkstage.sh scan/deploy. Put extra kernel arguments in
# $rel_dir/.drivestage/cmdline (one or more lines); they are kept and
# appended to "rw".
set ds_kernel="$rel_dir/boot/$(basename "$kernel")"
set ds_initrd="$rel_dir/.drivestage/initrd.img"
set ds_args="$args"
EOF
    log_info "  ROOT: $name prepared (kernel $(basename "$kernel"), ${n} modules${kver:+ from $kver})"
}

# ----------------------------------------------------------------------------
# GUI helpers: inventory, remove, custom menu read/write
# ----------------------------------------------------------------------------

# One line per payload: kind<TAB>bytes<TAB>path relative to the partition.
print_inventory() {
    local payload_mnt="$1" f size state
    local had_nullglob=0 had_nocase=0
    shopt -q nullglob && had_nullglob=1
    shopt -q nocaseglob && had_nocase=1
    shopt -s nullglob nocaseglob
    for f in "$payload_mnt"/payloads/isos/*.iso; do
        [[ -f "$f" ]] && printf 'iso\t%s\t/payloads/isos/%s\n' "$(stat -c %s "$f")" "$(basename "$f")"
    done
    for f in "$payload_mnt"/payloads/rootfs_tarballs/*.{tar,tar.gz,tgz,tar.xz,tar.zst,tar.bz2}; do
        [[ -f "$f" ]] && printf 'tarball\t%s\t/payloads/rootfs_tarballs/%s\n' "$(stat -c %s "$f")" "$(basename "$f")"
    done
    for f in "$payload_mnt"/payloads/images/*.{img,raw}; do
        [[ -f "$f" ]] && printf 'image\t%s\t/payloads/images/%s\n' "$(stat -c %s "$f")" "$(basename "$f")"
    done
    for f in "$payload_mnt"/payloads/rootfs/*/; do
        [[ -d "$f" ]] || continue
        size="$(du -sb "$f" 2>/dev/null | cut -f1)"
        state=rootfs
        [[ -f "$f/.drivestage/boot.cfg" ]] || state=rootfs-unprepared
        printf '%s\t%s\t/payloads/rootfs/%s\n' "$state" "${size:-0}" "$(basename "$f")"
    done
    (( had_nullglob )) || shopt -u nullglob
    (( had_nocase )) || shopt -u nocaseglob
}

# Remove one payload. <rel> must name a direct child of a payload directory.
remove_payload() {
    local payload_mnt="$1" rel="$2" dir name target
    rel="/${rel#/}"
    dir="$(dirname "$rel")"; name="$(basename "$rel")"
    case "$dir" in
        /payloads/isos|/payloads/rootfs|/payloads/rootfs_tarballs|/payloads/images) ;;
        *) die "Refusing to remove '$rel': not inside a payload directory." ;;
    esac
    [[ -n "$name" && "$name" != . && "$name" != .. && "$name" != */* ]] || die "Bad payload name '$name'."
    target="$payload_mnt$dir/$name"
    [[ -e "$target" || -L "$target" ]] || die "'$rel' does not exist on the drive."
    log_step "Removing $rel ..."
    rm -rf --one-file-system -- "${target:?}"
    # a tarball's extraction is kept; its marker goes so a re-add re-extracts
    if [[ "$dir" == /payloads/rootfs_tarballs ]]; then
        local base="${name%.tar.gz}"; base="${base%.tar.xz}"; base="${base%.tar.zst}"
        base="${base%.tar.bz2}"; base="${base%.tgz}"; base="${base%.tar}"
        rm -f "$payload_mnt/payloads/rootfs/$base/.ds_extracted"
    fi
    sync -f "$payload_mnt"
    log_info "Removed $rel."
}

# Install <file> as boot/grub/custom.cfg after grub-script-check accepts it.
write_custom_cfg() {
    local payload_mnt="$1" src="$2" dst checker
    [[ -f "$src" ]] || die "No such file: $src"
    dst="$payload_mnt/boot/grub/custom.cfg"
    [[ -d "$payload_mnt/boot/grub" ]] || die "Not a DriveStage drive (no boot/grub); run setup first."
    checker="$(command -v grub-script-check || command -v grub2-script-check || true)"
    if [[ -n "$checker" ]]; then
        # A file of only comments and blank lines is valid for GRUB to source,
        # but grub-script-check reports "contains no commands" for it.
        if grep -qvE '^[[:space:]]*(#.*)?$' "$src"; then
            "$checker" "$src" || die "custom.cfg has GRUB syntax errors; not saved."
        fi
    else
        log_warn "grub-script-check not found; saving without a syntax check."
    fi
    install -m 0644 "$src" "$dst.new"
    mv -f "$dst.new" "$dst"
    sync -f "$payload_mnt"
    log_info "Saved boot/grub/custom.cfg."
}

# ----------------------------------------------------------------------------
# Payload scanner / config refresher
# ----------------------------------------------------------------------------
# GRUB discovers payloads at boot time, so the menu needs no per-file
# entries. This function:
#   1. Extracts rootfs tarballs that are new or newer than their extraction
#      (GRUB cannot untar at boot).
#   2. Builds the host-side initramfs and boot.cfg for each rootfs directory.
#   3. Rewrites grub.cfg so it carries the current partition UUID.
# Run it after copying payloads onto the drive by hand.
scan_payloads() {
    local payload_mnt="$1"
    local count=0

    # --- Extract unextracted rootfs tarballs ---------------------------------
    # GRUB cannot untar at boot time, so we extract on the host.
    # Once extracted, the resulting directory is auto-discovered by GRUB.
    local tarball name target_dir
    for tarball in "$payload_mnt"/payloads/rootfs_tarballs/*.tar \
                   "$payload_mnt"/payloads/rootfs_tarballs/*.tar.gz \
                   "$payload_mnt"/payloads/rootfs_tarballs/*.tar.xz \
                   "$payload_mnt"/payloads/rootfs_tarballs/*.tar.zst \
                   "$payload_mnt"/payloads/rootfs_tarballs/*.tgz \
                   "$payload_mnt"/payloads/rootfs_tarballs/*.tar.bz2; do
        [[ -f "$tarball" ]] || continue
        name="$(basename "$tarball")"
        name="${name%.tar}"; name="${name%.tar.gz}"; name="${name%.tar.xz}"
        name="${name%.tar.zst}"; name="${name%.tgz}"; name="${name%.tar.bz2}"
        target_dir="$payload_mnt/payloads/rootfs/$name"

        local marker="$target_dir/.ds_extracted"
        if [[ ! -f "$marker" || "$tarball" -nt "$marker" ]]; then
            log_step "Extracting $name -> payloads/rootfs/$name ..."
            extract_rootfs_tarball "$tarball" "$target_dir"
            log_info "  ROOT: $name (newly extracted)"
        else
            log_dim "  ROOT: $name (already extracted)"
        fi
        count=$((count + 1))
    done

    # --- Prepare every rootfs directory for booting -------------------------
    local rd
    for rd in "$payload_mnt"/payloads/rootfs/*/; do
        [[ -d "$rd" ]] && prepare_rootfs "${rd%/}"
    done

    # --- Refresh the main grub.cfg (re-bakes UUID) ---------------------------
    generate_grub_main_cfg "$payload_mnt"

    # --- Summarize what's on the drive ---------------------------------------
    # Table-driven count via PAYLOAD_CATEGORIES (single source of truth).
    local row subdir kind label flags
    local -A count_of=()
    for row in "${PAYLOAD_CATEGORIES[@]}"; do
        IFS=':' read -r subdir kind label flags <<<"$row"
        local base="$payload_mnt/payloads/$subdir"
        local n=0
        case "$kind" in
            file)
                # read -ra splits the pattern list without glob expansion, so
                # '*.iso' is expanded only below, inside $base.
                local -a globs
                read -ra globs <<<"$flags"
                local g f
                for g in "${globs[@]}"; do
                    for f in "$base"/$g; do
                        [[ -f "$f" ]] && n=$((n + 1))
                    done
                done
                ;;
            dir)
                local d
                for d in "$base"/*/; do
                    [[ -d "$d" ]] && n=$((n + 1))
                done
                ;;
        esac
        count_of["$label"]=$n
    done

    log_info "Scan complete. GRUB will auto-discover at boot:"
    log_info "  ISOs    : ${count_of[ISOs]}  (in payloads/isos/)"
    log_info "  RootFS  : ${count_of[Extracted RootFS]}  (in payloads/rootfs/)"
    log_info "  Images  : ${count_of[Raw Images]}  (in payloads/images/ — stored, not bootable)"
    log_info "  Tarballs: $count  (in payloads/rootfs_tarballs/ — extracted on host)"
    log_dim "  No further action needed. Just boot the USB."
}

# ----------------------------------------------------------------------------
# Payload deployment (copy a file from host -> USB)
# ----------------------------------------------------------------------------

deploy_payload() {
    local disk="$1" src="$2"
    local payload_mnt dest_dir dest_path

    src="$(readlink -f "$src")"
    [[ -f "$src" ]] || die "Source file not found: $src"

    payload_mnt="$(mount_payload_partition "$disk")"
    mount_esp_partition "$disk" "$payload_mnt" >/dev/null

    local bn lower
    bn="$(basename "$src")"
    lower="$(printf '%s' "$bn" | tr '[:upper:]' '[:lower:]')"

    case "$lower" in
        *.iso)
            dest_dir="$payload_mnt/payloads/isos"
            ;;
        *.tar|*.tar.gz|*.tgz|*.tar.xz|*.tar.zst|*.tar.bz2)
            dest_dir="$payload_mnt/payloads/rootfs_tarballs"
            ;;
        *.img|*.raw)
            dest_dir="$payload_mnt/payloads/images"
            ;;
        *)
            log_warn "Unknown file type for '$bn'. Defaulting to /payloads/."
            dest_dir="$payload_mnt/payloads"
            ;;
    esac

    mkdir -p "$dest_dir"
    dest_path="${dest_dir}/${bn}"

    # Free-space check
    local free_kb src_bytes
    free_kb="$(df -P "$dest_dir" 2>/dev/null | awk 'NR==2{print $4}')"
    src_bytes="$(stat -c %s "$src" 2>/dev/null || echo 0)"
    if [[ -n "$free_kb" && "$src_bytes" -gt 0 ]]; then
        local free_bytes=$((free_kb * 1024))
        if (( src_bytes > free_bytes )); then
            die "Insufficient free space on payload partition: need $((src_bytes / 1024 / 1024)) MB, have $((free_bytes / 1024 / 1024)) MB"
        fi
        # A tarball is copied and then extracted: its unpacked size (often
        # 2-4x a compressed tarball) must fit as well.
        case "$bn" in
            *.tar|*.tar.gz|*.tgz|*.tar.xz|*.tar.zst|*.tar.bz2)
                local factor=3
                [[ "$bn" == *.tar ]] && factor=1
                if (( src_bytes * (1 + factor) > free_bytes )); then
                    log_warn "Free space ($((free_bytes / 1024 / 1024)) MB) may not hold this tarball and its extraction (about $((src_bytes * (1 + factor) / 1024 / 1024)) MB)."
                fi
                ;;
        esac
    fi

    log_step "Copying $bn -> ${dest_path#"$payload_mnt"}..."
    # rsync gives progress and resume capability. --info=progress2 prints one
    # overall percentage line (CR-separated), which the GUI reads.
    if [[ "$DS_PROGRESS" == 1 ]]; then
        run_child rsync -a --info=progress2 "$src" "$dest_path"
    else
        run_child rsync -ah --progress "$src" "$dest_path"
    fi
    log_step "Flushing writes to the drive..."
    run_child sync -f "$dest_path"

    # For tarballs, extract immediately so GRUB can auto-discover the
    # resulting directory at boot time. ISOs and images need no post-copy
    # step — the boot-time auto-scan will pick them up.
    case "$lower" in
        *.tar|*.tar.gz|*.tgz|*.tar.xz|*.tar.zst|*.tar.bz2)
            local name="$bn"
            name="${name%.tar}"; name="${name%.tar.gz}"; name="${name%.tar.xz}"
            name="${name%.tar.zst}"; name="${name%.tgz}"; name="${name%.tar.bz2}"
            local target_dir="$payload_mnt/payloads/rootfs/$name"
            local marker="$target_dir/.ds_extracted"
            if [[ ! -f "$marker" || "$dest_path" -nt "$marker" ]]; then
                log_step "Extracting tarball -> payloads/rootfs/$name ..."
                extract_rootfs_tarball "$dest_path" "$target_dir"
            fi
            prepare_rootfs "$target_dir"
            ;;
        *.img|*.raw)
            log_warn "'$bn' is stored in payloads/images/. Disk images cannot be booted"
            log_warn "from the DriveStage menu; write one to a disk with dd to use it."
            ;;
    esac

    log_info "Done. '$bn' deployed."
    log_dim "  No scan needed — GRUB auto-discovers payloads at boot time."
    log_dim "  Just eject the drive and boot from it."
}

# ----------------------------------------------------------------------------
# Listing
# ----------------------------------------------------------------------------

# Payload category table — single source of truth for both list_payloads
# and scan_payloads summary. Each row is: "<subdir>:<kind>:<label>:<flags>"
#   <subdir>  path under $payload_mnt/payloads/
#   <kind>    'file' or 'dir'
#   <label>   human-readable heading
#   <flags>   glob extensions only used for 'file' kinds (e.g. '*.iso')
PAYLOAD_CATEGORIES=(
    "isos:file:ISOs:*.iso"
    "rootfs_tarballs:file:RootFS Tarballs:*"
    "rootfs:dir:Extracted RootFS:"
    "images:file:Raw Images:*.img *.raw"
)

list_payloads() {
    local payload_mnt="$1"
    log_step "Registered payloads on this drive:"
    local found=0

    local row subdir kind label flags
    for row in "${PAYLOAD_CATEGORIES[@]}"; do
        IFS=':' read -r subdir kind label flags <<<"$row"
        local base="$payload_mnt/payloads/$subdir"
        local -a matches=()

        # Step-down discovery: build the candidate list, skip if empty.
        case "$kind" in
            file)
                # read -ra splits the pattern list without glob expansion, so
                # '*.iso' is expanded only below, inside $base.
                local -a globs
                read -ra globs <<<"$flags"
                local g f
                for g in "${globs[@]}"; do
                    for f in "$base"/$g; do
                        [[ -f "$f" ]] && matches+=("$f")
                    done
                done
                ;;
            dir)
                local d
                for d in "$base"/*/; do
                    [[ -d "$d" ]] && matches+=("${d%/}")
                done
                ;;
        esac
        (( ${#matches[@]} )) || continue

        printf '\n  %s%s:%s\n' "$C_BOLD" "$label" "$C_NC"
        local m size
        for m in "${matches[@]}"; do
            if [[ "$kind" == dir ]]; then
                size="$(du -sh "$m" | cut -f1)"
            else
                size="$(du -h "$m" | cut -f1)"
            fi
            printf '    %-50s %s\n' "$(basename "$m")" "$size"
            found=$((found + 1))   # ((found++)) returns 1 when found==0 and kills the script under set -e
        done
    done

    if (( found == 0 )); then
        printf '  %s(empty)%s\n' "$C_DIM" "$C_NC"
    fi
    echo
}

# ----------------------------------------------------------------------------
# Cleanup / wipe
# ----------------------------------------------------------------------------

clean_drive() {
    local disk="$1"
    if [[ "${ASSUME_YES:-0}" != "1" ]]; then
        confirm_destructive "$disk" "wipe"
    fi
    release_for_wipe "$disk"
    wipe_signatures "$disk"
    log_info "Drive $disk is now blank. Run 'setup' to provision it."
}

# ----------------------------------------------------------------------------
# Helper shell
# ----------------------------------------------------------------------------

open_shell() {
    local disk="$1"
    local payload_mnt esp_mnt
    payload_mnt="$(mount_payload_partition "$disk")"
    esp_mnt="$(mount_esp_partition "$disk" "$payload_mnt")"
    cat <<EOF

${C_BOLD}DriveStage helper shell${C_NC}
  Disk          : $disk
  Payload mount : $payload_mnt
  ESP mount     : $esp_mnt

Useful commands:
  ls \$PAYLOAD_MNT/payloads/
  sudo ./blkstage.sh scan $disk
  sudo ./blkstage.sh list  $disk

Type 'exit' to leave. Partitions will NOT be auto-unmounted.

EOF
    PAYLOAD_MNT="$payload_mnt" ESP_MNT="$esp_mnt" \
        PS1='drivestage> ' bash --noprofile --norc
}

# ----------------------------------------------------------------------------
# Usage / main
# ----------------------------------------------------------------------------

usage() {
    cat <<EOF
${C_BOLD}blkstage.sh${C_NC} — DriveStage Engine (BlkStage)

${C_BOLD}USAGE:${C_NC}
    sudo $0 <command> <device> [options]
    $0 -V, --version    Print version and exit

${C_BOLD}COMMANDS:${C_NC}
    setup  <device> [payload-file]
        Partition, format, install GRUB (UEFI+BIOS), create directory
        structure, write the auto-scan grub.cfg. If a payload file is
        given, deploy it after setup. ISOs copied into payloads/isos/
        afterwards need no further command.

    deploy <device> <payload-file>
        Copy a .iso, .tar(.gz/.xz/.zst/.bz2) or .img/.raw into the matching
        payloads/ subdirectory. Tarballs are extracted and the rootfs is
        prepared for boot (initramfs in <dir>/.drivestage/). Disk images are
        stored and listed, not booted.

    scan   <device>
        Extract tarballs that are new or newer than their extraction,
        prepare every rootfs directory for boot, and rewrite grub.cfg with
        the current partition UUID. Not needed after copying ISOs; run it
        after copying tarballs or rootfs directories by hand.

    list   <device>
        Show currently registered payloads and their sizes.

    shell  <device>
        Mount the payload + ESP partitions and drop into a helper shell.
        The partitions stay mounted after the shell exits.

    mount  <device>
        Mount the payload partition at \$MOUNT_BASE/payload and the ESP at
        \$MOUNT_BASE/payload/boot/efi, and leave them mounted (used by the
        GUI before it reads or writes files on the drive).

    umount <device>
        Unmount everything this tool mounted for <device>.

    bootloader <device> <grub|systemd-boot|limine|refind>
        Choose the drive's UEFI menu. systemd-boot, Limine and rEFInd cannot
        open ISO files, so they get one entry that chainloads the DriveStage
        GRUB (/EFI/drivestage/grubx64.efi), which boots the payloads. 'grub'
        puts GRUB back as the UEFI loader. BIOS boot is always GRUB.

    status <device>
        Print the installed loaders as key=value lines (uefi=, bios=,
        chain=, grub_cfg=).

    inventory <device>
        List payloads as kind<TAB>bytes<TAB>path lines (for the GUI).

    remove <device> <path>
        Delete one payload, e.g. /payloads/isos/old.iso.

    read-custom <device> / write-custom <device> <file>
        Print, or replace, boot/grub/custom.cfg. write-custom runs
        grub-script-check first and refuses a file with errors.

    clean  <device>
        DANGER: wipe the partition table and all signatures on <device>.

${C_BOLD}ENVIRONMENT (override as needed):${C_NC}
    ESP_SIZE_MB       ESP partition size in MiB            (default: 512)
    BIOS_BOOT_SIZE_MB BIOS boot partition size in MiB      (default: 1)
    PAYLOAD_SIZE_MB   Payload partition size in MiB; 0 =   (default: 0)
                      use all remaining disk space
    PAYLOAD_LABEL     ext4 filesystem label                (default: DRIVESTAGE)
    ESP_LABEL         FAT32 ESP label, max 11 chars        (default: DSTAGE-EFI)
    GRUB_UEFI         Install GRUB for UEFI (1/0)          (default: 1)
    GRUB_BIOS         Install GRUB for BIOS (1/0)          (default: 1)
    UEFI_MENU         setup: grub, systemd-boot, limine,   (default: grub)
                      or refind (see 'bootloader')
    DS_PROGRESS       Print "@@progress N T label" lines   (default: 0)
    NO_COLOR          Set to disable coloured output
    MOUNT_BASE        Mount prefix                         (default: /mnt/drivestage)
    CONF_FILE         Optional config file to source       (default: /etc/drivestage.conf)
    ASSUME_YES        Set to 1 to skip confirmation prompts

${C_BOLD}EXAMPLES:${C_NC}
    # Provision a fresh USB drive at /dev/sdb (one-time)
    sudo $0 setup /dev/sdb

    # Provision with a fixed 8 GiB payload partition (remainder unallocated)
    sudo env PAYLOAD_SIZE_MB=8192 $0 setup /dev/sdb

    # Provision + deploy an initial ISO in one go
    sudo $0 setup /dev/sdb ./ubuntu-24.04.iso

    # Add more ISOs later, either way:
    #   (a) mount the drive and copy .iso files into payloads/isos/;
    #   (b) or use deploy (progress, free-space check, tarball extraction):
    sudo $0 deploy /dev/sdb ./archlinux-2026.08.01-x86_64.iso

    # List what's on the drive
    sudo $0 list /dev/sdb

    # After copying tarballs or rootfs directories by hand
    sudo $0 scan /dev/sdb

${C_BOLD}WORKFLOW (drop-and-boot, inspired by Easy2Boot):${C_NC}
    1. sudo $0 setup /dev/sdb              # one-time provisioning
    2. Copy .iso files into payloads/isos/ # drag-and-drop, no script
    3. Eject the USB and boot from it       # GRUB auto-discovers payloads
    4. Pick an entry from the menu

${C_BOLD}NOTES:${C_NC}
    - The script refuses any disk that holds a system mount (/, /boot, /usr,
      /home, ...) or active swap on any partition or stacked device, and
      refuses to wipe a disk with open LUKS, LVM, RAID or multipath holders.
    - Destructive operations require interactive confirmation (or ASSUME_YES=1).
    - BOOT-TIME AUTO-SCAN: GRUB scans payloads/isos/ and payloads/rootfs/ at
      boot and builds the menu from what it finds. Disk images in
      payloads/images/ are listed in one information entry.
    - Distros recognized at boot via filename pattern matching:
      Ubuntu, Debian, Arch, Manjaro, Fedora, CentOS Stream, Rocky, Alma,
      openSUSE, Kali, Parrot, Tails, Knoppix, SystemRescue, Alpine, Void,
      Gentoo, Slax, TinyCore, Clonezilla, GParted, Mint, elementary, Pop!_OS.
      Unrecognized ISOs fall back to GRUB's loopback.cfg chainload.
    - Tarballs (.tar, .tar.gz, .tar.xz, .tar.zst, .tar.bz2) are extracted on
      the host (GRUB cannot untar at boot) by 'deploy' or 'scan'.
    - A rootfs boots its own kernel from <dir>/boot with a DriveStage
      initramfs that switch_roots into the directory. Extra kernel
      arguments: one or more lines in <dir>/.drivestage/cmdline.

EOF
}

# Globals set during setup
CURRENT_DISK=""

main() {
    local cmd="${1:-}" dev="${2:-}"
    [[ -n "$cmd" ]] || { usage; exit 1; }

    case "$cmd" in
        -h|--help|help) usage; exit 0 ;;
        -V|--version) echo "drivestage $DS_VERSION"; exit 0 ;;
    esac

    check_root "$cmd"
    check_commands
    check_labels

    # One run at a time: every drive is mounted under the same MOUNT_BASE.
    # The kernel drops the lock when the holder (and any child still
    # copying) exits, so a stale lock file is harmless.
    exec 9>/var/lock/drivestage.lock
    if ! flock -n 9; then
        die "Another drivestage run (CLI or GUI) is working on a drive. Wait for it to finish."
    fi

    # 'setup' may take an optional payload file as $3
    local payload_arg="${3:-}"

    # Resolve device for all commands except 'help'
    if [[ -z "$dev" && "$cmd" != "help" ]]; then
        dev="$(pick_disk_interactive)"
    fi
    local disk=""
    if [[ -n "$dev" ]]; then
        disk="$(resolve_device "$dev")"
        is_whole_disk "$disk" || die "$disk is a partition, not a whole disk."
        guard_root_disk "$disk"
    fi
    CURRENT_DISK="$disk"

    # Cleanup trap: unmount our mountpoints on exit; INT/TERM exit
    # immediately so Ctrl-C is never deferred behind long-running children
    # or a slow cleanup path.
    _cleanup_done=0
    cleanup_on_exit() {
        local rc=$?
        trap - EXIT INT TERM
        (( _cleanup_done )) && exit "$rc"
        _cleanup_done=1
        if [[ -n "$CURRENT_DISK" && "${KEEP_MOUNTED:-0}" != 1 ]]; then
            unmount_all "$CURRENT_DISK" 2>/dev/null || true
        fi
        exit "$rc"
    }
    trap cleanup_on_exit EXIT
    trap 'stop_child; exit 130' INT
    trap 'stop_child; exit 143' TERM

    case "$cmd" in
        setup)
            if [[ "${ASSUME_YES:-0}" != "1" ]]; then
                confirm_destructive "$disk" "partition and format"
            fi
            case "$UEFI_MENU" in
                grub|systemd-boot|limine|refind) ;;
                *) die "UEFI_MENU must be grub, systemd-boot, limine or refind." ;;
            esac
            # Unmount stale and desktop-automounted filesystems before wiping.
            release_for_wipe "$disk"
            progress 1 7 "Wiping signatures"
            wipe_signatures "$disk"
            progress 2 7 "Partitioning"
            create_partitions "$disk"
            progress 3 7 "Formatting"
            format_partitions "$disk"
            local mounts payload_mnt esp_mnt
            progress 4 7 "Mounting and creating directories"
            mounts="$(mount_all "$disk")"
            payload_mnt="$(printf '%s' "$mounts" | sed -n '1p')"
            esp_mnt="$(printf '%s' "$mounts" | sed -n '2p')"
            create_directory_structure "$payload_mnt"
            progress 5 7 "Installing GRUB"
            install_grub "$disk" "$payload_mnt" "$esp_mnt"
            if [[ "$UEFI_MENU" != grub ]]; then
                [[ "$GRUB_UEFI" == 1 ]] || die "UEFI_MENU=$UEFI_MENU needs the UEFI target (GRUB_UEFI=1)."
                set_uefi_menu "$disk" "$payload_mnt" "$esp_mnt" "$UEFI_MENU"
            fi
            progress 6 7 "Writing the boot menu"
            scan_payloads "$payload_mnt"
            list_payloads "$payload_mnt"
            if [[ -n "$payload_arg" ]]; then
                log_step "Deploying initial payload: $payload_arg"
                deploy_payload "$disk" "$payload_arg"
            fi
            progress 7 7 "Done"
            log_info "Setup complete. The drive is unmounted and can be removed."
            log_dim "Add payloads with: $(basename "$0") deploy $disk <file.iso|rootfs.tar.*|disk.img>"
            ;;
        deploy)
            [[ -n "$payload_arg" ]] || die "deploy requires a payload file argument."
            deploy_payload "$disk" "$payload_arg"
            ;;
        scan)
            local payload_mnt
            payload_mnt="$(mount_payload_partition "$disk")"
            scan_payloads "$payload_mnt"
            list_payloads "$payload_mnt"
            ;;
        list)
            local payload_mnt
            payload_mnt="$(mount_payload_partition "$disk")"
            list_payloads "$payload_mnt"
            ;;
        shell)
            KEEP_MOUNTED=1
            open_shell "$disk"
            ;;
        mount)
            KEEP_MOUNTED=1
            local mounts
            mounts="$(mount_all "$disk")"
            printf '%s\n' "$mounts"
            ;;
        umount|unmount)
            unmount_all "$disk"
            log_info "All DriveStage mounts on $disk released."
            ;;
        bootloader)
            local menu="${payload_arg}" mounts payload_mnt esp_mnt
            [[ -n "$menu" ]] || die "bootloader needs a menu: grub, systemd-boot, limine or refind."
            mounts="$(mount_all "$disk")"
            payload_mnt="$(printf '%s' "$mounts" | sed -n '1p')"
            esp_mnt="$(printf '%s' "$mounts" | sed -n '2p')"
            [[ -f "$payload_mnt/boot/grub/grub.cfg" ]] \
                || die "$disk is not a DriveStage drive (no boot/grub/grub.cfg); run setup first."
            set_uefi_menu "$disk" "$payload_mnt" "$esp_mnt" "$menu"
            ;;
        inventory|remove|read-custom|write-custom)
            local mounts payload_mnt
            mounts="$(mount_all "$disk")"
            payload_mnt="$(printf '%s' "$mounts" | sed -n '1p')"
            case "$cmd" in
                inventory)    print_inventory "$payload_mnt" ;;
                remove)       [[ -n "$payload_arg" ]] || die "remove needs a payload path."
                              remove_payload "$payload_mnt" "$payload_arg" ;;
                read-custom)  if [[ -f "$payload_mnt/boot/grub/custom.cfg" ]]; then
                                  cat "$payload_mnt/boot/grub/custom.cfg"
                              fi ;;
                write-custom) [[ -n "$payload_arg" ]] || die "write-custom needs a file."
                              write_custom_cfg "$payload_mnt" "$payload_arg" ;;
            esac
            ;;
        status)
            local mounts payload_mnt esp_mnt
            mounts="$(mount_all "$disk")"
            payload_mnt="$(printf '%s' "$mounts" | sed -n '1p')"
            esp_mnt="$(printf '%s' "$mounts" | sed -n '2p')"
            report_status "$disk" "$payload_mnt" "$esp_mnt"
            ;;
        clean)
            clean_drive "$disk"
            ;;
        *)
            die "Unknown command: $cmd (try: $0 --help)"
            ;;
    esac
}

main "$@"
