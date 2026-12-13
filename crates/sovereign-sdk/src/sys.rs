//! The only module of Sovereign OS user space where `unsafe` is permitted.
//!
//! Rules (checked by `cargo xtask check` and clippy):
//! * every `unsafe` block or fn is annotated `#[allow(unsafe_code)]`
//!   individually and preceded by a `// SAFETY:` comment that states the
//!   invariant it relies on;
//! * wrappers exported from here are safe and sound for all inputs.
//!
//! Phase 1 needs no raw syscalls, `mmap` or FFI: everything goes through
//! `rustix`'s safe API. Future DRM dumb-buffer mappings (`sovereign-compositor`)
//! and Popcorn ring/bus lanes land here.
