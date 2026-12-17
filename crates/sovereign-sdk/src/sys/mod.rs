// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The only module of Sovereign OS user space where `unsafe` is permitted.
//!
//! Rules (checked by `cargo xtask check` and clippy):
//! * every `unsafe` block is annotated `#[allow(unsafe_code)]` individually
//!   and preceded by a `// SAFETY:` comment that states the invariant it
//!   relies on;
//! * there are no `unsafe fn`s and no `unsafe trait`s: each kernel call is
//!   wrapped where its argument is built, so every pointer handed to the
//!   kernel is derived from a live Rust value in the same function;
//! * wrappers exported from here are safe and sound for all inputs.
//!
//! What lives here:
//! * [`drm`]: the `/dev/dri` ioctls whose arguments carry user pointers or
//!   that rustix only offers as `unsafe` (`ioctl(2)` with a raw opcode);
//! * [`evdev`]: `EVIOCGRAB` and `EVIOCGBIT`;
//! * [`map`]: `mmap(MAP_SHARED)` of DRM dumb buffers and surface memfds;
//! * [`net`]: `/dev/aetherion-net` ioctls and a raw lane's shared rings and
//!   slots (written by the kernel: copied in and out, never borrowed);
//! * [`inet`]: a `/dev/aetherion-inet` socket region (atomic indices,
//!   ring bytes copied in and out);
//! * [`aetherion`]: `prctl(PR_AETHERION_CAPS)` (a raw x86-64 `syscall`:
//!   rustix has no generic `prctl`) and the `'P'` directory-snapshot
//!   ioctls;
//! * [`probe`]: raw system calls by number for the conformance probe, and
//!   the SDK's one signal handler (installed with the C library's
//!   `signal()`);
//! * [`pty`]: the hook that runs in a forked child before `exec`
//!   (`setsid` + `TIOCSCTTY`), for programs started on a pseudo-terminal.
//!
//! **Shared-memory rule.** A mapping may be exposed as `&mut [u32]` only if
//! nothing but this process can write it while the borrow lives. That holds
//! for a DRM dumb buffer and for a surface memfd this process made and
//! sealed (see [`map::Mapping`]). It does **not** hold for memory another
//! process can write, such as a client's memfd surface mapped by the
//! compositor: that stays behind [`map::SharedView`], which only copies
//! words out with volatile reads into private memory and never becomes a
//! Rust reference or slice.

pub(crate) mod aetherion;
pub(crate) mod drm;
pub(crate) mod evdev;
pub(crate) mod inet;
pub(crate) mod map;
pub(crate) mod net;
pub(crate) mod probe;
pub(crate) mod pty;
