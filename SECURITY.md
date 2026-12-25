# Security Policy

## Supported versions

drivestage is pre-1.0 software. Only the most recent minor release line
receives security fixes.

| Version | Supported          | Notes                                |
|---------|--------------------|--------------------------------------|
| 0.6.x   | :white_check_mark: | Current release line                 |
| < 0.6   | :x:                | Upgrade to 0.6.x                     |

---

## Reporting a vulnerability

**Do not open a public GitHub issue for security vulnerabilities.**

Email vulnerability reports to **[security@dcos.net](mailto:security@dcos.net)**.
Please include:

1. A description of the issue and its impact.
2. The exact `blkstage.sh` subcommand(s) or GUI flow involved.
3. Reproduction steps (commands, ISO filenames, device path).
4. The output of `blkstage.sh --version`.
5. Your distro, kernel, and (if relevant) Rust toolchain version.
6. Any suggested remediation.

You will receive an acknowledgement within **5 business days**. If you do not,
follow up — the maintainer may be offline.

### Coordinated disclosure

We follow a **90-day coordinated disclosure** timeline:

| Day  | Action                                                            |
|------|-------------------------------------------------------------------|
| 0    | Reporter emails `security@dcos.net`                               |
| ≤ 5  | Maintainer acknowledges receipt                                   |
| ≤ 14 | Maintainer triages and assigns a severity (see below)             |
| ≤ 30 | Maintainer proposes a fix or mitigation; reporter reviews         |
| ≤ 60 | Fix lands on a maintenance branch and a patch release is cut      |
| ≤ 90 | Public advisory published (CVE requested if eligible)             |

If a fix is delayed, the reporter is kept informed at each milestone. Reporters
who wish to extend the 90-day window are encouraged to ask — extensions are
granted in good faith.

### Severity

We use [CVSS v3.1](https://www.first.org/cvss/calculator/3.1). Examples
relevant to this project:

| Severity  | Example                                                                          |
|-----------|----------------------------------------------------------------------------------|
| Critical  | Script wipes the OS disk on a non-USB device under any input                     |
| High      | Sudo password leaks to disk, logs, or another process                            |
| Medium    | A distro-detection false negative causes the wrong kernel args on a known ISO    |
| Low       | Cosmetic information leak (e.g. device serial printed to stdout)                 |

---

## Threat model

drivestage is a **disk-destroying, privilege-elevating** tool. Treat it
with the same caution as `dd`, `mkfs`, or `parted`. The realistic threats are:

1. **Wrong-device wipe.** The user runs `setup` against a path that turns out
   to be the OS disk, an LVM member, or a LUKS-backed device. Data loss is
   total and unrecoverable.
2. **Credential exposure.** When sudo needs a password, the GUI asks for it
   to run the engine. A leak (logs, core dump, swap, /proc/<pid>/environ)
   discloses it to other local users or to anyone with later physical access.
3. **Tampered config file.** `blkstage.sh` sources an optional
   `CONF_FILE` (`/etc/drivestage.conf`). A world-writable or non-root-owned
   conf file is a local privilege escalation vector — any user could plant
   shell that runs as root on the next invocation.
4. **Concurrent invocation.** Two `setup` or `deploy` runs racing on the same
   device produce a corrupted partition table or half-written GRUB image.
5. **Hostile ISO payloads.** The tool copies ISO files verbatim. It does not
   inspect ISO contents. Booting a malicious ISO is the user's responsibility
   — but the tool must not silently boot a different ISO than the one the user
   selected.
6. **CI/supply-chain.** A compromised dependency in `Cargo.lock` could ship
   malicious code into the GUI binary.

The tool is **not** designed to defend against an attacker with write access
to the drivestage installation itself (`/usr/bin/drivestage`,
`/usr/lib/drivestage/`, or the git checkout), or against code already
running as the desktop user: such code can wait for the user's sudo
credentials as easily as DriveStage can. When no system copy is installed
the GUI writes its built-in engine to a 0700 directory of the user
(`$XDG_RUNTIME_DIR/drivestage`) and runs it from there; install the
system copy to keep the script root-owned.

---

## Security measures in place

The following mitigations are present in 0.6.x. Each is documented in
[`CHANGELOG.md`](./CHANGELOG.md) and tested where feasible.

### Disk safety

- **`guard_root_disk`** walks the disk, its partitions and every device
  stacked on them (`lsblk`), and refuses the disk when any of them backs a
  system mount (`/`, `/boot`, `/usr`, `/var`, `/home`, `/etc`, `/efi`,
  `/opt`, `/srv` or below) or active swap. This covers root on LUKS or LVM.
- **`release_for_wipe`** runs before `setup` and `clean`: it refuses while
  a LUKS, LVM, RAID, device-mapper or multipath holder is open on the disk,
  and unmounts every other mount of the disk (stopping if one is busy).
- **Typed confirmation.** `setup` and `clean` require the device name
  before any destructive operation begins; the GUI asks for it too.
- **Host firmware untouched.** `grub-install --no-nvram`, `bootctl
  --variables=no`.
- **Free-space check.** `deploy` verifies free space before copying,
  and warns when a tarball and its extraction may not both fit.
- **Clean interruption.** Long steps run in their own process group.
  INT/TERM stop the step at once, remove a partial copy, flush the drive,
  unmount it, and exit 130/143.
- **Shared mountpoint.** Drives are mounted under one `MOUNT_BASE`; the
  engine refuses to mount over a mountpoint that holds another drive.
- **Payload removal is confined.** `remove` accepts only
  `/payloads/{isos,rootfs,rootfs_tarballs,images}/<name>` (no `..`, no
  nested paths).
- **`custom.cfg` is checked.** `write-custom` runs `grub-script-check` and
  installs the file atomically.

### Credential handling

- **`Zeroizing<String>`** wraps the sudo password in the GUI (`core/sudo.rs`).
  It is zeroized when cleared or dropped, and never logged or serialized.
  The GUI uses no password at all when it runs as root or `sudo -n` works.
- **No password on the command line.** The script never accepts a password as
  an argument or environment variable; the GUI passes it on `sudo -S`'s
  stdin only, with `-k` so no sudo timestamp is relied on.
- **`flock` single-run lock.** A second engine run (CLI or GUI) is refused
  while one is working; the kernel releases the lock when the run ends.

### Configuration file safety

- **`CONF_FILE` ownership and mode validation.** Before sourcing
  `/etc/drivestage.conf`, the script verifies:
  - Owner is root (uid 0).
  - Neither group nor others can write it.
  - It is a regular file, not a symlink, FIFO, or device node.
  Otherwise it prints a warning and does not source the file.

### Build & supply chain

- **Pinned `Cargo.lock`.** The lockfile is committed; CI runs `--locked` for
  test/build/clippy. A `cargo update` is a deliberate, reviewable change.
- **Dependabot** opens PRs for cargo + GitHub Actions dependency updates on a
  weekly cadence (see [`.github/dependabot.yml`](./.github/dependabot.yml)).
- **CI gate.** Every push and PR runs `fmt`, `clippy -D warnings`, `test`,
  `build --release`, `shellcheck`, `bash-tests`, and MSRV check on Rust 1.88
  and stable (see [`.github/workflows/ci.yml`](./.github/workflows/ci.yml)).

---

## Hardening recommendations for users

- Install with `sudo make install`, which puts the engine in root-owned
  `/usr/bin/drivestage` and `/usr/lib/drivestage/blkstage.sh`.
- If you use `/etc/drivestage.conf`, `chown root:root` it and `chmod 0644`
  it. The script refuses to source it otherwise.
- Run the GUI as your normal user, not as root. The GUI escalates via `sudo`
  only when needed; running it as root skips the privilege boundary.
- Verify the device path with `lsblk` before each `setup`. The script's
  guards catch disks the system is using; they do **not** catch an
  unmounted data disk you care about.
- Don't leave a drivestage stick plugged into a multi-user host. The
  payloads partition is world-readable ext4 by default.

---

## Contact

- **Security reports:** [security@dcos.net](mailto:security@dcos.net)
- **General issues:** [GitHub Issues](https://git.dcos.net/dcosnet/DriveStage/issues)
- **Maintainer:** Jeremy Anderson <info@dcos.net> — [dcos.net](https://dcos.net)
