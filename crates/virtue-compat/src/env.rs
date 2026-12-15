// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The environment a program runs with: built from nothing, never
//! inherited (no key or token of the session leaks into it), with only the
//! terminal's size and type passed on.

use crate::layout::{BASH, CA_BUNDLE, LIB_BIN, Layout};

/// Variables passed on from the caller when set (the terminal's).
pub const PASSED: [&str; 2] = ["COLUMNS", "LINES"];

/// The environment for a program under `layout`, `inherited` the caller's
/// variables (only [`PASSED`] are taken from it). Sorted by name.
pub fn environment(layout: &Layout, inherited: &[(String, String)]) -> Vec<(String, String)> {
    let home = layout.home.display().to_string();
    let mut env: Vec<(String, String)> = [
        ("HOME", home.clone()),
        ("PATH", format!("{LIB_BIN}:{}", layout.local_bin().display())),
        ("SHELL", BASH.into()),
        ("CLAUDE_CODE_SHELL", BASH.into()),
        ("SSL_CERT_FILE", CA_BUNDLE.into()),
        ("TERM", "xterm-256color".into()),
        ("COLORTERM", "truecolor".into()),
        ("LANG", "C.UTF-8".into()),
        ("USER", "user".into()),
        ("LOGNAME", "user".into()),
        ("TMPDIR", "/tmp".into()),
        ("XDG_RUNTIME_DIR", layout.runtime.display().to_string()),
        ("XDG_CONFIG_HOME", format!("{home}/.config")),
        ("XDG_DATA_HOME", format!("{home}/.local/share")),
        ("XDG_CACHE_HOME", format!("{home}/.cache")),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    for (k, v) in inherited {
        let fits = !v.is_empty() && v.len() <= 8 && v.bytes().all(|b| b.is_ascii_digit());
        if PASSED.contains(&k.as_str()) && fits {
            env.push((k.clone(), v.clone()));
        }
    }
    env.sort();
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_from_nothing() {
        let inherited = [
            ("COLUMNS".to_string(), "120".to_string()),
            ("LINES".to_string(), "x36".to_string()),
            ("ANTHROPIC_API_KEY".to_string(), "sk-ant-secret".to_string()),
            ("PATH".to_string(), "/bin".to_string()),
            ("SOVEREIGN_TERMINAL".to_string(), "1".to_string()),
        ];
        let env = environment(&Layout::ram(), &inherited);
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("HOME"), Some("/var/lib/virtue-compat/home"));
        assert_eq!(get("PATH"), Some("/usr/lib/virtue-compat/bin:/var/lib/virtue-compat/home/.local/bin"));
        assert_eq!(get("SHELL"), Some("/usr/lib/virtue-compat/bin/bash"));
        assert_eq!(get("CLAUDE_CODE_SHELL"), get("SHELL"));
        assert_eq!(get("SSL_CERT_FILE"), Some("/etc/ssl/certs/ca-certificates.crt"));
        assert_eq!(get("TERM"), Some("xterm-256color"));
        assert_eq!(get("XDG_RUNTIME_DIR"), Some("/run/virtue-compat"));
        assert_eq!(get("COLUMNS"), Some("120"));
        assert_eq!(get("LINES"), None, "not a number");
        assert_eq!(get("ANTHROPIC_API_KEY"), None, "nothing else is inherited");
        assert_eq!(get("SOVEREIGN_TERMINAL"), None);
        assert!(env.windows(2).all(|w| w[0].0 < w[1].0), "sorted, no duplicates");
    }
}
