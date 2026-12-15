// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The ad and tracker blocklist, shared by both levels of Sovereign OS's
//! blocker:
//!
//! 1. **The network** (`gabriel-net-angel`, under Archangel Gabriel): a
//!    listed name (and every name under it) is sinkholed at DNS and never
//!    reaches a resolver, for every program on the machine.
//! 2. **The browser** (Sovereign Browser): a request to a listed host is
//!    cancelled before it leaves the process, and a third-party request
//!    whose path matches [`PATHS`] is cancelled too (the network level
//!    cannot see paths: the browser's HTTPS is encrypted in its own
//!    process).
//!
//! The list is our own, hand-curated from the domains ad and analytics
//! networks document for their own customers (`MIT OR Apache-2.0` like the
//! rest of this crate); no third-party filter list (EasyList is GPL / CC
//! BY-SA) is copied. It stays short on purpose: whole networks whose only
//! job is ads or tracking, never a site people visit.

/// Ad networks, ad exchanges and cross-site trackers: these names and
/// every name under them.
pub const DOMAINS: &[&str] = &[
    // Ad serving and exchanges.
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "adservice.google.com",
    "googletagservices.com",
    "amazon-adsystem.com",
    "adnxs.com",
    "adsrvr.org",
    "criteo.com",
    "criteo.net",
    "rubiconproject.com",
    "pubmatic.com",
    "openx.net",
    "casalemedia.com",
    "adform.net",
    "smartadserver.com",
    "bidswitch.net",
    "yieldmo.com",
    "sharethrough.com",
    "33across.com",
    "teads.tv",
    "taboola.com",
    "outbrain.com",
    "media.net",
    "advertising.com",
    "adcolony.com",
    "applovin.com",
    "unityads.unity3d.com",
    "ads-twitter.com",
    "ads.linkedin.com",
    "ads.yahoo.com",
    "adsafeprotected.com",
    "moatads.com",
    "doubleverify.com",
    "serving-sys.com",
    "quantserve.com",
    "quantcount.com",
    // Analytics and session recording across sites.
    "google-analytics.com",
    "googletagmanager.com",
    "scorecardresearch.com",
    "connect.facebook.net",
    "analytics.twitter.com",
    "analytics.tiktok.com",
    "hotjar.com",
    "mouseflow.com",
    "fullstory.com",
    "crazyegg.com",
    "clarity.ms",
    "mixpanel.com",
    "segment.com",
    "segment.io",
    "amplitude.com",
    "heap.io",
    "branch.io",
    "appsflyer.com",
    "adjust.com",
    "kochava.com",
    "chartbeat.com",
    "chartbeat.net",
];

/// Path fragments of ad and beacon endpoints. The browser cancels a
/// *third-party* subresource whose path contains one; a page's own
/// resources are never judged by path.
pub const PATHS: &[&str] = &[
    "/pagead/",
    "/adserver/",
    "/adsbygoogle",
    "/ads.js",
    "/ad.js",
    "/prebid",
    "/pixel.gif",
    "/tracking/pixel",
    "/beacon.gif",
];

/// The listed domain `host` is (or is under), if any. `host` may end in a
/// dot and be in any case; an IP address is never listed.
pub fn rule_for(host: &str) -> Option<&'static str> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || host.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    DOMAINS.iter().copied().find(|r| {
        host == *r || (host.len() > r.len() && host.ends_with(r) && host.as_bytes()[host.len() - r.len() - 1] == b'.')
    })
}

/// Whether `host` is listed.
pub fn blocked(host: &str) -> bool {
    rule_for(host).is_some()
}

/// The registrable part of `host`, roughly: its last two labels (three
/// when the second-to-last is a short second-level label such as `co` in
/// `example.co.uk`). Good enough to tell a page's own requests from a
/// third party's; never used to allow anything [`rule_for`] lists.
pub fn site_of(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.parse::<std::net::IpAddr>().is_ok() {
        return host;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    let keep = if n >= 3 && labels[n - 2].len() <= 3 && labels[n - 1].len() == 2 { 3 } else { 2 };
    labels[n.saturating_sub(keep)..].join(".")
}

/// Why the browser blocks a request for `host` + `path` made by a page
/// whose host is `page_host` (`None`: a top-level load the person asked
/// for, judged by host only), if it does.
pub fn browser_verdict(host: &str, path: &str, page_host: Option<&str>) -> Option<String> {
    if let Some(rule) = rule_for(host) {
        return Some(format!("ad/tracker blocklist ({rule})"));
    }
    let page = page_host?;
    if site_of(page) == site_of(host) {
        return None;
    }
    let path = path.to_ascii_lowercase();
    PATHS.iter().find(|p| path.contains(*p)).map(|p| format!("third-party ad path ({p})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        for h in ["doubleclick.net", "ad.doubleclick.net", "STATS.G.DOUBLECLICK.NET.", "www.google-analytics.com"] {
            assert!(blocked(h), "{h}");
        }
        assert_eq!(rule_for("x.connect.facebook.net"), Some("connect.facebook.net"));
        for h in ["notdoubleclick.net", "facebook.net", "google.com", "github.com", "10.0.2.103", "", "net"] {
            assert!(!blocked(h), "{h}");
        }
    }

    #[test]
    fn sites_and_paths() {
        assert_eq!(site_of("www.example.co.uk"), "example.co.uk");
        assert_eq!(site_of("a.b.example.org."), "example.org");
        assert_eq!(site_of("10.0.2.103"), "10.0.2.103");
        assert_eq!(browser_verdict("cdn.example.org", "/pagead/x.js", Some("www.example.org")), None, "first party");
        assert_eq!(
            browser_verdict("cdn.other.net", "/js/Prebid.min.js", Some("www.example.org")).as_deref(),
            Some("third-party ad path (/prebid)")
        );
        assert_eq!(browser_verdict("cdn.other.net", "/app.js", Some("www.example.org")), None);
        assert_eq!(
            browser_verdict("ads.yahoo.com", "/", None).as_deref(),
            Some("ad/tracker blocklist (ads.yahoo.com)"),
            "a listed host is blocked even when typed"
        );
        assert_eq!(browser_verdict("cdn.other.net", "/pagead/x", None), None, "paths judge subresources only");
    }

    #[test]
    fn list_is_clean() {
        let mut seen = std::collections::BTreeSet::new();
        for d in DOMAINS {
            assert!(seen.insert(*d), "{d} twice");
            assert_eq!(*d, d.to_ascii_lowercase());
            assert!(d.contains('.') && !d.starts_with('.') && !d.ends_with('.'), "{d}");
        }
        for p in PATHS {
            assert!(p.starts_with('/') && *p == p.to_ascii_lowercase(), "{p}");
        }
    }
}
