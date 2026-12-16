// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! A Claude-Code-style terminal session, as bytes (workstream D): the
//! escape sequences such a TUI was measured sending, around text of our
//! own (no vendor output is committed). It renders the way Ink does:
//! static output written once, a live frame redrawn in place inside
//! synchronized output (`?2026`), erased line by line (`ESC[2K` +
//! `ESC[1A`, then `ESC[G`); rounded boxes, horizontal rules, the spinner's
//! stars, `⏺` and `⎿`, a diff on 24-bit backgrounds, 256-colour text,
//! bold/dim/italic/strike/inverse, a wide (CJK) word, a title (OSC 0),
//! bracketed paste and focus reports on and off.
//!
//! Two uses:
//! - `cargo test`: the session is fed to the terminal's lib in checkpoints
//!   and each frame's pixels are compared with the SHA-256 recorded in
//!   `xtask/testdata/tui-frames.txt`, so a layout or glyph change in the
//!   terminal shows up as a failing test (with the frame written as a PPM
//!   under `target/sovereign/` to look at). `SOVEREIGN_BLESS=1 cargo test
//!   -p xtask tui` records new hashes after a deliberate change (and writes
//!   every frame there, to look at first).
//! - the smoke test: `web-serve` serves [`PATH`], a desktop terminal on
//!   the guest prints it with coreutils' `cat`, and its window is compared
//!   pixel for pixel with the model's terminal fed the same bytes.
//!
//! Lines end in `\r\n`, so the result does not depend on the pty's
//! `ONLCR`. The session ends with an OSC 52 marker ([`MARKER`]): the
//! compositor logs the clipboard write, which tells the smoke test the
//! last byte has been drawn.

use std::fmt::Write as _;

/// Where `web-serve` serves the session.
pub const PATH: &str = "/tui/session.vt";
/// What the session's last OSC 52 puts on the clipboard.
pub const MARKER: &str = "tui-session-drawn";

/// The accent (an orange), the success green and the rule grey.
const ACCENT: (u8, u8, u8) = (215, 119, 87);
const GREEN: (u8, u8, u8) = (78, 186, 101);
const RULE: u8 = 244;
/// The width of boxes and rules.
const WIDTH: usize = 60;

fn fg((r, g, b): (u8, u8, u8)) -> String {
    format!("\x1b[38;2;{r};{g};{b}m")
}

fn bg((r, g, b): (u8, u8, u8)) -> String {
    format!("\x1b[48;2;{r};{g};{b}m")
}

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const NORMAL: &str = "\x1b[22m";
const ITALIC: &str = "\x1b[3m";
const NO_ITALIC: &str = "\x1b[23m";
const INVERSE: &str = "\x1b[7m";
const NO_INVERSE: &str = "\x1b[27m";
const STRIKE: &str = "\x1b[9m";
const NO_STRIKE: &str = "\x1b[29m";
const DEFAULT_FG: &str = "\x1b[39m";
const DEFAULT_BG: &str = "\x1b[49m";

/// A rounded box around `lines` (each padded to the box).
fn rounded(lines: &[(&str, &str)]) -> String {
    let border = fg(ACCENT);
    let mut out = format!("{border}╭{}╮{DEFAULT_FG}\r\n", "─".repeat(WIDTH - 2));
    for (styled, plain) in lines {
        let pad = WIDTH - 4 - plain.chars().count();
        let _ = write!(out, "{border}│{DEFAULT_FG} {styled}{} {border}│{DEFAULT_FG}\r\n", " ".repeat(pad));
    }
    let _ = write!(out, "{border}╰{}╯{DEFAULT_FG}\r\n", "─".repeat(WIDTH - 2));
    out
}

fn rule() -> String {
    format!("\x1b[38;5;{RULE}m{}{DEFAULT_FG}\r\n", "─".repeat(WIDTH))
}

/// The live frame below the static output: a status line (or nothing),
/// the input between two rules, and a hint.
fn live(status: &str, input: &str, hint: &str) -> String {
    let mut out = String::new();
    if !status.is_empty() {
        let _ = write!(out, "{status}\r\n\r\n");
    }
    let _ = write!(out, "{}{BOLD}❯{NORMAL} {input}\r\n{}{DIM}  {hint}{NORMAL}\r\n", rule(), rule());
    out
}

/// How many lines a frame written as `frame` spans for Ink's eraser (the
/// line the cursor ends on counts).
fn lines(frame: &str) -> usize {
    frame.matches('\n').count() + 1
}

/// Ink's redraw: erase the previous frame's lines from the bottom up, then
/// write what comes, all inside synchronized output.
fn redraw(previous: &str, next: &str) -> String {
    let mut out = String::from("\x1b[?2026h");
    let n = if previous.is_empty() { 0 } else { lines(previous) };
    for i in 0..n {
        out.push_str("\x1b[2K");
        if i + 1 < n {
            out.push_str("\x1b[1A");
        }
    }
    if n > 0 {
        out.push_str("\x1b[G");
    }
    out.push_str(next);
    out.push_str("\x1b[?2026l");
    out
}

/// The spinner's line: `star` in the accent, the verb, the seconds.
fn spinner(star: char, verb: &str, secs: u32) -> String {
    format!("{}{star} {verb}…{DEFAULT_FG} {DIM}({secs}s · esc to interrupt){NORMAL}", fg(ACCENT))
}

/// The session in pieces: each with the name of the frame to check after
/// it (`None`: no check there).
pub fn chunks() -> Vec<(Option<&'static str>, Vec<u8>)> {
    let mut out: Vec<(Option<&'static str>, String)> = Vec::new();
    // A clean screen and scrollback, as `clear` leaves it; then the TUI's
    // own start: its title, bracketed paste and focus reports on, the
    // cursor hidden (it draws its own).
    out.push((None, "\x1b[0m\x1b[H\x1b[2J\x1b[3J".into()));
    out.push((None, "\x1b]0;✳ Stand-in CLI\x07\x1b[?2004h\x1b[?1004h\x1b[?25l".into()));
    let welcome = rounded(&[
        (
            &format!("{}✻{DEFAULT_FG} {BOLD}Welcome to the stand-in CLI{NORMAL}", fg(ACCENT)),
            "✻ Welcome to the stand-in CLI",
        ),
        ("", ""),
        (
            &format!("{DIM}{ITALIC}/help for help, /status for this setup{NO_ITALIC}{NORMAL}"),
            "/help for help, /status for this setup",
        ),
        ("", ""),
        (&format!("{DIM}cwd: /home/user{NORMAL}"), "cwd: /home/user"),
    ]);
    let tips = format!(
        "\r\n {DIM}Tips:{NORMAL}\r\n  1. Ask about a file, or for a change to one\r\n  2. Use {BOLD}/init{NORMAL} to write down how to build this\r\n\r\n"
    );
    let idle = live("", &format!("{DIM}Try \"halve the sugar in notes.txt\"{NORMAL}"), "? for shortcuts");
    out.push((Some("welcome"), format!("{welcome}{tips}{}", redraw("", &idle))));

    // The prompt is sent: it moves into the static output, inverted, and
    // the spinner turns while the model thinks.
    let asked = format!("{INVERSE} > halve the sugar in notes.txt {NO_INVERSE}\r\n\r\n");
    let mut previous = idle;
    for (i, star) in ['✢', '✳', '✶', '✻', '✽', '✶'].into_iter().enumerate() {
        let frame = live(&spinner(star, "Pondering", i as u32), "", "esc to interrupt");
        // The first redraw also writes the prompt into the static output.
        let next = if i == 0 { format!("{asked}{frame}") } else { frame.clone() };
        out.push(((i == 2).then_some("thinking"), redraw(&previous, &next)));
        previous = frame;
    }

    // Two tool calls land in the static output above the live frame: a
    // read, then an edit shown as a diff on coloured backgrounds.
    let tools = format!(
        "{}⏺{DEFAULT_FG} {BOLD}Read{NORMAL}(/home/user/notes.txt)\r\n  {DIM}⎿  Read 6 lines{NORMAL}\r\n\r\n\
         {}⏺{DEFAULT_FG} {BOLD}Update{NORMAL}(/home/user/notes.txt)\r\n  {DIM}⎿  Updated notes.txt with 1 addition and 1 removal{NORMAL}\r\n\
         {DIM}       3{NORMAL}   apricot jam\r\n\
         {}{DIM}       4{NORMAL} \x1b[38;2;255;170;170m-  sugar: 2 cups{DEFAULT_FG}{}{DEFAULT_BG}\r\n\
         {}{DIM}       4{NORMAL} \x1b[38;2;170;255;170m+  sugar: 1 cup{DEFAULT_FG}{}{DEFAULT_BG}\r\n\
         {DIM}       5{NORMAL}   jars: 6\r\n\r\n",
        fg(GREEN),
        fg(GREEN),
        bg((92, 28, 34)),
        " ".repeat(30),
        bg((28, 72, 40)),
        " ".repeat(31),
    );
    let working = live(&spinner('✻', "Updating", 7), "", "esc to interrupt");
    out.push((Some("tool"), redraw(&previous, &format!("{tools}{working}"))));
    previous = working;

    // The answer, a checklist (a crossed-out item; ☐/☒ are not drawn by
    // the terminal, which shows its visible box), 256-colour text and a
    // wide word; then the idle prompt with the mode line and a drawn cursor.
    let answer = format!(
        "{}⏺{DEFAULT_FG} Halved: the recipe now takes 1 cup of sugar {}✔{DEFAULT_FG}\r\n\
         \x20 {DIM}⎿{NORMAL}  ☒ {STRIKE}{DIM}Read the note{NORMAL}{NO_STRIKE}\r\n\
         \x20    ☒ {STRIKE}{DIM}Halve the sugar{NORMAL}{NO_STRIKE}\r\n\
         \x20    ☐ Label the jars \x1b[38;5;208m(ラベル){DEFAULT_FG}\r\n\r\n",
        fg(GREEN),
        fg(GREEN),
    );
    let done = live(
        "",
        &format!("{INVERSE} {NO_INVERSE}"),
        &format!("{}⏵⏵ accept edits on{DEFAULT_FG} (shift+tab to cycle)", fg(ACCENT)),
    );
    out.push((None, redraw(&previous, &format!("{answer}{done}"))));
    // The CLI exits: title back, reports off, the marker, the cursor shown.
    let marker = crate::compat::base64(MARKER.as_bytes());
    out.push((Some("final"), format!("{RESET}\x1b]0;\x07\x1b[?2004l\x1b[?1004l\x1b]52;c;{marker}\x07\x1b[?25h")));
    out.into_iter().map(|(c, s)| (c, s.into_bytes())).collect()
}

/// The whole session.
pub fn stream() -> Vec<u8> {
    chunks().into_iter().flat_map(|(_, b)| b).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use sovereign_terminal::{Terminal, WINDOW};
    use sovereign_wire::{Event, VERSION};

    const FRAMES: &str = "testdata/tui-frames.txt";

    /// SHA-256 of an image's pixels (RGB, row by row) with its size.
    fn digest(img: &sovereign_gfx::Image) -> String {
        let mut h = Sha256::new();
        h.update(img.width().to_le_bytes());
        h.update(img.height().to_le_bytes());
        for p in img.pixels() {
            h.update((p & 0x00ff_ffff).to_le_bytes());
        }
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The checkpoint frames: `(name, WxH, sha256)`, and the images.
    fn render() -> Vec<(String, String, String, sovereign_gfx::Image)> {
        let mut t = Terminal::new();
        t.take_requests();
        t.handle(Event::Welcome { version: VERSION, width: 1280, height: 800 }).expect("welcome");
        t.handle(Event::Focus { id: WINDOW, focused: true }).expect("focus");
        t.take_requests();
        let mut out = Vec::new();
        for (check, bytes) in chunks() {
            t.feed(&bytes);
            t.take_requests();
            if let Some(name) = check {
                let img = t.image(WINDOW).expect("a window").clone();
                out.push((name.to_string(), format!("{}x{}", img.width(), img.height()), digest(&img), img));
            }
        }
        // Nothing it sent asks the program anything back.
        assert!(t.take_input().is_empty());
        out
    }

    #[test]
    fn session_is_well_formed() {
        let s = String::from_utf8(stream()).expect("utf-8");
        // The guest's file index sees the saved session: none of the demo
        // home's search words may be in it (the smoke test counts hits).
        assert!(!s.contains("marmalade"));
        // Every synchronized update ends, and no line outgrows the box.
        assert_eq!(s.matches("\x1b[?2026h").count(), s.matches("\x1b[?2026l").count());
        for l in s.split("\r\n") {
            let plain: String = strip(l);
            assert!(plain.chars().count() <= WIDTH, "{plain:?}");
        }
        assert!(!s.replace("\r\n", "").contains('\n'), "every line ends in CRLF");
        let names: Vec<_> = chunks().into_iter().filter_map(|(c, _)| c).collect();
        assert_eq!(names, ["welcome", "thinking", "tool", "final"]);
    }

    /// `l` without escape sequences.
    fn strip(l: &str) -> String {
        let mut out = String::new();
        let mut it = l.chars().peekable();
        while let Some(c) = it.next() {
            if c != '\x1b' {
                out.push(c);
                continue;
            }
            match it.next() {
                Some('[') => {
                    for c in it.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    for c in it.by_ref() {
                        if c == '\x07' {
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    #[test]
    fn frames_match_the_recorded_pixels() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(FRAMES);
        let frames = render();
        let text: String = frames.iter().map(|(n, size, sum, _)| format!("{n} {size} {sum}\n")).collect();
        if std::env::var_os("SOVEREIGN_BLESS").is_some() {
            let header = "# The terminal's frames of xtask/src/tui.rs's session (name, size, SHA-256 of RGB pixels).\n\
                          # Rewritten by `SOVEREIGN_BLESS=1 cargo test -p xtask tui` after a deliberate change.\n";
            std::fs::write(&path, format!("{header}{text}")).expect("write the frames");
            // The frames, to look at before committing the hashes.
            let _ = std::fs::create_dir_all(crate::out_dir());
            for (name, _, _, img) in &frames {
                let _ = crate::screen::write_ppm(&crate::out_dir().join(format!("tui-{name}.ppm")), img);
            }
            return;
        }
        let want = std::fs::read_to_string(&path).expect("xtask/testdata/tui-frames.txt");
        let want: Vec<&str> = want.lines().filter(|l| !l.starts_with('#')).collect();
        let mut wrong = Vec::new();
        for ((name, size, sum, img), want) in frames.iter().zip(want.iter().chain(std::iter::repeat(&""))) {
            let got = format!("{name} {size} {sum}");
            if got != *want {
                let ppm = crate::out_dir().join(format!("tui-{name}.ppm"));
                let _ = std::fs::create_dir_all(crate::out_dir());
                let _ = crate::screen::write_ppm(&ppm, img);
                wrong.push(format!("{got} (recorded: {want:?}; frame in {})", ppm.display()));
            }
        }
        assert!(
            wrong.is_empty() && want.len() == frames.len(),
            "the terminal draws the session differently:\n{}\nIf the change is deliberate: SOVEREIGN_BLESS=1 cargo test -p xtask tui",
            wrong.join("\n")
        );
    }
}
