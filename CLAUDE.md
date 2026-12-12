# CLAUDE.md — Sovereign OS Engineering & Safety Guardrails

## Project Identity
- **Repo:** `Zero19-85/Sovereign-OS` (`/home/bobby/sovereign-os`) — brand-new, isolated repo (NOT a fork of Popcorn).
- **Kernel Foundation:** `kernel/popcorn` — read-only Git submodule pinned strictly to `Zero19-85/Popcorn` annotated tag `v3.1.0` (`c80aedb`).
- **Isolation Rule:** Never read, modify, or reference `/home/bobby/popcorn` outside the pinned `kernel/popcorn` submodule.
- **Licensing:** Popcorn kernel remains `GPL-2.0-only` (with Syscall/User-Space/Firmware Boundary Exception); all Sovereign OS user-space crates use `MIT OR Apache-2.0`.
- **Target Triple (Phase 1):** Pure 64-bit `x86_64-unknown-linux-musl` static ELF64 initially for Popcorn's Priority-1 Linux ABI, migrating hot paths to native `popcorn-ring` / `popcorn-bus` SDK crates.
- **Reference Hardware:** AMD Ryzen 7 9800X3D (16 threads, 96 MiB 3D V-Cache), NVIDIA RTX 5070 12 GB, 32 GB DDR5, 2 TB ADATA Legend 860 NVMe SSD, RTL8125D 2.5 GbE.

## Non-Negotiable Engineering Guardrails
1. **100% Pure Rust User-Space:** All core OS crates must enable `#![forbid(unsafe_code)]` by default. Any required FFI, syscall, DRM, or `mmap` calls must live strictly inside `crates/sovereign-sdk` and carry explicit `// SAFETY:` comments.
2. **Never Mutate `kernel/popcorn` Directly:** Treat `kernel/popcorn` as a read-only pinned dependency at `v3.1.0` (`c80aedb`). If a kernel bug or missing syscall is discovered, document it in `docs/popcorn-upstream-issues.md` for an upstream Popcorn `v3.1.1` release instead of patching the submodule.
3. **Render Backend Abstraction:** Future display code (`sovereign-compositor`) must isolate rendering behind a `DisplayBackend` trait—starting with CPU-blitted `/dev/dri/card0` `simpledrm` (2560×1440) while keeping Vulkan/NVIDIA GSP drop-in ready.
4. **Dual-Boot & Disk Safety:** `cargo xtask usb-image` must build a self-contained, read-only Limine UEFI USB flash image. Never touch, mount, or write to host NVMe Windows partitions during Phases 1–5.
5. **Automated Test Gates:** Every milestone must pass host unit tests (`cargo test`) and headless QEMU boot/smoke verification before tagging or pushing.
6. **Hardware-Agnostic Code:** Never hardcode drive letters, specific GPU PCI IDs, or fixed resolutions. Probe `/dev/dri/card0`, NVMe namespaces, and NICs dynamically so Sovereign OS boots cleanly on any 64-bit x86_64 machine.

## Planned Cargo Workspace Layout
- `xtask/` — Build automation: rootfs assembly, QEMU runner, bare-metal read-only USB image (`cargo xtask usb-image`)
- `crates/sovereign-sdk/` — Typed Rust wrappers for `popcorn-ring`, `popcorn-bus`, `popcorn-cap`, `popcorn-attest` (only crate permitted controlled `unsafe`)
- `crates/sovereign-init/` — PID 1 (`/sbin/init`): mounts PopcornFS, supervises services, clean shutdown/reboot
- `crates/sovereign-sh/` — Minimal interactive Rust shell for Phase 1 bring-up & recovery
- *(Phases 2–6: `sovereign-compositor`, `sovereign-shell`, `sovereign-ai`, `sovereign-netd`, `sovereign-fs-ux`, `sovereign-void`, `sovereign-compat`, `sovereign-studio`)*

## Phase 1 Exit Gate
Bare-metal read-only Limine UEFI USB boots Popcorn `v3.1.0` -> hands off to `sovereign-init` (`/sbin/init`, static ELF64) -> drops into live interactive `sovereign-sh` wired to Popcorn's console and USB HID keyboard on the 9800X3D with zero panics.
