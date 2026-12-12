//! Ctrl+C for foreground programs, read from the USB keyboard's evdev node.
//!
//! Popcorn v3.1.0 delivers Ctrl+C to the terminal as a plain `c` (its HID
//! text mapping drops the Ctrl modifier), so the line discipline's `ISIG`
//! never fires from a USB keyboard. While a foreground program runs, the
//! shell watches `/dev/input/event0` itself and sends the program `SIGINT`.
//! Once it ends, the stray `c` is dropped from the terminal's input.
//! Remove when Popcorn maps Ctrl+letter to control characters
//! (docs/popcorn-upstream-issues.md).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use sovereign_sdk::evdev::{self, InterruptKeys};
use sovereign_sdk::process;

/// How often the watcher polls the keyboard.
const POLL: Duration = Duration::from_millis(20);

/// A running watcher for one foreground process.
#[derive(Debug)]
pub struct Watcher {
    stop: Arc<AtomicBool>,
    fired: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    /// Watch for Ctrl+C on behalf of process `pid`. `None` when there is
    /// no keyboard to watch (nothing else changes then).
    pub fn start(pid: u32) -> Option<Self> {
        let mut dev = evdev::Device::open_nonblocking(evdev::KEYBOARD).ok()?;
        let stop = Arc::new(AtomicBool::new(false));
        let fired = Arc::new(AtomicBool::new(false));
        let (s, f) = (Arc::clone(&stop), Arc::clone(&fired));
        let thread = std::thread::Builder::new()
            .name("ctrl-c".into())
            .spawn(move || {
                let mut keys = InterruptKeys::default();
                while !s.load(Ordering::Relaxed) {
                    match dev.try_next_event() {
                        Ok(Some(ev)) => {
                            if keys.feed(&ev) {
                                eprintln!("^C");
                                f.store(true, Ordering::Relaxed);
                                // ESRCH (it just ended) is fine.
                                let _ = process::interrupt(pid);
                            }
                        }
                        Ok(None) => std::thread::sleep(POLL),
                        Err(_) => return,
                    }
                }
            })
            .ok()?;
        Some(Self { stop, fired, thread: Some(thread) })
    }

    /// Stop watching; whether Ctrl+C was delivered.
    pub fn finish(mut self) -> bool {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.fired.load(Ordering::Relaxed)
    }
}
