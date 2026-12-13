//! The Sovereign AI Quick Box: a frosted-glass request bar the compositor
//! draws directly above the bottom bar.
//!
//! It belongs to the compositor like the bar and the Apps menu: no client
//! can draw over it, read what is typed into it or open it. It opens with a
//! global hotkey ([`Hotkey`]: Ctrl+Space, the "AI key" that keyboards send
//! as Super+Shift+F23, or a dedicated `KEY_ASSISTANT`), takes the keyboard
//! while it is open (windows are told they lost the focus) and closes with
//! Esc, the hotkey again or a click outside it. Enter submits the line as a
//! request for the Sovereign AI service; typed text is never logged.
//!
//! [`QuickBox`] is the text-editing state; [`Layout`] places the box from
//! the screen's [`Metrics`]; [`paint`] draws it. The glass is
//! `Canvas::frost` over what the desktop already drew below it, so the
//! desktop redraws the box whenever anything within [`Layout::source`]
//! changes (see `Desktop::take_damage`).

use sovereign_gfx::{Canvas, Rect};

use crate::input::{KeyPress, keys};
use crate::theme::{self, Metrics};

/// Longest request, in characters.
pub const MAX_CHARS: usize = 1000;
/// The status line before anything was asked.
pub const IDLE_STATUS: &str = "Ask about this machine. Nothing changes without your approval.";
/// The status line when no Sovereign AI service is connected.
pub const OFFLINE_STATUS: &str = "Sovereign AI is not running.";
/// Grey text in an empty field.
pub const PLACEHOLDER: &str = "Ask Sovereign AI...";
/// The heading.
pub const HEADING: &str = "Sovereign AI";
/// The key hints, right-aligned on the heading row.
pub const HINT: &str = "Enter ask  Esc close";

/// What opened (or closed) the box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hotkey {
    /// Ctrl+Space.
    CtrlSpace,
    /// The "AI key" (Copilot key): Super+Shift+F23.
    AiKey,
    /// A dedicated assistant key (`KEY_ASSISTANT`).
    Assistant,
}

impl Hotkey {
    /// The hotkey `p` is, if it is one.
    pub fn of(p: &KeyPress) -> Option<Self> {
        let m = p.mods;
        match p.code {
            keys::SPACE if m.ctrl && !m.alt && !m.meta => Some(Self::CtrlSpace),
            keys::F23 if m.meta && m.shift && !m.ctrl && !m.alt => Some(Self::AiKey),
            keys::ASSISTANT => Some(Self::Assistant),
            _ => None,
        }
    }

    /// For log lines.
    pub const fn name(self) -> &'static str {
        match self {
            Self::CtrlSpace => "Ctrl+Space",
            Self::AiKey => "AI key",
            Self::Assistant => "Assistant key",
        }
    }
}

/// What a key did to the box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing visible.
    None,
    /// The text changed.
    Edited,
    /// Close the box (Esc).
    Close,
    /// Enter on a non-empty line: the request.
    Submit(String),
}

/// The box's text state.
#[derive(Clone, Debug)]
pub struct QuickBox {
    text: String,
    status: String,
}

impl Default for QuickBox {
    fn default() -> Self {
        Self::new()
    }
}

impl QuickBox {
    /// An empty box.
    pub fn new() -> Self {
        Self { text: String::new(), status: IDLE_STATUS.into() }
    }

    /// The line typed so far.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The status line.
    pub fn status(&self) -> &str {
        &self.status
    }

    /// Set the status line.
    pub fn set_status(&mut self, s: &str) {
        self.status = s.into();
    }

    /// Apply a key press (`repeat`: the key is held). Esc and Enter act
    /// only on a press; Backspace and characters repeat.
    pub fn key(&mut self, p: &KeyPress, repeat: bool) -> Action {
        match p.code {
            keys::ESC if !repeat => Action::Close,
            keys::ENTER | keys::KPENTER if !repeat => {
                let line = self.text.trim().to_string();
                if line.is_empty() {
                    return Action::None;
                }
                self.text.clear();
                Action::Submit(line)
            }
            keys::BACKSPACE => {
                if self.text.pop().is_some() {
                    Action::Edited
                } else {
                    Action::None
                }
            }
            keys::U if p.mods.ctrl && !p.mods.alt => {
                if self.text.is_empty() {
                    return Action::None;
                }
                self.text.clear();
                Action::Edited
            }
            _ => match p.ch {
                Some(c) if !c.is_control() && self.text.chars().count() < MAX_CHARS => {
                    self.text.push(c);
                    Action::Edited
                }
                _ => Action::None,
            },
        }
    }
}

/// Where the box and its parts are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The glass.
    pub frame: Rect,
    /// Heading row.
    pub header: Rect,
    /// The text field.
    pub field: Rect,
    /// Status row.
    pub status: Rect,
    /// What the glass blurs: the frame and twice the blur radius around
    /// it, within the work area.
    pub source: Rect,
    /// Blur radius.
    pub blur: i32,
    /// Corner radius.
    pub radius: i32,
}

impl Layout {
    /// The box on a `width`-wide screen whose bar starts at row `bar_y`:
    /// centred, at most 96 cells wide, one pad above the bar.
    pub fn new(m: &Metrics, width: i32, bar_y: i32) -> Self {
        let p = m.pad;
        let w = (96 * m.fw).min(width - 4 * p).max(20 * m.fw).min(width);
        let h = 2 * m.fh + m.title_h + 3 * p;
        let x = (width - w) / 2;
        let top = (bar_y - p - h).max(0);
        let inner = |y: i32, rh: i32| Rect::new(x + p, y, w - 2 * p, rh);
        let header = inner(top + p, m.fh);
        let field = inner(header.bottom() + p / 2, m.title_h);
        let status = inner(field.bottom() + p / 2, m.fh);
        let frame = Rect::new(x, top, w, h);
        let blur = m.fw.max(4);
        let source = frame.inset(-2 * blur).intersect(&Rect::new(0, 0, width, bar_y));
        Self { frame, header, field, status, source, blur, radius: 2 * m.radius }
    }
}

/// The last characters of `text` that fit in `cells`.
fn tail(text: &str, cells: usize) -> &str {
    let n = text.chars().count();
    if n <= cells {
        return text;
    }
    let skip = n - cells;
    let at = text.char_indices().nth(skip).map_or(text.len(), |(i, _)| i);
    &text[at..]
}

/// Draw the box (everything below it is already drawn in `l.source`).
pub fn paint(c: &mut Canvas<'_>, m: &Metrics, l: &Layout, q: &QuickBox) {
    c.frost(l.frame, l.radius, l.source, l.blur, &[theme::GLASS_FROST, theme::GLASS_TINT], theme::GLASS_EDGE);
    let font = m.font;
    c.text(font, l.header.x, l.header.y, HEADING, theme::ACCENT);
    let hw = font.text_width(HINT);
    c.clipped(l.header).text(font, l.header.right() - hw, l.header.y, HINT, theme::TEXT_DIM);

    let f = l.field;
    c.fill_rounded(f, m.radius, theme::GLASS_FIELD);
    let ty = f.y + (f.h - m.fh) / 2;
    let mut fc = c.clipped(f.inset(1));
    let x = fc.text(font, f.x + m.pad, ty, "> ", theme::ACCENT);
    let cells = ((f.right() - m.pad - x) / m.fw - 1).max(0) as usize;
    let caret_x = if q.text().is_empty() {
        fc.text(font, x, ty, PLACEHOLDER, theme::TEXT_DIM);
        x
    } else {
        fc.text(font, x, ty, tail(q.text(), cells), theme::TEXT)
    };
    fc.fill(Rect::new(caret_x, ty + 1, (m.fw / 4).max(2), m.fh - 2), theme::ACCENT);

    c.clipped(l.status).text(font, l.status.x, l.status.y, q.status(), theme::TEXT_DIM);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Mods;

    fn press(code: u16, ch: Option<char>) -> KeyPress {
        KeyPress { code, mods: Mods::default(), ch }
    }

    #[test]
    fn hotkeys() {
        let ctrl = Mods { ctrl: true, ..Mods::default() };
        let space = KeyPress { code: keys::SPACE, mods: ctrl, ch: None };
        assert_eq!(Hotkey::of(&space), Some(Hotkey::CtrlSpace));
        assert_eq!(Hotkey::of(&press(keys::SPACE, Some(' '))), None, "Space alone types");
        let alt = KeyPress { mods: Mods { alt: true, ..ctrl }, ..space };
        assert_eq!(Hotkey::of(&alt), None, "Ctrl+Alt+Space is not it");
        let copilot = KeyPress { code: keys::F23, mods: Mods { meta: true, shift: true, ..Mods::default() }, ch: None };
        assert_eq!(Hotkey::of(&copilot), Some(Hotkey::AiKey));
        assert_eq!(Hotkey::of(&press(keys::F23, None)), None, "F23 alone is not the AI key");
        assert_eq!(Hotkey::of(&press(keys::ASSISTANT, None)), Some(Hotkey::Assistant));
    }

    #[test]
    fn editing() {
        let mut q = QuickBox::new();
        assert_eq!(q.status(), IDLE_STATUS);
        assert_eq!(q.key(&press(keys::ENTER, None), false), Action::None, "nothing to submit");
        for c in "cpu?".chars() {
            assert_eq!(q.key(&press(0, Some(c)), false), Action::Edited);
        }
        assert_eq!(q.key(&press(keys::BACKSPACE, None), true), Action::Edited);
        assert_eq!(q.text(), "cpu");
        assert_eq!(q.key(&press(keys::ENTER, None), true), Action::None, "Enter does not repeat");
        assert_eq!(q.key(&press(keys::ENTER, None), false), Action::Submit("cpu".into()));
        assert_eq!(q.text(), "");
        q.key(&press(0, Some('x')), false);
        let ctrl_u = KeyPress { code: keys::U, mods: Mods { ctrl: true, ..Mods::default() }, ch: None };
        assert_eq!(q.key(&ctrl_u, false), Action::Edited);
        assert_eq!(q.text(), "");
        assert_eq!(q.key(&press(keys::ESC, None), false), Action::Close);
        for _ in 0..MAX_CHARS + 5 {
            q.key(&press(0, Some('é')), true);
        }
        assert_eq!(q.text().chars().count(), MAX_CHARS);
        assert_eq!(tail("abcdef", 3), "def");
        assert_eq!(tail("éé", 9), "éé");
        assert_eq!(tail("aéb", 2), "éb");
    }

    #[test]
    fn layout_fits_above_the_bar() {
        for (w, h) in [(640, 480), (1280, 800), (1920, 1080), (2560, 1440), (3840, 2160)] {
            let m = Metrics::for_screen(w, h);
            let bar_y = h as i32 - m.bar_h;
            let l = Layout::new(&m, w as i32, bar_y);
            assert!(l.frame.x >= 0 && l.frame.right() <= w as i32, "{w}x{h} {:?}", l.frame);
            assert_eq!(l.frame.bottom(), bar_y - m.pad, "{w}x{h}: one pad above the bar");
            for r in [l.header, l.field, l.status] {
                assert_eq!(r.intersect(&l.frame), r, "{w}x{h}: {r:?} inside");
            }
            assert!(l.source.bottom() <= bar_y && l.source.intersect(&l.frame) == l.frame);
        }
    }
}
