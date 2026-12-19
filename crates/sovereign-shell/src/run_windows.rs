// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The shell's side of `app.session.run_windows`
//! ([`sovereign_bridge::session`]): a double click on a Windows program in
//! Files becomes `virtue-compat run wine --file PATH`, started by the shell
//! (which is on NT sync's line; Files is not).
//!
//! [`Runner`] is the decision, without I/O. A call from anything but
//! [`RUN_WINDOWS_CALLER`] is refused (`-EPERM`), a path
//! [`windows_program`] refuses or a file that is not a Windows program is
//! `-EINVAL`. The first time a program (by its BLAKE3) runs in a boot the
//! person is asked (decision W-S4: the shell's question, not the
//! assistant's and not Michael's gate); once they said yes, it runs again
//! without asking until power-off. The caller is answered at once: 0 when
//! an approved program started, [`RUN_WINDOWS_ASKED`] when the question
//! opened (so no bus call waits for a person's click), `-EIO` when it could
//! not start.

use std::collections::BTreeSet;

use sovereign_bridge::session::{
    EBUSY, EINVAL, EIO, EPERM, RUN_WINDOWS, RUN_WINDOWS_ASKED, RUN_WINDOWS_CALLER, windows_program,
};

use crate::RunQuestion;
use crate::open_url::Caller;

/// A Windows program, as the shell read it from the volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    /// Its absolute path.
    pub path: String,
    /// Its SHA-256, in hexadecimal (shown to the person).
    pub sha256: String,
    /// Its BLAKE3 (what a yes is remembered by).
    pub blake3: [u8; 32],
    /// What it is ("Windows x86-64 console program (PE32+)").
    pub kind: String,
}

/// What the shell has to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Read the program at `path` and pass it to [`Runner::program`].
    Read {
        /// The delivery's token.
        token: u64,
        /// The caller's pid.
        pid: u32,
        /// The path asked for.
        path: String,
    },
    /// Ask the person ([`crate::Shell::ask_run`]), then report it with
    /// [`Runner::asked`] (or [`Runner::ask_failed`]); their answer goes to
    /// [`Runner::answered`].
    Ask(RunQuestion),
    /// Start `virtue-compat run wine --file path`, then pass whether it
    /// started to [`Runner::started`].
    Start {
        /// The delivery's token, while the call is not answered yet.
        token: Option<u64>,
        /// The program.
        path: String,
    },
    /// Answer the caller's call.
    Answer {
        /// The delivery's token.
        token: u64,
        /// 0, or a negative errno.
        result: i64,
    },
    /// A log line.
    Log(String),
}

/// The run calls under way and the programs approved this boot.
#[derive(Debug, Default)]
pub struct Runner {
    approved: BTreeSet<[u8; 32]>,
    asking: Vec<(u64, Program)>,
}

impl Runner {
    /// A call to `app.session.run_windows` with `path` (its field 0).
    pub fn delivery(&mut self, token: u64, caller: &Caller, path: Option<&str>) -> Vec<Step> {
        if caller.exe.as_deref() != Some(RUN_WINDOWS_CALLER) {
            let exe = caller.exe.as_deref().unwrap_or("unknown program");
            return vec![
                Step::Log(format!(
                    "{RUN_WINDOWS}: refused pid {} ({exe}): only {RUN_WINDOWS_CALLER} may ask",
                    caller.pid
                )),
                Step::Answer { token, result: -EPERM },
            ];
        }
        match windows_program(path.unwrap_or_default()) {
            Ok(p) => vec![Step::Read { token, pid: caller.pid, path: p.to_string() }],
            Err(e) => vec![
                Step::Log(format!("{RUN_WINDOWS}: refused for sovereign-files (pid {}): {e}", caller.pid)),
                Step::Answer { token, result: -EINVAL },
            ],
        }
    }

    /// The program call `token` (from `pid`) asked for, read (or why it
    /// could not be read or is not a Windows program). A question the
    /// shell cannot show is reported with [`Runner::ask_failed`].
    pub fn program(&mut self, token: u64, pid: u32, read: Result<Program, String>) -> Vec<Step> {
        let p = match read {
            Ok(p) => p,
            Err(e) => {
                return vec![Step::Log(format!("{RUN_WINDOWS}: {e}")), Step::Answer { token, result: -EINVAL }];
            }
        };
        let mut out =
            vec![Step::Log(format!("{RUN_WINDOWS} for sovereign-files (pid {pid}): {} (sha256 {})", p.path, p.sha256))];
        if self.approved.contains(&p.blake3) {
            out.push(Step::Log(format!("{RUN_WINDOWS}: {} already approved this boot", p.path)));
            out.push(Step::Start { token: Some(token), path: p.path });
            return out;
        }
        let q = RunQuestion { token, path: p.path.clone(), sha256: p.sha256.clone(), kind: p.kind.clone() };
        self.asking.push((token, p));
        out.push(Step::Ask(q));
        out
    }

    /// The question for `token` opened: the call is answered now.
    pub fn asked(&mut self, token: u64) -> Vec<Step> {
        vec![Step::Answer { token, result: RUN_WINDOWS_ASKED }]
    }

    /// The question for `token` could not be shown (too many open).
    pub fn ask_failed(&mut self, token: u64) -> Vec<Step> {
        self.asking.retain(|(t, _)| *t != token);
        vec![
            Step::Log(format!("{RUN_WINDOWS}: {} questions already open; refused", crate::MAX_ASKS)),
            Step::Answer { token, result: -EBUSY },
        ]
    }

    /// The person answered the question for `token`.
    pub fn answered(&mut self, token: u64, run: bool) -> Vec<Step> {
        let Some(i) = self.asking.iter().position(|(t, _)| *t == token) else { return Vec::new() };
        let (_, p) = self.asking.remove(i);
        if run {
            self.approved.insert(p.blake3);
            vec![Step::Log(format!("{RUN_WINDOWS}: approved {}", p.path)), Step::Start { token: None, path: p.path }]
        } else {
            vec![Step::Log(format!("{RUN_WINDOWS}: cancelled {}", p.path))]
        }
    }

    /// A [`Step::Start`] for `token` started (`ok`) or did not: the
    /// call's answer, if it is not answered yet.
    pub fn started(token: Option<u64>, ok: bool) -> Vec<Step> {
        token.map(|token| Step::Answer { token, result: if ok { 0 } else { -EIO } }).into_iter().collect()
    }

    /// Questions open.
    pub fn asking(&self) -> usize {
        self.asking.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(pid: u32) -> Caller {
        Caller { pid, exe: Some(RUN_WINDOWS_CALLER.into()), parent: None }
    }

    fn program(path: &str, b: u8) -> Program {
        Program {
            path: path.into(),
            sha256: "ab".repeat(32),
            blake3: [b; 32],
            kind: "Windows x86-64 console program (PE32+)".into(),
        }
    }

    #[test]
    fn only_files_with_a_windows_program() {
        let mut r = Runner::default();
        let other = Caller { pid: 9, exe: Some("/bin/sovereign-sh".into()), parent: None };
        let s = r.delivery(1, &other, Some("/home/user/win-hello.exe"));
        assert_eq!(s.last(), Some(&Step::Answer { token: 1, result: -EPERM }));
        for bad in [None, Some("win-hello.exe"), Some("/home/user/notes.txt"), Some("/home/../x.exe")] {
            assert_eq!(
                r.delivery(2, &files(5), bad).last(),
                Some(&Step::Answer { token: 2, result: -EINVAL }),
                "{bad:?}"
            );
        }
        assert_eq!(
            r.delivery(3, &files(5), Some("/home/user/win-hello.exe")),
            [Step::Read { token: 3, pid: 5, path: "/home/user/win-hello.exe".into() }]
        );
        let s = r.program(3, 5, Err("/home/user/win-hello.exe: not a Windows program (no MZ header)".into()));
        assert_eq!(s.last(), Some(&Step::Answer { token: 3, result: -EINVAL }));
    }

    #[test]
    fn asked_once_a_boot_per_program() {
        let mut r = Runner::default();
        let p = program("/home/user/win-hello.exe", 1);
        let s = r.program(4, 5, Ok(p.clone()));
        assert!(
            matches!(&s[0], Step::Log(l) if l == &format!("{RUN_WINDOWS} for sovereign-files (pid 5): /home/user/win-hello.exe (sha256 {})", p.sha256))
        );
        assert!(matches!(s.last(), Some(Step::Ask(q)) if q.token == 4 && q.path == p.path));
        assert_eq!(r.asking(), 1);
        // The call is answered as the question opens, never after a click.
        assert_eq!(r.asked(4), [Step::Answer { token: 4, result: RUN_WINDOWS_ASKED }]);
        // Cancelled: nothing more on the bus; asked again next time.
        assert!(r.answered(4, false).iter().all(|s| matches!(s, Step::Log(_))));
        assert!(matches!(r.program(5, 5, Ok(p.clone())).last(), Some(Step::Ask(_))));
        // Approved: started, and not asked again for the same bytes.
        assert_eq!(r.answered(5, true).last(), Some(&Step::Start { token: None, path: p.path.clone() }));
        assert_eq!(r.answered(5, true), [], "answered once");
        assert_eq!(Runner::started(None, true), []);
        let s = r.program(6, 5, Ok(p.clone()));
        assert_eq!(s.last(), Some(&Step::Start { token: Some(6), path: p.path.clone() }));
        assert!(matches!(&s[1], Step::Log(l) if l.ends_with("already approved this boot")));
        // The same path with other bytes is another program.
        assert!(matches!(r.program(7, 5, Ok(program("/home/user/win-hello.exe", 2))).last(), Some(Step::Ask(_))));
        assert_eq!(r.ask_failed(7).last(), Some(&Step::Answer { token: 7, result: -EBUSY }));
        assert_eq!(r.asking(), 0);
        assert_eq!(Runner::started(Some(8), true), [Step::Answer { token: 8, result: 0 }]);
        assert_eq!(Runner::started(Some(8), false), [Step::Answer { token: 8, result: -EIO }]);
    }
}
