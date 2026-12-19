# Sovereign OS

**A desktop operating system whose user space is written entirely in Rust, on
the [Aetherion](https://github.com/ZeroAetherion/Aetherion) framekernel.**

Created by Bobby "Zero" Spicer.

> **License:** Sovereign OS is `MPL-2.0`, copyleft per file: changes to its
> files stay open, while your own files and programs keep any license. The SDK
> and shared libraries (`sovereign-sdk`, `sovereign-net`, `cherub-blake3`) are
> `MIT OR Apache-2.0`, so proprietary applications, games and user-space
> drivers can link them or talk to the system through its protocols with no
> copyleft obligations. The names and logo are trademarks: forks must rebrand.
> The full terms are in **[LICENSE](LICENSE)**, **[LICENSING.md](LICENSING.md)**
> and **[TRADEMARKS.md](TRADEMARKS.md)**.

Sovereign OS boots from a read-only USB stick into a graphical desktop with:
- a native TCP/IP stack;
- a deterministic, hash-verified file index;
- a web browser built on Servo;
- an AI assistant that has to ask before it changes anything.

All of it runs as safe Rust in Ring 3, on a kernel that is pinned to a tagged
release and never patched here.

> **Status:** Phases 1-4 are complete and tagged (`phase-4-complete`,
> 2026-12-15); Phase 5 is next. Every commit passes `cargo xtask ci`:
> host tests, and pixel-exact QEMU smoke tests on emulated Intel and AMD
> machines. On the reference desktop (AMD Ryzen 7 9800X3D) it runs the
> desktop, Sovereign Browser over the onboard 2.5 GbE network, and the
> assistant.

---

## Vision

- **Pure Rust, top to bottom.**
  - The kernel (Aetherion) and every user-space program are Rust.
  - Every core crate is `#![forbid(unsafe_code)]`. The one exception is a
    small, audited `sys` module in `sovereign-sdk` that wraps the
    kernel's ioctls and memory mappings.
  - Core crates take no C dependencies, and the third-party crates they build
    on carry permissive licences only.
- **Yours, and only yours.**
  - The default image runs from RAM and writes nothing to your disks; your
    Windows drive is never touched.
  - Keys and tokens live in RAM for one boot.
  - Nothing phones home: telemetry hosts are sinkholed at DNS.
- **An assistant that is accountable.**
  - **Tier 1** only reads.
  - **Tier 2** shows a preview and a diff, and acts only when you approve.
  - **Tier 3** also takes a filesystem snapshot first, so you can roll it back.
  - Every action goes into a hash-chained audit log that is verified when
    it is opened.
- **Linux software where it helps, native code where it matters.** Aetherion
  provides a Linux system-call personality, so programs are ordinary static
  musl binaries. Hot paths move to Aetherion's native rings and intent bus
  over time.
- **One brand, three products.** Sovereign OS, Sovereign Browser and
  Sovereign AI share components, so an improvement in one carries to all three.

## Architecture

```
┌──────────────────────────────────────────────────────────────────────────┐
│  Session (started by init)                                               │
│  sovereign-compositor ── desktop, windows, bar, Apps menu, Quick Box     │
│     ├─ sovereign-shell ── Welcome, Notes; starts the apps                │
│     │    ├─ sovereign-terminal   ├─ sovereign-monitor   ├─ sovereign-files│
│     │    └─ sovereign-browser (Servo, prebuilt pinned release)            │
│     └─ sovereign-ai ── the assistant: providers, tools, tiers, audit     │
├──────────────────────────────────────────────────────────────────────────┤
│  Angels (kept running by init)                                           │
│  gabriel-net-angel ── TCP/IP (smoltcp), DHCP, DNS + ad/tracker sinkhole  │
│  uriel-index-angel ── BLAKE3 + keyword file index, served on the bus     │
├──────────────────────────────────────────────────────────────────────────┤
│  dominion-init (/sbin/init, PID 1) ── session, Angels, power             │
├──────────────────────────── Ring 3 / Ring 0 ─────────────────────────────┤
│  Aetherion framekernel (pinned submodule, GPL-2.0-only)                  │
│  Linux personality · AetherionFS · xHCI/HID · NVMe · simpledrm (GOP)     │
│  /dev/aetherion-net (raw NIC lanes) · /dev/aetherion-bus (intents)       │
│  capabilities · directory snapshots · IOMMU-enforced DMA                 │
└──────────────────────────────────────────────────────────────────────────┘
```

**Boot.** Limine (UEFI) loads the Aetherion kernel and `/boot/rootfs.img`
from the stick. The kernel mounts that AetherionFS image in RAM (writable,
discarded at power-off) and starts `/sbin/init`.

**Session.** `dominion-init` supervises the Angels and runs one session.
That is the desktop when `/dev/dri/card0` exists; otherwise, or if the
desktop fails three times quickly, it is the console shell.

**Display.** The compositor draws in software into a DRM dumb buffer and
sends damage rectangles with `DIRTYFB`. Rendering sits behind a
`DisplayBackend` trait, so a GPU backend can replace it later. Client
windows are separate processes:
- they speak the `sovereign-wire` protocol over Unix sockets;
- their pixels travel in sealed memfds, passed with `SCM_RIGHTS`;
- the compositor copies those pixels out with volatile reads.

The bar, the menu, the Quick Box and the cursor stay the compositor's, so no
client can draw over them.

**Networking.** The kernel has no `AF_INET`. TCP/IP runs in user space in
`gabriel-net-angel`, on a raw-frame lane of the NIC. Programs reach it
through a small protocol on a Unix socket. TLS 1.3 runs in each client's
own process (`rustls` with a pure-Rust crypto provider), so the network
Angel never sees keys or plaintext. Ads and trackers are blocked twice:
- by the DNS sinkhole in the network Angel;
- by Sovereign Browser's request filter.

**Files.** `uriel-index-angel` keeps a deterministic BLAKE3 and keyword
index of the RAM root. The Files app adds folders, renames, deletes with
confirmation, kernel directory snapshots with rollback, and Open/Save
dialogs for other apps over `app.fs.*` bus intents. When the assistant cites
a file, it is checked against the file's current hash before the answer is
shown.

**Assistant.** Press **Ctrl+Space** to open the **Quick Box**, a
frosted-glass workspace with a chat tab, four *Workload Decks* (Gaming,
DevOps, Studio, System Health) and an Accounts tab.
- **Providers:** Claude, Gemini, xAI, OpenRouter, or a local
  OpenAI-compatible server on your LAN.
- **Sign-in:** OAuth with PKCE or GitHub's device flow where the provider
  offers it; otherwise key entry in a browser.
- **Approvals:** Tier-2 and Tier-3 actions wait at an approval gate drawn
  by the compositor. Enter approves, Esc denies.

**Browser.** Sovereign Browser is an Edge-inspired shell on Servo:
- vertical tabs, one to three panes, sleeping background tabs;
- its own request filter;
- sign-in redirects handed to the assistant;
- a bridge on the intent bus, so the assistant can read pages (as untrusted
  data) and, with your approval, open pages or prefill a GitHub issue that
  you submit yourself.

It lives in its own repository (MPL-2.0, with Servo's C++ SpiderMonkey). It
reaches this repository only as a prebuilt static binary, checked by SHA-256
against a manifest whose own SHA-256 is pinned here, with its SBOM checked
against a licence allowlist, so C/C++ never enters a core crate.

### Naming: the Nine-Choir Kingdom

Programs are named by rank, in nine Choirs grouped into three Spheres; the
kernel uses ranks 1-6 for its own crates. `angelctl choir` prints the whole
map. In short:
- **Dominions** orchestrate: `dominion-init` is PID 1.
- **Angels** are supervised workers. Each is declared by a manifest in
  `/etc/angels/` and belongs to one of four **Archangels**:
  - **Michael**: security and the approval gates;
  - **Gabriel**: the network;
  - **Raphael**: health and recovery;
  - **Uriel**: files.
- **Worker kinds** label short tasks: Scout (reads), Scribe (writes),
  Sentinel (snapshotted changes), Watcher (waits on something outside).

`cargo xtask check` enforces the convention.

## Components

| Crate | Binary | What it is |
|---|---|---|
| `dominion-init` | `/sbin/init` | PID 1: verifies the root, supervises Angels, runs the session, clean power-off |
| `sovereign-sdk` | (library) | Typed wrappers over the kernel: console, processes, DRM, evdev, shm surfaces, Unix sockets, ptys, raw NIC lanes, capabilities, snapshots, the intent bus. The only crate with (confined) `unsafe` |
| `sovereign-gfx` | (library) | Software 2D: clipping, alpha blending, damage, baked Spleen bitmap fonts |
| `sovereign-compositor` | `/bin/sovereign-compositor` | Desktop, window manager, bar with CPU/RAM tray, Apps menu (pointer or keyboard), Quick Box, System Health deck |
| `sovereign-wire`, `sovereign-client` | (libraries) | The compositor protocol (strict decoding, versioned) and its client side |
| `sovereign-shell` | `/bin/sovereign-shell`, `/bin/wiretest` | Apps menu entries, Welcome and Notes windows; starts the apps. `wiretest` checks sealed surfaces on the running kernel |
| `sovereign-terminal` | `/bin/sovereign-terminal` | VT100/xterm subset on a pty, resizable |
| `sovereign-monitor` | `/bin/sovereign-monitor` | CPU, memory, load and processes from `/proc` |
| `sovereign-sh` | `/bin/sovereign-sh` (also `/bin/sh`) | Interactive shell for bring-up and recovery |
| `gabriel-net-angel`, `sovereign-net` | `/bin/gabriel-net-angel`, `/bin/nettest` | User-space TCP/IP (smoltcp), DHCP, DNS sinkhole, deny lists, TLS 1.3 client library, ad/tracker blocklist |
| `sovereign-fs-ux` | `/bin/uriel-index-angel`, `/bin/sovereign-files`, `/bin/fstest` | File index, Files app with snapshots, Open/Save dialogs |
| `cherub-blake3` | (library) | BLAKE3 in safe Rust, checked against all official test vectors |
| `sovereign-ai` | `/bin/sovereign-ai`, `/bin/baremetal-probe` | The assistant: providers, tools, tiers, sign-ins, hash-chained audit; the read-only bare-metal hardware probe |
| `sovereign-bridge` | (library) | The assistant-to-browser intents (`app.ai.browser.*`) |
| `sovereign-choir` | `/bin/angelctl` | The Kingdom map, Angel manifests, init's status record |
| `sovereign-drmtest` | `/bin/drmtest` | DRM and input bring-up checks used by the smoke test |
| `xtask` | (host tool) | Builds the kernel, user space, rootfs and USB image; runs guards, QEMU and CI |

The workspace has about 45,000 lines of Rust and about 280 host unit tests.

## Build status

| Phase | Goal | Status |
|---|---|---|
| 1 | Bare-metal boot: Limine USB → kernel → init → interactive shell | Complete (`phase-1-complete`) |
| 2 | Graphical desktop: compositor, client windows, terminal, monitor | Complete (`phase-2-complete`) |
| 3 | Native networking, TLS, the Quick Box and the tiered assistant | Complete (`phase-3-complete`) |
| 4 | File index, Files and snapshots, AI workspace and decks, Sovereign Browser | Complete (`phase-4-complete`): verified on the 9800X3D (2.5 GbE networking, Sovereign Browser loading a live HTTPS site, the assistant's `/probe` and audit chain, boot records kept on the stick's log partition); this run also closed Phase 3's bare-metal gate |
| 5 | Compatibility (`virtue-compat`): run existing static Linux programs, starting with standalone command-line tools | Next |

The kernel is pinned at **Aetherion `v4.2.2`** (`a1fd0e7`); a release build
of it here is byte-identical to Aetherion's published kernel. Gaps found in the kernel are
written up in [`docs/aetherion-upstream-issues.md`](docs/aetherion-upstream-issues.md)
and filed upstream. They are never patched here. v4.2.0 closed every
request of the Phase 5 batch (the kernel log, `AF_INET` loopback, signals,
Landlock, symbolic links, record locks and more), and v4.2.1 the last two
(`PR_SET_NO_NEW_PRIVS`, so programs are confined with Landlock, and the
`/sys/bus/usb` inventory), and v4.2.2 the hard links and `waitid`, which
the shell of the compatibility tree needs to run other programs: every
kernel check the compatibility layer makes now passes on the guest.

## Building and running

### Requirements

- An x86-64 Linux host (WSL2 works for building and QEMU).
- `rustup`. The toolchain in `rust-toolchain.toml` (a pinned nightly, with
  the `x86_64-unknown-linux-musl` and `x86_64-unknown-none` targets) is
  installed on first use. It must match the kernel's toolchain exactly.
- QEMU (`qemu-system-x86_64`) and OVMF UEFI firmware (`apt install qemu-system-x86 ovmf`).
  KVM is used when available.
- `gh` (GitHub CLI), only to download the pinned Sovereign Browser release
  when it isn't already cached.

Clone with the kernel submodule:

```sh
git clone --recurse-submodules https://github.com/ZeroAetherion/Sovereign-OS.git
cd Sovereign-OS
```

### Commands

```sh
cargo xtask check          # guardrails: kernel pinned and pristine, unsafe rules, licences,
                           # dependency gate, no secrets, naming, browser release verified
cargo xtask build          # kernel + user space + rootfs.img + USB image (target/sovereign/)
cargo xtask test           # host unit tests
cargo xtask qemu           # boot the USB image in QEMU (window; --headless for serial)
cargo xtask qemu --smoke   # automated smoke test (log in target/sovereign/smoke-*.log)
cargo xtask ci             # check + fmt + clippy -D warnings + tests + smoke on Intel and AMD
```

QEMU guests get a virtio NIC on QEMU's user network, so the internet is
reachable through the host. `cargo xtask` also starts local test servers:
a TLS server, a scripted model server and a web page for the browser.

### What the smoke test covers

`cargo xtask ci` boots the real USB image twice:
- on emulated Intel VT-d with no NVMe drive;
- on emulated AMD-Vi with a decoy NVMe drive that must come out
  byte-identical.

It drives the desktop over QMP and compares about 90 screenshots pixel for
pixel with reference frames rendered by the same code on the host. On the
guest it covers:
- the Apps menu by keyboard;
- windows, snapping and the terminal;
- the Quick Box answering through a mock model, including a Tier-2 diff
  approved with Enter;
- file search with verified citations, snapshots and rollback, and an
  Open dialog;
- DHCP, DNS, TCP and TLS 1.3;
- the browser loading pages over the network, ad pixel blocked, split panes;
- the assistant reading and opening pages through the bridge;
- the audit chain;
- clean power-off.

### Bare metal

```sh
cargo xtask usb-image --out target/sovereign/sovereign-usb.img
```

This writes an image **file** only: the command refuses `/dev` paths and
Windows-host filesystems. Flash the file to a USB stick with Rufus (DD mode)
or `dd`, double-checking the target device, and boot it with UEFI. The image
runs from RAM and never writes to internal drives.

To bring AI provider keys along, write a keys file (`name = value` lines,
for example `claude = …`) **outside the repository**, or in a git-ignored
path. Then pass it with `--secrets FILE`. That image then holds your keys:
don't share it. Keys can also be typed into the Quick Box (`/key PROVIDER KEY`)
for one session.

On the running system:
- **Super:** opens the Apps menu.
- **Ctrl+Space:** opens the Quick Box.
- **`baremetal-probe`** (from Terminal): prints a hardware report; `/probe`
  in the Quick Box shows its summary.
- **Ctrl+Alt+Backspace:** switches to the console shell.

## Repository layout

```
crates/        Sovereign OS user space (MPL-2.0; sovereign-sdk, sovereign-net and
               cherub-blake3 MIT OR Apache-2.0)
xtask/         host build tool: kernel, rootfs, USB image, QEMU, CI (GPL-2.0-only, never shipped)
kernel/        the Aetherion submodule, pinned read-only to a release tag
rootfs/        static files for the root volume (Angel manifests; os-release and motd are written by xtask)
boot/          Limine configuration for the USB image's EFI system partition
docs/          upstream kernel issues
licenses/      the MIT and Apache-2.0 texts of the SDK crates (LICENSE is MPL-2.0)
CLAUDE.md      the engineering guardrails and the detailed design record
```

## Related repositories

- [ZeroAetherion/Aetherion](https://github.com/ZeroAetherion/Aetherion): the
  framekernel (GPL-2.0-only with a user-space boundary exception).
- ZeroAetherion/sovereign-browser: Sovereign Browser on Servo (MPL-2.0).
- [ZeroAetherion/Sovereign-AI](https://github.com/ZeroAetherion/Sovereign-AI):
  Sovereign AI for Windows, the origin of the Workload Decks.

## License

Copyright (c) 2026 Bobby "Zero" Spicer and The Sovereign OS Project
Developers. [LICENSING.md](LICENSING.md) says which license applies to which
file:
- Sovereign OS is licensed under the [Mozilla Public License 2.0](LICENSE).
- `sovereign-sdk`, `sovereign-net` and `cherub-blake3` are dual-licensed under
  [MIT](licenses/LICENSE-MIT) or [Apache-2.0](licenses/LICENSE-APACHE), at
  your option.
- `sovereign-gfx` also contains the Spleen fonts (BSD-2-Clause).
- `xtask/` is GPL-2.0-only, because it links the kernel's AetherionFS
  writer. It is a host tool and is never shipped on an image.
- The Aetherion kernel is GPL-2.0-only with its Syscall/User-Space/Firmware
  Boundary Exception.

"Sovereign OS" and the project's other names and logo are trademarks; see
[TRADEMARKS.md](TRADEMARKS.md). Third-party notices are in [NOTICE](NOTICE).
Contributions are signed off under the [DCO](DCO); see
[CONTRIBUTING.md](CONTRIBUTING.md). Security reports go through
[SECURITY.md](SECURITY.md).
