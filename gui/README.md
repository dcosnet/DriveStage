# drivestage-gui

> Rust + Iced desktop app for building DriveStage drives on Linux.

**Author:** Jeremy Anderson <info@dcos.net> — [dcos.net](https://dcos.net)

`drivestage-gui` is a front end for the DriveStage engine
([`blkstage.sh`](assets/blkstage.sh)). Every operation that touches a
drive runs the engine through sudo, so the GUI and the command line
always behave the same and share the same safety checks.

## Pages

- **Setup** — ESP, BIOS boot and payload sizes with a layout preview,
  filesystem labels, BIOS/UEFI GRUB targets and the UEFI menu (GRUB,
  systemd-boot, Limine, rEFInd; only installed ones can be chosen).
  You type the device name to confirm. Shows the engine's step progress
  and can be cancelled; a cancelled setup leaves the drive unmounted
  and says it is incomplete.
- **Payloads** — the drive's ISOs, root filesystems (prepared or not),
  tarballs and disk images, read from the engine. Add files with the
  picker or by dropping them on the window; they are queued and copied
  one at a time with a progress bar and a Cancel button. Delete asks
  first. Eject unmounts the drive.
- **Bootloader** — which loader starts the drive on UEFI and BIOS,
  whether the chainload GRUB is present, and a button per UEFI menu.
  BIOS always stays GRUB.
- **Menu Editor** — loads `boot/grub/custom.cfg` from the drive and
  saves it back through the engine, which runs `grub-script-check`
  first and refuses a file with errors (the messages are shown).
- **Diagnostics** — drive properties, partitions and stacked devices
  with labels and UUIDs, the `sfdisk` dump and `smartctl` output with
  its status bits explained.

The device list refreshes every 3 seconds while nothing runs and
shows only removable, writable drives that the system is not using.
Device selection is locked while a job runs. Closing the window during
a job cancels it and waits for the engine to clean up.

## Privileges

At start the GUI checks whether it runs as root, whether `sudo -n`
works, or whether sudo needs a password. In the last case it asks for
the password when a drive operation first needs it, checks it with
`sudo -v`, and keeps it in memory (zeroed when cleared) for the
session. It is never written to disk or passed on a command line.

## Layout

```
src/
├── main.rs            window setup
├── app.rs             state, messages, device list, password prompt, log panel
├── theme.rs           palette and Iced theme
├── core/
│   ├── engine.rs      engine jobs: argv, progress parsing, streaming, cancel
│   ├── sudo.rs        root / sudo -n / sudo -S runner, line splitting, cancel
│   ├── script.rs      finds blkstage.sh
│   ├── disk.rs        lsblk parsing and the wipe-safety check
│   ├── payload.rs     engine inventory parsing
│   ├── bootloader.rs  UEFI menu choices and their host requirements
│   └── error.rs
└── ui/                one module per page, plus shared widgets
```

## Build

Rust 1.88 or newer. From the repository root:

```bash
cargo build --release
./target/release/drivestage-gui
```

The engine's own tools must be installed (see the top-level
[`README.md`](../README.md)).

## Install

`sudo make install` at the repository root installs
`/usr/bin/drivestage-gui` and `/usr/lib/drivestage/blkstage.sh`.

The GUI finds the engine in this order:

1. `$DRIVESTAGE_SH`, which must name an existing file;
2. `/usr/lib/drivestage/blkstage.sh`;
3. the copy built into the binary, written to a private 0700 directory
   (`$XDG_RUNTIME_DIR/drivestage`, else the user cache directory).

The current directory is never searched.

## Environment

| Variable | Effect |
|---|---|
| `DRIVESTAGE_SH` | engine script to run |
| `DRIVESTAGE_ALLOW_LOOP=1` | list loop devices too (for testing with image files) |
| `RUST_LOG` | log level for messages on stderr (`info`, `debug`) |
| `ICED_BACKEND=tiny-skia` | software rendering, for machines without working GPU drivers |

## Testing

```bash
cargo test                       # unit tests
```

`src/core/engine.rs` holds an ignored end-to-end test,
`live_engine_flow`, that runs setup, deploy (with progress and a
cancel), inventory, status, a UEFI menu switch, the custom.cfg round
trip and remove against a scratch loop device. The comment above it
shows how to run it. Never point it at a real disk.

## Theme

| Token | Hex | Use |
|---|---|---|
| `BG_DEEP` | `#0e0f14` | window background |
| `BG_SURFACE` | `#161920` | cards, panels |
| `BG_ELEVATED` | `#1e2228` | inputs |
| `ACCENT` | `#4dbcd9` | primary actions |
| `OK` | `#4fdc73` | success |
| `WARN` | `#f5c24f` | warnings |
| `DANGER` | `#f26b75` | destructive actions |
| `FG_BRIGHT` | `#f1f2f6` | primary text |
| `FG_MUTED` | `#b4bbc8` | secondary text |
| `FG_DIM` | `#8b94a4` | tertiary text |

Text colours meet WCAG AA contrast on the backgrounds (checked by unit
tests in `theme.rs`).

## License

MIT — see [`../LICENSE`](../LICENSE).
