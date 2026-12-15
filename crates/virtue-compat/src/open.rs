// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! What `xdg-open` (`/usr/lib/virtue-compat/bin/xdg-open`) accepts: one
//! `http` or `https` address, which it hands to the session over the
//! `app.session.open-url` intent (the shell opens it in Sovereign Browser).
//! Nothing else: no files, no other schemes, no options.

/// The intent.
pub const INTENT: &str = "app.session.open-url";
/// Longest address.
pub const MAX_URL: usize = 8 << 10;

/// The address in `args` (the arguments after the program name), checked.
pub fn address(args: &[String]) -> Result<&str, String> {
    let [url] = args else { return Err(format!("takes one address, not {}", args.len())) };
    if url.len() > MAX_URL {
        return Err(format!("address over {MAX_URL} bytes"));
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("address with spaces or control characters".into());
    }
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .ok_or("only http and https addresses are opened")?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    if host.is_empty() || host.starts_with(':') {
        return Err("address without a host".into());
    }
    Ok(url)
}

/// The address as logged: scheme, host and path, the query and fragment
/// cut (they carry sign-in state and challenges).
pub fn logged(url: &str) -> String {
    let cut = url.find(['?', '#']).unwrap_or(url.len());
    if cut < url.len() { format!("{}?...", &url[..cut]) } else { url.to_string() }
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
        assert!(address(&[format!("https://a.example/{}", "x".repeat(MAX_URL))]).is_err());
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
