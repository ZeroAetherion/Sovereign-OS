// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! What the index may read: the RAM root, within size limits, and never
//! the kernel's synthesized trees, the boot files, the assistant's keys
//! and state, the `virtue-compat` tree of foreign system programs, or
//! anything named like a secret.

/// The verdict on one path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// May be indexed (or walked, for a directory).
    Index,
    /// Never read, listed or cited.
    Exclude,
}

/// Trees never indexed, relative to the root. `/usr/lib/virtue-compat` holds
/// foreign system programs (coreutils under 105 names, the same bytes
/// each time) and `/usr/lib/sovereign-wine` Wine (on `--wine` images):
/// nothing a person searches for, and hashing them would keep every boot's
/// first scans busy. `/var/lib/virtue-compat` and `/data/virtue-compat`
/// are the foreign programs' homes and Wine prefixes: their sign-ins and
/// thousands of Windows DLLs.
pub const EXCLUDED: &[&str] = &[
    "/proc",
    "/sys",
    "/dev",
    "/boot",
    "/etc/sovereign-ai",
    "/var/lib/sovereign-ai",
    "/usr/lib/virtue-compat",
    "/usr/lib/sovereign-wine",
    "/var/lib/virtue-compat",
    "/data/virtue-compat",
];

/// The index's rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    /// Where the walk starts.
    pub roots: Vec<String>,
    /// Absolute trees left out (with everything below them).
    pub excluded: Vec<String>,
    /// Most files indexed.
    pub max_files: usize,
    /// Largest file hashed (larger ones are indexed by name only).
    pub max_hash_bytes: u64,
    /// Largest file whose contents give keywords.
    pub max_text_bytes: u64,
    /// Most bytes one scan reads.
    pub max_scan_bytes: u64,
    /// Deepest directory walked.
    pub max_depth: usize,
}

impl Default for Policy {
    fn default() -> Self {
        Self::for_root("")
    }
}

impl Policy {
    /// The rules for the tree at `root` (`""` = `/`, the RAM root).
    pub fn for_root(root: &str) -> Self {
        let root = root.trim_end_matches('/');
        Self {
            roots: vec![if root.is_empty() { "/".into() } else { root.to_string() }],
            excluded: EXCLUDED.iter().map(|e| format!("{root}{e}")).collect(),
            max_files: 50_000,
            max_hash_bytes: 32 << 20,
            max_text_bytes: 1 << 20,
            max_scan_bytes: 256 << 20,
            max_depth: 32,
        }
    }

    /// Whether `path` (absolute) may be indexed.
    pub fn decide(&self, path: &str) -> Decision {
        if !path.starts_with('/') || path.split('/').any(|c| c == "..") {
            return Decision::Exclude;
        }
        let under = |tree: &str| path == tree || path.strip_prefix(tree).is_some_and(|rest| rest.starts_with('/'));
        if self.excluded.iter().any(|t| under(t)) {
            return Decision::Exclude;
        }
        if !self.roots.iter().any(|r| r == "/" || under(r)) {
            return Decision::Exclude;
        }
        let name = path.rsplit('/').next().unwrap_or("");
        if secret_name(name) { Decision::Exclude } else { Decision::Index }
    }
}

/// File names that hold keys or credentials by convention.
pub fn secret_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    const EXACT: &[&str] =
        &["keys", ".env", "credentials", "credentials.json", ".netrc", ".git-credentials", "shadow", "gshadow"];
    const ENDS: &[&str] = &[".pem", ".key", ".p12", ".pfx", ".keystore", ".secrets"];
    EXACT.contains(&n.as_str())
        || ENDS.iter().any(|e| n.ends_with(e))
        || n.starts_with("id_rsa")
        || n.starts_with("id_ed25519")
        || n.starts_with("id_ecdsa")
        || n.contains("secret")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excluded_trees_and_secret_names() {
        let p = Policy::default();
        for path in [
            "/proc",
            "/proc/1/maps",
            "/sys/class",
            "/dev/aetherion-bus",
            "/boot/rootfs.img",
            "/etc/sovereign-ai/keys",
            "/var/lib/sovereign-ai/audit.jsonl",
            "/usr/lib/virtue-compat/bin/ls",
            "/usr/lib/sovereign-wine/bin/wine",
            "/var/lib/virtue-compat/home/.claude.json",
            "/data/virtue-compat/wine/default/system.reg",
            "/home/a/.env",
            "/home/a/id_ed25519",
            "/srv/tls/server.key",
            "/x/my-secrets.txt",
            "relative/path",
            "/home/../proc/1",
        ] {
            assert_eq!(p.decide(path), Decision::Exclude, "{path}");
        }
        for path in
            ["/", "/etc/motd", "/home/user/notes.txt", "/processes.txt", "/devices", "/var/lib/other", "/usr/lib/other"]
        {
            assert_eq!(p.decide(path), Decision::Index, "{path}");
        }
        let t = Policy::for_root("/tmp/t/");
        assert_eq!(t.roots, ["/tmp/t"]);
        assert_eq!(t.decide("/tmp/t/etc/sovereign-ai/keys"), Decision::Exclude);
        assert_eq!(t.decide("/tmp/t/docs/a"), Decision::Index);
        assert_eq!(t.decide("/tmp/other"), Decision::Exclude, "outside the root");
    }
}
