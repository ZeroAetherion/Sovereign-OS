// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `/usr/lib/virtue-compat/bin/xdg-open URL`: hands one `http`/`https`
//! address to the session (`app.session.open_url`), which opens it in
//! Sovereign Browser. The vendor's `claude auth login` runs it with its
//! sign-in address. When the session cannot open it, the address is
//! printed for the person to open themselves.

#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::time::Duration;

use sovereign_bridge::session::{OPEN_URL_WAIT_MS, url_fields};
use sovereign_sdk::bus::Bus;
use virtue_compat::open::{INTENT, address, logged};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let url = match address(&args) {
        Ok(u) => u.to_string(),
        Err(e) => {
            eprintln!("xdg-open: {e}");
            eprintln!("usage: xdg-open https://ADDRESS  (opens it in Sovereign Browser)");
            return ExitCode::from(1);
        }
    };
    let opened = Bus::open()
        .map_err(|e| format!("{}: {e}", sovereign_sdk::bus::PATH))
        .and_then(|mut bus| {
            bus.call(INTENT, url_fields(&url), Duration::from_millis(OPEN_URL_WAIT_MS))
                .map_err(|e| format!("{INTENT}: {e}"))
        })
        .and_then(|reply| reply.ok().map_err(|e| format!("{INTENT}: {e}")));
    match opened {
        Ok(_) => {
            eprintln!("xdg-open: opened {} in Sovereign Browser", logged(&url));
            ExitCode::SUCCESS
        }
        Err(e) => {
            // No desktop session serves it (the console), or it refused.
            eprintln!("xdg-open: the session did not open it ({e}); open this address yourself:");
            println!("{url}");
            ExitCode::from(3)
        }
    }
}
