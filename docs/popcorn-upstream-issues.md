# Popcorn upstream issues

Sovereign OS pins `kernel/popcorn` read-only at **v3.1.1 (`e94f209`)** and never
patches it (CLAUDE.md, guardrail 2). Kernel gaps found while building on it are
recorded here and filed on `Zero19-85/Popcorn` as requests for an upstream
release. Each entry lists what we observed (with the source location in the
release we were pinned to), why Sovereign OS needs it, the proposed change, how
to accept it, and what changed on the Sovereign side.

PUI-1 to PUI-5 were found on v3.1.0 (`c80aedb`). v3.1.1 fixed four of them;
only PUI-3 is still open.

| ID | Title | Priority | Status | Issue |
|----|-------|----------|--------|-------|
| [PUI-1](#pui-1-root-volume-from-a-limine-module-writable-in-ram) | Root volume from a Limine module, writable in RAM | **P0** | **Fixed in v3.1.1** | Zero19-85/Popcorn#1 |
| [PUI-2](#pui-2-ctrlletter-never-reaches-the-terminal-as-a-control-character) | Ctrl+letter never reaches the terminal as a control character | P1 | **Fixed in v3.1.1** | Zero19-85/Popcorn#2 |
| [PUI-3](#pui-3-usb-devices-behind-hubs-are-not-enumerated) | USB devices behind hubs are not enumerated | P1 | **Open (deferred)** | Zero19-85/Popcorn#3 |
| [PUI-4](#pui-4-version-strings-still-say-v30) | Version strings still say v3.0 | P3 | **Fixed in v3.1.1** | Zero19-85/Popcorn#4 |
| [PUI-5](#pui-5-tiocgwinsz-always-reports-80x25) | `TIOCGWINSZ` always reports 80x25 | P3 | **Fixed in v3.1.1** | Zero19-85/Popcorn#5 |

---

## PUI-1: Root volume from a Limine module, writable in RAM

**Priority:** P0. **Status: fixed in v3.1.1** (Zero19-85/Popcorn#1).

**Observed (v3.1.0).**
- The kernel ignores Limine modules. `boot/limine.conf` loads only
  `boot():/boot/popcorn-kernel`, and nothing in `popcorn-frame/src/boot/`
  requests modules.
- The only root is the first PopcornFS volume on an **NVMe namespace 1**
  (`popcorn-kernel/src/storage.rs`, `storage::init`). `linux::run_init` then
  runs `/sbin/init` from it (`popcorn-kernel/src/linux.rs:648`).
- `popcorn-usb` enumerates USB mass storage but has no class driver, so the
  boot stick itself cannot hold the root either.
- On the reference desktop (9800X3D) the only NVMe drive is the Windows
  drive. Popcorn correctly leaves it untouched ("holds no PopcornFS volume ...
  never written"), and so boots without `/sbin/init`.

**Why Sovereign OS needs it.** The Phase 1 exit gate is: read-only Limine
UEFI USB -> Popcorn -> `sovereign-init` -> `sovereign-sh` on the 9800X3D.
Guardrail 4 forbids writing any host NVMe drive in Phases 1-5, so the root
volume has to come from the USB stick.

**Proposed change.**
1. `popcorn-frame`: add the Limine module request. Expose each module's path
   string and its bytes as an owned, read-only view (or copy it into owned
   frames).
2. `storage::init`: if **no NVMe controller holds a valid PopcornFS volume**
   and a module whose path ends in `.pfs` or `rootfs.img` exists:
   - copy it into a heap- or frame-backed `popcorn_fs::MemDisk` (the type
     already exists in `popcorn-fs/src/block.rs`);
   - mount that copy as the root volume.
3. **The RAM volume must be writable in memory, and volatile.** Writes,
   commits and snapshots go to the in-RAM copy only, so `/tmp`, `/var`, the
   boot counter and shell redirections work on a bare-metal USB boot.
   Everything is discarded at power-off or reboot:
   - the USB stick and the module bytes are never written back;
   - a `reboot`/`poweroff` "commit" targets the RAM copy only.
4. Log it clearly, e.g. `popcornfs   mounted module /boot/sovereign-rootfs.img
   in RAM (volatile, N MiB)`, and show it on the inventory screen.
5. Keep all existing rules:
   - an NVMe volume, when present, still wins;
   - nothing is ever formatted at boot;
   - non-Popcorn drives are never written;
   - the volume key stays per boot without a TPM.

**Acceptance.**
- With `module_path: boot():/boot/sovereign-rootfs.img` in `limine.conf`,
  QEMU **without any NVMe device** boots to `/sbin/init`.
- A file written under `/tmp` can be read back during that boot.
- After a reboot, that file is gone and the module bytes on the ESP are
  unchanged (same BLAKE3).
- Zero-leak accounting across 3 runs, as Popcorn's other self-tests require.

**Fixed in v3.1.1.** With no PopcornFS volume on NVMe, a Limine module whose
path ends in `.pfs` or `rootfs.img` is copied into owned frames and mounted
as the root, writable and volatile. The kernel logs `popcornfs   mounted module
/boot/rootfs.img in RAM (volatile, N MiB)` and `writes stay in RAM, the module
is never written`. An NVMe volume still wins, and a drive without PopcornFS is
still never written.

**Sovereign side (done).**
- `cargo xtask usb-image` ships `rootfs.img` as `/boot/rootfs.img` on the ESP.
  `boot/limine.conf` has `module_path: boot():/boot/rootfs.img`, and xtask
  refuses to build an image whose config lacks it.
- The QEMU smoke test boots the stick with no NVMe at all (Intel VT-d) and with
  a decoy non-PopcornFS NVMe drive (AMD-Vi). It checks:
  - the RAM-root log lines;
  - that `/tmp` is writable;
  - that the decoy drive is byte-identical after the run.
- The bare-metal exit gate is testable.

---

## PUI-2: Ctrl+letter never reaches the terminal as a control character

**Priority:** P1. **Status: fixed in v3.1.1** (Zero19-85/Popcorn#2).

**Observed (v3.1.0).**
- `popcorn_usb::hid::ascii` (`popcorn-usb/src/hid.rs:62`) looks only at
  Shift. `Keyboard::report` passes `ascii(k, shift)` for every press and
  ignores the Ctrl bits (`0x11`) of the modifier byte.
- So Ctrl+C reaches the console terminal as the text `c`, never `0x03`.
- As a result, the line discipline's `ISIG` (`VINTR`), `VEOF` (`^D`) and
  `VKILL` (`^U`) can never fire from a USB keyboard. The QEMU smoke test
  showed `c` echoed where `^C` was expected.

**Proposed change.** In `Keyboard::report`, when a Ctrl modifier is held and
the usage is a letter (`0x04..=0x1d`), emit `letter & 0x1f` (Ctrl+A..Z ->
`0x01..0x1a`). Optionally also map Ctrl+`[` -> ESC, Ctrl+`\` -> `0x1c`, and
emit ESC (`0x1b`) for usage `0x29`. Add a host test next to the existing HID
decoding tests.

**Acceptance.** The xhci/desktop self-tests inject Ctrl+C over QMP:
- the foreground process ends with `SIGINT`;
- `^C` is echoed;
- Ctrl+D at an empty canonical line gives end-of-file.

**Fixed in v3.1.1.**
- `hid::typed` maps Ctrl+letter to its control character (`0x01..0x1a`), and
  Ctrl+`[`/`\`/`]` and Esc to `0x1b`/`0x1c`/`0x1d`/`0x1b`.
- The line discipline echoes control characters as `^X` (`ECHOCTL`).

**Sovereign side (done).**
- The evdev workaround is removed: `crates/sovereign-sh/src/interrupt.rs`,
  `sovereign_sdk::evdev::InterruptKeys` and `sovereign_sdk::process::interrupt`.
  `^C`, `^D` and `^U` are the kernel line discipline's.
- The shell still hands the terminal to each foreground child (`TIOCSPGRP`).
- The smoke test presses Ctrl+U, Ctrl+C and Ctrl+D on the USB keyboard:
  - Ctrl+U: the erased line does not run;
  - Ctrl+C: `^C` is echoed and the child ends with status 130;
  - Ctrl+D: the shell exits 0 and init restarts it.

---

## PUI-3: USB devices behind hubs are not enumerated

**Priority:** P1. **Status: open, deferred past v3.1.1** (Zero19-85/Popcorn#3).

**Observed (v3.1.0, unchanged in v3.1.1).** `usb::init` enumerates root ports only. Devices
behind hubs are not enumerated (hubs are only listed). See CLAUDE.md §3 and
`popcorn-usb`.

**Why.** Desktop front-panel ports, monitor hubs and many keyboards (those
with a built-in hub) sit behind a hub. On such a port, the Phase 1 console
has no keyboard.

**Proposed change.** Add hub class support: power the hub's ports, handle
port status changes, and address the devices behind it with route strings.
HID boot keyboards and mice behind one level of hub are enough for Phase 1-2.

**Interim (still in force).**
- Documentation and `cargo xtask usb-image` tell users to plug the keyboard into a rear-panel root port.
- `sovereign-init` prints a hint when the console keeps reading end-of-file.

---

## PUI-4: Version strings still say v3.0

**Priority:** P3. **Status: fixed in v3.1.1** (Zero19-85/Popcorn#4).

**Observed.** The v3.1.0 tag still reports v3.0 in several places:
- boot banner `Popcorn v3.0 Framekernel: Ring 0 Online` and `BOOT_COMPLETE`
  (`popcorn-kernel/src/main.rs:75-79`);
- the matching xtask constants;
- `workspace.package.version = "3.0.0"`;
- README "Status: v3.0".

**Proposed change.** Bump them together (the kernel and xtask constants are
matched verbatim), or make the banner phase/version-neutral.

**Fixed in v3.1.1.**
- The banner is version-free: `Popcorn Framekernel: Ring 0 Online` and
  `Popcorn Framekernel: Boot complete`.
- The release is printed on its own line, `popcorn     v3.1.1 (<commit>)`. The
  commit comes from `POPCORN_COMMIT` at build time.

**Sovereign side (done).**
- `xtask/src/kernel.rs` sets `POPCORN_COMMIT` to the pinned commit.
- `xtask/src/qemu.rs` matches the version-free `BANNER`.
- It also requires `popcorn     v3.1.1 (e94f209a3581)`, built from the guardrail
  pin, so a pin bump updates the expectation.

---

## PUI-5: `TIOCGWINSZ` always reports 80x25

**Priority:** P3. **Status: fixed in v3.1.1** (Zero19-85/Popcorn#5).

**Observed.** The console terminal's `TIOCGWINSZ`
(`popcorn-linux-abi/src/input.rs`) always returns 25 rows x 80 columns,
whatever the framebuffer console grid really is (2560x1440 gives a much
larger grid).

**Proposed change.** Report the framebuffer console's actual rows and
columns (they are already computed for the inventory screen). Fall back to
80x25 for serial-only boots.

**Fixed in v3.1.1.** `TIOCGWINSZ` reports the framebuffer console's grid, as
the `console CxR cells` boot line shows it (80x25 on a serial-only boot).

**Sovereign side (done).**
- `sovereign-sh`'s `ls` lays out columns with `sovereign_sdk::console::size()`.
- The new `stty size` builtin prints `ROWS COLUMNS`.
- The smoke test checks that `stty size` matches the boot line's grid. A
  2560x1440 desktop should show `90 320`.
