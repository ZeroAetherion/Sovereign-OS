// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `fstest`: calls the `app.fs.*` intents from the command line (the smoke
//! test runs it on the guest).
//!
//! ```text
//! fstest search WORDS [LIMIT]   hits from uriel-index-angel, each hash checked again
//! fstest status                 what the index holds
//! fstest open [TITLE]           ask the user for a file (an Open dialog)
//! fstest save [NAME]            ask the user where to save (a Save dialog)
//! ```

#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::time::Duration;

use sovereign_fs_ux::index::verify;
use sovereign_fs_ux::intents::{self, MAX_HITS, OPEN, SAVE, SEARCH, STATUS};
use sovereign_fs_ux::policy::Policy;
use sovereign_sdk::bus::{Bus, Field, Value};

/// How long a search or status may take.
const QUICK: Duration = Duration::from_secs(10);
/// How long the user has to answer a dialog.
const DIALOG: Duration = Duration::from_secs(600);

fn usage() -> ExitCode {
    eprintln!("usage: fstest search WORDS [LIMIT] | status | open [TITLE] | save [NAME]");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else { return usage() };
    let mut bus = match Bus::open() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("fstest: {}: {e}", sovereign_sdk::bus::PATH);
            return ExitCode::FAILURE;
        }
    };
    let r = match cmd.as_str() {
        "search" => match args.get(1) {
            Some(q) => {
                let limit = args.get(2).and_then(|l| l.parse().ok()).unwrap_or(10).min(MAX_HITS);
                search(&mut bus, q, limit)
            }
            None => return usage(),
        },
        "status" => {
            bus.call(STATUS, vec![Field::new(0, Value::Bool(true))], QUICK).map_err(|e| e.to_string()).and_then(|r| {
                r.ok().map_err(|e| e.to_string())?;
                println!("fstest: status: {}", String::from_utf8_lossy(&r.data));
                Ok(())
            })
        }
        "open" | "save" => {
            let save = cmd == "save";
            let title = if save { "Save (fstest)" } else { args.get(1).map_or("Open (fstest)", String::as_str) };
            let name = if save { args.get(1).map(String::as_str) } else { None };
            let fields = intents::dialog_fields(title, None, name.or(save.then_some("")));
            match bus.call(if save { SAVE } else { OPEN }, fields, DIALOG) {
                Ok(r) if r.result == 0 => {
                    println!("fstest: {cmd}: chose {}", String::from_utf8_lossy(&r.data));
                    Ok(())
                }
                Ok(r) if r.result == -intents::ECANCELED => {
                    println!("fstest: {cmd}: cancelled");
                    Ok(())
                }
                Ok(r) => Err(format!("{cmd}: {}", r.ok().map_or_else(|e| e.to_string(), |v| v.to_string()))),
                Err(e) => Err(format!("{cmd}: {e}")),
            }
        }
        _ => return usage(),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fstest: {e}");
            ExitCode::FAILURE
        }
    }
}

fn search(bus: &mut Bus, q: &str, limit: u64) -> Result<(), String> {
    let r = bus.call(SEARCH, intents::search_fields(q, limit), QUICK).map_err(|e| e.to_string())?;
    let n = r.ok().map_err(|e| format!("{SEARCH}: {e}"))?;
    let hits = intents::parse_hits(&r.data);
    println!("fstest: search: {n} hits");
    let policy = Policy::for_root("");
    for h in hits {
        let (hash, checked) = match h.hash {
            Some(x) => {
                let hex = x.to_hex();
                let ok = verify(&policy, &h.path, &hex).unwrap_or(false);
                (hex[..16].to_string(), if ok { "verified" } else { "CHANGED" })
            }
            None => ("-".repeat(16), "unhashed"),
        };
        println!("fstest: hit {hash} {checked} {}:{} {}", h.path, h.line, h.snippet);
    }
    Ok(())
}
