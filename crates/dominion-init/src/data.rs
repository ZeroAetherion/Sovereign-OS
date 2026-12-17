// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Unlocking the boot stick's encrypted `/data` volume (`SOVDATA`,
//! Aetherion v4.2.0, `docs/abi/aetherion-data.md`), kept free of system
//! calls so it is host tested.
//!
//! Only a process the kernel starts may unlock it (EXECUTE on capability
//! kind 14 never reaches a forked child), so PID 1 asks for the passphrase
//! on the console, with echo off, after the Angels start and before the
//! first session. Enter alone, end of file, [`PROMPT_TIMEOUT`] without a
//! line, or [`MAX_WRONG`] wrong passphrases leave `/data` locked for this
//! boot: the session starts either way. A wrong passphrase makes the next
//! attempt wait (the kernel's back-off: 1 s, doubling, at most 256 s); init
//! waits it out before it asks again. The passphrase is never logged and
//! is zeroed once used.

use std::io;
use std::time::Duration;

use sovereign_sdk::data::{State, Status, Unlock};

/// How long the prompt waits for a line before the boot goes on.
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(120);
/// Wrong passphrases before init stops asking for this boot.
pub const MAX_WRONG: u32 = 5;
/// The longest wait for the kernel's back-off init sits through.
const MAX_WAIT: Duration = Duration::from_secs(256);

/// The device, as [`unlock_data`] uses it.
pub trait DataDev {
    fn status(&mut self) -> io::Result<Status>;
    fn unlock(&mut self, passphrase: &[u8]) -> io::Result<Unlock>;
}

/// What a prompt came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// A line (without its newline), not empty.
    Line(Vec<u8>),
    /// Enter alone.
    Skip,
    /// Nothing typed within the time limit.
    Timeout,
    /// End of file: no keyboard.
    Eof,
}

/// The console, as [`unlock_data`] uses it.
pub trait Console {
    /// One log line (`dominion-init: ` is added by the caller).
    fn say(&mut self, line: &str);
    /// Ask for a secret line with echo off, waiting at most `timeout`.
    fn ask(&mut self, prompt: &str, timeout: Duration) -> Answer;
    fn sleep(&mut self, d: Duration);
}

/// How the boot left `/data`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// No data volume on the boot stick.
    None,
    /// An unencrypted volume, mounted.
    Plain,
    /// Unlocked now, after `wrong` wrong passphrases.
    Unlocked { wrong: u32 },
    /// It already was (an earlier init, or another process the kernel started).
    AlreadyUnlocked,
    /// Still locked, and why.
    Locked(&'static str),
    /// The device failed.
    Failed(String),
}

/// What the prompt line says.
pub const PROMPT: &str = "dominion-init: /data passphrase: ";

/// Ask for the passphrase and unlock `/data`, if the stick has an
/// encrypted volume that is still locked.
pub fn unlock_data(dev: &mut dyn DataDev, con: &mut dyn Console) -> Outcome {
    let status = match dev.status() {
        Ok(s) => s,
        Err(e) => return Outcome::Failed(format!("status: {e}")),
    };
    match status.state {
        State::None => return Outcome::None,
        State::Plain => return Outcome::Plain,
        State::Unlocked => return Outcome::AlreadyUnlocked,
        State::Locked => {}
    }
    con.say(&format!(
        "/data: SOVDATA holds an encrypted volume; type its passphrase to unlock it (Enter alone, or {} s \
         without typing, leaves it locked this boot)",
        PROMPT_TIMEOUT.as_secs()
    ));
    let mut wrong = 0;
    loop {
        let mut passphrase = match con.ask(PROMPT, PROMPT_TIMEOUT) {
            Answer::Line(p) => p,
            Answer::Skip => return Outcome::Locked("skipped"),
            Answer::Timeout => return Outcome::Locked("no passphrase typed in time"),
            Answer::Eof => return Outcome::Locked("no keyboard (end of file)"),
        };
        let result = attempt(dev, con, &passphrase);
        passphrase.fill(0);
        std::hint::black_box(&passphrase);
        match result {
            Ok(Unlock::Unlocked) => return Outcome::Unlocked { wrong },
            Ok(Unlock::Already) => return Outcome::AlreadyUnlocked,
            Ok(Unlock::NoVolume) => return Outcome::None,
            Ok(Unlock::Rejected) => {
                wrong += 1;
                if wrong >= MAX_WRONG {
                    return Outcome::Locked("too many wrong passphrases");
                }
                let wait = dev.status().map_or(Duration::ZERO, |s| s.retry).min(MAX_WAIT);
                con.say(&format!(
                    "/data: wrong passphrase ({wrong} of {MAX_WRONG}); the next try waits {} s",
                    wait.as_secs_f32().ceil()
                ));
                con.sleep(wait);
            }
            // `attempt` waits a pending back-off out itself.
            Ok(Unlock::Wait) => return Outcome::Failed("unlock: the kernel kept asking to wait".into()),
            Err(e) => return Outcome::Failed(format!("unlock: {e}")),
        }
    }
}

/// One passphrase: if the kernel's back-off has not passed yet (`EAGAIN`,
/// nothing tried), wait it out and send the same passphrase again.
fn attempt(dev: &mut dyn DataDev, con: &mut dyn Console, passphrase: &[u8]) -> io::Result<Unlock> {
    for _ in 0..3 {
        match dev.unlock(passphrase)? {
            Unlock::Wait => {
                let wait = dev.status().map_or(Duration::from_secs(1), |s| s.retry).min(MAX_WAIT);
                con.sleep(wait.max(Duration::from_millis(100)));
            }
            other => return Ok(other),
        }
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "the kernel kept asking to wait"))
}

/// The log line for an outcome.
pub fn describe(o: &Outcome) -> String {
    match o {
        Outcome::None => "/data: no data volume on the boot stick".into(),
        Outcome::Plain => "/data: SOVDATA mounted (unencrypted)".into(),
        Outcome::Unlocked { wrong: 0 } => "/data: unlocked (SOVDATA mounted for every program)".into(),
        Outcome::Unlocked { wrong } => {
            format!("/data: unlocked after {wrong} wrong passphrase(s) (SOVDATA mounted for every program)")
        }
        Outcome::AlreadyUnlocked => "/data: already unlocked".into(),
        Outcome::Locked(why) => format!("/data: left locked this boot ({why})"),
        Outcome::Failed(e) => format!("/data: {e}; left as it is"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dev {
        state: State,
        right: &'static [u8],
        failures: u32,
        busy: u32,
        seen: Vec<Vec<u8>>,
    }

    impl DataDev for Dev {
        fn status(&mut self) -> io::Result<Status> {
            Ok(Status {
                state: self.state,
                failures: self.failures,
                retry: Duration::from_secs(1 << self.failures.min(8)),
            })
        }
        fn unlock(&mut self, p: &[u8]) -> io::Result<Unlock> {
            self.seen.push(p.to_vec());
            if self.busy > 0 {
                self.busy -= 1;
                return Ok(Unlock::Wait);
            }
            if p == self.right {
                self.state = State::Unlocked;
                Ok(Unlock::Unlocked)
            } else {
                self.failures += 1;
                Ok(Unlock::Rejected)
            }
        }
    }

    #[derive(Default)]
    struct Con {
        answers: Vec<Answer>,
        said: Vec<String>,
        slept: Vec<Duration>,
        asked: usize,
    }

    impl Console for Con {
        fn say(&mut self, line: &str) {
            self.said.push(line.into());
        }
        fn ask(&mut self, prompt: &str, timeout: Duration) -> Answer {
            assert_eq!(prompt, PROMPT);
            assert_eq!(timeout, PROMPT_TIMEOUT);
            self.asked += 1;
            if self.answers.is_empty() { Answer::Timeout } else { self.answers.remove(0) }
        }
        fn sleep(&mut self, d: Duration) {
            self.slept.push(d);
        }
    }

    fn dev(state: State) -> Dev {
        Dev { state, right: b"correct horse", failures: 0, busy: 0, seen: Vec::new() }
    }

    fn line(s: &str) -> Answer {
        Answer::Line(s.as_bytes().to_vec())
    }

    #[test]
    fn nothing_to_unlock_asks_nothing() {
        for (state, want) in
            [(State::None, Outcome::None), (State::Plain, Outcome::Plain), (State::Unlocked, Outcome::AlreadyUnlocked)]
        {
            let mut con = Con::default();
            assert_eq!(unlock_data(&mut dev(state), &mut con), want);
            assert_eq!(con.asked, 0);
        }
    }

    #[test]
    fn a_wrong_then_the_right_passphrase() {
        let mut d = dev(State::Locked);
        let mut con = Con { answers: vec![line("wrong"), line("correct horse")], ..Con::default() };
        assert_eq!(unlock_data(&mut d, &mut con), Outcome::Unlocked { wrong: 1 });
        assert_eq!(d.seen, [b"wrong".to_vec(), b"correct horse".to_vec()]);
        assert!(
            con.said.iter().any(|l| l == "/data: wrong passphrase (1 of 5); the next try waits 2 s"),
            "{:?}",
            con.said
        );
        // The kernel's back-off is waited out before the next prompt.
        assert_eq!(con.slept, [Duration::from_secs(2)]);
        // The passphrase is never logged.
        assert!(!con.said.iter().any(|l| l.contains("correct horse") || l.contains("wrong\"")));
        assert_eq!(
            describe(&Outcome::Unlocked { wrong: 1 }),
            "/data: unlocked after 1 wrong passphrase(s) (SOVDATA mounted for every program)"
        );
    }

    #[test]
    fn skip_timeout_and_eof_leave_it_locked() {
        for (a, why) in [
            (Answer::Skip, "skipped"),
            (Answer::Timeout, "no passphrase typed in time"),
            (Answer::Eof, "no keyboard (end of file)"),
        ] {
            let mut d = dev(State::Locked);
            let mut con = Con { answers: vec![a], ..Con::default() };
            assert_eq!(unlock_data(&mut d, &mut con), Outcome::Locked(why));
            assert!(d.seen.is_empty());
        }
        assert_eq!(describe(&Outcome::Locked("skipped")), "/data: left locked this boot (skipped)");
    }

    #[test]
    fn five_wrong_passphrases_end_the_asking() {
        let mut d = dev(State::Locked);
        let mut con = Con { answers: (0..9).map(|_| line("nope")).collect(), ..Con::default() };
        assert_eq!(unlock_data(&mut d, &mut con), Outcome::Locked("too many wrong passphrases"));
        assert_eq!(d.seen.len(), MAX_WRONG as usize);
        assert_eq!(con.asked, MAX_WRONG as usize);
    }

    #[test]
    fn a_pending_back_off_is_waited_out_with_the_same_passphrase() {
        let mut d = dev(State::Locked);
        d.busy = 2;
        let mut con = Con { answers: vec![line("correct horse")], ..Con::default() };
        assert_eq!(unlock_data(&mut d, &mut con), Outcome::Unlocked { wrong: 0 });
        assert_eq!(d.seen.len(), 3);
        assert_eq!(con.asked, 1);
        assert_eq!(con.slept.len(), 2);
    }
}
