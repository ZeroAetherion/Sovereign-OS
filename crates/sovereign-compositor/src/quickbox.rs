// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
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
//! denies ([`Assistant::decide`]). In the Nine-Choir Kingdom that prompt is
//! Michael's gate (`sovereign_ai::tools::GATE`), each tool line names its
//! worker (Scout, Scribe, Sentinel), and every request, approval and tool
//! run lands in the assistant's hash-chained audit trail, the Ophanim's
//! record (`sovereign_ai::audit::CHOIR`, `sovereign-ai --audit`). The
//! Powers (the planned `power-shield-angel`, under Michael) will screen
//! what an approved action brings onto the machine; nothing here scans yet.
//!
//! [`QuickBox`] is the text field; [`Assistant`] the conversation, kept
//! while the box is closed; [`Layout`] places the box from the screen's
//! [`Metrics`] (it grows upwards with the conversation, at most
//! [`MAX_ROWS`] lines); [`paint`] draws it. The glass is `Canvas::frost`
//! over what the desktop already drew below it, so the desktop redraws the
//! box whenever anything within [`Layout::source`] changes (see
//! `Desktop::take_damage`).

use sovereign_ai::config::Account;
use sovereign_ai::decks::{self, DeckId, Profile};
use sovereign_ai::ipc::{Event, Login, Request};
use sovereign_ai::oauth;
use sovereign_ai::provider::ProviderId;
use sovereign_ai::tools::{Tier, label};
use sovereign_choir::WorkerKind;
use sovereign_gfx::{Canvas, Color, Rect};

use crate::health::{self, Kingdom, Workers};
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
pub const HELP: &str =
    "/find W  /probe  /key P K  /connect P  /login P  /code C  /use P  /local URL M  /new  /rollback ID";
/// The status line on a deck tab.
pub const DECK_STATUS: &str = "Up/Down choose, Enter asks Sovereign AI (nothing changes without your approval).";
/// The status line on the Accounts tab.
pub const ACCOUNTS_STATUS: &str = "Keys and tokens stay in RAM for this boot and go only to their provider.";
/// The commands the Accounts tab lists.
pub const ACCOUNT_HELP: [&str; 3] = [
    "/connect claude|xai|gemini|openrouter   where to make a key, then /key PROVIDER KEY",
    "/login openrouter|gemini|github   sign in; /code CODE finishes it, /login cancel stops it",
    "/use PROVIDER   answer with another provider;  /local URL MODEL   a model server on the LAN",
];
/// Grey text in an empty field.
pub const PLACEHOLDER: &str = "Ask Sovereign AI...";
/// The heading.
pub const HEADING: &str = "Sovereign AI";
/// The key hints, right-aligned on the heading row.
pub const HINT: &str = "Enter ask  Esc close";
/// The key hints while an action waits.
pub const APPROVE_HINT: &str = "Enter approve  Esc deny";

/// A tab of the workspace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    /// The conversation.
    #[default]
    Chat,
    /// A Workload Deck.
    Deck(DeckId),
    /// Providers and accounts.
    Accounts,
}

impl Tab {
    /// Every tab, in order.
    pub const ALL: [Self; 6] = [
        Self::Chat,
        Self::Deck(DeckId::Gaming),
        Self::Deck(DeckId::DevOps),
        Self::Deck(DeckId::Studio),
        Self::Deck(DeckId::Health),
        Self::Accounts,
    ];

    /// Its label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Chat => "Chat",
            Self::Deck(d) => d.short(),
            Self::Accounts => "Accounts",
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }

    /// The next tab (or the previous one).
    pub fn next(self, back: bool) -> Self {
        let n = Self::ALL.len();
        Self::ALL[(self.index() + if back { n - 1 } else { 1 }) % n]
    }
}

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

impl QuickBox {
    /// Paste `text` at the end of the line: line breaks and tabs become
    /// spaces, other control characters are dropped, and the line stops at
    /// its limit.
    pub fn paste(&mut self, text: &str) -> Action {
        let mut room = MAX_CHARS.saturating_sub(self.text.chars().count());
        let before = self.text.len();
        for c in text.chars() {
            let c = if matches!(c, '\n' | '\r' | '\t') { ' ' } else { c };
            if room == 0 {
                break;
            }
            if !c.is_control() {
                self.text.push(c);
                room -= 1;
            }
        }
        if self.text.len() == before { Action::None } else { Action::Edited }
    }
}

/// `text` as the field shows it: a key after `/key PROVIDER ` and a
/// sign-in code after `/code ` as `*`.
pub fn shown(text: &str) -> String {
    if let Some(code) = text.strip_prefix("/code ") {
        return format!("/code {}", "*".repeat(code.chars().count()));
    }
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
    /// Something from the workspace (a sign-in to finish, where to make a
    /// key).
    Notice(String),
}

/// An action waiting for Approve / Deny.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    /// The assistant's id for it.
    pub id: u32,
    /// 2 or 3.
    pub tier: u8,
    /// The Worker Angel that carries it out.
    pub worker: WorkerKind,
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
    tab: Tab,
    selected: [usize; 4],
    profile: Option<Profile>,
    accounts: Vec<Account>,
    /// What the Health deck shows of the Kingdom.
    kingdom: Kingdom,
    /// The Worker Angels seen in this session.
    workers: Workers,
}

/// `text` while it streams: a citation marker `[[file:PATH@HASH]]` (checked
/// and rewritten when the answer is complete) shows as `[PATH]`, and a
/// marker not complete yet is left out.
pub fn hide_markers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("[[") {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        match tail.find("]]") {
            Some(end) => {
                let inner = &tail[2..end];
                match inner.strip_prefix("file:") {
                    Some(m) => {
                        let path = m.rsplit_once('@').map_or(m, |(p, _)| p);
                        out.push('[');
                        out.push_str(path);
                        out.push(']');
                    }
                    None => out.push_str(&tail[..end + 2]),
                }
                rest = &tail[end + 2..];
            }
            None if tail.starts_with("[[file:") || "[[file:".starts_with(tail) => return out,
            None => {
                out.push_str(tail);
                return out;
            }
        }
    }
    out.push_str(rest);
    out
}

/// A tool's line with the worker that ran it: `summary (Scout · tier 1)`,
/// or for a decided action `create /x (3 bytes) (approved · Scribe · tier 2)`
/// (the engine's summary ends in `(approved)` or `(denied)`).
fn tool_line(summary: &str, tier: Tier, worker: WorkerKind) -> String {
    let n = tier.number();
    for outcome in ["approved", "denied"] {
        if let Some(what) = summary.strip_suffix(&format!(" ({outcome})")) {
            return format!("{what} ({outcome} \u{b7} {worker} \u{b7} tier {n})");
        }
    }
    format!("{summary} ({worker} \u{b7} tier {n})")
}

/// The approval prompt's first line: `Tier 2 Scribe at Michael's gate: SUMMARY`.
fn approval_head(tier: u8, worker: WorkerKind, summary: &str) -> String {
    format!("Tier {tier} {worker} at {}'s gate: {summary}", sovereign_ai::tools::GATE)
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
        match self.tab {
            Tab::Deck(_) => return DECK_STATUS.into(),
            Tab::Accounts => return ACCOUNTS_STATUS.into(),
            Tab::Chat => {}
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
            Event::Tool { tier, worker, summary } => {
                self.answering = false;
                self.workers.ran(worker);
                self.items.push(Item::Tool(tool_line(&summary, tier, worker)));
                self.log.push(format!("quick box: tool ran ({})", label(tier, worker)));
            }
            Event::Approval { id, tier, worker, tool: _, summary, diff } => {
                self.answering = false;
                self.busy = false;
                // The diff is shown with the conversation.
                self.tab = Tab::Chat;
                self.log.push(format!("quick box: approval #{id} ({}) waits", label(tier, worker)));
                self.approval = Some(Approval { id, tier: tier.number(), worker, summary, diff });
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
                self.workers.signin = false;
                self.items.push(Item::Error(t));
                self.log.push("quick box: the request failed".into());
            }
            Event::Status(t) => {
                self.busy = false;
                if t.ends_with("sign-in cancelled") {
                    self.workers.signin = false;
                }
                self.status = Some(t);
            }
            Event::Accounts(a) => {
                // Sent when a sign-in completes.
                self.workers.signin = false;
                self.accounts = a;
            }
            Event::SignIn { url, code, note } => {
                self.busy = false;
                self.workers.signin = true;
                let code = if code.is_empty() { String::new() } else { format!("\nCode: {code}") };
                self.items.push(Item::Notice(format!("Sign in at {url}{code}\n{note}")));
                self.log.push("quick box: a sign-in waits".into());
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
            self.tab = Tab::Chat;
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
        if name == "probe" && words.len() == 1 {
            // The bare-metal probe's summary (a Scout, tier 1); no model.
            self.tab = Tab::Chat;
            self.items.push(Item::Question(line.to_string()));
            self.busy = true;
            self.requests.push(Request::Probe);
            self.log.push("quick box: /probe".into());
            return;
        }
        if name == "connect" && words.len() == 2 {
            // Browser-assisted key setup: where the provider makes keys.
            let Some(p) = ProviderId::from_name(words[1]).filter(|p| oauth::key_console(*p).is_some()) else {
                self.status = Some(HELP.into());
                return;
            };
            let url = oauth::key_console(p).unwrap_or_default();
            let login = match p {
                ProviderId::OpenRouter => "\nOr sign in instead: /login openrouter",
                ProviderId::Gemini => "\nOr sign in with Google: /login gemini (needs google_client_id)",
                _ => "",
            };
            self.tab = Tab::Chat;
            self.items.push(Item::Notice(format!(
                "Make a {p} API key at {url} (Sovereign Browser will open it; until then use another device), then type /key {p} YOUR-KEY: it stays in RAM for this boot.{login}"
            )));
            self.log.push(format!("quick box: /connect {p}"));
            return;
        }
        if name == "accounts" && words.len() == 1 {
            self.tab = Tab::Accounts;
            self.requests.push(Request::Accounts);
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
            ("login", 2) if words[1] == "cancel" => Some(Request::CancelLogin),
            ("login", 2) => Login::from_name(words[1]).map(Request::Login),
            ("code", n) if n >= 2 => Some(Request::Code(words[1..].join(" "))),
            _ => None,
        };
        if matches!(req, Some(Request::Login(_) | Request::Code(_))) {
            self.tab = Tab::Chat;
        }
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

    /// The tab shown.
    pub const fn tab(&self) -> Tab {
        self.tab
    }

    /// Show `tab`.
    pub fn set_tab(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tab = tab;
            self.status = None;
            self.log.push(format!("quick box: tab {}", tab.label()));
            if tab == Tab::Accounts && self.online {
                self.requests.push(Request::Accounts);
            }
        }
    }

    /// The hardware profile the decks are tailored to.
    pub fn set_profile(&mut self, p: Profile) {
        self.profile = Some(p);
    }

    /// The profile, if probed.
    pub fn profile(&self) -> Option<&Profile> {
        self.profile.as_ref()
    }

    /// How providers and accounts are connected (as last reported).
    pub fn accounts(&self) -> &[Account] {
        &self.accounts
    }

    /// The cards of a deck tab.
    pub fn cards(&self) -> Vec<decks::Action> {
        match self.tab {
            Tab::Deck(d) => decks::actions(d, self.profile.as_ref().unwrap_or(&Profile::default())),
            _ => Vec::new(),
        }
    }

    fn deck_slot(&self) -> Option<usize> {
        match self.tab {
            Tab::Deck(d) => DeckId::ALL.iter().position(|x| *x == d),
            _ => None,
        }
    }

    /// The selected card of the deck shown.
    pub fn selected(&self) -> Option<usize> {
        let n = self.cards().len();
        self.deck_slot().map(|i| self.selected[i].min(n.saturating_sub(1)))
    }

    /// Move the selection by `delta` cards. Whether it moved.
    pub fn select(&mut self, delta: i32) -> bool {
        let n = self.cards().len() as i32;
        let (Some(slot), Some(cur)) = (self.deck_slot(), self.selected()) else { return false };
        let to = (cur as i32 + delta).clamp(0, (n - 1).max(0)) as usize;
        self.selected[slot] = to;
        to != cur
    }

    /// Ask about card `i` of the deck shown (the selected one when
    /// `None`): the conversation shows its title, the assistant gets its
    /// prompt (and its tools still go through the tiers).
    pub fn run_card(&mut self, i: Option<usize>) {
        let Tab::Deck(d) = self.tab else { return };
        let cards = self.cards();
        let Some(i) = i.or(self.selected()).filter(|i| *i < cards.len()) else { return };
        if let Some(slot) = self.deck_slot() {
            self.selected[slot] = i;
        }
        if !self.online || self.busy || self.approval.is_some() {
            return;
        }
        let card = &cards[i];
        self.status = None;
        self.tab = Tab::Chat;
        self.items.push(Item::Question(format!("{}: {}", d.short(), card.title)));
        self.busy = true;
        self.requests.push(Request::Ask(card.prompt.clone()));
        self.log.push(format!("quick box: deck {} card {}", d.short(), i + 1));
    }

    /// Where a deck's cards start in [`Assistant::lines`] and how many
    /// lines each takes: the Health deck shows the Kingdom above its cards,
    /// one line each; the others the probed machine and two lines a card.
    pub fn card_rows(&self) -> Option<(usize, usize)> {
        match self.tab {
            Tab::Deck(DeckId::Health) => Some((1 + health::ROWS, 1)),
            Tab::Deck(_) => Some((2, 2)),
            _ => None,
        }
    }

    /// The card drawn on line `row` of [`Assistant::lines`], if any.
    pub fn card_at(&self, row: usize) -> Option<usize> {
        let (first, each) = self.card_rows()?;
        row.checked_sub(first).map(|r| r / each).filter(|i| *i < self.cards().len())
    }

    /// Init's record, the index and uptime for the Health deck; whether
    /// anything it shows changed.
    pub fn set_kingdom(&mut self, k: Kingdom) -> bool {
        let changed = self.kingdom != k;
        self.kingdom = k;
        changed
    }

    /// The Worker Angels as the Health deck shows them.
    pub fn workers(&self) -> Workers {
        Workers { waiting: self.approval.as_ref().map(|a| a.worker), ..self.workers }
    }

    /// The Health deck's log line ([`health::summary`]).
    pub fn health_summary(&self) -> String {
        health::summary(&self.kingdom, &self.workers())
    }

    fn deck_lines(&self, d: DeckId, cells: usize) -> Vec<Line> {
        let cut = |t: String| t.chars().take(cells.max(8)).collect::<String>();
        let mut out = vec![Line { text: cut(format!("{}: {}", d.name(), d.tagline())), color: theme::ACCENT }];
        let health = d == DeckId::Health;
        if health {
            for (i, l) in health::lines(&self.kingdom, &self.workers()).into_iter().enumerate() {
                // The Spheres, then the Archangels, then the workers.
                let color = if i < 3 { theme::TEXT_DIM } else { theme::TEXT };
                out.push(Line { text: cut(l), color });
            }
        } else {
            out.push(Line {
                text: cut(self.profile.as_ref().map_or("Hardware not probed.".into(), Profile::summary)),
                color: theme::TEXT_DIM,
            });
        }
        let sel = self.selected();
        for (i, c) in self.cards().iter().enumerate() {
            let on = sel == Some(i);
            let mark = if on { ">" } else { " " };
            if health {
                out.push(Line {
                    text: cut(format!("{mark} {:<30} {}", c.title, c.detail)),
                    color: if on { theme::ACCENT } else { theme::TEXT },
                });
                continue;
            }
            out.push(Line {
                text: cut(format!("{mark} {}", c.title)),
                color: if on { theme::ACCENT } else { theme::TEXT },
            });
            out.push(Line { text: cut(format!("    {}", c.detail)), color: theme::TEXT_DIM });
        }
        out
    }

    fn account_lines(&self, cells: usize) -> Vec<Line> {
        let cut = |t: String| t.chars().take(cells.max(8)).collect::<String>();
        let mut out = Vec::new();
        if self.accounts.is_empty() {
            out.push(Line { text: "Waiting for Sovereign AI...".into(), color: theme::TEXT_DIM });
        }
        for a in &self.accounts {
            let off = a.state.starts_with("not connected") || a.state.starts_with("no server");
            out.push(Line {
                text: cut(format!("{:<11} {}", a.name, a.state)),
                color: if off { theme::TEXT_DIM } else { theme::TEXT },
            });
        }
        out.push(Line { text: String::new(), color: theme::TEXT_DIM });
        for h in ACCOUNT_HELP {
            out.push(Line { text: cut(h.to_string()), color: theme::TEXT_DIM });
        }
        out
    }

    /// What the tab shown draws, as lines `cells` characters wide (for the
    /// conversation the newest [`MAX_ROWS`]; an approval is always shown
    /// whole).
    pub fn lines(&self, cells: usize) -> Vec<Line> {
        match self.tab {
            Tab::Chat => self.chat_lines(cells),
            Tab::Deck(d) => self.deck_lines(d, cells),
            Tab::Accounts => self.account_lines(cells),
        }
    }

    fn chat_lines(&self, cells: usize) -> Vec<Line> {
        let mut out = Vec::new();
        let last = self.items.len().saturating_sub(1);
        for (n, item) in self.items.iter().enumerate() {
            match item {
                Item::Question(t) => wrap(t, cells, "> ", "  ", theme::ACCENT, &mut out),
                Item::Answer(t) if t.is_empty() => {}
                Item::Answer(t) if self.answering && n == last => {
                    wrap(&hide_markers(t), cells, "", "", theme::TEXT, &mut out)
                }
                Item::Answer(t) => wrap(t, cells, "", "", theme::TEXT, &mut out),
                Item::Notice(t) => wrap(t, cells, "i ", "  ", theme::WARN, &mut out),
                Item::Tool(t) => wrap(t, cells, "* ", "  ", theme::TEXT_DIM, &mut out),
                Item::Error(t) => wrap(t, cells, "! ", "  ", theme::ERROR, &mut out),
            }
        }
        if let Some(a) = &self.approval {
            let head = approval_head(a.tier, a.worker, &a.summary);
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

/// Where each tab's label is on the heading row.
pub fn tab_rects(m: &Metrics, l: &Layout) -> Vec<(Tab, Rect)> {
    let mut x = l.header.x + m.font.text_width(HEADING) + 2 * m.fw;
    Tab::ALL
        .iter()
        .map(|t| {
            let w = m.font.text_width(t.label()) + m.fw;
            let r = Rect::new(x, l.header.y, w, m.fh);
            x += w + m.fw / 2;
            (*t, r)
        })
        .collect()
}

/// What a click at (`x`, `y`) inside the box means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    /// Nothing.
    None,
    /// A tab.
    Tab(Tab),
    /// A deck card (its index).
    Card(usize),
}

/// The tab or card at (`x`, `y`).
pub fn click_at(m: &Metrics, l: &Layout, a: &Assistant, x: i32, y: i32) -> Click {
    if let Some((t, _)) = tab_rects(m, l).into_iter().find(|(_, r)| r.contains(x, y)) {
        return Click::Tab(t);
    }
    if l.body.contains(x, y) {
        let lines = a.lines(l.cells(m)).len();
        let rows = (l.body.h / m.fh.max(1)) as usize;
        let row = ((y - l.body.y) / m.fh.max(1)) as usize + lines.saturating_sub(rows);
        if let Some(i) = a.card_at(row) {
            return Click::Card(i);
        }
    }
    Click::None
}

/// Draw the box (everything below it is already drawn in `l.source`).
pub fn paint(c: &mut Canvas<'_>, m: &Metrics, l: &Layout, q: &QuickBox, a: &Assistant) {
    c.frost(l.frame, l.radius, l.source, l.blur, &[theme::GLASS_FROST, theme::GLASS_TINT], theme::GLASS_EDGE);
    let font = m.font;
    c.text(font, l.header.x, l.header.y, HEADING, theme::ACCENT);
    let tabs = tab_rects(m, l);
    let mut hc = c.clipped(l.header);
    for (tab, r) in &tabs {
        let on = *tab == a.tab();
        if on {
            hc.fill_rounded(*r, m.radius, theme::GLASS_FIELD);
        }
        hc.text(font, r.x + m.fw / 2, l.header.y, tab.label(), if on { theme::ACCENT } else { theme::TEXT_DIM });
    }
    let hint = a.hint();
    let hw = font.text_width(hint);
    let hint_x = l.header.right() - hw;
    if tabs.last().is_none_or(|(_, r)| r.right() + m.fw <= hint_x) {
        let hint_color = if a.approval().is_some() { theme::WARN } else { theme::TEXT_DIM };
        hc.text(font, hint_x, l.header.y, hint, hint_color);
    }

    if !l.body.is_empty() {
        let lines = a.lines(l.cells(m));
        let rows = (l.body.h / m.fh.max(1)) as usize;
        let skip = lines.len().saturating_sub(rows);
        let mut bc = c.clipped(l.body);
        if let (Some(sel), Some((first, each))) = (a.selected(), a.card_rows()) {
            // The chosen card's lines.
            let row = (first + each * sel) as i32 - skip as i32;
            if row >= 0 {
                let r = Rect::new(l.body.x - m.pad / 2, l.body.y + row * m.fh, l.body.w + m.pad, each as i32 * m.fh);
                bc.fill_rounded(r, m.radius, theme::GLASS_FIELD);
            }
        }
        for (i, line) in lines.iter().skip(skip).enumerate() {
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
    fn pasting_flattens_lines_and_stops_at_the_limit() {
        let mut q = QuickBox::new();
        assert_eq!(q.paste(""), Action::None);
        assert_eq!(q.paste("one\ntwo\tthree\u{7}\r"), Action::Edited);
        assert_eq!(q.text(), "one two three ");
        assert_eq!(q.paste(&"x".repeat(MAX_CHARS)), Action::Edited);
        assert_eq!(q.text().chars().count(), MAX_CHARS);
        assert_eq!(q.paste("more"), Action::None, "full");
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
        a.event(Event::Tool { tier: Tier::Inspect, worker: WorkerKind::Scout, summary: "system_info".into() });
        a.event(Event::Text("I will ".into()));
        a.event(Event::Text("save it.".into()));
        a.event(Event::Approval {
            id: 1,
            tier: Tier::Confirm,
            worker: WorkerKind::Scribe,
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
                "* system_info (Scout \u{b7} tier 1)",
                "I will save it.",
                "? Tier 2 Scribe at Michael's gate: create /tmp/n.txt (3",
                "  bytes)",
                "--- /dev/null",
                "+++ b/tmp/n.txt",
                "@@ -0,0 +1 @@",
                "+hi",
            ]
        );
        assert_eq!(lines[8].color, theme::DIFF_ADD);
        a.decide(true);
        assert_eq!(a.take_requests(), [Request::Decide { id: 1, approve: true }]);
        assert!(a.approval().is_none() && a.busy());
        a.event(Event::Tool {
            tier: Tier::Confirm,
            worker: WorkerKind::Scribe,
            summary: "create /tmp/n.txt (3 bytes) (approved)".into(),
        });
        a.event(Event::Text("Saved.".into()));
        a.event(Event::Answer("Saved.".into()));
        assert!(!a.busy());
        assert_eq!(a.items().last(), Some(&Item::Answer("Saved.".into())));
        assert_eq!(
            a.items()[a.items().len() - 2],
            Item::Tool("create /tmp/n.txt (3 bytes) (approved \u{b7} Scribe \u{b7} tier 2)".into())
        );
        assert_eq!(
            tool_line("delete /x (denied)", Tier::Guarded, WorkerKind::Sentinel),
            "delete /x (denied \u{b7} Sentinel \u{b7} tier 3)"
        );
        assert_eq!(tool_line("system_info", Tier::Inspect, WorkerKind::Scout), "system_info (Scout \u{b7} tier 1)");
        assert_eq!(approval_head(3, WorkerKind::Sentinel, "delete /x"), "Tier 3 Sentinel at Michael's gate: delete /x");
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
        a.submit("/probe extra");
        assert_eq!(a.status(), HELP, "/probe takes no words");
        a.submit("/probe");
        assert_eq!(a.take_requests(), [Request::Probe]);
        assert!(a.busy());
        a.event(Event::Answer("Bare-metal probe (Scout, tier 1, read-only):\nCPU x".into()));
        assert!(!a.busy());
        a.submit("/key claude sk-ant-x");
        assert_eq!(a.take_requests(), [Request::SetKey { provider: ProviderId::Claude, key: "sk-ant-x".into() }]);
        let log = a.take_log().join("\n");
        assert!(!log.contains("Save a note") && !log.contains("sk-ant") && !log.contains("Saved."), "{log}");
        a.set_online(false);
        assert_eq!(a.status(), OFFLINE_STATUS);
    }

    fn profile() -> Profile {
        Profile::parse(
            "cpu: AMD Ryzen 7 9800X3D 8-Core Processor\nthreads: 16\nmemory: 31890 MiB\ndisplay: simpledrm 2560x1440 60 Hz\nnic: rtl8125 a8:a1:59:00:00:01 up 2500 Mb/s\ninput: USB Keyboard\nroot: AetherionFS in RAM (discarded at power-off)\nkernel: 6.6.0-aetherion",
        )
    }

    #[test]
    fn workspace_tabs_decks_and_accounts() {
        let mut a = Assistant::new();
        a.set_profile(profile());
        a.event(Event::Ready { provider: ProviderId::Local, model: "m".into(), usable: 1 << 4 });
        assert_eq!(a.tab(), Tab::Chat);
        assert_eq!(Tab::Chat.next(true), Tab::Accounts);
        a.set_tab(a.tab().next(false));
        assert_eq!(a.tab(), Tab::Deck(DeckId::Gaming));
        assert_eq!(a.status(), DECK_STATUS);
        let lines = a.lines(90);
        let t: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(t[0], "Gaming: Display path, CPU and V-Cache, background load, input and network.");
        assert_eq!(t[1], "AMD Ryzen 7 9800X3D 8-Core Processor, 16 threads, 31.1 GiB, simpledrm 2560x1440 at 60 Hz");
        assert_eq!((t[2], t[3]), ("> Gaming readiness review", "    Step by step; nothing changes without approval"));
        assert_eq!(t[8], "  X3D V-Cache readiness");
        assert_eq!(lines.len(), 14, "a deck fits in MAX_ROWS");
        assert!(!a.select(-1), "already at the top");
        assert!(a.select(3));
        assert_eq!((a.selected(), a.card_at(8), a.card_at(9), a.card_at(1)), (Some(3), Some(3), Some(3), None));
        a.run_card(None);
        assert_eq!(a.tab(), Tab::Chat, "the answer shows in the conversation");
        assert_eq!(a.items().last(), Some(&Item::Question("Gaming: X3D V-Cache readiness".into())));
        let Some(Request::Ask(prompt)) = a.take_requests().pop() else { panic!("no request") };
        assert!(prompt.starts_with("My CPU is an AMD Ryzen 7 9800X3D"));
        assert!(a.busy());
        a.event(Event::Text("See [[file:/home/user/notes.txt@0123456789abcdef]] and [[file:/home/us".into()));
        let streamed: Vec<String> = a.lines(90).iter().map(|l| l.text.clone()).collect();
        assert_eq!(
            streamed.last().map(String::as_str),
            Some("See [/home/user/notes.txt] and "),
            "markers hidden while streaming"
        );
        a.event(Event::Answer("See [/home/user/notes.txt, verified].".into()));
        a.set_tab(Tab::Deck(DeckId::Gaming));
        assert_eq!(a.selected(), Some(3), "each deck keeps its selection");
        a.set_tab(Tab::Deck(DeckId::Health));
        assert_eq!(a.selected(), Some(0));
        // The Health deck: the Kingdom above one-line cards.
        a.event(Event::Tool { tier: Tier::Inspect, worker: WorkerKind::Scout, summary: "hardware".into() });
        let rec = |name: &str, archangel| sovereign_choir::status::Record {
            name: name.into(),
            archangel,
            state: sovereign_choir::status::State::Running,
            pid: Some(9),
            starts: 1,
            since_ms: Some(0),
            last_exit: None,
        };
        assert!(a.set_kingdom(Kingdom {
            angels: Some(Ok(vec![
                rec("gabriel-net", sovereign_choir::Archangel::Gabriel),
                rec("uriel-index", sovereign_choir::Archangel::Uriel),
            ])),
            uptime_ms: 5_000,
            index: Some("2 files, Scribe pass 1".into()),
        }));
        let lines = a.lines(120);
        let t: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        assert!(t[0].starts_with("System Health: "), "{t:?}");
        assert!(t[1].starts_with("First Sphere:"));
        assert_eq!(t[5], "Gabriel  gabriel-net running, pid 9, up 5s, 1 start");
        assert_eq!(t[8], "Workers  Scout 1  Scribe 0  Sentinel 0  Watcher 0", "the tools seen so far");
        assert!(t[9].starts_with("> ") && t[10].starts_with("  "), "{t:?}");
        assert_eq!(lines.len(), 1 + health::ROWS + a.cards().len());
        assert_eq!((a.card_rows(), a.card_at(8), a.card_at(9), a.card_at(11)), (Some((9, 1)), None, Some(0), Some(2)));
        assert!(!a.set_kingdom(a.kingdom.clone()), "unchanged");
        assert_eq!(
            a.health_summary(),
            "health view: 3 spheres, 9 choirs, 4 archangels; angels: gabriel-net running, uriel-index running; index: answering; workers: Scout 1, Scribe 0, Sentinel 0, Watcher 0"
        );

        a.take_requests();
        a.set_tab(Tab::Accounts);
        assert_eq!(a.take_requests(), [Request::Accounts]);
        a.event(Event::Accounts(vec![
            Account { name: "claude".into(), state: "not connected: /connect claude or /key".into() },
            Account { name: "local".into(), state: "m at http://10.0.2.102:8080/v1  [in use]".into() },
        ]));
        let lines = a.account_lines(90);
        assert_eq!(lines[0].text, "claude      not connected: /connect claude or /key");
        assert_eq!((lines[0].color, lines[1].color), (theme::TEXT_DIM, theme::TEXT));
        assert_eq!(a.status(), ACCOUNTS_STATUS);

        a.submit("/connect claude");
        assert_eq!(a.tab(), Tab::Chat);
        assert!(
            matches!(a.items().last(), Some(Item::Notice(n)) if n.starts_with("Make a claude API key at https://platform.claude.com/settings/keys"))
        );
        assert!(a.take_requests().is_empty(), "/connect needs no request");
        a.submit("/connect local");
        assert_eq!(a.status(), HELP);
        a.submit("/login github");
        assert_eq!(a.take_requests(), [Request::Login(Login::GitHub)]);
        a.event(Event::SignIn {
            url: "https://github.com/login/device".into(),
            code: "WDJB-MJHT".into(),
            note: "n".into(),
        });
        assert!(!a.busy());
        assert!(
            matches!(a.items().last(), Some(Item::Notice(n)) if n == "Sign in at https://github.com/login/device\nCode: WDJB-MJHT\nn")
        );
        a.submit("/code 4/0Ab secret");
        assert_eq!(a.take_requests(), [Request::Code("4/0Ab secret".into())]);
        a.event(Event::Status("Signed in".into()));
        a.submit("/login cancel");
        assert_eq!(a.take_requests(), [Request::CancelLogin]);
        a.event(Event::Status("ok".into()));
        a.submit("/login bard");
        assert_eq!(a.status(), HELP);
        assert_eq!(shown("/code 4/0Ab"), "/code *****");
        let log = a.take_log().join("\n");
        assert!(!log.contains("4/0Ab") && !log.contains("9800X3D"), "{log}");
        assert_eq!(hide_markers("a [[b]] c [[fi"), "a [[b]] c ");
        assert_eq!(hide_markers("é[[x"), "é[[x");
        assert_eq!(hide_markers("[[file:/a@1]][[file:/b]]"), "[/a][/b]");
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
                let tabs = tab_rects(&m, &l);
                assert_eq!(tabs.len(), Tab::ALL.len());
                if w >= 1280 {
                    assert!(tabs.iter().all(|(_, r)| r.right() <= l.header.right()), "{w}x{h}: tabs fit");
                }
            }
            assert!(Layout::new(&m, w as i32, bar_y, 0).body.is_empty());
        }
    }
}
