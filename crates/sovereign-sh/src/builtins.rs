// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Built-in commands. The Phase 1 root volume carries no coreutils, so the
//! everyday tools live here.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::FileTypeExt;
use std::time::Duration;

use sovereign_sdk::power::PowerAction;
use sovereign_sdk::session::Handoff;
use sovereign_sdk::{console, evdev, power, sysinfo};

use crate::exec::{Shell, resolve};

/// A builtin's standard streams.
pub struct Io<'a> {
    /// Standard input.
    pub stdin: &'a mut dyn Read,
    /// Standard output.
    pub out: &'a mut dyn Write,
    /// Standard error.
    pub err: &'a mut dyn Write,
}

impl std::fmt::Debug for Io<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Io { .. }")
    }
}

/// A builtin's result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ret {
    /// Exit status.
    pub status: i32,
    /// `Some(code)`: the shell should exit with `code`.
    pub exit: Option<i32>,
}

const OK: Ret = Ret { status: 0, exit: None };
const FAIL: Ret = Ret { status: 1, exit: None };
const USAGE: Ret = Ret { status: 2, exit: None };

/// A built-in command.
#[derive(Debug)]
pub struct Builtin {
    /// Name.
    pub name: &'static str,
    /// Usage line for `help`.
    pub usage: &'static str,
    /// Entry point.
    pub run: fn(&mut Shell, &[String], &mut Io<'_>) -> Ret,
}

/// Every builtin, in `help` order.
pub const BUILTINS: &[Builtin] = &[
    Builtin { name: "help", usage: "help                  this list", run: help },
    Builtin { name: "cd", usage: "cd [DIR]              change directory (default $HOME)", run: cd },
    Builtin { name: "pwd", usage: "pwd                   print the working directory", run: pwd },
    Builtin { name: "ls", usage: "ls [-a] [-l] [PATH..] list directory contents", run: ls },
    Builtin { name: "cat", usage: "cat [FILE..]          print files (or stdin)", run: cat },
    Builtin { name: "echo", usage: "echo [-n] [ARG..]     print arguments", run: echo },
    Builtin { name: "mkdir", usage: "mkdir [-p] DIR..      make directories", run: mkdir },
    Builtin { name: "rm", usage: "rm [-r] [-f] PATH..   remove files or trees", run: rm },
    Builtin { name: "touch", usage: "touch FILE..          create empty files", run: touch },
    Builtin { name: "grep", usage: "grep [-i] [-v] TEXT [FILE..]  lines containing TEXT", run: grep },
    Builtin { name: "wc", usage: "wc [-l] [FILE..]      count lines, words, bytes", run: wc },
    Builtin { name: "head", usage: "head [-n N] [FILE]    first N lines (default 10)", run: head },
    Builtin { name: "env", usage: "env                   list variables", run: env },
    Builtin { name: "export", usage: "export [NAME=VALUE..] set (and list) variables", run: export },
    Builtin { name: "unset", usage: "unset NAME..          remove variables", run: unset },
    Builtin { name: "type", usage: "type NAME..           builtin or program path", run: type_ },
    Builtin { name: "ps", usage: "ps                    list processes", run: ps },
    Builtin { name: "uname", usage: "uname [-a|-s|-n|-r|-v|-m]  kernel information", run: uname },
    Builtin { name: "free", usage: "free                  memory usage", run: free },
    Builtin { name: "uptime", usage: "uptime                time since boot", run: uptime },
    Builtin { name: "sleep", usage: "sleep SECONDS         pause", run: sleep },
    Builtin { name: "keytest", usage: "keytest               show USB keyboard key codes (Esc ends)", run: keytest },
    Builtin { name: "clear", usage: "clear                 clear the screen", run: clear },
    Builtin { name: "stty", usage: "stty size             terminal rows and columns", run: stty },
    Builtin { name: "sync", usage: "sync                  flush the volume", run: sync },
    Builtin { name: "true", usage: "true                  status 0", run: |_, _, _| OK },
    Builtin { name: "false", usage: "false                 status 1", run: |_, _, _| FAIL },
    Builtin { name: "exit", usage: "exit [N]              leave the shell (init starts a new one)", run: exit },
    Builtin { name: "poweroff", usage: "poweroff              sync and power off", run: poweroff },
    Builtin { name: "reboot", usage: "reboot                sync and restart", run: reboot },
    Builtin { name: "desktop", usage: "desktop               leave the shell for the graphical desktop", run: desktop },
];

/// Look a builtin up by name.
pub fn find(name: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|b| b.name == name)
}

/// An I/O error in a few words (`No such file or directory`, ...).
pub fn describe(e: &io::Error) -> String {
    let s = e.to_string();
    // std appends " (os error N)"; drop it for terse messages.
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

/// Split leading `-xyz` flags (until `--` or the first operand) from operands.
fn flags(args: &[String]) -> (String, Vec<&str>) {
    let mut f = String::new();
    let mut rest = Vec::new();
    let mut done = false;
    for a in args {
        if !done && a == "--" {
            done = true;
        } else if !done && a.len() > 1 && a.starts_with('-') && rest.is_empty() {
            f.push_str(&a[1..]);
        } else {
            rest.push(a.as_str());
        }
    }
    (f, rest)
}

/// Report `msg` for builtin `name` on stderr.
fn complain(io: &mut Io<'_>, name: &str, msg: impl std::fmt::Display) {
    let _ = writeln!(io.err, "{name}: {msg}");
}

/// Every line of `files`, or of stdin when there are none. Unreadable files
/// are reported and make `ok` false.
fn for_each_line(io: &mut Io<'_>, name: &str, files: &[&str], mut f: impl FnMut(&str, &mut dyn Write) -> bool) -> bool {
    let mut ok = true;
    let mut run = |reader: &mut dyn BufRead, out: &mut dyn Write| {
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => return true,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&buf);
                    if !f(line.trim_end_matches('\n'), out) {
                        return false;
                    }
                }
            }
        }
    };
    if files.is_empty() {
        let mut r = BufReader::new(&mut *io.stdin);
        run(&mut r, io.out);
        return ok;
    }
    for path in files {
        match fs::File::open(path) {
            Ok(file) => {
                if !run(&mut BufReader::new(file), io.out) {
                    break;
                }
            }
            Err(e) => {
                complain(io, name, format_args!("{path}: {}", describe(&e)));
                ok = false;
            }
        }
    }
    ok
}

fn help(_: &mut Shell, _: &[String], io: &mut Io<'_>) -> Ret {
    let _ = writeln!(io.out, "sovereign-sh {}: built-in commands", crate::VERSION);
    for b in BUILTINS {
        let _ = writeln!(io.out, "  {}", b.usage);
    }
    let _ = writeln!(
        io.out,
        "syntax: 'quotes' \"$VAR ${{VAR}} $?\" ~  a | b  < in  > out  >> out  a; b  a && b  a || b  NAME=value\n\
         other programs are found in $PATH (/bin:/sbin).\n\
         keys: ^C interrupts a running program, ^U erases the line, ^D on an empty line leaves the shell."
    );
    OK
}

fn cd(sh: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    let target = match args.get(1) {
        Some(d) => d.clone(),
        None => sh.vars.get("HOME").cloned().unwrap_or_else(|| "/".into()),
    };
    match std::env::set_current_dir(&target) {
        Ok(()) => {
            if let Ok(cwd) = std::env::current_dir() {
                sh.vars.insert("PWD".into(), cwd.display().to_string());
            }
            OK
        }
        Err(e) => {
            complain(io, "cd", format_args!("{target}: {}", describe(&e)));
            FAIL
        }
    }
}

fn pwd(_: &mut Shell, _: &[String], io: &mut Io<'_>) -> Ret {
    match std::env::current_dir() {
        Ok(p) => {
            let _ = writeln!(io.out, "{}", p.display());
            OK
        }
        Err(e) => {
            complain(io, "pwd", describe(&e));
            FAIL
        }
    }
}

fn type_char(ft: fs::FileType) -> char {
    if ft.is_dir() {
        'd'
    } else if ft.is_symlink() {
        'l'
    } else if ft.is_char_device() {
        'c'
    } else if ft.is_block_device() {
        'b'
    } else if ft.is_fifo() {
        'p'
    } else if ft.is_socket() {
        's'
    } else {
        '-'
    }
}

fn ls(_: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    let (f, mut paths) = flags(&args[1..]);
    if let Some(bad) = f.chars().find(|c| !matches!(c, 'a' | 'l' | '1')) {
        complain(io, "ls", format_args!("unknown option -{bad}"));
        return USAGE;
    }
    let (all, long) = (f.contains('a'), f.contains('l'));
    if paths.is_empty() {
        paths.push(".");
    }
    let width = console::size().map_or(80, |(c, _)| usize::from(c));
    let mut status = OK;
    let many = paths.len() > 1;
    for (i, path) in paths.iter().enumerate() {
        let meta = match fs::metadata(path) {
            Ok(m) => m,
            Err(e) => {
                complain(io, "ls", format_args!("{path}: {}", describe(&e)));
                status = FAIL;
                continue;
            }
        };
        // (name, type, size)
        let mut entries: Vec<(String, char, u64)> = Vec::new();
        if meta.is_dir() {
            match fs::read_dir(path) {
                Ok(rd) => {
                    for e in rd.flatten() {
                        let name = e.file_name().to_string_lossy().into_owned();
                        if !all && name.starts_with('.') {
                            continue;
                        }
                        let (t, size) = e.metadata().map_or(('?', 0), |m| (type_char(m.file_type()), m.len()));
                        entries.push((name, t, size));
                    }
                }
                Err(e) => {
                    complain(io, "ls", format_args!("{path}: {}", describe(&e)));
                    status = FAIL;
                    continue;
                }
            }
            entries.sort();
            if many {
                let _ = writeln!(io.out, "{}{path}:", if i > 0 { "\n" } else { "" });
            }
        } else {
            entries.push(((*path).to_string(), type_char(meta.file_type()), meta.len()));
        }
        if long || f.contains('1') {
            for (name, t, size) in &entries {
                if long {
                    let _ = writeln!(io.out, "{t} {size:>10}  {name}{}", if *t == 'd' { "/" } else { "" });
                } else {
                    let _ = writeln!(io.out, "{name}");
                }
            }
            continue;
        }
        // Short form: columns as wide as the longest name.
        let names: Vec<String> =
            entries.iter().map(|(n, t, _)| if *t == 'd' { format!("{n}/") } else { n.clone() }).collect();
        let col = names.iter().map(|n| n.chars().count()).max().unwrap_or(0) + 2;
        let per_line = (width / col.max(1)).max(1);
        for row in names.chunks(per_line) {
            let line: String = row.iter().map(|n| format!("{n:<col$}")).collect();
            let _ = writeln!(io.out, "{}", line.trim_end());
        }
    }
    status
}

fn cat(_: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    if args.len() == 1 {
        return match io::copy(io.stdin, io.out) {
            Ok(_) => OK,
            Err(e) => {
                complain(io, "cat", describe(&e));
                FAIL
            }
        };
    }
    let mut status = OK;
    for path in &args[1..] {
        match fs::read(path) {
            Ok(data) => {
                let _ = io.out.write_all(&data);
            }
            Err(e) => {
                complain(io, "cat", format_args!("{path}: {}", describe(&e)));
                status = FAIL;
            }
        }
    }
    status
}

fn echo(_: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    let (newline, words) = match args.get(1).map(String::as_str) {
        Some("-n") => (false, &args[2..]),
        _ => (true, &args[1..]),
    };
    let _ = write!(io.out, "{}{}", words.join(" "), if newline { "\n" } else { "" });
    OK
}

fn mkdir(_: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    let (f, dirs) = flags(&args[1..]);
    if dirs.is_empty() {
        complain(io, "mkdir", "missing directory name");
        return USAGE;
    }
    let mut status = OK;
    for d in dirs {
        let r = if f.contains('p') { fs::create_dir_all(d) } else { fs::create_dir(d) };
        if let Err(e) = r {
            complain(io, "mkdir", format_args!("{d}: {}", describe(&e)));
            status = FAIL;
        }
    }
    status
}

fn rm(_: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    let (f, paths) = flags(&args[1..]);
    let (recursive, force) = (f.contains('r') || f.contains('R'), f.contains('f'));
    if paths.is_empty() && !force {
        complain(io, "rm", "missing operand");
        return USAGE;
    }
    let mut status = OK;
    for p in paths {
        if matches!(p, "/" | "." | "..") {
            complain(io, "rm", format_args!("refusing to remove {p}"));
            status = FAIL;
            continue;
        }
        let r = match fs::symlink_metadata(p) {
            Ok(m) if m.is_dir() && recursive => fs::remove_dir_all(p),
            Ok(m) if m.is_dir() => Err(io::Error::other("is a directory (use -r)")),
            Ok(_) => fs::remove_file(p),
            Err(e) => Err(e),
        };
        match r {
            Ok(()) => {}
            Err(e) if force && e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                complain(io, "rm", format_args!("{p}: {}", describe(&e)));
                status = FAIL;
            }
        }
    }
    status
}

fn touch(_: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    if args.len() < 2 {
        complain(io, "touch", "missing file name");
        return USAGE;
    }
    let mut status = OK;
    for p in &args[1..] {
        if let Err(e) = fs::OpenOptions::new().create(true).append(true).open(p) {
            complain(io, "touch", format_args!("{p}: {}", describe(&e)));
            status = FAIL;
        }
    }
    status
}

fn grep(_: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    let (f, rest) = flags(&args[1..]);
    let Some((pattern, files)) = rest.split_first() else {
        complain(io, "grep", "usage: grep [-i] [-v] TEXT [FILE..]");
        return USAGE;
    };
    let (ci, invert) = (f.contains('i'), f.contains('v'));
    let needle = if ci { pattern.to_lowercase() } else { (*pattern).to_string() };
    let mut matched = false;
    let ok = for_each_line(io, "grep", files, |line, out| {
        let hit = if ci { line.to_lowercase().contains(&needle) } else { line.contains(&needle) };
        if hit != invert {
            matched = true;
            let _ = writeln!(out, "{line}");
        }
        true
    });
    match (ok, matched) {
        (false, _) => USAGE,
        (true, true) => OK,
        (true, false) => FAIL,
    }
}

fn wc(_: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    let (f, files) = flags(&args[1..]);
    let mut data = Vec::new();
    let mut status = OK;
    if files.is_empty() {
        let _ = io.stdin.read_to_end(&mut data);
    } else {
        for p in &files {
            match fs::read(p) {
                Ok(d) => data.extend_from_slice(&d),
                Err(e) => {
                    complain(io, "wc", format_args!("{p}: {}", describe(&e)));
                    status = FAIL;
                }
            }
        }
    }
    let lines = data.iter().filter(|&&b| b == b'\n').count();
    if f.contains('l') {
        let _ = writeln!(io.out, "{lines}");
    } else {
        let words = String::from_utf8_lossy(&data).split_whitespace().count();
        let _ = writeln!(io.out, "{lines} {words} {}", data.len());
    }
    status
}

fn head(_: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    let mut n = 10usize;
    let mut files = Vec::new();
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        if a == "-n" {
            match it.next().and_then(|v| v.parse().ok()) {
                Some(v) => n = v,
                None => {
                    complain(io, "head", "-n needs a number");
                    return USAGE;
                }
            }
        } else {
            files.push(a.as_str());
        }
    }
    let mut left = n;
    let ok = for_each_line(io, "head", &files, |line, out| {
        if left == 0 {
            return false;
        }
        left -= 1;
        let _ = writeln!(out, "{line}");
        true
    });
    if ok { OK } else { FAIL }
}

fn env(sh: &mut Shell, _: &[String], io: &mut Io<'_>) -> Ret {
    for (k, v) in &sh.vars {
        let _ = writeln!(io.out, "{k}={v}");
    }
    OK
}

fn export(sh: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    if args.len() == 1 {
        for (k, v) in &sh.vars {
            let _ = writeln!(io.out, "export {k}={v}");
        }
        return OK;
    }
    let mut status = OK;
    for a in &args[1..] {
        let (name, value) = a.split_once('=').map_or((a.as_str(), None), |(n, v)| (n, Some(v)));
        if !crate::parse::is_name(name) {
            complain(io, "export", format_args!("{name}: not a valid name"));
            status = FAIL;
            continue;
        }
        match value {
            Some(v) => {
                sh.vars.insert(name.into(), v.into());
            }
            None => {
                sh.vars.entry(name.into()).or_default();
            }
        }
    }
    status
}

fn unset(sh: &mut Shell, args: &[String], _: &mut Io<'_>) -> Ret {
    for a in &args[1..] {
        sh.vars.remove(a);
    }
    OK
}

fn type_(sh: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    let mut status = OK;
    for name in &args[1..] {
        if find(name).is_some() {
            let _ = writeln!(io.out, "{name} is a shell builtin");
        } else if let Some(p) = resolve(name, sh.vars.get("PATH").map(String::as_str)).filter(|p| p.is_file()) {
            let _ = writeln!(io.out, "{name} is {}", p.display());
        } else {
            complain(io, "type", format_args!("{name}: not found"));
            status = FAIL;
        }
    }
    status
}

fn ps(_: &mut Shell, _: &[String], io: &mut Io<'_>) -> Ret {
    let _ = writeln!(io.out, "  PID  PPID S COMMAND");
    for p in sysinfo::processes() {
        let _ = writeln!(io.out, "{:>5} {:>5} {} {}", p.pid, p.ppid, p.state, p.comm);
    }
    OK
}

fn uname(_: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    let (f, _) = flags(&args[1..]);
    let u = sysinfo::uname();
    let f = if f.is_empty() { "s".to_string() } else { f };
    if f.contains('a') {
        let _ = writeln!(io.out, "{} {} {} {} {}", u.sysname, u.nodename, u.release, u.version, u.machine);
        return OK;
    }
    let mut parts = Vec::new();
    for c in f.chars() {
        parts.push(match c {
            's' => &u.sysname,
            'n' => &u.nodename,
            'r' => &u.release,
            'v' => &u.version,
            'm' => &u.machine,
            other => {
                complain(io, "uname", format_args!("unknown option -{other}"));
                return USAGE;
            }
        });
    }
    let _ = writeln!(io.out, "{}", parts.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" "));
    OK
}

fn free(_: &mut Shell, _: &[String], io: &mut Io<'_>) -> Ret {
    match sysinfo::read_meminfo() {
        Some(m) => {
            let mib = |k: u64| k / 1024;
            let _ = writeln!(io.out, "          total       used       free  available  (MiB)");
            let _ = writeln!(
                io.out,
                "Mem: {:>10} {:>10} {:>10} {:>10}",
                mib(m.total_kib),
                mib(m.total_kib.saturating_sub(m.free_kib)),
                mib(m.free_kib),
                mib(m.available_kib)
            );
            OK
        }
        None => {
            complain(io, "free", "/proc/meminfo unavailable");
            FAIL
        }
    }
}

fn uptime(_: &mut Shell, _: &[String], io: &mut Io<'_>) -> Ret {
    match sysinfo::read_uptime() {
        Some(d) => {
            let _ = writeln!(io.out, "up {}", sysinfo::format_uptime(d));
            OK
        }
        None => {
            complain(io, "uptime", "/proc/uptime unavailable");
            FAIL
        }
    }
}

fn sleep(_: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    match args.get(1).and_then(|s| s.parse::<f64>().ok()).filter(|s| s.is_finite() && *s >= 0.0) {
        Some(s) => {
            std::thread::sleep(Duration::from_secs_f64(s.min(86_400.0)));
            OK
        }
        None => {
            complain(io, "sleep", "usage: sleep SECONDS");
            USAGE
        }
    }
}

fn keytest(_: &mut Shell, _: &[String], io: &mut Io<'_>) -> Ret {
    let mut dev = match evdev::Device::open(evdev::KEYBOARD) {
        Ok(d) => d,
        Err(e) => {
            complain(io, "keytest", format_args!("{}: {}", evdev::KEYBOARD, describe(&e)));
            return FAIL;
        }
    };
    let _ = writeln!(io.out, "keytest: press keys on the USB keyboard; Esc ends");
    let _ = io.out.flush();
    let status = loop {
        match dev.next_event() {
            Ok(ev) if ev.is_key_press() => {
                let _ = writeln!(io.out, "key {:>3} pressed at {}.{:06}", ev.code, ev.sec, ev.usec);
                let _ = io.out.flush();
                if ev.code == evdev::KEY_ESC {
                    break OK;
                }
            }
            Ok(_) => {}
            Err(e) => {
                complain(io, "keytest", describe(&e));
                break FAIL;
            }
        }
    };
    // The terminal saw the same keys: drop them so they don't reach the prompt.
    let _ = console::discard_input();
    status
}

fn clear(_: &mut Shell, _: &[String], io: &mut Io<'_>) -> Ret {
    let _ = io.out.write_all(console::CLEAR.as_bytes());
    OK
}

fn stty(_: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    if args.len() > 2 || args.get(1).is_some_and(|a| a != "size") {
        complain(io, "stty", "usage: stty size");
        return USAGE;
    }
    match console::size() {
        // `stty size` prints "ROWS COLUMNS".
        Some((cols, rows)) => {
            let _ = writeln!(io.out, "{rows} {cols}");
            OK
        }
        None => {
            complain(io, "stty", "standard input is not a terminal");
            FAIL
        }
    }
}

fn sync(_: &mut Shell, _: &[String], _: &mut Io<'_>) -> Ret {
    power::sync();
    OK
}

fn exit(sh: &mut Shell, args: &[String], io: &mut Io<'_>) -> Ret {
    let code = match args.get(1) {
        None => sh.status,
        Some(a) => match a.parse::<i32>() {
            Ok(c) => c & 0xff,
            Err(_) => {
                complain(io, "exit", format_args!("{a}: numeric argument required"));
                2
            }
        },
    };
    Ret { status: code, exit: Some(code) }
}

/// Set by `sovereign-terminal` for the shell it runs in a window.
pub const IN_TERMINAL: &str = "SOVEREIGN_TERMINAL";

/// Exit with the hand-off code init maps to `h` (200-203). A shell in a
/// terminal window is not init's session: there the request is refused
/// (the desktop's Apps menu has power off, restart and the console).
fn request(sh: &Shell, name: &str, h: Handoff, io: &mut Io<'_>) -> Ret {
    if sh.vars.get(IN_TERMINAL).is_some_and(|v| !v.is_empty()) {
        complain(io, name, "this shell runs in a terminal window; use the Apps menu");
        return Ret { status: 1, exit: None };
    }
    let what = match h {
        Handoff::Power(a) => a.to_string(),
        other => format!("start the {other}"),
    };
    let _ = writeln!(io.out, "sh: asking init to {what}");
    let code = h.exit_code();
    Ret { status: code, exit: Some(code) }
}

fn poweroff(sh: &mut Shell, _: &[String], io: &mut Io<'_>) -> Ret {
    request(sh, "poweroff", Handoff::Power(PowerAction::PowerOff), io)
}

fn reboot(sh: &mut Shell, _: &[String], io: &mut Io<'_>) -> Ret {
    request(sh, "reboot", Handoff::Power(PowerAction::Reboot), io)
}

fn desktop(sh: &mut Shell, _: &[String], io: &mut Io<'_>) -> Ret {
    request(sh, "desktop", Handoff::Desktop, io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Run builtin `line` (split on spaces) with `input`; (status, stdout, stderr).
    fn run(line: &str, input: &str) -> (i32, String, String) {
        let args: Vec<String> = line.split(' ').map(String::from).collect();
        let b = find(&args[0]).expect("builtin");
        let mut sh = Shell::default();
        let mut stdin = io::Cursor::new(input.as_bytes().to_vec());
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let r = (b.run)(&mut sh, &args, &mut Io { stdin: &mut stdin, out: &mut out, err: &mut err });
        (r.status, String::from_utf8_lossy(&out).into_owned(), String::from_utf8_lossy(&err).into_owned())
    }

    #[test]
    fn table_is_consistent() {
        let mut names: Vec<_> = BUILTINS.iter().map(|b| b.name).collect();
        for b in BUILTINS {
            assert!(b.usage.starts_with(b.name), "{}", b.name);
        }
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), BUILTINS.len(), "duplicate builtin");
    }

    #[test]
    fn text_tools() {
        assert_eq!(run("echo a b", ""), (0, "a b\n".into(), String::new()));
        assert_eq!(run("echo -n x", "").1, "x");
        assert_eq!(run("grep b", "abc\nxyz\nbcd\n"), (0, "abc\nbcd\n".into(), String::new()));
        assert_eq!(run("grep -v b", "abc\nxyz\n").1, "xyz\n");
        assert_eq!(run("grep -i ABC", "abc\n").1, "abc\n");
        assert_eq!(run("grep q", "abc\n").0, 1);
        assert_eq!(run("grep", "").0, 2);
        assert_eq!(run("wc", "one two\nthree\n").1, "2 3 14\n");
        assert_eq!(run("wc -l", "a\nb\nc\n").1, "3\n");
        assert_eq!(run("head -n 2", "1\n2\n3\n").1, "1\n2\n");
        assert_eq!(run("head -n x", "").0, 2);
        assert_eq!(run("cat", "piped\n").1, "piped\n");
    }

    #[test]
    fn errors_are_reported() {
        let (st, _, err) = run("cat /no/such/file", "");
        assert_eq!(st, 1);
        assert!(err.contains("/no/such/file"), "{err}");
        assert!(!err.contains("os error"), "{err}");
        assert_eq!(run("rm /", "").0, 1);
        assert_eq!(run("rm -f /no/such/file", "").0, 0);
        assert_eq!(run("ls -z", "").0, 2);
        assert_eq!(run("sleep x", "").0, 2);
        assert_eq!(run("exit nope", "").0, 2);
        assert_eq!(run("export 1bad=x", "").0, 1);
    }

    #[test]
    fn files_and_dirs() {
        let dir = std::env::temp_dir().join(format!("sovereign-sh-builtins-{}", std::process::id()));
        let d = dir.display().to_string();
        assert_eq!(run(&format!("mkdir -p {d}/a/b"), "").0, 0);
        assert_eq!(run(&format!("touch {d}/a/f {d}/.hidden"), "").0, 0);
        let (st, out, _) = run(&format!("ls {d}/a"), "");
        assert_eq!(st, 0);
        assert!(out.contains("b/") && out.contains('f'), "{out}");
        assert!(!run(&format!("ls {d}"), "").1.contains(".hidden"));
        assert!(run(&format!("ls -a {d}"), "").1.contains(".hidden"));
        let long = run(&format!("ls -l {d}/a"), "").1;
        assert!(long.lines().any(|l| l.starts_with('d') && l.ends_with("b/")), "{long}");
        assert_eq!(run(&format!("rm {d}/a"), "").0, 1, "directory without -r");
        assert_eq!(run(&format!("rm -r {d}"), "").0, 0);
        assert!(!Path::new(&d).exists());
    }

    #[test]
    fn power_requests() {
        assert_eq!(run("poweroff", "").0, sovereign_sdk::power::EXIT_POWEROFF);
        assert_eq!(run("reboot", "").0, sovereign_sdk::power::EXIT_REBOOT);
        let (status, out, _) = run("desktop", "");
        assert_eq!(status, sovereign_sdk::session::EXIT_DESKTOP);
        assert_eq!(out, "sh: asking init to start the desktop session\n");
        assert_eq!(run("exit 300", "").0, 300 & 0xff);
        // In a terminal window the session belongs to the desktop.
        let b = find("poweroff").expect("builtin");
        let mut sh = Shell::default();
        sh.vars.insert(IN_TERMINAL.into(), "1".into());
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut stdin = io::Cursor::new(Vec::new());
        let r = (b.run)(&mut sh, &["poweroff".into()], &mut Io { stdin: &mut stdin, out: &mut out, err: &mut err });
        assert_eq!((r.status, r.exit), (1, None));
        assert_eq!(
            String::from_utf8_lossy(&err),
            "poweroff: this shell runs in a terminal window; use the Apps menu\n"
        );
    }

    #[test]
    fn flag_splitting() {
        let a: Vec<String> = ["-rf", "x", "-y", "--", "-z"].map(String::from).to_vec();
        let (f, rest) = flags(&a);
        assert_eq!(f, "rf");
        assert_eq!(rest, ["x", "-y", "-z"]);
    }
}
