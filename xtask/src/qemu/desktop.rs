// SPDX-License-Identifier: GPL-2.0-only
//! The desktop part of the smoke test.
//!
//! Every action is sent twice: over QMP to the guest's USB mouse and
//! keyboard (the real compositor), and as the same input to a model
//! [`Desktop`] (the compositor's own library). Each checkpoint screenshot
//! must equal the model's frame pixel for pixel, except the clock, so the
//! check covers the wallpaper, windows, title bars, text, the bar, the menu
//! and the software cursor at once. On a mismatch the reference frame is
//! saved next to the screenshot (`screen-<tag>-<name>-expected.ppm`).

use std::time::{Duration, Instant};

use sovereign_compositor::desktop::{App, Desktop, MenuItem};
use sovereign_compositor::input::{Button, Input, keys, us_key};
use sovereign_gfx::{Image, Rect};
use sovereign_sdk::power::PowerAction;
use sovereign_sdk::session::Handoff;

use super::{Expect, SH_READY, Smoke, text};
use crate::screen::write_ppm;
use crate::{Result, out_dir};

/// The compositor's ready line.
pub const READY: &str = "sovereign-compositor: ready ";
const STEP: Duration = Duration::from_secs(20);

/// `(width, height)` from the compositor's `ready WxH on ...` line.
pub fn parse_ready(log: &str) -> Option<(u32, u32)> {
    let rest = log.lines().find_map(|l| l.split_once(READY).map(|(_, r)| r))?;
    let (w, rest) = rest.split_once('x')?;
    let h: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// One desktop session: the model kept in step with the guest.
struct Session {
    d: Desktop,
}

impl Session {
    /// Wait for the compositor started after log offset `from`.
    fn start(s: &mut Smoke, from: usize) -> Result<Self> {
        s.wait_for(from, &[text(READY)], Duration::from_secs(90), "desktop start")?;
        let (w, h) = parse_ready(&s.log.since(from)).ok_or("unreadable compositor `ready` line")?;
        let d = Desktop::new(w, h);
        let (x, y) = d.pointer();
        if !s.log.since(from).contains(&format!("pointer at {x},{y}")) {
            return Err(format!("compositor pointer does not start at {x},{y}"));
        }
        println!("xtask: smoke  desktop {w}x{h} ({})", d.metrics().font.name);
        Ok(Self { d })
    }

    fn input(&mut self, i: Input) {
        self.d.handle(i, 0);
    }

    fn frame(&self) -> Image {
        let (w, h) = self.d.size();
        let mut img = Image::new(w as u32, h as u32, 0);
        self.d.render(&mut img.canvas(), Rect::new(0, 0, w, h));
        img
    }

    /// The screen must show the model's frame (the clock aside).
    fn expect_screen(&self, s: &mut Smoke, name: &str) -> Result {
        let want = self.frame();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let shot = s.screenshot(name)?;
            if (shot.width, shot.height) != (want.width(), want.height()) {
                return Err(format!(
                    "{name}: screenshot {}x{}, desktop {}x{}",
                    shot.width,
                    shot.height,
                    want.width(),
                    want.height()
                ));
            }
            match shot.compare(&want, &[self.d.clock_rect()]) {
                Ok(()) => {
                    println!("xtask: smoke  screen '{name}' matches the reference frame");
                    return Ok(());
                }
                Err(m) if Instant::now() > deadline => {
                    let path = out_dir().join(format!("screen-{}-{name}-expected.ppm", s.tag));
                    write_ppm(&path, &want)?;
                    let (x, y, got, exp) = m.first;
                    return Err(format!(
                        "screen '{name}': {} pixels differ from the reference frame ({}), first at ({x},{y}): {got:06x}, expected {exp:06x}",
                        m.count,
                        path.display()
                    ));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    }

    /// Mouse counts that move `delta` pixels (1:1 up to 1080 lines).
    fn counts(&self, delta: i32) -> i32 {
        let h = i64::from(self.d.size().1).max(1080);
        (i64::from(delta) * 1080 / h) as i32
    }

    fn move_by(&mut self, s: &mut Smoke, dx: i32, dy: i32) -> Result {
        s.qmp()?.mouse_move(dx, dy)?;
        self.input(Input::Motion { dx, dy });
        Ok(())
    }

    fn move_to(&mut self, s: &mut Smoke, x: i32, y: i32) -> Result {
        let (px, py) = self.d.pointer();
        let (dx, dy) = (self.counts(x - px), self.counts(y - py));
        self.move_by(s, dx, dy)
    }

    fn button(&mut self, s: &mut Smoke, pressed: bool) -> Result {
        s.qmp()?.mouse_button("left", pressed)?;
        self.input(Input::Button { button: Button::Left, pressed });
        Ok(())
    }

    fn click_on(&mut self, s: &mut Smoke, r: Rect) -> Result {
        self.move_to(s, r.x + r.w / 2, r.y + r.h / 2)?;
        self.button(s, true)?;
        self.button(s, false)
    }

    fn press(&mut self, codes: &[u16]) {
        for &code in codes {
            self.input(Input::Key { code, pressed: true });
        }
        for &code in codes.iter().rev() {
            self.input(Input::Key { code, pressed: false });
        }
    }

    fn type_text(&mut self, s: &mut Smoke, t: &str) -> Result {
        s.qmp()?.type_text(t)?;
        for c in t.chars() {
            match c {
                '\n' => self.press(&[keys::ENTER]),
                _ => match us_key(c).ok_or_else(|| format!("cannot type {c:?}"))? {
                    (code, true) => self.press(&[keys::LEFTSHIFT, code]),
                    (code, false) => self.press(&[code]),
                },
            }
        }
        Ok(())
    }

    fn chord(&mut self, s: &mut Smoke, qcodes: &[&str], codes: &[u16]) -> Result {
        s.qmp()?.chord(qcodes)?;
        self.press(codes);
        Ok(())
    }
}

fn line_of(what: &str) -> Expect {
    text(&format!("sovereign-compositor: {what}"))
}

/// Boot lands on the desktop: drag a window, open Notes from the Apps menu,
/// type, Alt+Tab, close a window, then Ctrl+Alt+Backspace to the console.
pub fn first_session(s: &mut Smoke) -> Result {
    let mut ds = Session::start(s, 0)?;
    ds.expect_screen(s, "desktop")?;

    let w = ds.d.window(App::Welcome).ok_or("Welcome is not open")?;
    ds.move_to(s, w.title.x + 40, w.title.y + w.title.h / 2)?;
    let from = s.log.len();
    ds.button(s, true)?;
    ds.move_by(s, 120, 72)?;
    ds.button(s, false)?;
    let f = ds.d.window(App::Welcome).ok_or("Welcome is gone")?.frame;
    s.wait_for(from, &[line_of(&format!("moved 'Welcome' to {},{}", f.x, f.y))], STEP, "drag")?;
    ds.expect_screen(s, "dragged")?;

    let from = s.log.len();
    let apps = ds.d.apps_button();
    ds.click_on(s, apps)?;
    s.wait_for(from, &[line_of("menu opened")], STEP, "Apps button")?;
    ds.expect_screen(s, "menu")?;
    let notes = ds.d.menu_item(MenuItem::Open(App::Notes)).ok_or("no Notes menu item")?;
    ds.move_to(s, notes.x + notes.w / 2, notes.y + notes.h / 2)?;
    ds.expect_screen(s, "menu-hover")?;
    let from = s.log.len();
    ds.button(s, true)?;
    ds.button(s, false)?;
    let n = ds.d.window(App::Notes).ok_or("Notes did not open in the model")?.frame;
    s.wait_for(from, &[line_of(&format!("opened 'Notes' at {},{}", n.x, n.y))], STEP, "open Notes")?;
    ds.expect_screen(s, "notes")?;

    ds.type_text(s, "Hello, Sovereign!\nPhase 2 desktop")?;
    ds.expect_screen(s, "typed")?;

    let from = s.log.len();
    ds.chord(s, &["alt", "tab"], &[keys::LEFTALT, keys::TAB])?;
    s.wait_for(from, &[line_of("focus 'Welcome'")], STEP, "Alt+Tab")?;
    ds.expect_screen(s, "alt-tab")?;

    let from = s.log.len();
    let close = ds.d.window(App::Notes).ok_or("Notes is gone")?.close;
    ds.click_on(s, close)?;
    s.wait_for(from, &[line_of("closed 'Notes'")], STEP, "close button")?;
    ds.expect_screen(s, "closed")?;

    // Leave for the console; init drops the keys the console terminal
    // collected meanwhile (PUI-7), so the shell never runs them.
    let from = s.log.len();
    println!("xtask: smoke  Ctrl+Alt+Backspace");
    ds.chord(s, &["ctrl", "alt", "backspace"], &[keys::LEFTCTRL, keys::LEFTALT, keys::BACKSPACE])?;
    s.wait_for(
        from,
        &[
            line_of("exiting: console session requested (exit code 202)"),
            text("ended: exit code 202; switching to the console session"),
            text(SH_READY),
            text("# "),
        ],
        Duration::from_secs(45),
        "switch to the console",
    )?;
    println!("xtask: smoke  console session after the desktop");
    Ok(())
}

/// `desktop` from the shell brings a fresh desktop back; its menu powers
/// the machine off.
pub fn second_session(s: &mut Smoke) -> Result {
    let from = s.log.len();
    println!("xtask: smoke  $ desktop");
    s.qmp()?.type_text("desktop\n")?;
    s.wait_for(
        from,
        &[
            text("sh: asking init to start the desktop session"),
            text("ended: exit code 203; switching to the desktop session"),
        ],
        Duration::from_secs(30),
        "desktop",
    )?;
    let mut ds = Session::start(s, from)?;
    ds.expect_screen(s, "desktop-again")?;

    let from = s.log.len();
    ds.chord(s, &["meta_l"], &[keys::LEFTMETA])?;
    s.wait_for(from, &[line_of("menu opened")], STEP, "Super key")?;
    ds.expect_screen(s, "super-menu")?;
    let off = ds.d.menu_item(MenuItem::Session(Handoff::Power(PowerAction::PowerOff))).ok_or("no Power off item")?;
    let from = s.log.len();
    println!("xtask: smoke  Apps menu: Power off");
    ds.click_on(s, off)?;
    s.wait_for(
        from,
        &[
            line_of("exiting: power off requested (exit code 200)"),
            text("sovereign-init: shutdown requested: power off"),
            text("ACPI S5"),
        ],
        Duration::from_secs(45),
        "power off from the desktop",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_line() {
        let log = "x\r\nsovereign-compositor: ready 1280x800 on simpledrm (GOP), 1280x800@60 on connector 96 crtc 32, font Spleen 8x16, pointer at 640,400\r\n";
        assert_eq!(parse_ready(log), Some((1280, 800)));
        assert_eq!(parse_ready("nothing"), None);
    }
}
