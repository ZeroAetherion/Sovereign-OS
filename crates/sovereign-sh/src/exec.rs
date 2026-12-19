// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The interpreter: runs parsed lines against the shell's variables.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sovereign_sdk::process::{Exit, signal_name};
use sovereign_sdk::{caps, console};

use crate::builtins::{self, Io, Ret};
use crate::parse::{self, Env, Pipeline, RedirKind, expand, expand_parts};

/// What the caller should do after a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// Read the next line.
    Continue,
    /// Exit the shell with this code.
    Exit(i32),
}

/// Shell state.
#[derive(Debug, Default)]
pub struct Shell {
    /// Variables (all exported to child processes).
    pub vars: BTreeMap<String, String>,
    /// Status of the last pipeline (`$?`).
    pub status: i32,
    /// Hand the console to foreground children so `^C` reaches them
    /// (off in host tests, where stdin is not Aetherion's console).
    pub interactive: bool,
}

impl Env for Shell {
    fn var(&self, name: &str) -> Option<String> {
        self.vars.get(name).cloned()
    }

    fn status(&self) -> i32 {
        self.status
    }
}

/// Where a stage reads from.
enum Input {
    Terminal,
    Bytes(Vec<u8>),
    File(File),
}

/// Where a stage writes to.
enum Output {
    Terminal,
    Capture,
    File(File),
}

/// What a stage produced.
struct Stage {
    status: i32,
    captured: Vec<u8>,
    exit: Option<i32>,
}

impl Shell {
    /// A shell whose variables are this process's environment.
    pub fn from_env() -> Self {
        let mut sh = Self { vars: std::env::vars().collect(), ..Self::default() };
        if let Ok(cwd) = std::env::current_dir() {
            sh.vars.insert("PWD".into(), cwd.display().to_string());
        }
        sh.vars.entry("PATH".into()).or_insert_with(|| "/bin:/sbin".into());
        sh
    }

    /// The prompt for the current directory.
    pub fn prompt(&self) -> String {
        let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_else(|_| "?".into());
        format!("\x1b[1;32msovereign\x1b[0m:\x1b[1;34m{cwd}\x1b[0m# ")
    }

    /// Run one input line.
    pub fn run_line(&mut self, line: &str) -> Flow {
        let list = match parse::parse(line) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("sh: syntax error: {e}");
                self.status = 2;
                return Flow::Continue;
            }
        };
        for (conn, pipeline) in &list.items {
            let run = match conn {
                parse::Connector::Seq => true,
                parse::Connector::And => self.status == 0,
                parse::Connector::Or => self.status != 0,
            };
            if run && let Flow::Exit(c) = self.run_pipeline(pipeline) {
                return Flow::Exit(c);
            }
        }
        Flow::Continue
    }

    fn run_pipeline(&mut self, p: &Pipeline) -> Flow {
        let n = p.commands.len();
        let mut input = Input::Terminal;
        let mut status = 0;
        for (i, cmd) in p.commands.iter().enumerate() {
            let last = i + 1 == n;
            let mut assigns = Vec::new();
            let mut args: Vec<String> = Vec::new();
            for w in &cmd.words {
                match &w.assign {
                    Some(name) if args.is_empty() => assigns.push((name.clone(), expand_parts(&w.parts, self))),
                    _ => args.push(expand(w, self)),
                }
            }
            let (mut stdin_file, mut stdout_file) = (None, None);
            let mut failed = false;
            for r in &cmd.redirects {
                let path = expand(&r.target, self);
                let opened = match r.kind {
                    RedirKind::In => File::open(&path).map(|f| stdin_file = Some(f)),
                    RedirKind::Out => File::create(&path).map(|f| stdout_file = Some(f)),
                    RedirKind::Append => {
                        OpenOptions::new().append(true).create(true).open(&path).map(|f| stdout_file = Some(f))
                    }
                };
                if let Err(e) = opened {
                    eprintln!("sh: {path}: {}", builtins::describe(&e));
                    failed = true;
                    break;
                }
            }
            if failed {
                status = 1;
                input = Input::Bytes(Vec::new());
                continue;
            }
            if args.is_empty() {
                // `NAME=value` alone sets shell variables (not inside a pipeline).
                if n == 1 {
                    self.vars.extend(assigns);
                }
                status = 0;
                input = Input::Bytes(Vec::new());
                continue;
            }
            let stdin = match stdin_file {
                Some(f) => Input::File(f),
                None => std::mem::replace(&mut input, Input::Bytes(Vec::new())),
            };
            let stdout = match stdout_file {
                Some(f) => Output::File(f),
                None if last => Output::Terminal,
                None => Output::Capture,
            };
            let stage = match builtins::find(&args[0]) {
                Some(b) => self.run_builtin(b, &args, stdin, stdout),
                None => self.run_external(&args, &assigns, stdin, stdout),
            };
            status = stage.status;
            input = Input::Bytes(stage.captured);
            if n == 1
                && let Some(code) = stage.exit
            {
                self.status = status;
                return Flow::Exit(code);
            }
        }
        self.status = status;
        Flow::Continue
    }

    fn run_builtin(&mut self, b: &builtins::Builtin, args: &[String], stdin: Input, stdout: Output) -> Stage {
        let mut reader: Box<dyn Read> = match stdin {
            Input::Terminal => Box::new(io::stdin()),
            Input::Bytes(b) => Box::new(io::Cursor::new(b)),
            Input::File(f) => Box::new(f),
        };
        let mut captured = Vec::new();
        let mut err = io::stderr();
        let ret: Ret = match stdout {
            Output::Terminal => {
                let mut out = io::stdout();
                let r = (b.run)(self, args, &mut Io { stdin: &mut reader, out: &mut out, err: &mut err });
                let _ = out.flush();
                r
            }
            Output::Capture => (b.run)(self, args, &mut Io { stdin: &mut reader, out: &mut captured, err: &mut err }),
            Output::File(f) => {
                let mut out = io::BufWriter::new(f);
                let r = (b.run)(self, args, &mut Io { stdin: &mut reader, out: &mut out, err: &mut err });
                if let Err(e) = out.flush() {
                    eprintln!("sh: {}: write failed: {}", args[0], builtins::describe(&e));
                }
                r
            }
        };
        Stage { status: ret.status, captured, exit: ret.exit }
    }

    fn run_external(&mut self, args: &[String], assigns: &[(String, String)], stdin: Input, stdout: Output) -> Stage {
        let fail = |status| Stage { status, captured: Vec::new(), exit: None };
        let Some(path) = resolve(&args[0], self.vars.get("PATH").map(String::as_str)) else {
            eprintln!("sh: {}: command not found", args[0]);
            return fail(127);
        };
        let mut cmd = Command::new(&path);
        cmd.arg0(&args[0]).args(&args[1..]).env_clear().envs(&self.vars).envs(assigns.iter().map(|(k, v)| (k, v)));
        let mut feed = None;
        match stdin {
            Input::Terminal => cmd.stdin(Stdio::inherit()),
            Input::Bytes(b) => {
                feed = Some(b);
                cmd.stdin(Stdio::piped())
            }
            Input::File(f) => cmd.stdin(Stdio::from(f)),
        };
        let capture = matches!(stdout, Output::Capture);
        match stdout {
            Output::Terminal => cmd.stdout(Stdio::inherit()),
            Output::Capture => cmd.stdout(Stdio::piped()),
            Output::File(f) => cmd.stdout(Stdio::from(f)),
        };
        if self.interactive {
            // Its own process group, joined before its exec (Aetherion
            // v3.2.1 has real groups: a child inherits ours, and only a
            // live group can take the terminal).
            cmd.process_group(0);
        }
        // Only `virtue-compat` (directly or, for NT sync alone, through
        // `/bin/claude`) is on the line (`caps::line`); every other command
        // starts without NT sync or the W^X opt-in.
        let (spawned, scoped) = caps::line::spawn(path.to_str().unwrap_or(""), || cmd.spawn());
        if let Err(e) = scoped {
            eprintln!("sh: warning: NT sync and W^X opt-in scope around {}: {e}", args[0]);
        }
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                eprintln!("sh: {}: {}", args[0], builtins::describe(&e));
                return fail(if e.kind() == io::ErrorKind::NotFound { 127 } else { 126 });
            }
        };
        if self.interactive {
            // `^C` (the kernel's line discipline, ISIG) now ends the
            // child's group, never the shell (see sdk::console).
            let _ = console::give_to(child.id());
        }
        let writer = match (feed, child.stdin.take()) {
            (Some(bytes), Some(mut pipe)) => Some(std::thread::spawn(move || {
                // A reader that exits early closes the pipe: not an error.
                let _ = pipe.write_all(&bytes);
            })),
            _ => None,
        };
        let mut captured = Vec::new();
        if capture && let Some(mut out) = child.stdout.take() {
            let _ = out.read_to_end(&mut captured);
        }
        let exit = match child.wait() {
            Ok(st) => Exit::from(st),
            Err(e) => {
                eprintln!("sh: {}: wait failed: {e}", args[0]);
                Exit::Code(1)
            }
        };
        if let Some(w) = writer {
            let _ = w.join();
        }
        if let Exit::Signal(s) = exit
            && s != 2
        {
            eprintln!("sh: {}: {}", args[0], signal_name(s).unwrap_or("killed by a signal"));
        }
        Stage { status: exit.status(), captured, exit: None }
    }
}

/// Find a program: a name with `/` is used as is, otherwise the first
/// regular file named so in a `PATH` directory.
pub fn resolve(name: &str, path: Option<&str>) -> Option<PathBuf> {
    if name.contains('/') {
        return Some(PathBuf::from(name));
    }
    path.unwrap_or("/bin:/sbin")
        .split(':')
        .filter(|d| !d.is_empty())
        .map(|d| Path::new(d).join(name))
        .find(|p| p.metadata().is_ok_and(|m| m.is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell() -> Shell {
        let mut sh = Shell::default();
        sh.vars.insert("HOME".into(), "/root".into());
        sh.vars.insert("PATH".into(), "/bin:/usr/bin".into());
        sh
    }

    #[test]
    fn status_and_connectors() {
        let mut sh = shell();
        assert_eq!(sh.run_line("false"), Flow::Continue);
        assert_eq!(sh.status, 1);
        sh.run_line("true && false || true");
        assert_eq!(sh.status, 0);
        sh.run_line("false && true");
        assert_eq!(sh.status, 1);
        sh.run_line("false; true");
        assert_eq!(sh.status, 0);
        sh.run_line("echo 'unterminated");
        assert_eq!(sh.status, 2);
    }

    #[test]
    fn assignments_and_export() {
        let mut sh = shell();
        sh.run_line("A=1 B=two");
        assert_eq!(sh.vars.get("A").map(String::as_str), Some("1"));
        assert_eq!(sh.vars.get("B").map(String::as_str), Some("two"));
        sh.run_line("export C=$B-3; unset A");
        assert_eq!(sh.vars.get("C").map(String::as_str), Some("two-3"));
        assert!(!sh.vars.contains_key("A"));
    }

    #[test]
    fn exit_flows() {
        let mut sh = shell();
        assert_eq!(sh.run_line("exit 7"), Flow::Exit(7));
        assert_eq!(sh.run_line("poweroff"), Flow::Exit(sovereign_sdk::power::EXIT_POWEROFF));
        assert_eq!(sh.run_line("reboot"), Flow::Exit(sovereign_sdk::power::EXIT_REBOOT));
        // Inside a pipeline, `exit` does not end the shell (as in POSIX shells).
        assert_eq!(sh.run_line("echo x | exit 3"), Flow::Continue);
        assert_eq!(sh.status, 3);
        // `false; exit` exits with the last status.
        sh.run_line("false");
        assert_eq!(sh.run_line("exit"), Flow::Exit(1));
    }

    #[test]
    fn pipelines_and_redirects_between_builtins() {
        let dir = std::env::temp_dir().join(format!("sovereign-sh-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let f = dir.join("out.txt");
        let f = f.display();
        let mut sh = shell();
        sh.run_line(&format!("echo alpha > {f}; echo beta >> {f}; echo gamma >> {f}"));
        assert_eq!(std::fs::read_to_string(dir.join("out.txt")).expect("written"), "alpha\nbeta\ngamma\n");
        sh.run_line(&format!("cat {f} | grep a | wc -l > {f}.n"));
        assert_eq!(std::fs::read_to_string(dir.join("out.txt.n")).expect("written").trim(), "3");
        sh.run_line(&format!("grep -v a < {f} > {f}.v"));
        assert_eq!(sh.status, 1, "no line lacks an a");
        sh.run_line(&format!("head -n 1 {f} > {f}.h"));
        assert_eq!(std::fs::read_to_string(dir.join("out.txt.h")).expect("written"), "alpha\n");
        sh.run_line("cat /definitely/not/here");
        assert_eq!(sh.status, 1);
        sh.run_line("echo x > /definitely/not/here");
        assert_eq!(sh.status, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn external_commands() {
        let mut sh = shell();
        sh.run_line("no-such-command-anywhere");
        assert_eq!(sh.status, 127);
        if Path::new("/bin/sh").exists() {
            let dir = std::env::temp_dir().join(format!("sovereign-sh-ext-{}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("temp dir");
            let out = dir.join("o");
            // Builtin output piped into an external program and back.
            sh.run_line(&format!("echo hello | /bin/sh -c 'read x; echo got-$x' | grep got > {}", out.display()));
            assert_eq!(std::fs::read_to_string(&out).expect("written"), "got-hello\n");
            sh.run_line("V=42 /bin/sh -c 'exit $V'");
            assert_eq!(sh.status, 42);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn resolve_paths() {
        assert_eq!(resolve("./x", None), Some(PathBuf::from("./x")));
        assert_eq!(resolve("surely-not-a-program", Some("/bin")), None);
    }
}
