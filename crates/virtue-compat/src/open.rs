// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! What `xdg-open` (`/usr/lib/virtue-compat/bin/xdg-open`) accepts: one
//! `http` or `https` address, which it hands to the session over the
//! `app.session.open_url` intent (the shell opens it in Sovereign Browser).
//! Nothing else: no files, no other schemes, no options. The checks are
//! the session's own ([`sovereign_bridge::session::web_address`]), so the
//! shell and the browser refuse exactly what this refuses.

use sovereign_bridge::session::web_address;
pub use sovereign_bridge::session::{MAX_URL, OPEN_URL as INTENT, logged};

/// The address in `args` (the arguments after the program name), checked.
pub fn address(args: &[String]) -> Result<&str, String> {
    let [url] = args else { return Err(format!("takes one address, not {}", args.len())) };
    web_address(url).map_err(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn one_web_address_only() {
        let sign_in = "https://claude.com/cai/oauth/authorize?code=true&client_id=x&redirect_uri=http%3A%2F%2Flocalhost%3A43117%2Fcallback&state=abc";
        assert_eq!(address(&args(&[sign_in])), Ok(sign_in));
        assert!(address(&args(&["HTTP://Example.com"])).is_ok());
        assert!(address(&args(&["http://localhost:43117/callback?code=1"])).is_ok());
        for bad in [
            &[][..],
            &["https://a.example", "https://b.example"],
            &["file:///etc/passwd"],
            &["javascript:alert(1)"],
            &["/home/user/notes.txt"],
            &["https://"],
            &["https://:443/x"],
            &["https://user@/x"],
            &["https://a.example/ b"],
            &["https://a.example/\u{7}"],
            &["--help"],
        ] {
            assert!(address(&args(bad)).is_err(), "{bad:?}");
        }
        assert!(address(&[format!("https://a.example/{}", "x".repeat(usize::from(MAX_URL)))]).is_err());
    }

    #[test]
    fn logs_without_the_query() {
        assert_eq!(
            logged("https://claude.com/cai/oauth/authorize?state=secret"),
            "https://claude.com/cai/oauth/authorize?..."
        );
        assert_eq!(logged("https://example.com/a#frag"), "https://example.com/a?...");
        assert_eq!(logged("https://example.com/a"), "https://example.com/a");
    }
}
