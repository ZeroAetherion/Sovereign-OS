// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `/bin/baremetal-probe`: the bare-metal probe's report (a Scout: tier 1,
//! read-only), as Markdown on standard output. `--issue` prints the
//! issue-sized report instead (what the assistant would hand to
//! `browser_issue_draft`), `--summary` the Quick Box's lines.
//!
//! `baremetal-probe > /home/user/probe.md` keeps it on the RAM root for
//! the Files window; it is gone at power-off (the stick is never written).
#![forbid(unsafe_code)]

use std::process::ExitCode;

use sovereign_ai::probe::{self, Live};

const USAGE: &str = "usage: baremetal-probe [--issue | --summary]\n\
  (no option)  the whole report: CPU, PCI, display, network, storage, USB and input,\n\
               the Angels and the kernel log, as Markdown (no MAC address, no serial)\n\
  --issue      the report cut to fit a GitHub issue draft\n\
  --summary    one line per part";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let report = || probe::collect(&Live);
    match args.as_slice() {
        [] => print!("{}", report().markdown()),
        ["--issue"] => {
            let r = report();
            println!("{}\n", r.issue_title());
            print!("{}", r.issue_body());
        }
        ["--summary"] => println!("{}", report().summary.join("\n")),
        ["-h" | "--help"] => println!("{USAGE}"),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}
