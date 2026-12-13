# CLAUDE.md — Sovereign OS Engineering & Safety Guardrails

## Project Identity
- **Repo:** `Zero19-85/Sovereign-OS` (`/home/bobby/sovereign-os`) — brand-new, isolated repo (NOT a fork of Popcorn).
- **Kernel Foundation:** `kernel/popcorn` — read-only Git submodule pinned strictly to `Zero19-85/Popcorn` annotated tag `v3.1.1` (`e94f209`).
- **Isolation Rule:** Never read, modify, or reference `/home/bobby/popcorn` outside the pinned `kernel/popcorn` submodule.
- **Licensing:** Popcorn kernel remains `GPL-2.0-only` (with Syscall/User-Space/Firmware Boundary Exception); all Sovereign OS user-space crates (`crates/*`) use `MIT OR Apache-2.0`. `xtask/` is a host-only build tool and is `GPL-2.0-only` (it links Popcorn's `popcorn-fs` and carries Popcorn's GPT/FAT32 writer); it is never shipped on an image.
- **Target Triple (Phase 1):** Pure 64-bit `x86_64-unknown-linux-musl` static ELF64 initially for Popcorn's Priority-1 Linux ABI, migrating hot paths to native `popcorn-ring` / `popcorn-bus` SDK crates.
- **Reference Hardware:** AMD Ryzen 7 9800X3D (16 threads, 96 MiB 3D V-Cache), NVIDIA RTX 5070 12 GB, 32 GB DDR5, 2 TB ADATA Legend 860 NVMe SSD, RTL8125D 2.5 GbE.

## Non-Negotiable Engineering Guardrails
1. **100% Pure Rust User-Space:** All core OS crates must enable `#![forbid(unsafe_code)]` by default. Any required FFI, syscall, DRM, or `mmap` calls must live strictly inside `crates/sovereign-sdk` and carry explicit `// SAFETY:` comments.
2. **Never Mutate `kernel/popcorn` Directly:** Treat `kernel/popcorn` as a read-only pinned dependency at `v3.1.1` (`e94f209`). If a kernel bug or missing syscall is discovered, document it in `docs/popcorn-upstream-issues.md` (and file it on `Zero19-85/Popcorn`) for an upstream Popcorn release instead of patching the submodule. A pin bump changes the submodule, `xtask/src/guard.rs` (`POPCORN_TAG`, `POPCORN_COMMIT`) and this file together.
3. **Render Backend Abstraction:** Future display code (`sovereign-compositor`) must isolate rendering behind a `DisplayBackend` trait—starting with CPU-blitted `/dev/dri/card0` `simpledrm` (2560×1440) while keeping Vulkan/NVIDIA GSP drop-in ready.
4. **Dual-Boot & Disk Safety:** `cargo xtask usb-image` must build a self-contained, read-only Limine UEFI USB flash image. Never touch, mount, or write to host NVMe Windows partitions during Phases 1–5.
5. **Automated Test Gates:** Every milestone must pass host unit tests (`cargo test`) and headless QEMU boot/smoke verification before tagging or pushing.
6. **Hardware-Agnostic Code:** Never hardcode drive letters, specific GPU PCI IDs, or fixed resolutions. Probe `/dev/dri/card0`, NVMe namespaces, and NICs dynamically so Sovereign OS boots cleanly on any 64-bit x86_64 machine.

## Cargo Workspace Layout
- `xtask/` — Build automation: rootfs assembly, QEMU runner, bare-metal read-only USB image (`cargo xtask usb-image`)
- `crates/sovereign-sdk/` — Typed Rust wrappers over Popcorn's Linux personality (console, power, session hand-off codes, processes, sysinfo, evdev, drm, poll; `rustix` is used here and only here). `popcorn-ring`, `popcorn-bus`, `popcorn-cap`, `popcorn-attest` wrappers come once Popcorn exposes their Ring-3 ABI. The only crate permitted controlled `unsafe`: `#![deny(unsafe_code)]`, confined to its private `sys` module (DRM/evdev ioctls with raw opcodes, `mmap` of dumb buffers), each block `#[allow(unsafe_code)]` under `// SAFETY:`, no `unsafe fn`. Memory another process can write (a client's memfd surface) must never become a Rust slice: only copy-out wrappers in `sys`. The SDK never hands out a file descriptor (`poll::Pollable` is sealed).
- `crates/sovereign-init/` — PID 1 (`/sbin/init`): **does not mount anything.** The Popcorn kernel mounts the root PopcornFS volume itself before it starts `/sbin/init`: the first valid volume on an NVMe namespace 1, or else (Sovereign's normal case) the `/boot/rootfs.img` Limine module copied into RAM (writable, volatile: discarded at power-off; the stick is never written). It also synthesizes `/proc`, `/sys`, `/dev`; the personality has no `mount(2)`. Init verifies the root, runs exactly one *session* on the console (the desktop compositor when `/dev/dri/card0` exists, else the console shell; a desktop that fails 3 times quickly falls back to the console), and owns clean shutdown/reboot. A session asks for what comes next with its exit code (`sovereign_sdk::session`): 200 = power off, 201 = restart, 202 = console session, 203 = desktop session; anything else restarts it with back-off.
- `crates/sovereign-sh/` — Minimal interactive Rust shell for Phase 1 bring-up & recovery
- `crates/sovereign-gfx/` — software 2D (clipped canvas, alpha blending, damage, Spleen 8x16/12x24/16x32 bitmap fonts baked by `cargo xtask fonts` into `src/font/spleen_*.{rs,bin}`); licence `(MIT OR Apache-2.0) AND BSD-2-Clause` (the Spleen glyphs, `LICENSE-SPLEEN`), the one licence exception `cargo xtask check` allows
- `crates/sovereign-compositor/` — `/bin/sovereign-compositor`, the desktop session: `DisplayBackend` trait (`KmsDumb` = card0 dumb buffer + `DIRTYFB` of the damage with a probed mode; `Memory` for tests), evdev input (US keymap, user-space key repeat, linear pointer), window manager (stacking, focus, drag, close, minimize), DeX-style bottom bar, launcher menu, software cursor; one epoll loop. Its lib is deterministic: the smoke test replays the same input into it and compares screenshots with its frames
- `crates/sovereign-drmtest/` — `/bin/drmtest`: KMS + evdev bring-up tool (colour bars, page flip, mouse-driven square via `DIRTYFB`, Esc ends); its lib defines what xtask checks in screenshots
- `rootfs/` — static files copied into the PopcornFS root volume (`target/sovereign/rootfs.img`); `boot/limine.conf` — the ESP's Limine config, which must load `rootfs.img` as `module_path: boot():/boot/rootfs.img` (xtask checks it)
- *(Phases 2–6: `sovereign-compositor`, `sovereign-shell`, `sovereign-ai`, `sovereign-netd`, `sovereign-fs-ux`, `sovereign-void`, `sovereign-compat`, `sovereign-studio`)*

## Phase 1 Exit Gate
Bare-metal read-only Limine UEFI USB boots Popcorn `v3.1.1` (root volume = the stick's `/boot/rootfs.img` module, in RAM) -> hands off to `sovereign-init` (`/sbin/init`, static ELF64) -> drops into live interactive `sovereign-sh` wired to Popcorn's console and USB HID keyboard on the 9800X3D with zero panics.

Phase 1 passed on 2026-12-12 (tag `phase-1-complete`). Before any bare-metal run, `cargo xtask ci` must pass: its QEMU smoke test boots the same USB image under Intel VT-d with no NVMe and under AMD-Vi with a decoy non-PopcornFS NVMe drive that must stay byte-identical (guardrail 4).

## Phase 2 (in progress, branch `phase-2-compositor`)
Graphical desktop on `/dev/dri/card0` (on bare metal: Popcorn's GOP simpledrm device, one fixed mode, XRGB8888/ARGB8888).
- Display: one scanout dumb buffer + `DIRTYFB` of the damage (a GOP page flip copies the whole screen); `drm::Card::dirty` coalesces to Popcorn's 256-rectangle limit. Software cursor (no cursor ioctls). Key repeat in user space (the kernel sends press/release only).
- Clients are separate processes from the start: `sovereign-wire` protocol over AF_UNIX streams, window contents in memfds passed with `SCM_RIGHTS`; the compositor reads them only through `sys` copy-out wrappers.
- `sovereign-init` runs either the compositor or a console `sovereign-sh`, never both (PUI-7), and starts the compositor itself (never as the console shell's foreground child). It discards pending console input before a console session that follows the desktop. Desktop keys: Super = Apps menu, Alt+Tab, Alt+F4, Ctrl+Alt+Backspace = console session; the shell's `desktop` builtin goes back.
- Milestones: 1 SDK DRM/input + `drmtest` + screenshot smoke (done) -> 2 `sovereign-gfx` (software 2D, xtask-baked Spleen bitmap fonts) + `sovereign-compositor` (`DisplayBackend`: `KmsDumb`, `Memory`) + init session rule (done; built-in Welcome and Notes windows until clients exist) -> 3 `sovereign-wire` + `sovereign-shell` -> 4 `sovereign-monitor` (CPU usage needs PUI-8) -> 5 `sovereign-terminal` (needs PUI-6 ptys) -> bare-metal gate.

## Commands
```
cargo xtask build              # guardrails + kernel (from the pinned submodule, output in target/kernel) + user space + rootfs.img + USB image
cargo xtask check              # guardrails only (submodule pinned & pristine, unsafe rules, licences)
cargo xtask test               # host unit tests (cargo test --workspace)
cargo xtask qemu [--headless] [--amd-iommu] [--foreign-nvme] [--no-kvm]   # interactive boot (RAM root); terminal lines are typed on the guest USB keyboard (`^C`/`^D`/`^U` lines send control keys)
cargo xtask qemu --smoke [--amd-iommu] [--foreign-nvme]                   # automated QEMU smoke test (log: target/sovereign/smoke-<tag>.log)
cargo xtask usb-image [--out PATH] [--force]             # kernel + user space + rootfs.img -> read-only image FILE only (ESP with /boot/rootfs.img); refuses /dev, device nodes, Windows-host filesystems
cargo xtask fetch-limine       # pinned Limine v8.x-binary commit into target/limine (BOOTX64.EFI BLAKE3-checked)
cargo xtask fonts              # pinned Spleen 2.3.0 into target/spleen (BLAKE3-checked) -> regenerate sovereign-gfx's baked fonts (only when the pin moves)
cargo xtask ci                 # check + fmt + clippy -D warnings (host + musl) + test + smoke (Intel without NVMe, AMD with a foreign NVMe): boot to the desktop, drive it over QMP and compare screenshots pixel for pixel with the compositor lib's reference frames (target/sovereign/screen-<tag>-*.ppm, *-expected.ppm on a mismatch), Ctrl+Alt+Backspace to the shell steps + drmtest, `desktop`, power off from the Apps menu -- run before tagging or pushing
```
Notes:
- The toolchain (`rust-toolchain.toml`) must match `kernel/popcorn/rust-toolchain.toml` exactly (`nightly-2026-12-10`).
- Never build or write inside `kernel/popcorn` (no `cargo xtask` there, no `limine/` there): `cargo xtask check` fails if the submodule has any modified, untracked or ignored file.
- Popcorn reads console input only from a USB HID keyboard on an xHCI **root port** (no serial input, no hubs), and attaches xHCI and NVMe only behind an enforcing IOMMU. `^C`, `^D`, `^U` are the kernel line discipline's (no user-space workaround); `TIOCGWINSZ` (`stty size`) is the framebuffer console grid. Open upstream: PUI-3 (hubs), and for v3.1.2 PUI-6 (no ptys), PUI-7 (`EVIOCGRAB` does not stop console text), PUI-8 (no CPU-time accounting), PUI-9 (the console keeps drawing over a GOP client during a log drain that began earlier; the compositor repaints the screen during its first 5 s until it is fixed).
