//! # sovereign-compositor
//!
//! The Sovereign OS desktop, run by `sovereign-init` as the desktop
//! session. It owns the display and the input devices:
//!
//! * [`backend`]: the [`DisplayBackend`](backend::DisplayBackend) trait
//!   every display path implements, the in-memory backend, and
//!   [`draw_frame`](backend::draw_frame);
//! * [`kms`]: the `/dev/dri/card0` dumb-buffer backend (probed mode,
//!   CPU drawing, `DIRTYFB` of the damage);
//! * [`input`]: evdev to input events, US keymap, user-space key repeat,
//!   the pointer;
//! * [`desktop`]: client windows (stacking, focus, dragging, close,
//!   minimize), the DeX-style bottom bar (Apps button, a button per window,
//!   clock), the launcher menu and the software cursor;
//! * [`server`]: the `sovereign-wire` protocol state of every client and
//!   the checks on its requests;
//! * [`theme`]: colours and resolution-derived sizes.
//!
//! The binary (`src/main.rs`) is the epoll loop around them: it listens at
//! `sovereign_wire::SOCKET`, starts `/bin/sovereign-shell` (the first
//! client: the Welcome and Notes windows and their Apps menu entries) and
//! restarts it if it dies. It exits with
//! a session hand-off code ([`sovereign_sdk::session`]): 202 for the
//! console, 200/201 to power off / restart.

#![forbid(unsafe_code)]

pub mod backend;
pub mod desktop;
pub mod input;
pub mod kms;
pub mod server;
pub mod theme;

/// `HH:MM` of a Unix time (the kernel's clock: the RTC read as UTC).
pub fn clock_text(unix_secs: u64) -> String {
    format!("{:02}:{:02}", unix_secs / 3600 % 24, unix_secs / 60 % 60)
}

#[cfg(test)]
mod tests {
    #[test]
    fn clock() {
        assert_eq!(super::clock_text(0), "00:00");
        assert_eq!(super::clock_text(1_765_000_000), "05:46");
        assert_eq!(super::clock_text(86_399), "23:59");
    }
}
