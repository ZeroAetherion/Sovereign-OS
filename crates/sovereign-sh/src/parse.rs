// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Command-line syntax: a small, predictable subset of the POSIX shell.
//!
//! ```text
//! list      := pipeline ( (';' | '&&' | '||') pipeline )* [';']
//! pipeline  := command ( '|' command )*
//! command   := ( word | redirect )+
//! redirect  := ( '<' | '>' | '>>' ) word
//! ```
//!
//! Words: `'single'` quotes are literal; `"double"` quotes expand `$NAME`,
//! `${NAME}` and `$?` and honour `\"`, `\\`, `\$`; outside quotes a
//! backslash escapes the next character, `~` at the start of a word is
//! `$HOME`, and `#` at the start of a word begins a comment. A leading
//! `NAME=value` word is an assignment. Expansions never split into several
//! words (there is no field splitting or globbing).

use std::fmt;

/// One piece of a word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// Literal text.
    Lit(String),
    /// `$NAME` / `${NAME}`.
    Var(String),
    /// `$?`: the last status.
    Status,
    /// Leading `~`: `$HOME`.
    Home,
}

/// A word: its parts, and the variable name if it is `NAME=value` (the
/// parts are then the value).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Word {
    /// Assignment target, for `NAME=value`.
    pub assign: Option<String>,
    /// The text (or the value of an assignment).
    pub parts: Vec<Part>,
}

/// Redirection kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedirKind {
    /// `< file`.
    In,
    /// `> file`.
    Out,
    /// `>> file`.
    Append,
}

/// A redirection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Redirect {
    /// Kind.
    pub kind: RedirKind,
    /// Target file.
    pub target: Word,
}

/// A simple command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Command {
    /// Words in order (leading assignments first).
    pub words: Vec<Word>,
    /// Redirections in order.
    pub redirects: Vec<Redirect>,
}

/// Commands joined by `|`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pipeline {
    /// At least one command.
    pub commands: Vec<Command>,
}

/// How a pipeline is joined to the previous one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connector {
    /// `;`: always run.
    Seq,
    /// `&&`: run if the previous succeeded.
    And,
    /// `||`: run if the previous failed.
    Or,
}

/// A parsed line: pipelines with the connector before each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct List {
    /// `(connector before it, pipeline)`; the first connector is `Seq`.
    pub items: Vec<(Connector, Pipeline)>,
}

/// Syntax errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// A quote was not closed.
    UnterminatedQuote(char),
    /// `${` without `}`, or a bad name inside.
    BadSubstitution,
    /// An operator with no command on one side.
    MissingCommand(&'static str),
    /// A redirection without a file name.
    MissingRedirectTarget,
    /// A trailing backslash.
    TrailingBackslash,
    /// Something Phase 1 does not support (background jobs, `2>`...).
    Unsupported(&'static str),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnterminatedQuote(q) => write!(f, "unterminated {q} quote"),
            Self::BadSubstitution => f.write_str("bad ${...} substitution"),
            Self::MissingCommand(op) => write!(f, "missing command around `{op}`"),
            Self::MissingRedirectTarget => f.write_str("redirection without a file name"),
            Self::TrailingBackslash => f.write_str("trailing backslash"),
            Self::Unsupported(what) => write!(f, "{what} is not supported"),
        }
    }
}

impl std::error::Error for ParseError {}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Word(Word),
    Pipe,
    And,
    Or,
    Semi,
    Less,
    Great,
    DGreat,
}

fn is_name_start(c: char) -> bool {
    c == '_' || c.is_ascii_alphabetic()
}

fn is_name_char(c: char) -> bool {
    c == '_' || c.is_ascii_alphanumeric()
}

/// Whether `s` is a valid variable name.
pub fn is_name(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(is_name_start) && c.all(is_name_char)
}

fn is_operator(c: char) -> bool {
    matches!(c, '|' | '&' | ';' | '<' | '>')
}

/// Builds one word.
#[derive(Default)]
struct WordBuf {
    word: Word,
    lit: String,
    started: bool,
    /// Every character so far was unquoted and literal (assignment check).
    plain: bool,
}

impl WordBuf {
    fn new() -> Self {
        Self { plain: true, ..Self::default() }
    }

    fn push_char(&mut self, c: char, quoted: bool) {
        self.started = true;
        if quoted {
            self.plain = false;
        }
        self.lit.push(c);
    }

    fn push_part(&mut self, p: Part) {
        self.started = true;
        self.plain = false;
        self.flush_lit();
        self.word.parts.push(p);
    }

    fn flush_lit(&mut self) {
        if !self.lit.is_empty() {
            self.word.parts.push(Part::Lit(std::mem::take(&mut self.lit)));
        }
    }

    /// An unquoted `=`: start the value if the text so far is a name.
    fn equals(&mut self) {
        if self.word.assign.is_none() && self.plain && self.word.parts.is_empty() && is_name(&self.lit) {
            self.word.assign = Some(std::mem::take(&mut self.lit));
            self.started = true;
        } else {
            self.push_char('=', false);
        }
    }

    fn finish(mut self) -> Option<Word> {
        self.flush_lit();
        self.started.then_some(self.word)
    }
}

/// `$...` after the `$`; `None` if it is a literal `$`.
fn dollar(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<Option<Part>, ParseError> {
    match chars.peek().copied() {
        Some('?') => {
            chars.next();
            Ok(Some(Part::Status))
        }
        Some('{') => {
            chars.next();
            let mut name = String::new();
            loop {
                match chars.next() {
                    Some('}') => break,
                    Some(c) if is_name_char(c) => name.push(c),
                    Some('?') if name.is_empty() && chars.peek() == Some(&'}') => {
                        chars.next();
                        return Ok(Some(Part::Status));
                    }
                    _ => return Err(ParseError::BadSubstitution),
                }
            }
            if is_name(&name) { Ok(Some(Part::Var(name))) } else { Err(ParseError::BadSubstitution) }
        }
        Some(c) if is_name_start(c) => {
            let mut name = String::new();
            while let Some(&c) = chars.peek() {
                if !is_name_char(c) {
                    break;
                }
                name.push(c);
                chars.next();
            }
            Ok(Some(Part::Var(name)))
        }
        _ => Ok(None),
    }
}

fn tokenize(line: &str) -> Result<Vec<Token>, ParseError> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    let mut w = WordBuf::new();
    let end_word = |w: &mut WordBuf, out: &mut Vec<Token>| {
        if let Some(word) = std::mem::replace(w, WordBuf::new()).finish() {
            out.push(Token::Word(word));
        }
    };
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => end_word(&mut w, &mut out),
            '#' if !w.started => break,
            '~' if !w.started => {
                let next = chars.peek().copied();
                if next.is_none_or(|n| n == '/' || n.is_whitespace() || is_operator(n)) {
                    w.push_part(Part::Home);
                } else {
                    w.push_char('~', false);
                }
            }
            c if is_operator(c) => {
                end_word(&mut w, &mut out);
                let tok = match (c, chars.peek().copied()) {
                    ('|', Some('|')) => {
                        chars.next();
                        Token::Or
                    }
                    ('|', _) => Token::Pipe,
                    ('&', Some('&')) => {
                        chars.next();
                        Token::And
                    }
                    ('&', _) => return Err(ParseError::Unsupported("`&` (background jobs)")),
                    (';', _) => Token::Semi,
                    ('<', _) => Token::Less,
                    ('>', Some('>')) => {
                        chars.next();
                        Token::DGreat
                    }
                    ('>', Some('&')) => return Err(ParseError::Unsupported("`>&`")),
                    _ => Token::Great,
                };
                out.push(tok);
            }
            '\\' => match chars.next() {
                Some(n) => w.push_char(n, true),
                None => return Err(ParseError::TrailingBackslash),
            },
            '\'' => {
                w.started = true;
                w.plain = false;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(n) => w.push_char(n, true),
                        None => return Err(ParseError::UnterminatedQuote('\'')),
                    }
                }
            }
            '"' => {
                w.started = true;
                w.plain = false;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.peek().copied() {
                            Some(n @ ('"' | '\\' | '$' | '`')) => {
                                chars.next();
                                w.push_char(n, true);
                            }
                            Some(_) => w.push_char('\\', true),
                            None => return Err(ParseError::UnterminatedQuote('"')),
                        },
                        Some('$') => match dollar(&mut chars)? {
                            Some(p) => w.push_part(p),
                            None => w.push_char('$', true),
                        },
                        Some(n) => w.push_char(n, true),
                        None => return Err(ParseError::UnterminatedQuote('"')),
                    }
                }
            }
            '$' => match dollar(&mut chars)? {
                Some(p) => w.push_part(p),
                None => w.push_char('$', false),
            },
            '=' => w.equals(),
            // A digit directly before `>` / `<` would be a fd redirection.
            c if c.is_ascii_digit() && !w.started && matches!(chars.peek(), Some('>' | '<')) => {
                return Err(ParseError::Unsupported("file-descriptor redirection (`2>`)"));
            }
            c => w.push_char(c, false),
        }
    }
    end_word(&mut w, &mut out);
    Ok(out)
}

/// Parse one input line.
pub fn parse(line: &str) -> Result<List, ParseError> {
    let mut list = List::default();
    let mut pipeline = Pipeline::default();
    let mut cmd = Command::default();
    let mut connector = Connector::Seq;
    let mut tokens = tokenize(line)?.into_iter().peekable();

    fn finish_cmd(cmd: &mut Command, pipeline: &mut Pipeline, op: &'static str) -> Result<(), ParseError> {
        if cmd.words.is_empty() && cmd.redirects.is_empty() {
            return Err(ParseError::MissingCommand(op));
        }
        pipeline.commands.push(std::mem::take(cmd));
        Ok(())
    }

    while let Some(tok) = tokens.next() {
        match tok {
            Token::Word(w) => cmd.words.push(w),
            Token::Less | Token::Great | Token::DGreat => {
                let kind = match tok {
                    Token::Less => RedirKind::In,
                    Token::Great => RedirKind::Out,
                    _ => RedirKind::Append,
                };
                match tokens.next() {
                    Some(Token::Word(target)) => cmd.redirects.push(Redirect { kind, target }),
                    _ => return Err(ParseError::MissingRedirectTarget),
                }
            }
            Token::Pipe => finish_cmd(&mut cmd, &mut pipeline, "|")?,
            Token::Semi | Token::And | Token::Or => {
                let (op, next) = match tok {
                    Token::Semi => (";", Connector::Seq),
                    Token::And => ("&&", Connector::And),
                    _ => ("||", Connector::Or),
                };
                finish_cmd(&mut cmd, &mut pipeline, op)?;
                list.items.push((connector, std::mem::take(&mut pipeline)));
                connector = next;
                // `a ;` at the end of the line is fine; `a &&` is not.
                if tokens.peek().is_none() {
                    if next == Connector::Seq {
                        return Ok(list);
                    }
                    return Err(ParseError::MissingCommand(op));
                }
            }
        }
    }
    if cmd.words.is_empty() && cmd.redirects.is_empty() {
        if !pipeline.commands.is_empty() {
            return Err(ParseError::MissingCommand("|"));
        }
        return Ok(list); // empty line or comment
    }
    pipeline.commands.push(cmd);
    list.items.push((connector, pipeline));
    Ok(list)
}

/// Values words expand against.
pub trait Env {
    /// A variable's value (unset: `None`).
    fn var(&self, name: &str) -> Option<String>;
    /// The last pipeline's status.
    fn status(&self) -> i32;
}

/// Expand a word's parts to one string.
pub fn expand_parts(parts: &[Part], env: &dyn Env) -> String {
    let mut s = String::new();
    for p in parts {
        match p {
            Part::Lit(l) => s.push_str(l),
            Part::Var(n) => s.push_str(&env.var(n).unwrap_or_default()),
            Part::Status => s.push_str(&env.status().to_string()),
            Part::Home => s.push_str(&env.var("HOME").unwrap_or_else(|| "/".into())),
        }
    }
    s
}

/// Expand a word used as an argument (an assignment-looking word becomes
/// `NAME=value` text).
pub fn expand(word: &Word, env: &dyn Env) -> String {
    let v = expand_parts(&word.parts, env);
    match &word.assign {
        Some(name) => format!("{name}={v}"),
        None => v,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct E(BTreeMap<String, String>, i32);
    impl Env for E {
        fn var(&self, n: &str) -> Option<String> {
            self.0.get(n).cloned()
        }
        fn status(&self) -> i32 {
            self.1
        }
    }

    fn env() -> E {
        let mut m = BTreeMap::new();
        m.insert("HOME".into(), "/root".into());
        m.insert("X".into(), "ok".into());
        m.insert("SPACED".into(), "a b".into());
        E(m, 7)
    }

    /// The argv of each command of each pipeline.
    fn argv(line: &str) -> Vec<Vec<Vec<String>>> {
        let e = env();
        parse(line)
            .expect("parses")
            .items
            .iter()
            .map(|(_, p)| p.commands.iter().map(|c| c.words.iter().map(|w| expand(w, &e)).collect()).collect())
            .collect()
    }

    fn one(line: &str) -> Vec<String> {
        let mut a = argv(line);
        assert_eq!(a.len(), 1, "{line}");
        let mut p = a.remove(0);
        assert_eq!(p.len(), 1, "{line}");
        p.remove(0)
    }

    #[test]
    fn words_and_whitespace() {
        assert_eq!(one("  echo   hello\tworld  "), ["echo", "hello", "world"]);
        assert!(parse("").expect("empty").items.is_empty());
        assert!(parse("   # just a comment").expect("comment").items.is_empty());
        assert_eq!(one("echo a#b # comment"), ["echo", "a#b"]);
    }

    #[test]
    fn quoting() {
        assert_eq!(one(r#"echo 'a  b' "c  d" e\ f"#), ["echo", "a  b", "c  d", "e f"]);
        assert_eq!(one(r#"echo '$X' "$X" \$X"#), ["echo", "$X", "ok", "$X"]);
        assert_eq!(one(r#"echo "say \"hi\" \\ \n""#), ["echo", r#"say "hi" \ \n"#]);
        assert_eq!(one(r#"echo '' """#), ["echo", "", ""]);
        assert_eq!(one("echo a'b'\"c\"d"), ["echo", "abcd"]);
        assert_eq!(one("echo 'a|b;c'"), ["echo", "a|b;c"]);
    }

    #[test]
    fn expansion() {
        assert_eq!(one("echo $X ${X}y $? $NOPE. $ a$"), ["echo", "ok", "oky", "7", ".", "$", "a$"]);
        assert_eq!(one("echo $SPACED"), ["echo", "a b"]); // no field splitting
        assert_eq!(one("echo ~ ~/x a~ ~b"), ["echo", "/root", "/root/x", "a~", "~b"]);
        assert_eq!(one("echo smoke-$X"), ["echo", "smoke-ok"]);
    }

    #[test]
    fn assignments() {
        let l = parse("A=1 B=\"$X y\" cmd C=3").expect("parses");
        let c = &l.items[0].1.commands[0];
        assert_eq!(c.words[0].assign.as_deref(), Some("A"));
        assert_eq!(c.words[1].assign.as_deref(), Some("B"));
        assert_eq!(expand_parts(&c.words[1].parts, &env()), "ok y");
        assert_eq!(c.words[2].assign, None);
        // As an argument it reads back as text.
        assert_eq!(expand(&c.words[3], &env()), "C=3");
        // Not assignments: quoted name, bad name, `=` first.
        for w in ["'A'=1", "1A=2", "=x", "a-b=c"] {
            assert_eq!(parse(w).expect("parses").items[0].1.commands[0].words[0].assign, None, "{w}");
        }
        assert_eq!(one("E="), ["E="]);
    }

    #[test]
    fn pipelines_and_lists() {
        assert_eq!(argv("ps | grep sh | wc -l"), [vec![vec!["ps"], vec!["grep", "sh"], vec!["wc", "-l"]]]);
        let l = parse("a; b && c || d;").expect("parses");
        let conns: Vec<_> = l.items.iter().map(|(c, _)| *c).collect();
        assert_eq!(conns, [Connector::Seq, Connector::Seq, Connector::And, Connector::Or]);
        assert_eq!(argv("a|b"), [vec![vec!["a"], vec!["b"]]]);
    }

    #[test]
    fn redirections() {
        let l = parse("cat < in > out >> log").expect("parses");
        let c = &l.items[0].1.commands[0];
        let kinds: Vec<_> = c.redirects.iter().map(|r| (r.kind, expand(&r.target, &env()))).collect();
        assert_eq!(
            kinds,
            [(RedirKind::In, "in".into()), (RedirKind::Out, "out".into()), (RedirKind::Append, "log".into())]
        );
        assert_eq!(c.words.len(), 1);
        let l = parse("echo hi>f").expect("parses");
        assert_eq!(l.items[0].1.commands[0].redirects[0].kind, RedirKind::Out);
    }

    #[test]
    fn errors() {
        assert_eq!(parse("echo 'x"), Err(ParseError::UnterminatedQuote('\'')));
        assert_eq!(parse("echo \"x"), Err(ParseError::UnterminatedQuote('"')));
        assert_eq!(parse("echo ${X"), Err(ParseError::BadSubstitution));
        assert_eq!(parse("echo ${1x}"), Err(ParseError::BadSubstitution));
        assert_eq!(parse("| a"), Err(ParseError::MissingCommand("|")));
        assert_eq!(parse("a |"), Err(ParseError::MissingCommand("|")));
        assert_eq!(parse("a && "), Err(ParseError::MissingCommand("&&")));
        assert_eq!(parse("; a"), Err(ParseError::MissingCommand(";")));
        assert_eq!(parse("echo >"), Err(ParseError::MissingRedirectTarget));
        assert_eq!(parse("echo \\"), Err(ParseError::TrailingBackslash));
        assert!(matches!(parse("sleep 1 &"), Err(ParseError::Unsupported(_))));
        assert!(matches!(parse("ls 2> e"), Err(ParseError::Unsupported(_))));
        // A digit inside a word is not a fd number.
        assert_eq!(parse("echo a2>"), Err(ParseError::MissingRedirectTarget));
        assert_eq!(one("echo a2 x2"), ["echo", "a2", "x2"]);
    }
}
