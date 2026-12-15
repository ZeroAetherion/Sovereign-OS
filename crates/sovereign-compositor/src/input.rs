// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Input: evdev events to compositor [`Input`], the US keymap, key repeat
//! (Aetherion sends press and release only) and the pointer.

use sovereign_sdk::evdev::{self, InputEvent};

/// Linux key codes the desktop interprets.
pub mod keys {
    /// Esc.
    pub const ESC: u16 = 1;
    /// Backspace.
    pub const BACKSPACE: u16 = 14;
    /// Tab.
    pub const TAB: u16 = 15;
    /// Enter.
    pub const ENTER: u16 = 28;
    /// U (Ctrl+U clears a line).
    pub const U: u16 = 22;
    /// V (Ctrl+V pastes in the Quick Box).
    pub const V: u16 = 47;
    /// Insert (Shift+Insert pastes in the Quick Box).
    pub const INSERT: u16 = 110;
    /// Keypad Enter.
    pub const KPENTER: u16 = 96;
    /// Left Ctrl.
    pub const LEFTCTRL: u16 = 29;
    /// Left Shift.
    pub const LEFTSHIFT: u16 = 42;
    /// Right Shift.
    pub const RIGHTSHIFT: u16 = 54;
    /// Left Alt.
    pub const LEFTALT: u16 = 56;
    /// Space.
    pub const SPACE: u16 = 57;
    /// Caps Lock.
    pub const CAPSLOCK: u16 = 58;
    /// F4.
    pub const F4: u16 = 62;
    /// Right Ctrl.
    pub const RIGHTCTRL: u16 = 97;
    /// Right Alt (AltGr).
    pub const RIGHTALT: u16 = 100;
    /// Home.
    pub const HOME: u16 = 102;
    /// End.
    pub const END: u16 = 107;
    /// Up arrow.
    pub const UP: u16 = 103;
    /// Left arrow.
    pub const LEFT: u16 = 105;
    /// Down arrow.
    pub const DOWN: u16 = 108;
    /// Right arrow.
    pub const RIGHT: u16 = 106;
    /// Left Super.
    pub const LEFTMETA: u16 = 125;
    /// Right Super.
    pub const RIGHTMETA: u16 = 126;
    /// F23 (the "AI key" sends Super+Shift+F23).
    pub const F23: u16 = 193;
    /// A dedicated assistant key (`KEY_ASSISTANT`).
    pub const ASSISTANT: u16 = 0x247;
}

/// A mouse button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    /// Left.
    Left,
    /// Right.
    Right,
    /// Middle.
    Middle,
}

/// One input event for the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// A key went down or up (Linux key code).
    Key {
        /// Key code.
        code: u16,
        /// Down (true) or up.
        pressed: bool,
    },
    /// The mouse moved by this many counts (one report).
    Motion {
        /// Horizontal counts.
        dx: i32,
        /// Vertical counts (down is positive).
        dy: i32,
    },
    /// A mouse button went down or up.
    Button {
        /// Which.
        button: Button,
        /// Down (true) or up.
        pressed: bool,
    },
    /// Wheel detents (up is positive).
    Wheel(i32),
}

/// Turns one device's evdev events into [`Input`]: relative motion is
/// summed per report (`SYN_REPORT`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Translator {
    dx: i32,
    dy: i32,
}

impl Translator {
    /// The input `ev` completes, if any.
    pub fn feed(&mut self, ev: &InputEvent) -> Option<Input> {
        match (ev.kind, ev.code) {
            (evdev::EV_KEY, code @ (evdev::BTN_LEFT | evdev::BTN_RIGHT | evdev::BTN_MIDDLE)) => {
                let button = match code {
                    evdev::BTN_LEFT => Button::Left,
                    evdev::BTN_RIGHT => Button::Right,
                    _ => Button::Middle,
                };
                Some(Input::Button { button, pressed: ev.value != 0 })
            }
            // Value 2 would be a kernel repeat; the desktop repeats itself.
            (evdev::EV_KEY, code) if ev.value == 0 || ev.value == 1 => {
                Some(Input::Key { code, pressed: ev.value == 1 })
            }
            (evdev::EV_REL, evdev::REL_X) => {
                self.dx = self.dx.saturating_add(ev.value);
                None
            }
            (evdev::EV_REL, evdev::REL_Y) => {
                self.dy = self.dy.saturating_add(ev.value);
                None
            }
            (evdev::EV_REL, evdev::REL_WHEEL) => Some(Input::Wheel(ev.value)),
            (evdev::EV_SYN, evdev::SYN_REPORT) if self.dx != 0 || self.dy != 0 => {
                let (dx, dy) = (self.dx, self.dy);
                *self = Self::default();
                Some(Input::Motion { dx, dy })
            }
            (evdev::EV_SYN, evdev::SYN_DROPPED) => {
                *self = Self::default();
                None
            }
            _ => None,
        }
    }
}

/// Keys whose characters do not depend on Caps Lock, by code from 2:
/// `(code, plain, shifted)`.
const SYMBOLS: &[(u16, char, char)] = &[
    (2, '1', '!'),
    (3, '2', '@'),
    (4, '3', '#'),
    (5, '4', '$'),
    (6, '5', '%'),
    (7, '6', '^'),
    (8, '7', '&'),
    (9, '8', '*'),
    (10, '9', '('),
    (11, '0', ')'),
    (12, '-', '_'),
    (13, '=', '+'),
    (26, '[', '{'),
    (27, ']', '}'),
    (39, ';', ':'),
    (40, '\'', '"'),
    (41, '`', '~'),
    (43, '\\', '|'),
    (51, ',', '<'),
    (52, '.', '>'),
    (53, '/', '?'),
    (57, ' ', ' '),
];
/// Letter rows: first code and the letters.
const LETTERS: &[(u16, &str)] = &[(16, "qwertyuiop"), (30, "asdfghjkl"), (44, "zxcvbnm")];

/// The character key `code` types on a US layout.
pub fn us_char(code: u16, shift: bool, caps: bool) -> Option<char> {
    for &(first, row) in LETTERS {
        if let Some(c) = code.checked_sub(first).and_then(|i| row.chars().nth(usize::from(i))) {
            return Some(if shift != caps { c.to_ascii_uppercase() } else { c });
        }
    }
    SYMBOLS.iter().find(|s| s.0 == code).map(|s| if shift { s.2 } else { s.1 })
}

/// The key code (and whether Shift is needed) that types `c` on a US
/// layout without Caps Lock.
pub fn us_key(c: char) -> Option<(u16, bool)> {
    (1..=58)
        .flat_map(|code| [(code, false), (code, true)])
        .find(|&(code, shift)| us_char(code, shift, false) == Some(c))
}

/// Modifier state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    /// Either Shift.
    pub shift: bool,
    /// Either Ctrl.
    pub ctrl: bool,
    /// Either Alt.
    pub alt: bool,
    /// Either Super.
    pub meta: bool,
    /// Caps Lock on.
    pub caps: bool,
}

/// A key press (or repeat) of a non-modifier key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyPress {
    /// Key code.
    pub code: u16,
    /// Modifiers at the time.
    pub mods: Mods,
    /// The character it types, if any (none while Ctrl, Alt or Super is
    /// held: those are shortcuts).
    pub ch: Option<char>,
}

/// Delay before a held key repeats.
pub const REPEAT_DELAY_MS: u64 = 500;
/// Interval between repeats (30 per second).
pub const REPEAT_INTERVAL_MS: u64 = 33;
/// Most repeats delivered at once after a stall.
const MAX_REPEATS: usize = 4;

/// Whether `code` is a modifier (Shift, Ctrl, Alt, Super) or Caps Lock.
pub fn is_modifier(code: u16) -> bool {
    MODIFIERS.contains(&code) || code == keys::CAPSLOCK
}

const MODIFIERS: [u16; 8] = [
    keys::LEFTSHIFT,
    keys::RIGHTSHIFT,
    keys::LEFTCTRL,
    keys::RIGHTCTRL,
    keys::LEFTALT,
    keys::RIGHTALT,
    keys::LEFTMETA,
    keys::RIGHTMETA,
];

/// Keyboard state: modifiers, Caps Lock and user-space key repeat.
#[derive(Clone, Copy, Debug, Default)]
pub struct Keyboard {
    down: [bool; 8],
    caps: bool,
    /// The repeating key and when it repeats next (ms).
    repeat: Option<(u16, u64)>,
}

impl Keyboard {
    /// Current modifiers.
    pub const fn mods(&self) -> Mods {
        let d = self.down;
        Mods { shift: d[0] || d[1], ctrl: d[2] || d[3], alt: d[4] || d[5], meta: d[6] || d[7], caps: self.caps }
    }

    fn press(&self, code: u16) -> KeyPress {
        let mods = self.mods();
        let ch = if mods.ctrl || mods.alt || mods.meta { None } else { us_char(code, mods.shift, mods.caps) };
        KeyPress { code, mods, ch }
    }

    /// Record key `code` going down or up at `now` (ms); a press of a
    /// non-modifier key is returned and starts repeating.
    pub fn key(&mut self, code: u16, pressed: bool, now: u64) -> Option<KeyPress> {
        if let Some(i) = MODIFIERS.iter().position(|&m| m == code) {
            self.down[i] = pressed;
            return None;
        }
        if code == keys::CAPSLOCK {
            self.caps ^= pressed;
            return None;
        }
        if !pressed {
            if self.repeat.is_some_and(|r| r.0 == code) {
                self.repeat = None;
            }
            return None;
        }
        let p = self.press(code);
        let repeats = p.ch.is_some() || matches!(code, keys::BACKSPACE | 103 | keys::LEFT | keys::RIGHT | 108 | 111);
        self.repeat = repeats.then_some((code, now + REPEAT_DELAY_MS));
        Some(p)
    }

    /// Repeats due at `now`.
    pub fn due(&mut self, now: u64) -> Vec<KeyPress> {
        let Some((code, mut next)) = self.repeat else { return Vec::new() };
        let mut out = Vec::new();
        while next <= now && out.len() < MAX_REPEATS {
            out.push(self.press(code));
            next += REPEAT_INTERVAL_MS;
        }
        // After a stall, continue from now rather than catching up.
        self.repeat = Some((code, if next <= now { now + REPEAT_INTERVAL_MS } else { next }));
        out
    }

    /// When the next repeat is due (ms), if a key is held.
    pub fn deadline(&self) -> Option<u64> {
        self.repeat.map(|r| r.1)
    }
}

/// The pointer: screen position from relative mouse counts, scaled with
/// the screen (1:1 up to 1080 lines, then proportionally) without
/// acceleration, so the same counts always land on the same pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pointer {
    /// Horizontal position.
    pub x: i32,
    /// Vertical position.
    pub y: i32,
    width: i32,
    height: i32,
    num: i64,
    rem: (i64, i64),
}

/// Lines at which one count moves one pixel.
const SPEED_BASE: i64 = 1080;

impl Pointer {
    /// The pointer in the middle of a `width` x `height` screen.
    pub fn new(width: u32, height: u32) -> Self {
        let (w, h) = (width as i32, height as i32);
        Self { x: w / 2, y: h / 2, width: w, height: h, num: i64::from(h).max(SPEED_BASE), rem: (0, 0) }
    }

    /// Move by `dx`, `dy` counts (clamped to the screen).
    pub fn move_by(&mut self, dx: i32, dy: i32) {
        let step = |v: i32, rem: &mut i64| {
            let t = i64::from(v) * self.num + *rem;
            *rem = t.rem_euclid(SPEED_BASE);
            t.div_euclid(SPEED_BASE)
        };
        let (mut rx, mut ry) = self.rem;
        let mx = step(dx, &mut rx);
        let my = step(dy, &mut ry);
        self.rem = (rx, ry);
        self.x = (i64::from(self.x) + mx).clamp(0, i64::from(self.width - 1)) as i32;
        self.y = (i64::from(self.y) + my).clamp(0, i64::from(self.height - 1)) as i32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: u16, code: u16, value: i32) -> InputEvent {
        InputEvent { kind, code, value, ..InputEvent::default() }
    }

    #[test]
    fn translator_sums_reports() {
        let mut t = Translator::default();
        assert_eq!(t.feed(&ev(evdev::EV_REL, evdev::REL_X, 3)), None);
        assert_eq!(t.feed(&ev(evdev::EV_REL, evdev::REL_X, 4)), None);
        assert_eq!(t.feed(&ev(evdev::EV_REL, evdev::REL_Y, -2)), None);
        assert_eq!(t.feed(&ev(evdev::EV_SYN, evdev::SYN_REPORT, 0)), Some(Input::Motion { dx: 7, dy: -2 }));
        assert_eq!(t.feed(&ev(evdev::EV_SYN, evdev::SYN_REPORT, 0)), None);
        assert_eq!(
            t.feed(&ev(evdev::EV_KEY, evdev::BTN_LEFT, 1)),
            Some(Input::Button { button: Button::Left, pressed: true })
        );
        assert_eq!(t.feed(&ev(evdev::EV_KEY, 30, 1)), Some(Input::Key { code: 30, pressed: true }));
        assert_eq!(t.feed(&ev(evdev::EV_KEY, 30, 2)), None, "kernel repeat ignored");
        assert_eq!(t.feed(&ev(evdev::EV_REL, evdev::REL_WHEEL, -1)), Some(Input::Wheel(-1)));
    }

    #[test]
    fn us_layout_round_trips() {
        assert_eq!(us_char(30, false, false), Some('a'));
        assert_eq!(us_char(30, true, false), Some('A'));
        assert_eq!(us_char(30, true, true), Some('a'));
        assert_eq!(us_char(2, true, true), Some('!'));
        assert_eq!(us_char(57, false, false), Some(' '));
        assert_eq!(us_char(keys::ENTER, false, false), None);
        for c in ' '..='~' {
            let (code, shift) = us_key(c).unwrap_or_else(|| panic!("{c:?}"));
            assert_eq!(us_char(code, shift, false), Some(c));
        }
    }

    #[test]
    fn modifiers_and_repeat() {
        let mut k = Keyboard::default();
        assert_eq!(k.key(keys::LEFTSHIFT, true, 0), None);
        let p = k.key(30, true, 0).expect("press");
        assert_eq!(p.ch, Some('A'));
        assert!(k.due(REPEAT_DELAY_MS - 1).is_empty());
        assert_eq!(k.due(REPEAT_DELAY_MS).len(), 1);
        assert_eq!(k.deadline(), Some(REPEAT_DELAY_MS + REPEAT_INTERVAL_MS));
        assert_eq!(k.due(REPEAT_DELAY_MS + 10 * REPEAT_INTERVAL_MS).len(), MAX_REPEATS, "capped after a stall");
        assert_eq!(k.key(30, false, 0), None);
        assert_eq!(k.deadline(), None);
        k.key(keys::LEFTSHIFT, false, 0);
        k.key(keys::LEFTCTRL, true, 0);
        let p = k.key(30, true, 0).expect("press");
        assert_eq!(p.ch, None, "Ctrl+A is a shortcut");
        assert!(p.mods.ctrl);
        assert_eq!(k.key(keys::CAPSLOCK, true, 0), None);
        assert!(k.mods().caps);
        k.key(keys::CAPSLOCK, false, 0);
        assert!(k.mods().caps, "release keeps it");
    }

    #[test]
    fn pointer_is_linear_and_clamped() {
        let mut p = Pointer::new(1280, 800);
        assert_eq!((p.x, p.y), (640, 400));
        p.move_by(40, -24);
        assert_eq!((p.x, p.y), (680, 376), "1:1 below 1080 lines");
        p.move_by(-10_000, 10_000);
        assert_eq!((p.x, p.y), (0, 799));
        let mut a = Pointer::new(2560, 1440);
        let mut b = a;
        a.move_by(30, 30);
        for _ in 0..3 {
            b.move_by(10, 10);
        }
        assert_eq!((a.x, a.y), (1280 + 40, 720 + 40), "4/3 at 1440 lines");
        assert_eq!(a, b, "split reports land on the same pixel");
    }
}
