# Popcorn upstream issues (requests for Popcorn v3.1.1)

Sovereign OS pins `kernel/popcorn` read-only at **v3.1.0 (`c80aedb`)** and never
patches it (CLAUDE.md, guardrail 2). Kernel gaps found while building on it are
recorded here as requests for an upstream Popcorn **v3.1.1** release. Each
entry lists what we observed (with the v3.1.0 source location), why Sovereign
OS needs it, a proposed change, how to accept it, and any interim workaround
on the Sovereign side.

| ID | Title | Priority | Blocks |
|----|-------|----------|--------|
| [PUI-1](#pui-1-root-volume-from-a-limine-module-writable-in-ram) | Root volume from a Limine module, writable in RAM | **P0** | Phase 1 bare-metal exit gate |
| [PUI-2](#pui-2-ctrlletter-never-reaches-the-terminal-as-a-control-character) | Ctrl+letter never reaches the terminal as a control character | P1 | `^C`/`^D`/`^U` from a USB keyboard |
| [PUI-3](#pui-3-usb-devices-behind-hubs-are-not-enumerated) | USB devices behind hubs are not enumerated | P1 | Keyboards on hub/front-panel ports |
| [PUI-4](#pui-4-version-strings-still-say-v30) | Version strings still say v3.0 | P3 | — |
| [PUI-5](#pui-5-tiocgwinsz-always-reports-80x25) | `TIOCGWINSZ` always reports 80x25 | P3 | — |

---

## PUI-1: Root volume from a Limine module, writable in RAM

**Priority:** P0. It blocks the Phase 1 exit gate on real hardware.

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

**Sovereign side, once v3.1.1 lands.**
- `cargo xtask usb-image` adds `rootfs.img` to the ESP and a `module_path:`
  line to `boot/limine.conf`.
- The smoke test gains a no-NVMe variant.
- The bare-metal exit gate becomes testable.

**Interim.** Phase 1 is gated on `cargo xtask qemu --smoke` (Intel VT-d and
AMD-Vi). There the root volume is a scratch copy of `rootfs.img` on emulated
NVMe.

---

## PUI-2: Ctrl+letter never reaches the terminal as a control character

**Priority:** P1.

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

**Sovereign workaround (remove once fixed).**
`crates/sovereign-sh/src/interrupt.rs` (using `sovereign_sdk::evdev::InterruptKeys`)
works around this in the shell:
1. While a foreground program runs, it watches `/dev/input/event0`.
2. On Ctrl+C it sends the program `SIGINT` with `kill(2)`.
3. It then flushes the stray `c` from the terminal (`TCFLSH`).

Ctrl+C at the prompt and Ctrl+D remain unavailable until this is fixed.

---

## PUI-3: USB devices behind hubs are not enumerated

**Priority:** P1.

**Observed (v3.1.0).** `usb::init` enumerates root ports only. Devices
behind hubs are not enumerated (hubs are only listed). See CLAUDE.md §3 and
`popcorn-usb`.

**Why.** Desktop front-panel ports, monitor hubs and many keyboards (those
with a built-in hub) sit behind a hub. On such a port, the Phase 1 console
has no keyboard.

**Proposed change.** Add hub class support: power the hub's ports, handle
port status changes, and address the devices behind it with route strings.
HID boot keyboards and mice behind one level of hub are enough for Phase 1-2.

**Interim.**
- Documentation tells users to plug the keyboard into a rear-panel root port.
- `sovereign-init` prints a hint when the console keeps reading end-of-file.

---

## PUI-4: Version strings still say v3.0

**Priority:** P3.

**Observed.** The v3.1.0 tag still reports v3.0 in several places:
- boot banner `Popcorn v3.0 Framekernel: Ring 0 Online` and `BOOT_COMPLETE`
  (`popcorn-kernel/src/main.rs:75-79`);
- the matching xtask constants;
- `workspace.package.version = "3.0.0"`;
- README "Status: v3.0".

**Proposed change.** Bump them together (the kernel and xtask constants are
matched verbatim), or make the banner phase/version-neutral.

**Sovereign side.** `xtask/src/qemu.rs` `BANNER` matches the v3.0 string.
Update it with the next pin bump.

---

## PUI-5: `TIOCGWINSZ` always reports 80x25

**Priority:** P3.

**Observed.** The console terminal's `TIOCGWINSZ`
(`popcorn-linux-abi/src/input.rs`) always returns 25 rows x 80 columns,
whatever the framebuffer console grid really is (2560x1440 gives a much
larger grid).

**Proposed change.** Report the framebuffer console's actual rows and
columns (they are already computed for the inventory screen). Fall back to
80x25 for serial-only boots.

**Sovereign side.** `sovereign-sh`'s `ls` lays out columns with
`sovereign_sdk::console::size()`, which then uses the right width
automatically.
