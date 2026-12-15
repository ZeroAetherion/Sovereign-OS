// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `sovereign-sh`: the Phase 1 bring-up and recovery shell.
//!
//! * [`parse`]: syntax (quotes, `$VAR`, `|`, `<` `>` `>>`, `;` `&&` `||`).
//! * [`exec`]: the interpreter.
//! * [`line`]: the interactive line editor (history, cursor keys).
//! * [`builtins`]: the built-in tools. The Phase 1 root volume holds only
//!   init and this shell, so the usual utilities are built in.
//!
//! Pipelines run their stages one after another, each stage's output
//! buffered and fed to the next; that keeps the shell single-threaded and
//! needs no `pipe(2)` plumbing of its own, at the cost of streaming.

#![forbid(unsafe_code)]

pub mod builtins;
pub mod exec;
pub mod line;
pub mod parse;

pub use exec::{Flow, Shell};

/// Shell version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Printed once the shell is ready for input (the QEMU smoke test waits
/// for it).
pub const READY: &str = "sovereign-sh: ready";
