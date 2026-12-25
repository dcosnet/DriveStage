#!/usr/bin/env bash
# ============================================================================
# test_qemu_boot.sh — boot a DriveStage drive in QEMU (BIOS, UEFI, and UEFI
# through the systemd-boot menu) and check that a rootfs payload comes up.
# ----------------------------------------------------------------------------
# Builds a small test rootfs from a host kernel and the host's busybox, runs
# setup + deploy on a loop device, then boots the image and waits for the
# rootfs init to print DS_ROOTFS_OK on the serial console.
#
# Needs: root, qemu-system-x86_64, OVMF (edk2), a static busybox, a kernel
# with its /lib/modules tree. Overrides:
#   TEST_DIR     scratch directory              (default: /tmp/ds-qemu-test)
#   TEST_KERNEL  kernel image                   (default: /boot/vmlinuz-linux)
#   OVMF_CODE    OVMF code image                (default: edk2 x64 path)
#   OVMF_VARS    OVMF vars template             (default: edk2 x64 path)
#   SKIP_SDBOOT  1 = skip the systemd-boot run  (default: 0)
#
# Usage: sudo ./test_qemu_boot.sh
# ============================================================================

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DS_SCRIPT="${SCRIPT_DIR}/blkstage.sh"
TEST_DIR="${TEST_DIR:-/tmp/ds-qemu-test}"
TEST_KERNEL="${TEST_KERNEL:-/boot/vmlinuz-linux}"
OVMF_CODE="${OVMF_CODE:-/usr/share/edk2/x64/OVMF_CODE.4m.fd}"
OVMF_VARS="${OVMF_VARS:-/usr/share/edk2/x64/OVMF_VARS.4m.fd}"
SKIP_SDBOOT="${SKIP_SDBOOT:-0}"
LOOP_DEV=""

pass() { printf "  \033[0;32mPASS\033[0m  %s\n" "$*"; }
fail() { printf "  \033[0;31mFAIL\033[0m  %s\n" "$*"; exit 1; }
info() { printf "  \033[0;34m....\033[0m  %s\n" "$*"; }

cleanup() {
    local rc=$?
    if [[ -n "$LOOP_DEV" ]]; then
        bash "$DS_SCRIPT" umount "$LOOP_DEV" >/dev/null 2>&1 || true
        losetup -d "$LOOP_DEV" 2>/dev/null || true
    fi
    rm -rf "${TEST_DIR:?}"
    exit "$rc"
}
trap cleanup EXIT INT TERM

[[ $EUID -eq 0 ]] || fail "Must run as root"
command -v qemu-system-x86_64 >/dev/null || fail "qemu-system-x86_64 not installed"
[[ -f "$TEST_KERNEL" ]] || fail "kernel not found: $TEST_KERNEL (set TEST_KERNEL)"
[[ -f "$OVMF_CODE" && -f "$OVMF_VARS" ]] || fail "OVMF not found (set OVMF_CODE / OVMF_VARS)"
BB="$(command -v busybox)" || fail "busybox not installed"
file -L "$BB" | grep -q 'statically linked' || fail "$BB is not statically linked (the test rootfs needs a static busybox)"

KVER="$(file -bL "$TEST_KERNEL" | grep -oE 'version [^ ]+' | cut -d' ' -f2)"
[[ -n "$KVER" && -d "/lib/modules/$KVER" ]] || fail "no /lib/modules for kernel version '${KVER:-?}'"
pass "kernel $TEST_KERNEL ($KVER)"

rm -rf "${TEST_DIR:?}"
mkdir -p "$TEST_DIR"

info "Building the test rootfs..."
ROOT="$TEST_DIR/testroot"
mkdir -p "$ROOT"/{bin,sbin,boot,proc,sys,dev,lib/modules,.drivestage}
install -m 0644 "$TEST_KERNEL" "$ROOT/boot/vmlinuz-$KVER"
cp -a "/lib/modules/$KVER" "$ROOT/lib/modules/"
install -m 0755 "$BB" "$ROOT/bin/busybox"
echo "inside-testroot" > "$ROOT/ds-marker"
cat > "$ROOT/sbin/init" <<'EOF'
#!/bin/busybox sh
/bin/busybox mount -t proc proc /proc 2>/dev/null
cmdline="$(/bin/busybox cat /proc/cmdline)"
if [ "$(/bin/busybox cat /ds-marker)" != "inside-testroot" ]; then
    echo "DS_ROOTFS_WRONG_ROOT"
elif ! echo " $cmdline " | /bin/busybox grep -q ' rw .*ds_test=1 '; then
    echo "DS_ROOTFS_BAD_CMDLINE: $cmdline"
else
    echo "DS_ROOTFS_OK"
fi
/bin/busybox poweroff -f
EOF
chmod 0755 "$ROOT/sbin/init"
# Two lines, appended by the engine to its default "rw".
printf 'console=ttyS0 panic=-1\nds_test=1\n' > "$ROOT/.drivestage/cmdline"
tar -C "$TEST_DIR" -cf "$TEST_DIR/testroot.tar" testroot
rm -rf "${ROOT:?}"
pass "test rootfs tarball built"

truncate -s 4G "$TEST_DIR/drive.img"
LOOP_DEV="$(losetup -fP --show "$TEST_DIR/drive.img")"
export ASSUME_YES=1
bash "$DS_SCRIPT" setup "$LOOP_DEV" >"$TEST_DIR/setup.log" 2>&1 || { tail -20 "$TEST_DIR/setup.log"; fail "setup failed"; }
pass "setup on $LOOP_DEV"
bash "$DS_SCRIPT" deploy "$LOOP_DEV" "$TEST_DIR/testroot.tar" >"$TEST_DIR/deploy.log" 2>&1 || { tail -20 "$TEST_DIR/deploy.log"; fail "deploy failed"; }
grep -q "ROOT: testroot prepared" "$TEST_DIR/deploy.log" || { tail -20 "$TEST_DIR/deploy.log"; fail "rootfs was not prepared"; }
pass "rootfs deployed and prepared"

mnt="$(bash "$DS_SCRIPT" mount "$LOOP_DEV" 2>/dev/null | head -n1)"
grub-script-check "$mnt/boot/grub/grub.cfg" || fail "grub.cfg does not pass grub-script-check"
[[ -f "$mnt/payloads/rootfs/testroot/.drivestage/initrd.img" ]] || fail "initrd.img missing"
pass "grub.cfg valid, initramfs present"
bash "$DS_SCRIPT" umount "$LOOP_DEV" >/dev/null 2>&1

# Boot and wait for the marker. $1 = label, rest = extra qemu args.
boot() {
    local label="$1"; shift
    local log="$TEST_DIR/serial-$label.log"
    info "Booting ($label)..."
    timeout 240 qemu-system-x86_64 -m 1024 -nographic -no-reboot \
        -drive "file=$TEST_DIR/drive.img,format=raw,if=virtio" \
        -serial "file:$log" -monitor none -display none "$@" >/dev/null 2>&1 || true
    if grep -q DS_ROOTFS_OK "$log"; then
        pass "$label: rootfs booted"
    else
        tail -25 "$log" | tr -d '\r'
        fail "$label: no DS_ROOTFS_OK on the serial console"
    fi
}

ACCEL=()
[[ -w /dev/kvm ]] && ACCEL=(-enable-kvm -cpu host)

losetup -d "$LOOP_DEV"; LOOP_DEV=""
boot bios "${ACCEL[@]}"
cp "$OVMF_VARS" "$TEST_DIR/vars.fd"
boot uefi "${ACCEL[@]}" \
    -drive "if=pflash,format=raw,readonly=on,file=$OVMF_CODE" \
    -drive "if=pflash,format=raw,file=$TEST_DIR/vars.fd"

if [[ "$SKIP_SDBOOT" != 1 ]] && command -v bootctl >/dev/null; then
    LOOP_DEV="$(losetup -fP --show "$TEST_DIR/drive.img")"
    bash "$DS_SCRIPT" bootloader "$LOOP_DEV" systemd-boot >"$TEST_DIR/sdboot.log" 2>&1 \
        || { tail -20 "$TEST_DIR/sdboot.log"; fail "bootloader systemd-boot failed"; }
    st="$(bash "$DS_SCRIPT" status "$LOOP_DEV" 2>/dev/null)"
    grep -qx 'uefi=systemd-boot' <<<"$st" && grep -qx 'chain=yes' <<<"$st" && grep -qx 'bios=grub' <<<"$st" \
        || { echo "$st"; fail "status after systemd-boot install"; }
    pass "systemd-boot installed as the UEFI menu ($(tr '\n' ' ' <<<"$st"))"
    losetup -d "$LOOP_DEV"; LOOP_DEV=""
    cp "$OVMF_VARS" "$TEST_DIR/vars.fd"
    boot uefi-systemd-boot "${ACCEL[@]}" \
        -drive "if=pflash,format=raw,readonly=on,file=$OVMF_CODE" \
        -drive "if=pflash,format=raw,file=$TEST_DIR/vars.fd"
fi

echo
pass "All QEMU boot checks passed."
