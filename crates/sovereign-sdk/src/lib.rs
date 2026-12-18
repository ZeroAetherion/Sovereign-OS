// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! # sovereign-sdk
//!
//! Typed wrappers between Sovereign OS user space and the Aetherion v3.2.1
//! kernel's Linux x86-64 personality. Every other Sovereign crate is
//! `#![forbid(unsafe_code)]` and reaches the kernel only through this crate
//! (or Rust `std`).
//!
//! * [`console`]: the console terminal (`/dev/tty`, fds 0-2): foreground
//!   hand-off for `^C`, window size.
//! * [`power`]: `sync`, power off / restart, and the exit-code protocol the
//!   shell uses to ask PID 1 for either.
//! * [`process`]: reaping children (`wait4(-1)`), exit statuses.
//! * [`session`]: the exit codes (200-203) a session program uses to ask
//!   PID 1 to power off, restart, or switch between desktop and console.
//! * [`sysinfo`]: `uname`, `/proc` parsers (`meminfo`, `uptime`, `stat`).
//! * [`evdev`]: `/dev/input/event*` (USB HID keyboard and mouse) events,
//!   capabilities and exclusive grabs.
//! * [`drm`]: `/dev/dri/card0`: outputs, dumb buffers, mode setting,
//!   damage (`DIRTYFB`) and page flips.
//! * [`shm`]: pixel surfaces in sealed memfds: drawn by a client, read
//!   by the compositor only by copying.
//! * [`unix`]: `AF_UNIX` stream sockets that carry surfaces
//!   (`SCM_RIGHTS`): the compositor protocol's transport.
//! * [`poll`]: waiting on several of those at once (`epoll`).
//! * [`pty`]: pseudo-terminals: a program started on one as the leader
//!   of its own session, and ending that whole session.
//! * [`net`]: `/dev/aetherion-net`: NICs, the kernel's blackhole rules and
//!   raw-frame lanes.
//! * [`inet`]: `/dev/aetherion-inet`: the network provider's seat (events,
//!   commands and each carried socket's shared rings).
//! * [`caps`]: the kernel capabilities this process holds
//!   (`PR_AETHERION_CAPS`): list, drop, scope its children.
//! * [`data`]: `/dev/aetherion-data`: the encrypted `/data` volume's
//!   status and unlocking it (PID 1 only).
//! * [`snapshot`]: AetherionFS directory snapshots and rollback.
//! * [`bus`]: `/dev/aetherion-bus`: call typed intents by name, serve
//!   `app.*` intents of one's own.
//! * [`tty`]: raw terminal input for a program that edits lines itself,
//!   and a no-echo line for a secret typed on the console.
//! * [`landlock`]: Landlock rulesets: confine this process and what it
//!   starts to the paths named, for good (`virtue-compat run`).
//! * [`probe`]: kernel conformance probes (the Linux calls foreign programs
//!   make), for `compat-probe`.
//!
//! ## Unsafe policy
//!
//! This crate is `deny(unsafe_code)`. `unsafe` may only appear inside the
//! private `sys` module, each block preceded by a `// SAFETY:` comment
//! (`clippy::undocumented_unsafe_blocks` is denied, and `cargo xtask check`
//! scans for it). `rustix` provides safe wrappers for almost every syscall, and `sys` wraps the few that need `unsafe`: DRM and evdev
//! ioctls (raw opcodes with user pointers), `mmap` of dumb buffers and
//! surface memfds, the volatile copy-out of surfaces other processes
//! write, and the `setsid` + `TIOCSCTTY` hook a child runs between `fork`
//! and `exec`.
//!
//! Aetherion's own interfaces are written from its ABI documents
//! (`docs/abi/*.md` in the pinned kernel), never by linking an Aetherion
//! crate.

#![deny(unsafe_code)]

pub mod bus;
pub mod caps;
pub mod console;
pub mod data;
pub mod drm;
pub mod evdev;
pub mod inet;
pub mod landlock;
pub mod net;
pub mod poll;
pub mod power;
pub mod probe;
pub mod process;
pub mod pty;
pub mod session;
pub mod shm;
pub mod snapshot;
mod sys;
pub mod sysinfo;
pub mod tty;
pub mod unix;

/// Result type of the SDK: kernel errors arrive as [`std::io::Error`].
pub type Result<T> = std::result::Result<T, std::io::Error>;
