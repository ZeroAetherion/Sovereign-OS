//! # sovereign-sdk
//!
//! Typed wrappers between Sovereign OS user space and the Popcorn v3.2.0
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
//! Typed wrappers for `popcorn-ring`, `popcorn-bus`, `popcorn-cap` and
//! `popcorn-attest` are added once Popcorn exposes their Ring-3 ABI (today
//! only `/dev/popcorn-attest` and the bypass lanes reach Ring 3).

#![deny(unsafe_code)]

pub mod console;
pub mod drm;
pub mod evdev;
pub mod net;
pub mod poll;
pub mod power;
pub mod process;
pub mod pty;
pub mod session;
pub mod shm;
mod sys;
pub mod sysinfo;
pub mod unix;

/// Result type of the SDK: kernel errors arrive as [`std::io::Error`].
pub type Result<T> = std::result::Result<T, std::io::Error>;
