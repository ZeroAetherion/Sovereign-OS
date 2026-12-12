//! The console terminal: Popcorn wires fds 0, 1 and 2 of every process to it.
//!
//! Output reaches the serial port (COM1) and the framebuffer console. Input
//! comes only from a USB HID boot keyboard on an xHCI root port, through the
//! kernel's line discipline (canonical, `ECHO`, `ICRNL`, `ISIG` by default).
//! Until a keyboard is attached, reading stdin returns end-of-file.
//!
//! The line discipline turns `^C` into `SIGINT`, `^D` on an empty line into
//! end-of-file and `^U` into erase-line, and echoes control characters as
//! `^X` (`ECHOCTL`). `TIOCGWINSZ` reports the framebuffer console's grid.
//!
//! `^C` ends the terminal's *foreground process* (process groups are
//! processes on Popcorn). With none set it reaches nobody, so a shell hands
//! the terminal to each foreground child with [`give_to`] and never to
//! itself; once that child is reaped, `^C` reaches nobody again (Popcorn
//! never reuses a pid).

use std::io;

use rustix::process::Pid;
use rustix::termios;

/// Make process `pid` the terminal's foreground process (`TIOCSPGRP`), so
/// `^C` interrupts it.
pub fn give_to(pid: u32) -> crate::Result<()> {
    let raw = i32::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let pid = Pid::from_raw(raw).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    termios::tcsetpgrp(io::stdin(), pid).map_err(io::Error::from)
}

/// Terminal size as `(columns, rows)` (`TIOCGWINSZ`); `None` if stdin is
/// not a terminal or reports zero.
pub fn size() -> Option<(u16, u16)> {
    let w = termios::tcgetwinsize(io::stdin()).ok()?;
    (w.ws_col > 0 && w.ws_row > 0).then_some((w.ws_col, w.ws_row))
}

/// ANSI sequence that clears the screen and homes the cursor (the Popcorn
/// framebuffer console and any serial terminal understand it).
pub const CLEAR: &str = "\x1b[2J\x1b[H";

/// Drop typed-but-unread terminal input (`TCFLSH`, `TCIFLUSH`), e.g. after a
/// program read the keyboard through evdev while the line discipline
/// collected the same keys.
pub fn discard_input() -> crate::Result<()> {
    termios::tcflush(io::stdin(), termios::QueueSelector::IFlush).map_err(io::Error::from)
}
