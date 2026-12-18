// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `compat-probe` on the host's Linux: every check whose call any Linux 6.6
//! has must say `ok`, so a gap the probe reports on Aetherion is the
//! kernel's and not the probe's. (Landlock, `/dev/kmsg`, `/sys/bus/usb`
//! and `/proc/sys` depend on how the host kernel was built and are not
//! asserted; none may `fail`.)

use std::process::Command;

use virtue_compat::probe::{CHECKS, Status, parse_report_line};

const HOST_OPTIONAL: &[&str] = &["landlock", "landlock-scope", "kmsg", "sys-bus-usb", "mmap-min-addr"];

#[test]
fn linux_answers_every_check() {
    let out = Command::new(env!("CARGO_BIN_EXE_compat-probe")).output().expect("the probe runs");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    let mut seen = 0;
    for l in text.lines() {
        let Some((status, name)) = parse_report_line(l) else { continue };
        seen += 1;
        assert_ne!(status, Status::Fail, "{l}");
        if !HOST_OPTIONAL.contains(&name) {
            assert_eq!(status, Status::Ok, "{l}");
        }
    }
    // Every check but console-keys (it needs the console keyboard).
    assert_eq!(seen, CHECKS.len() - 1, "{text}");
    assert!(text.contains("compat-probe: 27 checks: "), "{text}");
}

#[test]
fn one_check_and_the_list() {
    let out = Command::new(env!("CARGO_BIN_EXE_compat-probe"))
        .args(["--check", "getlk-unlocked"])
        .output()
        .expect("the probe runs");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ok F_UNLCK written back");
    let out =
        Command::new(env!("CARGO_BIN_EXE_compat-probe")).args(["--check", "nothing"]).output().expect("the probe runs");
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("fail no check named nothing"));
    let out = Command::new(env!("CARGO_BIN_EXE_compat-probe")).arg("--list").output().expect("the probe runs");
    let list = String::from_utf8_lossy(&out.stdout);
    assert_eq!(list.lines().count(), CHECKS.len());
    assert!(list.contains("getlk-unlocked   PUI-38 #38    v4.2.0"), "{list}");
}
