//! # sovereign-sdk
//!
//! Typed wrappers between Sovereign OS user space and the Popcorn v3.1.1
//! kernel's Linux x86-64 personality. Every other Sovereign crate is
//! `#![forbid(unsafe_code)]` and reaches the kernel only through this crate
//! (or Rust `std`).
//!
//! * [`console`]: the console terminal (`/dev/tty`, fds 0-2): foreground
//!   hand-off for `^C`, window size.
//! * [`power`]: `sync`, power off / restart, and the exit-code protocol the
//!   shell uses to ask PID 1 for either.
//! * [`process`]: reaping children (`wait4(-1)`), exit statuses.
//! * [`sysinfo`]: `uname`, `/proc` parsers (`meminfo`, `uptime`, `stat`).
//! * [`evdev`]: `/dev/input/event0` (USB HID keyboard) events.
//!
//! ## Unsafe policy
//!
//! This crate is `deny(unsafe_code)`. `unsafe` may only appear inside the
//! private `sys` module, each block preceded by a `// SAFETY:` comment
//! (`clippy::undocumented_unsafe_blocks` is denied, and `cargo xtask check`
//! scans for it). Phase 1 needs none: `rustix` provides safe wrappers for
//! every call used here.
//!
//! Typed wrappers for `popcorn-ring`, `popcorn-bus`, `popcorn-cap` and
//! `popcorn-attest` are added once Popcorn exposes their Ring-3 ABI (today
//! only `/dev/popcorn-attest` and the bypass lanes reach Ring 3).

#![deny(unsafe_code)]

pub mod console;
pub mod evdev;
pub mod power;
pub mod process;
mod sys;
pub mod sysinfo;

/// Result type of the SDK: kernel errors arrive as [`std::io::Error`].
pub type Result<T> = std::result::Result<T, std::io::Error>;
