// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! # sovereign-fs-ux
//!
//! Files on Sovereign OS: what the user and the assistant can find, and
//! the user can browse, protect and restore.
//!
//! * [`policy`] + [`index`]: a deterministic BLAKE3 + keyword index of the
//!   RAM root (never `/proc`, `/sys`, `/dev`, `/boot`, the assistant's keys
//!   and state, or secret-named files), searched by keyword; a hit carries
//!   the file's digest, so an answer can cite it and the citation can be
//!   checked again ([`index::verify`]). `uriel-index-angel` (Uriel's index Angel)
//!   keeps it and serves `app.fs.search` / `app.fs.status`.
//! * [`intents`]: the `app.fs.*` intents on `/dev/aetherion-bus`.
//! * [`fs`] + [`files`]: the file manager (`sovereign-files`, a desktop
//!   client): browse, new folder, rename, delete, directory snapshots and
//!   rollback, and the Open/Save dialogs other programs ask for with
//!   `app.fs.open` / `app.fs.save`.

#![forbid(unsafe_code)]

pub mod demo;
pub mod files;
pub mod fs;
pub mod index;
pub mod intents;
pub mod policy;
