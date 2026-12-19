// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! # virtue-compat
//!
//! The Virtues (rank 5 of the Nine-Choir Kingdom, Second Sphere: "make
//! foreign software run") in Ring 3: the launcher that runs unmodified
//! Linux programs, first the vendor's `claude` CLI, in a tree, an
//! environment and a capability scope of their own. It is a session
//! program, not an Angel: init does not supervise it.
//!
//! Everything here is a pure function or a check over data, host-tested:
//! - [`layout`]: where the tree, the home and the runtime directory are;
//! - [`env`]: the environment a program runs with;
//! - [`scope`]: the kernel capabilities it keeps and the Landlock rules it
//!   runs under (PUI-35, PUI-39; Aetherion v4.2.1), applied by `run`;
//! - [`elf`]: a program's `PT_INTERP`, checked against the loaders the
//!   tree holds;
//! - [`vendor`]: the vendor's release manifest, and a binary checked against
//!   it by size and SHA-256;
//! - [`open`]: what `xdg-open` accepts;
//! - [`probe`]: `compat-probe`, one check per tracked kernel item, each
//!   `ok` or a gap named by its upstream issue;
//! - [`pe`]: what a Windows program is, from its headers;
//! - [`wine`]: the Wine profile of `run` (Phase 5 M2): a prefix per
//!   program on the data volume (or the RAM root), its environment and
//!   Landlock rules;
//! - [`doctor`]: what is missing for a program to run, kernel gaps
//!   included, each named by its upstream issue.
//!
//! Nothing from a vendor is ever shipped on an image: the user installs it
//! (`virtue-compat install claude --from FILE --manifest MANIFEST`), and it
//! is checked against the vendor's published manifest first.
//!
//! Decision D3 (the user's, 2026-12-15): no sign-in token is written to the
//! boot stick until #27c's encryption is settled, so the home lives on the
//! RAM root ([`layout::Layout::ram`]) and is gone at power-off.

#![forbid(unsafe_code)]

pub mod doctor;
pub mod elf;
pub mod env;
pub mod layout;
pub mod open;
pub mod pe;
pub mod probe;
pub mod scope;
pub mod vendor;
pub mod wine;

/// The Choir line programs log at start.
pub const CHOIR: &str = "the Virtues (rank 5 of 9, Second Sphere)";
