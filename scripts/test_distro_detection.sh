#!/usr/bin/env bash
# Test the distro-detection function in isolation
set -euo pipefail

# Resolve the repo's scripts/ directory relative to this file so the suite
# works from any CWD (local dev, CI runner, etc.).
script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
engine="${script_dir}/blkstage.sh"

# Source the script's functions without running main
# We extract detect_distro_profile by sourcing with a fake main guard
# shellcheck disable=SC1090  # process substitution source is intentional
source <(sed -n '1,/^main "$@"$/p' "$engine" | head -n -1)

# Test cases
declare -a cases=(
    "ubuntu-24.04-desktop-amd64.iso:ubuntu"
    "ubuntu-22.04.3-live-server-amd64.iso:ubuntu"
    "debian-live-12.5.0-amd64-gnome.iso:debian"
    "debian-12.5.0-amd64-netinst.iso:debian"
    "archlinux-2026.08.01-x86_64.iso:arch"
    "arch-linux-2024.08.iso:arch"
    "manjaro-kde-23.1.4-240515-linux65.iso:manjaro"
    "Fedora-Workstation-Live-x86_64-40.iso:fedora"
    "CentOS-Stream-9-latest-x86_64-dvd1.iso:centos_stream"
    "CentOS-7-x86_64-Minimal.iso:centos"
    "Rocky-9.4-x86_64-minimal.iso:rocky"
    "AlmaLinux-9.4-x86_64-minimal.iso:alma"
    "openSUSE-Tumbleweed-DVD-x86_64-Current.iso:opensuse"
    "openSUSE-Leap-15.5-DVD-x86_64.iso:opensuse"
    "kali-linux-2024.2-live-amd64.iso:kali"
    "Parrot-security-6.0_amd64.iso:parrot"
    "tails-amd64-6.0.iso:tails"
    "knoppix_v9.1DVD.iso:knoppix"
    "systemrescue-11.00-amd64.iso:systemrescue"
    "alpine-standard-3.20.0-x86_64.iso:alpine"
    "void-live-x86_64-20240314.iso:void"
    "gentoo-livecd-amd64.iso:gentoo"
    "slax-64bit-15.0.4.iso:slax"
    "TinyCore-15.0.iso:tinycore"
    "clonezilla-live-3.1.0-8-amd64.iso:clonezilla"
    "gparted-live-1.6.0-1-amd64.iso:gparted"
    "linuxmint-21.3-cinnamon-64bit.iso:mint"
    "elementaryos-7.1-stable.iso:elementary"
    "pop-os_22.04_amd64_intel.iso:popos"
    "some-random-distro.iso:unknown"
)

pass=0
fail=0
for c in "${cases[@]}"; do
    fn="${c%:*}"
    expected="${c##*:}"
    actual="$(detect_distro_profile "$fn")"
    if [[ "$actual" == "$expected" ]]; then
        printf '  OK   %-50s -> %s\n' "$fn" "$actual"
        pass=$((pass + 1))
    else
        printf '  FAIL %-50s expected=%s got=%s\n' "$fn" "$expected" "$actual"
        fail=$((fail + 1))
    fi
done

echo
echo "Results: $pass passed, $fail failed"
[[ $fail -eq 0 ]]
