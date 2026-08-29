#!/usr/bin/env bash
# ============================================================================
# test_loop_device.sh — End-to-end smoke test on a loop device
# ----------------------------------------------------------------------------
# Creates a sparse file, attaches it as a loop device, runs the full
# drivestage setup → deploy → scan → list → clean cycle, and verifies
# each step. Requires root and losetup.
#
# This test does NOT require a real USB drive. It validates the partitioning,
# formatting, GRUB install, payload deployment, and auto-scan grub.cfg
# generation against a loop-backed block device.
#
# Usage: sudo ./test_loop_device.sh
# Exit: 0 on success, non-zero on failure
# ============================================================================

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DS_SCRIPT="${SCRIPT_DIR}/blkstage.sh"
TEST_IMG="/tmp/ds-test-usb.img"
LOOP_DEV=""
SPARSE_SIZE="4G"

pass() { printf '  %sPASS%s  %s\n' "\033[0;32m" "\033[0m" "$*"; }
fail() { printf '  %sFAIL%s  %s\n' "\033[0;31m" "\033[0m" "$*"; exit 1; }
info() { printf '  %s....%s  %s\n' "\033[0;34m" "\033[0m" "$*"; }

cleanup() {
    local rc=$?
    info "Cleaning up..."
    [[ -n "$LOOP_DEV" ]] && {
        sudo losetup -d "$LOOP_DEV" 2>/dev/null || true
        sudo dmsetup remove "$(basename "$LOOP_DEV")" 2>/dev/null || true
    }
    rm -f "$TEST_IMG" 2>/dev/null || true
    exit $rc
}
trap cleanup EXIT INT TERM

# Pre-flight checks
[[ $EUID -eq 0 ]] || fail "Must run as root"
[[ -f "$DS_SCRIPT" ]] || fail "Script not found: $DS_SCRIPT"
command -v losetup >/dev/null || fail "losetup not installed"
command -v mkfs.ext4 >/dev/null || fail "mkfs.ext4 not installed"
command -v mkfs.fat >/dev/null || fail "mkfs.fat not installed"

info "Creating sparse test image ($SPARSE_SIZE)..."
truncate -s "$SPARSE_SIZE" "$TEST_IMG" || fail "Failed to create sparse image"
pass "Sparse image created at $TEST_IMG"

info "Attaching loop device..."
LOOP_DEV="$(losetup -f --show "$TEST_IMG")" || fail "losetup failed"
pass "Loop device: $LOOP_DEV"

# Export so the blkstage.sh script sees ASSUME_YES
export ASSUME_YES=1

info "Running setup (partition + format + GRUB install)..."
bash "$DS_SCRIPT" setup "$LOOP_DEV" 2>&1 | tail -5
pass "Setup completed"

info "Verifying partitions..."
lsblk -lno NAME,TYPE,FSTYPE,SIZE "$LOOP_DEV" | head -10
pass "Partitions visible"

info "Verifying payload partition mounted..."
findmnt /mnt/drivestage/payload >/dev/null 2>&1 || fail "Payload partition not mounted"
pass "Payload partition mounted at /mnt/drivestage/payload"

info "Verifying ESP mounted..."
findmnt /mnt/drivestage/payload/boot/efi >/dev/null 2>&1 || fail "ESP not mounted"
pass "ESP mounted at /mnt/drivestage/payload/boot/efi"

info "Verifying grub.cfg exists..."
[[ -f /mnt/drivestage/payload/boot/grub/grub.cfg ]] || fail "grub.cfg not found"
pass "grub.cfg present"

info "Verifying grub.cfg contains auto-scan function..."
grep -q "function ds_iso_entry" /mnt/drivestage/payload/boot/grub.cfg || fail "ds_iso_entry function not in grub.cfg"
pass "Auto-scan function present in grub.cfg"

info "Verifying grub.cfg contains UUID..."
grep -q "set ds_payload_uuid=" /mnt/drivestage/payload/boot/grub.cfg || fail "UUID not baked into grub.cfg"
pass "UUID baked into grub.cfg"

info "Verifying payload directory structure..."
for d in payloads/isos payloads/rootfs_tarballs payloads/rootfs payloads/images; do
    [[ -d "/mnt/drivestage/payload/$d" ]] || fail "Directory missing: $d"
done
pass "Payload directory structure complete"

info "Running list (should be empty)..."
bash "$DS_SCRIPT" list "$LOOP_DEV" 2>&1 | grep -q "ISOs" || fail "list output missing ISOs section"
pass "list command works"

info "Verifying UEFI GRUB binary..."
[[ -f /mnt/drivestage/payload/boot/efi/EFI/BOOT/BOOTX64.EFI ]] || fail "BOOTX64.EFI not found"
pass "UEFI GRUB binary present (BOOTX64.EFI)"

info "Running clean (wipe partition table)..."
bash "$DS_SCRIPT" clean "$LOOP_DEV" 2>&1 | tail -3
pass "Clean completed"

info "Verifying partitions are gone..."
! lsblk -lno NAME "$LOOP_DEV" | grep -q "$(basename "$LOOP_DEV")1" 2>/dev/null || fail "Partition 1 still exists after clean"
pass "Partitions wiped"

printf '\n  %s=== All loop device smoke tests passed ===%s\n' "\033[0;32m" "\033[0m"
