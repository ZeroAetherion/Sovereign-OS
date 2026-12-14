//! The Sovereign AI Quick Box: a frosted-glass request bar the compositor
//! draws directly above the bottom bar, with the conversation above it.
//!
//! It belongs to the compositor like the bar and the Apps menu: no client
//! can draw over it, read what is typed into it or open it. It opens with a
//! global hotkey ([`Hotkey`]: Ctrl+Space, the "AI key" that keyboards send
//! as Super+Shift+F23, or a dedicated `KEY_ASSISTANT`), takes the keyboard
//! while it is open (windows are told they lost the focus) and closes with
//! Esc, the hotkey again or a click outside it. Typed text is never logged.
//!
//! Enter sends the line to `/bin/sovereign-ai` ([`Assistant::submit`]); a
//! line starting with `/` is a command (`/key`, `/use`, `/local`, `/new`,
//! `/rollback`, `/help`; a key typed after `/key` shows as `*`). The answer
//! streams into the conversation, with a line per tool the assistant ran.
//! An action that changes the machine (Tier 2 or 3) shows its summary and
//! diff here, drawn by the compositor alone, and waits: Enter approves, Esc
//! denies ([`Assistant::decide`]).
//!
//! [`QuickBox`] is the text field; [`Assistant`] the conversation, kept
//! while the box is closed; [`Layout`] places the box from the screen's
//! [`Metrics`] (it grows upwards with the conversation, at most
//! [`MAX_ROWS`] lines); [`paint`] draws it. The glass is `Canvas::frost`
//! over what the desktop already drew below it, so the desktop redraws the
//! box whenever anything within [`Layout::source`] changes (see
//! `Desktop::take_damage`).

use sovereign_ai::ipc::{Event, Request};
use sovereign_ai::provider::ProviderId;
use sovereign_gfx::{Canvas, Color, Rect};

use crate::input::{KeyPress, keys};
use crate::theme::{self, Metrics};

/// Longest request, in characters.
pub const MAX_CHARS: usize = 1000;
/// Most conversation lines shown (the newest).
pub const MAX_ROWS: usize = 14;
/// Most diff lines shown in an approval.
pub const MAX_DIFF_LINES: usize = 8;
/// The status line before anything was asked.
pub const IDLE_STATUS: &str = "Ask about this machine. Nothing changes without your approval.";
/// The status line when no Sovereign AI service is connected.
pub const OFFLINE_STATUS: &str = "Sovereign AI is not running.";
/// The status line while the assistant works.
pub const BUSY_STATUS: &str = "Sovereign AI is working...";
/// The status line while an action waits.
pub const APPROVAL_STATUS: &str = "Enter approves this action, Esc denies it.";
/// The commands, for `/help` and unknown commands.
pub const HELP: &str = "/find WORDS  /key PROVIDER KEY  /use PROVIDER  /local URL MODEL  /new  /rollback SNAPSHOT";
/// Grey text in an empty field.
pub const PLACEHOLDER: &str = "Ask Sovereign AI...";
/// The heading.
pub const HEADING: &str = "Sovereign AI";
/// The key hints, right-aligned on the heading row.
pub const HINT: &str = "Enter ask  Esc close";
/// The key hints while an action waits.
pub const APPROVE_HINT: &str = "Enter approve  Esc deny";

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

/// What a key did to the text field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing visible.
    None,
    /// The text changed.
    Edited,
    /// Close the box (Esc).
    Close,
    /// Enter on a non-empty line.
    Submit(String),
}

/// The text field.
#[derive(Clone, Debug, Default)]
pub struct QuickBox {
    text: String,
}

impl QuickBox {
    /// An empty field.
    pub fn new() -> Self {
        Self::default()
    }

    /// The line typed so far.
    pub fn text(&self) -> &str {
        &self.text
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

/// `text` as the field shows it: a key after `/key PROVIDER ` as `*`.
pub fn shown(text: &str) -> String {
    let Some(rest) = text.strip_prefix("/key ") else { return text.to_string() };
    match rest.split_once(' ') {
        Some((provider, key)) => format!("/key {provider} {}", "*".repeat(key.chars().count())),
        None => text.to_string(),
    }
}

/// One item of the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    /// What the person asked.
    Question(String),
    /// The assistant's text.
    Answer(String),
    /// A tool it ran (summary and tier).
    Tool(String),
    /// A failure.
    Error(String),
}

/// An action waiting for Approve / Deny.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    /// The assistant's id for it.
    pub id: u32,
    /// 2 or 3.
    pub tier: u8,
    /// One line.
    pub summary: String,
    /// The unified diff.
    pub diff: String,
}

/// The conversation with `/bin/sovereign-ai`, as the box shows it.
#[derive(Clone, Debug, Default)]
pub struct Assistant {
    online: bool,
    /// `provider · model`.
    provider: String,
    usable: bool,
    provider_name: String,
    items: Vec<Item>,
    /// The last item is an answer still streaming.
    answering: bool,
    approval: Option<Approval>,
    busy: bool,
    status: Option<String>,
    requests: Vec<Request>,
    log: Vec<String>,
}

/// A tool's line: `summary (tier N)`, or for a decided action
/// `create /x (3 bytes) (approved · tier 2)` (the engine's summary ends in
/// `(approved)` or `(denied)`).
fn tool_line(summary: &str, tier: u8) -> String {
    for outcome in ["approved", "denied"] {
        if let Some(what) = summary.strip_suffix(&format!(" ({outcome})")) {
            return format!("{what} ({outcome} \u{b7} tier {tier})");
        }
    }
    format!("{summary} (tier {tier})")
}

/// One drawn line of the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// Text.
    pub text: String,
    /// Colour.
    pub color: Color,
}

/// `text` cut into lines of at most `cells` characters, at spaces where
/// possible; the first line starts with `first`, the others with `next`.
fn wrap(text: &str, cells: usize, first: &str, next: &str, color: Color, out: &mut Vec<Line>) {
    let cells = cells.max(8);
    for (i, para) in text.split('\n').enumerate() {
        let mut lead = if i == 0 { first } else { next };
        let mut rest: Vec<char> = para.chars().collect();
        loop {
            let room = cells.saturating_sub(lead.chars().count()).max(1);
            if rest.len() <= room {
                out.push(Line { text: format!("{lead}{}", rest.iter().collect::<String>()), color });
                break;
            }
            let cut = rest[..=room].iter().rposition(|c| *c == ' ').filter(|&p| p > 0).unwrap_or(room);
            let head: String = rest[..cut].iter().collect();
            out.push(Line { text: format!("{lead}{}", head.trim_end()), color });
            rest.drain(..cut);
            while rest.first() == Some(&' ') {
                rest.remove(0);
            }
            lead = next;
        }
    }
}

fn diff_color(l: &str) -> Color {
    if l.starts_with("+++") || l.starts_with("---") || l.starts_with("@@") {
        theme::TEXT_DIM
    } else if l.starts_with('+') {
        theme::DIFF_ADD
    } else if l.starts_with('-') {
        theme::DIFF_DEL
    } else {
        theme::TEXT
    }
}

impl Assistant {
    /// Nothing connected yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the service is connected.
    pub fn online(&self) -> bool {
        self.online
    }

    /// The connection to the service went away (or came back).
    pub fn set_online(&mut self, online: bool) {
        if self.online && !online {
            self.busy = false;
            self.answering = false;
            self.approval = None;
            self.items.push(Item::Error("Sovereign AI stopped; it is restarted.".into()));
        }
        self.online = online;
    }

    /// The conversation.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The action waiting, if any.
    pub fn approval(&self) -> Option<&Approval> {
        self.approval.as_ref()
    }

    /// Whether a request is being answered.
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// Requests for the service since the last call.
    pub fn take_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.requests)
    }

    /// Log lines since the last call (no typed text, no answer text).
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }

    /// The status line.
    pub fn status(&self) -> String {
        if !self.online {
            return OFFLINE_STATUS.into();
        }
        if self.approval.is_some() {
            return APPROVAL_STATUS.into();
        }
        if self.busy {
            return BUSY_STATUS.into();
        }
        if let Some(s) = &self.status {
            return s.clone();
        }
        if !self.usable {
            let p = &self.provider_name;
            return format!("No API key for {p}: type /key {p} YOUR-KEY (kept in RAM for this boot).");
        }
        if self.items.is_empty() { IDLE_STATUS.into() } else { format!("{}   /new starts over", self.provider) }
    }

    /// The hint on the heading row.
    pub fn hint(&self) -> &'static str {
        if self.approval.is_some() { APPROVE_HINT } else { HINT }
    }

    /// An event from the service.
    pub fn event(&mut self, e: Event) {
        match e {
            Event::Ready { provider, model, usable } => {
                self.online = true;
                self.provider_name = provider.name().into();
                self.provider = format!("{} {model}", provider.name());
                self.usable = usable & (1 << provider.code()) != 0;
                self.busy = false;
                self.log.push(format!("sovereign-ai ready ({}, {model})", provider.name()));
            }
            Event::Text(t) => {
                if !self.answering {
                    self.items.push(Item::Answer(String::new()));
                    self.answering = true;
                }
                if let Some(Item::Answer(a)) = self.items.last_mut() {
                    a.push_str(&t);
                }
            }
            Event::Tool { tier, summary } => {
                self.answering = false;
                self.items.push(Item::Tool(tool_line(&summary, tier.number())));
                self.log.push(format!("quick box: tool ran ({tier})"));
            }
            Event::Approval { id, tier, tool: _, summary, diff } => {
                self.answering = false;
                self.busy = false;
                self.log.push(format!("quick box: approval #{id} ({tier}) waits"));
                self.approval = Some(Approval { id, tier: tier.number(), summary, diff });
            }
            Event::Answer(t) => {
                if self.answering {
                    if let Some(Item::Answer(a)) = self.items.last_mut() {
                        *a = t;
                    }
                } else if !t.is_empty() {
                    self.items.push(Item::Answer(t));
                }
                self.answering = false;
                self.busy = false;
                let n = match self.items.last() {
                    Some(Item::Answer(a)) => a.chars().count(),
                    _ => 0,
                };
                self.log.push(format!("quick box: answer of {n} characters"));
            }
            Event::Failed(t) => {
                self.answering = false;
                self.busy = false;
                self.items.push(Item::Error(t));
                self.log.push("quick box: the request failed".into());
            }
            Event::Status(t) => {
                self.busy = false;
                self.status = Some(t);
            }
        }
        if self.items.len() > 64 {
            self.items.drain(..self.items.len() - 64);
        }
    }

    /// Enter on `line`: a question or a command.
    pub fn submit(&mut self, line: &str) {
        if !self.online {
            self.log.push(format!(
                "quick box: request of {} characters; Sovereign AI is not running",
                line.chars().count()
            ));
            return;
        }
        if self.busy || self.approval.is_some() {
            return;
        }
        self.status = None;
        let Some(cmd) = line.strip_prefix('/') else {
            self.items.push(Item::Question(line.to_string()));
            self.busy = true;
            self.requests.push(Request::Ask(line.to_string()));
            self.log.push(format!("quick box: request of {} characters", line.chars().count()));
            return;
        };
        let words: Vec<&str> = cmd.split_whitespace().collect();
        let name = words.first().copied().unwrap_or("");
        if name == "find" && words.len() >= 2 {
            // Searches the file index; no model or key involved.
            let query = words[1..].join(" ");
            self.items.push(Item::Question(line.to_string()));
            self.busy = true;
            self.requests.push(Request::Find(query));
            self.log.push(format!("quick box: /find of {} words", words.len() - 1));
            return;
        }
        let provider = |w: Option<&&str>| w.and_then(|p| ProviderId::from_name(p));
        let req = match (name, words.len()) {
            ("key", 3) => provider(words.get(1)).map(|p| Request::SetKey { provider: p, key: words[2].to_string() }),
            ("use", 2) => provider(words.get(1)).map(Request::UseProvider),
            ("local", 3) => Some(Request::SetLocal { url: words[1].to_string(), model: words[2].to_string() }),
            ("new", 1) => {
                self.items.clear();
                Some(Request::Reset)
            }
            ("rollback", 2) => Some(Request::Rollback(words[1].to_string())),
            _ => None,
        };
        match req {
            Some(r) => {
                self.busy = true;
                self.requests.push(r);
                self.log.push(format!("quick box: command /{name}"));
            }
            None => self.status = Some(HELP.into()),
        }
    }

    /// Approve or deny the waiting action.
    pub fn decide(&mut self, approve: bool) {
        if let Some(a) = self.approval.take() {
            self.busy = true;
            self.requests.push(Request::Decide { id: a.id, approve });
            self.log.push(format!("quick box: approval #{} {}", a.id, if approve { "approved" } else { "denied" }));
        }
    }

    /// The conversation as lines `cells` characters wide (the newest
    /// [`MAX_ROWS`]; an approval is always shown whole).
    pub fn lines(&self, cells: usize) -> Vec<Line> {
        let mut out = Vec::new();
        for item in &self.items {
            match item {
                Item::Question(t) => wrap(t, cells, "> ", "  ", theme::ACCENT, &mut out),
                Item::Answer(t) if t.is_empty() => {}
                Item::Answer(t) => wrap(t, cells, "", "", theme::TEXT, &mut out),
                Item::Tool(t) => wrap(t, cells, "* ", "  ", theme::TEXT_DIM, &mut out),
                Item::Error(t) => wrap(t, cells, "! ", "  ", theme::ERROR, &mut out),
            }
        }
        if let Some(a) = &self.approval {
            let head = format!("Tier {} action: {}", a.tier, a.summary);
            wrap(&head, cells, "? ", "  ", theme::WARN, &mut out);
            let diff: Vec<&str> = a.diff.lines().collect();
            for l in diff.iter().take(MAX_DIFF_LINES) {
                let l: String = l.chars().take(cells.max(8)).collect();
                out.push(Line { color: diff_color(&l), text: l });
            }
            if diff.len() > MAX_DIFF_LINES {
                let more = diff.len() - MAX_DIFF_LINES;
                out.push(Line { text: format!("  ... {more} more diff lines"), color: theme::TEXT_DIM });
            }
        }
        if out.len() > MAX_ROWS {
            out.drain(..out.len() - MAX_ROWS);
        }
        out
    }
}

/// Where the box and its parts are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The glass.
    pub frame: Rect,
    /// Heading row.
    pub header: Rect,
    /// The conversation (empty when there is none).
    pub body: Rect,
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
    /// The box on a `width`-wide screen whose bar starts at row `bar_y`,
    /// with `rows` conversation lines (fewer if they do not fit): centred,
    /// at most 96 cells wide, one pad above the bar.
    pub fn new(m: &Metrics, width: i32, bar_y: i32, rows: usize) -> Self {
        let p = m.pad;
        let w = (96 * m.fw).min(width - 4 * p).max(20 * m.fw).min(width);
        let base = 2 * m.fh + m.title_h + 3 * p;
        let fit = ((bar_y - 2 * p - base - p / 2) / m.fh.max(1)).max(0) as usize;
        let rows = rows.min(fit) as i32;
        let body_h = if rows > 0 { rows * m.fh + p / 2 } else { 0 };
        let h = base + body_h;
        let x = (width - w) / 2;
        let top = (bar_y - p - h).max(0);
        let inner = |y: i32, rh: i32| Rect::new(x + p, y, w - 2 * p, rh);
        let header = inner(top + p, m.fh);
        let body = inner(header.bottom() + p / 2, (rows * m.fh).max(0));
        let field = inner(header.bottom() + body_h + p / 2, m.title_h);
        let status = inner(field.bottom() + p / 2, m.fh);
        let frame = Rect::new(x, top, w, h);
        let blur = m.fw.max(4);
        let source = frame.inset(-2 * blur).intersect(&Rect::new(0, 0, width, bar_y));
        Self { frame, header, body, field, status, source, blur, radius: 2 * m.radius }
    }

    /// Characters per conversation line.
    pub fn cells(&self, m: &Metrics) -> usize {
        (self.field.w / m.fw.max(1)).max(1) as usize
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
pub fn paint(c: &mut Canvas<'_>, m: &Metrics, l: &Layout, q: &QuickBox, a: &Assistant) {
    c.frost(l.frame, l.radius, l.source, l.blur, &[theme::GLASS_FROST, theme::GLASS_TINT], theme::GLASS_EDGE);
    let font = m.font;
    c.text(font, l.header.x, l.header.y, HEADING, theme::ACCENT);
    let hint = a.hint();
    let hw = font.text_width(hint);
    let hint_color = if a.approval().is_some() { theme::WARN } else { theme::TEXT_DIM };
    c.clipped(l.header).text(font, l.header.right() - hw, l.header.y, hint, hint_color);

    if !l.body.is_empty() {
        let lines = a.lines(l.cells(m));
        let rows = (l.body.h / m.fh.max(1)) as usize;
        let mut bc = c.clipped(l.body);
        for (i, line) in lines.iter().skip(lines.len().saturating_sub(rows)).enumerate() {
            bc.text(font, l.body.x, l.body.y + i as i32 * m.fh, &line.text, line.color);
        }
    }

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
        let s = shown(q.text());
        fc.text(font, x, ty, tail(&s, cells), theme::TEXT)
    };
    fc.fill(Rect::new(caret_x, ty + 1, (m.fw / 4).max(2), m.fh - 2), theme::ACCENT);

    c.clipped(l.status).text(font, l.status.x, l.status.y, &a.status(), theme::TEXT_DIM);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Mods;
    use sovereign_ai::tools::Tier;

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
        assert_eq!(shown("/key claude sk-ant-123"), "/key claude **********");
        assert_eq!(shown("/key claude"), "/key claude");
        assert_eq!(shown("what?"), "what?");
    }

    #[test]
    fn wrapping() {
        let mut out = Vec::new();
        wrap("one two three four", 10, "> ", "  ", theme::TEXT, &mut out);
        let t: Vec<&str> = out.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(t, ["> one two", "  three", "  four"]);
        out.clear();
        wrap("abcdefghijklmnop\nx", 8, "", "", theme::TEXT, &mut out);
        let t: Vec<&str> = out.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(t, ["abcdefgh", "ijklmnop", "x"]);
    }

    #[test]
    fn a_conversation_with_an_approval() {
        let mut a = Assistant::new();
        assert_eq!(a.status(), OFFLINE_STATUS);
        a.submit("hello");
        assert!(a.take_requests().is_empty(), "nothing goes out while offline");
        a.event(Event::Ready { provider: ProviderId::Claude, model: "claude-opus-5-5".into(), usable: 0 });
        assert!(a.status().starts_with("No API key for claude: type /key claude"));
        a.submit("/local http://10.0.2.102:8080/v1 smoke-model");
        assert_eq!(
            a.take_requests(),
            [Request::SetLocal { url: "http://10.0.2.102:8080/v1".into(), model: "smoke-model".into() }]
        );
        assert!(a.items().is_empty(), "commands are not in the conversation");
        a.event(Event::Ready { provider: ProviderId::Local, model: "smoke-model".into(), usable: 1 << 4 });
        assert_eq!(a.status(), IDLE_STATUS);
        a.submit("Save a note");
        assert_eq!(a.take_requests(), [Request::Ask("Save a note".into())]);
        assert_eq!(a.status(), BUSY_STATUS);
        a.submit("again");
        assert!(a.take_requests().is_empty(), "one request at a time");
        a.event(Event::Tool { tier: Tier::Inspect, summary: "system_info".into() });
        a.event(Event::Text("I will ".into()));
        a.event(Event::Text("save it.".into()));
        a.event(Event::Approval {
            id: 1,
            tier: Tier::Confirm,
            tool: "write_file".into(),
            summary: "create /tmp/n.txt (3 bytes)".into(),
            diff: "--- /dev/null\n+++ b/tmp/n.txt\n@@ -0,0 +1 @@\n+hi\n".into(),
        });
        assert_eq!(a.status(), APPROVAL_STATUS);
        assert_eq!(a.hint(), APPROVE_HINT);
        let lines = a.lines(60);
        let t: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            t,
            [
                "> Save a note",
                "* system_info (tier 1)",
                "I will save it.",
                "? Tier 2 action: create /tmp/n.txt (3 bytes)",
                "--- /dev/null",
                "+++ b/tmp/n.txt",
                "@@ -0,0 +1 @@",
                "+hi",
            ]
        );
        assert_eq!(lines[7].color, theme::DIFF_ADD);
        a.decide(true);
        assert_eq!(a.take_requests(), [Request::Decide { id: 1, approve: true }]);
        assert!(a.approval().is_none() && a.busy());
        a.event(Event::Tool { tier: Tier::Confirm, summary: "create /tmp/n.txt (3 bytes) (approved)".into() });
        a.event(Event::Text("Saved.".into()));
        a.event(Event::Answer("Saved.".into()));
        assert!(!a.busy());
        assert_eq!(a.items().last(), Some(&Item::Answer("Saved.".into())));
        assert_eq!(
            a.items()[a.items().len() - 2],
            Item::Tool("create /tmp/n.txt (3 bytes) (approved \u{b7} tier 2)".into())
        );
        assert_eq!(tool_line("delete /x (denied)", 3), "delete /x (denied \u{b7} tier 3)");
        assert_eq!(tool_line("system_info", 1), "system_info (tier 1)");
        for (w, h) in [(1280, 800), (2560, 1440), (3840, 2160)] {
            assert!(Metrics::for_screen(w, h).font.has('\u{b7}'), "the font draws the middle dot");
        }
        assert_eq!(a.status(), "local smoke-model   /new starts over");
        a.submit("/frobnicate");
        assert_eq!(a.status(), HELP);
        a.submit("/find");
        assert_eq!(a.status(), HELP, "/find needs words");
        a.submit("/find  orange   marmalade");
        assert_eq!(a.take_requests(), [Request::Find("orange marmalade".into())]);
        assert!(a.busy());
        a.event(Event::Answer("No indexed file matches \"orange marmalade\".".into()));
        assert!(!a.busy());
        assert_eq!(a.items()[a.items().len() - 2], Item::Question("/find  orange   marmalade".into()));
        a.submit("/key claude sk-ant-x");
        assert_eq!(a.take_requests(), [Request::SetKey { provider: ProviderId::Claude, key: "sk-ant-x".into() }]);
        let log = a.take_log().join("\n");
        assert!(!log.contains("Save a note") && !log.contains("sk-ant") && !log.contains("Saved."), "{log}");
        a.set_online(false);
        assert_eq!(a.status(), OFFLINE_STATUS);
    }

    #[test]
    fn layout_fits_above_the_bar() {
        for (w, h) in [(640, 480), (1280, 800), (1920, 1080), (2560, 1440), (3840, 2160)] {
            let m = Metrics::for_screen(w, h);
            let bar_y = h as i32 - m.bar_h;
            for rows in [0, 3, MAX_ROWS, 500] {
                let l = Layout::new(&m, w as i32, bar_y, rows);
                assert!(l.frame.x >= 0 && l.frame.right() <= w as i32, "{w}x{h} {:?}", l.frame);
                assert!(l.frame.y >= 0, "{w}x{h} rows {rows}");
                assert_eq!(l.frame.bottom(), bar_y - m.pad, "{w}x{h}: one pad above the bar");
                for r in [l.header, l.field, l.status] {
                    assert_eq!(r.intersect(&l.frame), r, "{w}x{h}: {r:?} inside");
                }
                assert!(l.body.is_empty() || l.body.intersect(&l.frame) == l.body);
                assert!(l.source.bottom() <= bar_y && l.source.intersect(&l.frame) == l.frame);
            }
            assert!(Layout::new(&m, w as i32, bar_y, 0).body.is_empty());
        }
    }
}
