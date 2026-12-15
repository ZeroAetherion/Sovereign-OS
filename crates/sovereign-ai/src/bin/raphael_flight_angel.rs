//! `/bin/raphael-flight-angel`: Raphael's dev-only flight recorder
//! (`sovereign_ai::flight`). Only `cargo xtask usb-image --dev-probe`
//! (or `cargo xtask qemu --dev-probe`) puts it and its manifest
//! (`/etc/angels/raphael-flight.angel`) on an image; release images never
//! carry it, and `cargo xtask check` keeps it that way.
//!
//! As an Angel (no arguments) it samples the network bring-up every
//! second for the first two minutes of uptime, then every 15 s, and
//! rewrites `/var/log/sovereign/flight/boot-latest.{json,md}` whenever
//! something changed (at least every 30 s), each file written whole and
//! renamed into place. `--once DIR` takes one sample and writes both files
//! into `DIR`.
//!
//! It keeps only the volume (to write its files) and READ on
//! `/dev/aetherion-net` (to list the NICs); its child scope is empty. It
//! sends nothing anywhere. TODO(PUI-26): also write the boot stick's
//! SOVLOGS partition once Aetherion lets Ring 3 write it.
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use std::{fs, thread};

use sovereign_ai::flight::{self, Angel, Nic, Recorder, Sample};
use sovereign_ai::probe::{self, Live};
use sovereign_sdk::caps::{self, Kind};

const NAME: &str = "raphael-flight-angel";
/// Fast sampling until this uptime.
const FAST_UNTIL_MS: u64 = 120_000;
const FAST: Duration = Duration::from_secs(1);
const SLOW: Duration = Duration::from_secs(15);
/// Rewrite at least this often.
const REFRESH: Duration = Duration::from_secs(30);
/// How long one status question to the net angel may take.
const NET_WAIT: Duration = Duration::from_secs(2);

macro_rules! say {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        let line = format!("{NAME}: {}\n", format_args!($($t)*));
        let _ = std::io::stdout().lock().write_all(line.as_bytes());
    }};
}

const USAGE: &str = "usage: raphael-flight-angel [--once DIR]\n\
  (no option)  Raphael's dev-only flight recorder: samples the network bring-up and keeps\n\
               /var/log/sovereign/flight/boot-latest.json and .md up to date\n\
  --once DIR   one sample, both files written into DIR";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] => {
            narrow();
            serve();
            ExitCode::SUCCESS
        }
        ["--once", dir] => {
            let mut net = NetAsker::default();
            let mut rec = Recorder::new();
            rec.observe(sample(&mut net));
            match write(&rec, Path::new(dir)) {
                Ok(()) => {
                    println!("{NAME}: wrote {dir}/{} and {dir}/{}", flight::JSON_NAME, flight::MD_NAME);
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{NAME}: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        ["-h" | "--help"] => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// Keep the volume (READ | WRITE) and READ on the network device; drop
/// everything else and empty the child scope.
fn narrow() {
    if !caps::supported() {
        say!("kernel capability scopes unavailable");
        return;
    }
    for k in Kind::RESTRICTABLE {
        let keep = match k {
            Kind::Volume => caps::READ | caps::WRITE,
            Kind::Net => caps::READ,
            _ => 0,
        };
        match caps::restrict(k, keep) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(2) => {} // not held
            Err(e) => say!("could not narrow the {} capability: {e}", k.name()),
        }
    }
    if let Err(e) = caps::set_child_scope(None, 0) {
        say!("could not empty the child scope: {e}");
    }
}

fn serve() {
    let dir = PathBuf::from(flight::DIR);
    say!(
        "dev flight recorder (Raphael): recording the network bring-up into {}/{} and {} (RAM root; \
         the stick's {} partition waits on PUI-26)",
        flight::DIR,
        flight::JSON_NAME,
        flight::MD_NAME,
        flight::STICK_PARTITION
    );
    let mut net = NetAsker::default();
    let mut rec = Recorder::new();
    let mut written: Option<Instant> = None;
    let mut last_findings = Vec::new();
    loop {
        let s = sample(&mut net);
        let uptime = s.uptime_ms;
        let events = rec.observe(s);
        for e in &events {
            say!("{:>6} ms  {}", e.at_ms, e.what);
        }
        let findings = rec.findings();
        let changed = !events.is_empty() || findings != last_findings;
        if changed || written.is_none_or(|t| t.elapsed() >= REFRESH) {
            match write(&rec, &dir) {
                Ok(()) => {
                    if written.is_none() {
                        say!("first record written ({} events)", rec.events().len());
                    }
                    written = Some(Instant::now());
                }
                Err(e) => say!("cannot write the record: {e}"),
            }
        }
        if findings != last_findings {
            for f in &findings {
                say!("finding: {f}");
            }
            last_findings = findings;
        }
        thread::sleep(if uptime < FAST_UNTIL_MS { FAST } else { SLOW });
    }
}

/// System uptime in ms (0 if unreadable).
fn uptime_ms() -> u64 {
    fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|u| u.split_whitespace().next()?.parse::<f64>().ok())
        .map_or(0, |s| (s.max(0.0) * 1000.0) as u64)
}

fn sample(net: &mut NetAsker) -> Sample {
    let nics = sovereign_sdk::net::NetDevice::open()
        .and_then(|d| d.nics())
        .map(|list| list.iter().map(Nic::from).collect())
        .map_err(|e| format!("{}: {e}", sovereign_sdk::net::DEVICE));
    let angels = match fs::read_to_string(sovereign_choir::STATUS_PATH) {
        Ok(t) => sovereign_choir::status::parse(&t).map(|r| r.iter().map(Angel::from).collect()),
        Err(e) => Err(format!("{}: {e}", sovereign_choir::STATUS_PATH)),
    };
    Sample { uptime_ms: uptime_ms(), pci: flight::pci_nics(&Live), nics, net: net.ask(), angels }
}

/// Asks the net angel for its status from a helper thread, so a net angel
/// that does not answer never stops the recorder; at most one question is
/// outstanding.
#[derive(Default)]
struct NetAsker {
    pending: Option<(mpsc::Receiver<Result<flight::NetAngel, String>>, Instant)>,
}

impl NetAsker {
    fn ask(&mut self) -> Result<flight::NetAngel, String> {
        let (rx, since) = match self.pending.take() {
            Some(p) => p,
            None => {
                let (tx, rx) = mpsc::channel();
                thread::spawn(move || {
                    let r = sovereign_net::Net::new().status().map(|s| flight::NetAngel::from(&s));
                    let _ = tx.send(r.map_err(|e| e.to_string()));
                });
                (rx, Instant::now())
            }
        };
        match rx.recv_timeout(NET_WAIT) {
            Ok(r) => r,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let waited = since.elapsed().as_secs();
                self.pending = Some((rx, since));
                Err(format!("no answer to a status question (waiting {waited} s)"))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("the status question failed".into()),
        }
    }
}

/// What the image says it is (the dev marker's first line).
fn image() -> String {
    fs::read_to_string(flight::DEV_MARKER)
        .ok()
        .and_then(|t| t.lines().next().map(str::trim).map(str::to_string))
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| "unknown image (no dev-probe marker)".into())
}

/// Write both documents into `dir`, each whole and renamed into place.
fn write(rec: &Recorder, dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let report = probe::collect(&Live);
    let image = image();
    let json = serde_json::to_string_pretty(&rec.json(&image, &report)).map_err(|e| e.to_string())?;
    for (name, text) in [(flight::JSON_NAME, json + "\n"), (flight::MD_NAME, rec.markdown(&image, &report))] {
        let path = dir.join(name);
        let tmp = dir.join(format!(".{name}.tmp"));
        fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
        fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}
