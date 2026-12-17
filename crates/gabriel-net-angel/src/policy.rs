// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! What the net angel refuses: the telemetry sinkhole and the ad/tracker
//! blocklist (names), and the deny list (addresses and ports). A refused
//! name is never sent to a DNS server; a refused address never gets a SYN.
//! These sit on top of Aetherion's Ring-0 blackhole rules, which judge
//! every frame again.
//!
//! The blocklist is the network level of Sovereign OS's two-level blocker
//! ([`sovereign_net::blocklist`], which Sovereign Browser also checks per
//! request), plus any names the owner lists in [`USER_LIST`].

use std::net::Ipv4Addr;

use sovereign_net::blocklist;

/// Extra names to sinkhole, one per line (`#` starts a comment), if the
/// file exists.
pub const USER_LIST: &str = "/etc/gabriel-net/blocklist";
/// Most names read from [`USER_LIST`].
pub const MAX_USER_NAMES: usize = 4096;

/// Telemetry, analytics and crash-report collectors: these names (and
/// every name under them) resolve to nothing.
const SINKHOLE: &[&str] = &[
    "telemetry.microsoft.com",
    "vortex.data.microsoft.com",
    "settings-win.data.microsoft.com",
    "telemetry.mozilla.org",
    "incoming.telemetry.mozilla.org",
    "google-analytics.com",
    "googletagmanager.com",
    "doubleclick.net",
    "app-measurement.com",
    "firebaselogging-pa.googleapis.com",
    "crashlytics.com",
    "sentry.io",
    "segment.io",
    "segment.com",
    "mixpanel.com",
    "amplitude.com",
    "hotjar.com",
    "scorecardresearch.com",
    "branch.io",
    "appsflyer.com",
    "adjust.com",
    "newrelic.com",
    "nr-data.net",
    "bugsnag.com",
    "datadoghq.com",
];

/// Any name with one of these labels is refused too
/// (`telemetry.example.com`, `metrics.telemetry.example.net`).
const SINKHOLE_LABELS: &[&str] = &["telemetry", "analytics", "crashreports"];

/// Ports no connection may use: OpenTelemetry collectors (OTLP gRPC and
/// HTTP), matching Aetherion's Ring-0 built-ins.
const DENY_PORTS: &[u16] = &[4317, 4318];

/// Address ranges no connection may reach.
const DENY_NETS: &[(Ipv4Addr, u8)] = &[
    (Ipv4Addr::new(0, 0, 0, 0), 8),
    (Ipv4Addr::new(127, 0, 0, 0), 8),
    (Ipv4Addr::new(169, 254, 0, 0), 16),
    (Ipv4Addr::new(224, 0, 0, 0), 4),
    (Ipv4Addr::new(240, 0, 0, 0), 4),
];

/// The address ranges no connection may reach (also added to the
/// kernel's blackhole as TCP rules).
pub fn deny_nets() -> &'static [(Ipv4Addr, u8)] {
    DENY_NETS
}

/// The rules.
#[derive(Debug, Clone)]
pub struct Policy {
    names: Vec<String>,
    labels: Vec<String>,
    ports: Vec<u16>,
    nets: Vec<(Ipv4Addr, u8)>,
}

impl Default for Policy {
    fn default() -> Self {
        Self::builtin()
    }
}

fn in_net(ip: Ipv4Addr, (net, prefix): (Ipv4Addr, u8)) -> bool {
    let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - u32::from(prefix)) };
    u32::from(ip) & mask == u32::from(net) & mask
}

impl Policy {
    /// The built-in sinkhole and deny list.
    pub fn builtin() -> Self {
        Self {
            names: SINKHOLE.iter().map(|s| s.to_string()).collect(),
            labels: SINKHOLE_LABELS.iter().map(|s| s.to_string()).collect(),
            ports: DENY_PORTS.to_vec(),
            nets: DENY_NETS.to_vec(),
        }
    }

    /// Also sinkhole `name` and the names under it.
    pub fn block_name(&mut self, name: &str) {
        self.names.push(name.to_ascii_lowercase());
    }

    /// Also deny the range `net`/`prefix`.
    pub fn block_net(&mut self, net: Ipv4Addr, prefix: u8) {
        self.nets.push((net, prefix.min(32)));
    }

    /// `Err(reason)` if `name` is sinkholed.
    pub fn check_name(&self, name: &str) -> Result<(), String> {
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        if let Some(rule) = self.names.iter().find(|r| name == **r || name.ends_with(&format!(".{r}"))) {
            return Err(format!("telemetry sinkhole ({rule})"));
        }
        if let Some(label) = name.split('.').find(|l| self.labels.iter().any(|b| b == l)) {
            return Err(format!("telemetry sinkhole (label {label:?})"));
        }
        if let Some(rule) = blocklist::rule_for(&name) {
            return Err(format!("ad/tracker blocklist ({rule})"));
        }
        Ok(())
    }

    /// Sinkhole the names of a blocklist file's text (one per line, `#`
    /// comments, blank lines ignored; at most [`MAX_USER_NAMES`]). The
    /// names taken, or the first bad line.
    pub fn add_list(&mut self, text: &str) -> Result<usize, String> {
        let mut n = 0;
        for (i, line) in text.lines().enumerate() {
            let name = line.split('#').next().unwrap_or("").trim().trim_end_matches('.').to_ascii_lowercase();
            if name.is_empty() {
                continue;
            }
            let ok = name.len() <= 253
                && name.contains('.')
                && name.split('.').all(|l| {
                    !l.is_empty() && l.len() <= 63 && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                });
            if !ok {
                return Err(format!("line {}: {name:?} is not a host name", i + 1));
            }
            if n == MAX_USER_NAMES {
                return Err(format!("more than {MAX_USER_NAMES} names"));
            }
            self.names.push(name);
            n += 1;
        }
        Ok(n)
    }

    /// Whether `port` is denied whatever the address (a connection to it
    /// is refused as if nobody listened).
    pub fn denies_port(&self, port: u16) -> bool {
        self.ports.contains(&port)
    }

    /// `Err(reason)` if a connection to `ip`:`port` is denied.
    pub fn check_endpoint(&self, ip: Ipv4Addr, port: u16) -> Result<(), String> {
        if self.ports.contains(&port) {
            return Err(format!("port {port} is denied (telemetry collector)"));
        }
        if ip.is_broadcast() {
            return Err("broadcast address".into());
        }
        if let Some((net, prefix)) = self.nets.iter().find(|n| in_net(ip, **n)) {
            return Err(format!("{ip} is in the denied range {net}/{prefix}"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sinkhole_and_deny_list() {
        let p = Policy::builtin();
        for blocked in [
            "google-analytics.com",
            "www.google-analytics.com",
            "o12345.ingest.sentry.io",
            "telemetry.example.com",
            "a.ANALYTICS.example.org.",
        ] {
            assert!(p.check_name(blocked).is_err(), "{blocked}");
        }
        for allowed in [
            "api.anthropic.com",
            "generativelanguage.googleapis.com",
            "api.x.ai",
            "test.sovereign.internal",
            "notsentry.io",
        ] {
            assert_eq!(p.check_name(allowed), Ok(()), "{allowed}");
        }
        assert!(p.check_endpoint(Ipv4Addr::new(10, 0, 2, 10), 4317).is_err());
        assert!(p.check_endpoint(Ipv4Addr::new(127, 0, 0, 1), 80).is_err());
        assert!(p.check_endpoint(Ipv4Addr::new(255, 255, 255, 255), 80).is_err());
        assert!(p.check_endpoint(Ipv4Addr::new(224, 0, 0, 251), 5353).is_err());
        assert_eq!(p.check_endpoint(Ipv4Addr::new(192, 168, 1, 20), 11434), Ok(()), "LAN model server");
        let mut p = p;
        p.block_net(Ipv4Addr::new(203, 0, 113, 0), 24);
        p.block_name("ads.example");
        assert!(p.check_endpoint(Ipv4Addr::new(203, 0, 113, 9), 443).is_err());
        assert!(p.check_name("x.ads.example").is_err());
    }

    #[test]
    fn ad_blocklist_and_user_list() {
        let mut p = Policy::builtin();
        assert_eq!(p.check_name("securepubads.g.doubleclick.net"), Err("telemetry sinkhole (doubleclick.net)".into()));
        assert_eq!(
            p.check_name("pagead2.googlesyndication.com"),
            Err("ad/tracker blocklist (googlesyndication.com)".into())
        );
        assert_eq!(p.check_name("github.com"), Ok(()));
        assert_eq!(p.add_list("# mine\n\ntrack.example.net.  # a tracker\nAds.Example.ORG\n"), Ok(2));
        assert!(p.check_name("x.track.example.net").is_err());
        assert!(p.check_name("ads.example.org").is_err());
        assert!(p.add_list("not a name\n").is_err());
        assert!(p.add_list("x..y\n").is_err());
        assert!(p.add_list("localhost\n").is_err(), "a bare label");
    }
}
