// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The file index: every regular file under the roots the [`Policy`]
//! allows, with its BLAKE3 digest and the keywords of its name and (for
//! text) its contents. Deterministic: the same tree gives the same index
//! and the same answers, in the same order.
//!
//! A rescan ([`Index::scan`]) re-reads only files whose size or
//! modification time changed; the others keep their digest and keywords.
//! A search ([`Index::search`]) needs every query word (or, for the last
//! word, a word it starts with) and ranks name matches above content
//! matches; each hit carries the digest the file had when indexed, and the
//! first matching line, read again at query time (a file that changed
//! since is reported `stale`, so an answer never cites what is no longer
//! there).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::Path;
use std::time::SystemTime;

use cherub_blake3::Hash;

use crate::policy::{Decision, Policy};

/// A word: a run of letters and digits, lower-cased, 2..=48 characters.
pub fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| (2..=48).contains(&w.chars().count())).map(str::to_lowercase)
}

/// Where a word was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Found {
    in_name: bool,
    /// Times in the contents (capped).
    in_text: u16,
}

/// One indexed file.
#[derive(Clone, Debug)]
pub struct Entry {
    /// Absolute path.
    pub path: String,
    /// Size in bytes.
    pub size: u64,
    /// Modification time (seconds, nanoseconds since the epoch).
    pub mtime: (i64, u32),
    /// BLAKE3 of the contents when indexed (`None`: larger than the
    /// policy's hashing limit).
    pub hash: Option<Hash>,
    /// Valid UTF-8 without NUL bytes, read whole.
    pub text: bool,
    words: BTreeMap<String, Found>,
}

/// What one scan did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanStats {
    /// Files indexed.
    pub files: usize,
    /// Of those, text files whose contents gave keywords.
    pub text: usize,
    /// Files read and hashed this time (new or changed).
    pub hashed: usize,
    /// Bytes read this time.
    pub bytes: u64,
    /// Paths left out by the policy (never read).
    pub excluded: usize,
    /// Files past a size limit or the file limit (indexed by name only,
    /// or not at all).
    pub limited: usize,
    /// Entries that could not be read.
    pub errors: usize,
    /// Distinct words.
    pub words: usize,
}

/// One search hit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// Absolute path.
    pub path: String,
    /// BLAKE3 when indexed.
    pub hash: Option<Hash>,
    /// Size when indexed.
    pub size: u64,
    /// First line (1-based) holding a query word, and that line (trimmed,
    /// at most [`SNIPPET`] characters); `0` and empty for a name-only hit.
    pub line: u32,
    /// The line's text.
    pub snippet: String,
    /// Score (higher first; ties go by path).
    pub score: u32,
    /// The file changed since it was indexed (its digest no longer holds).
    pub stale: bool,
}

/// Longest snippet, in characters.
pub const SNIPPET: usize = 80;

/// The index.
#[derive(Debug, Default)]
pub struct Index {
    policy: Policy,
    files: BTreeMap<String, Entry>,
    /// word -> paths holding it.
    postings: BTreeMap<String, BTreeSet<String>>,
    last: ScanStats,
}

fn mtime_of(m: &std::fs::Metadata) -> (i64, u32) {
    match m.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()) {
        Some(d) => (i64::try_from(d.as_secs()).unwrap_or(i64::MAX), d.subsec_nanos()),
        None => (0, 0),
    }
}

fn is_text(b: &[u8]) -> Option<&str> {
    if b.contains(&0) {
        return None;
    }
    std::str::from_utf8(b).ok()
}

impl Index {
    /// An empty index under `policy`.
    pub fn new(policy: Policy) -> Self {
        Self { policy, ..Self::default() }
    }

    /// The policy.
    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    /// Files indexed.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Nothing indexed.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The entry for `path`.
    pub fn get(&self, path: &str) -> Option<&Entry> {
        self.files.get(path)
    }

    /// What the last scan did.
    pub fn stats(&self) -> ScanStats {
        self.last
    }

    /// Walk the policy's roots again: new and changed files are read,
    /// unchanged ones kept, vanished ones dropped.
    pub fn scan(&mut self) -> ScanStats {
        let mut st = ScanStats::default();
        let mut old = std::mem::take(&mut self.files);
        let mut budget = self.policy.max_scan_bytes;
        let roots = self.policy.roots.clone();
        for root in roots {
            self.walk(Path::new(&root), 0, &mut old, &mut budget, &mut st);
        }
        self.postings.clear();
        for (path, e) in &self.files {
            for w in e.words.keys() {
                self.postings.entry(w.clone()).or_default().insert(path.clone());
            }
        }
        st.files = self.files.len();
        st.text = self.files.values().filter(|e| e.text).count();
        st.words = self.postings.len();
        self.last = st;
        st
    }

    fn walk(
        &mut self,
        dir: &Path,
        depth: usize,
        old: &mut BTreeMap<String, Entry>,
        budget: &mut u64,
        st: &mut ScanStats,
    ) {
        if depth > self.policy.max_depth {
            st.limited += 1;
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            st.errors += 1;
            return;
        };
        let mut names: Vec<_> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        names.sort();
        for p in names {
            let Some(path) = p.to_str().map(str::to_string) else {
                st.errors += 1;
                continue;
            };
            // Never followed: a symbolic link is neither walked nor read.
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                st.errors += 1;
                continue;
            };
            if self.policy.decide(&path) == Decision::Exclude {
                st.excluded += 1;
                continue;
            }
            if meta.is_dir() {
                self.walk(&p, depth + 1, old, budget, st);
            } else if meta.is_file() {
                if self.files.len() >= self.policy.max_files {
                    st.limited += 1;
                    continue;
                }
                let (size, mtime) = (meta.len(), mtime_of(&meta));
                if let Some(e) = old.remove(&path).filter(|e| e.size == size && e.mtime == mtime) {
                    self.files.insert(path, e);
                    continue;
                }
                let e = self.read_entry(&p, path.clone(), size, mtime, budget, st);
                self.files.insert(path, e);
            }
        }
    }

    fn read_entry(
        &self,
        p: &Path,
        path: String,
        size: u64,
        mtime: (i64, u32),
        budget: &mut u64,
        st: &mut ScanStats,
    ) -> Entry {
        let mut e = Entry { path, size, mtime, hash: None, text: false, words: BTreeMap::new() };
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        for w in words(name) {
            e.words.entry(w).or_insert(Found { in_name: true, in_text: 0 });
        }
        if size > self.policy.max_hash_bytes || size > *budget {
            st.limited += 1;
            return e;
        }
        let read = std::fs::File::open(p).and_then(|f| {
            let mut buf = Vec::with_capacity(size as usize);
            f.take(self.policy.max_hash_bytes + 1).read_to_end(&mut buf)?;
            Ok(buf)
        });
        let Ok(bytes) = read else {
            st.errors += 1;
            return e;
        };
        *budget = budget.saturating_sub(bytes.len() as u64);
        st.hashed += 1;
        st.bytes += bytes.len() as u64;
        e.hash = Some(cherub_blake3::hash(&bytes));
        if bytes.len() as u64 <= self.policy.max_text_bytes
            && let Some(text) = is_text(&bytes)
        {
            e.text = true;
            for w in words(text) {
                let f = e.words.entry(w).or_insert(Found { in_name: false, in_text: 0 });
                f.in_text = f.in_text.saturating_add(1).min(1000);
            }
        }
        e
    }

    /// Paths holding `word`, or (as a prefix) any word starting with it.
    fn matching(&self, word: &str, prefix: bool) -> BTreeSet<String> {
        if !prefix {
            return self.postings.get(word).cloned().unwrap_or_default();
        }
        let mut out = BTreeSet::new();
        for (w, paths) in self.postings.range(word.to_string()..) {
            if !w.starts_with(word) {
                break;
            }
            out.extend(paths.iter().cloned());
        }
        out
    }

    /// The files holding every word of `query` (the last may be a prefix),
    /// best first, at most `limit`.
    pub fn search(&self, query: &str, limit: usize) -> Vec<Hit> {
        let terms: Vec<String> = words(query).collect();
        if terms.is_empty() || limit == 0 {
            return Vec::new();
        }
        let last = terms.len() - 1;
        let mut found: Option<BTreeSet<String>> = None;
        for (i, t) in terms.iter().enumerate() {
            let m = self.matching(t, i == last);
            found = Some(match found {
                None => m,
                Some(f) => f.intersection(&m).cloned().collect(),
            });
        }
        let mut hits: Vec<Hit> = found
            .unwrap_or_default()
            .into_iter()
            .filter_map(|path| {
                let e = self.files.get(&path)?;
                let mut score = 0u32;
                for (i, t) in terms.iter().enumerate() {
                    let best = e
                        .words
                        .iter()
                        .filter(|(w, _)| if i == last { w.starts_with(t.as_str()) } else { *w == t })
                        .map(|(w, f)| {
                            let exact = if w == t { 2 } else { 1 };
                            exact * (if f.in_name { 50 } else { 0 } + u32::from(f.in_text.min(20)))
                        })
                        .max()
                        .unwrap_or(0);
                    score += best;
                }
                Some(Hit { path, hash: e.hash, size: e.size, line: 0, snippet: String::new(), score, stale: false })
            })
            .collect();
        hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
        hits.truncate(limit);
        for h in &mut hits {
            self.locate(h, &terms);
        }
        hits
    }

    /// Fill in the first matching line, and whether the file changed.
    fn locate(&self, h: &mut Hit, terms: &[String]) {
        let Some(e) = self.files.get(&h.path) else { return };
        if !e.text {
            return;
        }
        let Ok(bytes) = std::fs::read(&h.path) else {
            h.stale = true;
            return;
        };
        if e.hash != Some(cherub_blake3::hash(&bytes)) {
            h.stale = true;
            return;
        }
        let Some(text) = is_text(&bytes) else { return };
        for (n, line) in text.lines().enumerate() {
            let lw: Vec<String> = words(line).collect();
            if terms.iter().any(|t| lw.iter().any(|w| w.starts_with(t.as_str()))) {
                h.line = n as u32 + 1;
                h.snippet = line.trim().chars().take(SNIPPET).collect();
                return;
            }
        }
    }
}

/// Check a citation: `path`'s contents now hash to `want` (a full digest,
/// or a hex prefix of at least 16 characters). Paths the policy excludes
/// never verify.
pub fn verify(policy: &Policy, path: &str, want: &str) -> io::Result<bool> {
    if policy.decide(path) == Decision::Exclude || want.len() < 16 || want.len() > 64 {
        return Ok(false);
    }
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > policy.max_hash_bytes {
        return Ok(false);
    }
    let h = cherub_blake3::hash_reader(std::fs::File::open(path)?)?;
    Ok(h.to_hex().starts_with(&want.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tree() -> (std::path::PathBuf, Policy) {
        let root = std::env::temp_dir().join(format!("sovereign-fsux-{}-{}", std::process::id(), rand_tag()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("docs/deep")).expect("mkdir");
        fs::create_dir_all(root.join("etc/sovereign-ai")).expect("mkdir");
        fs::write(root.join("docs/readme.txt"), "Sovereign OS\nThe kernel is Aetherion.\naetherion again\n")
            .expect("w");
        fs::write(root.join("docs/deep/kernel-notes.md"), "notes about schedulers\n").expect("w");
        fs::write(root.join("docs/blob.bin"), [0u8, 1, 2, 3, 0, 9]).expect("w");
        fs::write(root.join("etc/sovereign-ai/keys"), "claude sk-ant-secret aetherion\n").expect("w");
        fs::write(root.join("docs/big.txt"), "aetherion ".repeat(2000)).expect("w");
        let mut p = Policy::for_root(root.to_str().expect("utf8"));
        p.max_text_bytes = 4096;
        (root, p)
    }

    fn rand_tag() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        N.fetch_add(1, Ordering::Relaxed)
    }

    #[test]
    fn words_split_and_fold() {
        let w: Vec<String> = words("Hello, Wörld! a b2 x_y kernel-notes.md").collect();
        assert_eq!(w, ["hello", "wörld", "b2", "kernel", "notes", "md"]);
    }

    #[test]
    fn scan_search_and_rescan() {
        let (root, policy) = tree();
        let r = root.to_str().expect("utf8").to_string();
        let mut ix = Index::new(policy.clone());
        let st = ix.scan();
        assert_eq!(st.files, 4, "keys are never indexed: {st:?}");
        assert!(st.excluded >= 1);
        assert_eq!(st.text, 2, "readme and notes; big.txt is past the text limit, blob is binary");
        assert!(ix.get(&format!("{r}/etc/sovereign-ai/keys")).is_none());

        let hits = ix.search("aetherion", 10);
        assert_eq!(hits.len(), 1, "{hits:?}");
        let h = &hits[0];
        assert_eq!(h.path, format!("{r}/docs/readme.txt"));
        assert_eq!((h.line, h.snippet.as_str(), h.stale), (2, "The kernel is Aetherion.", false));
        assert_eq!(h.hash, Some(cherub_blake3::hash(b"Sovereign OS\nThe kernel is Aetherion.\naetherion again\n")));

        // Name matches rank first; the last word is a prefix.
        let hits = ix.search("kern", 10);
        assert_eq!(
            hits.iter().map(|h| h.path.rsplit('/').next().expect("name")).collect::<Vec<_>>(),
            ["kernel-notes.md", "readme.txt"]
        );
        assert_eq!(hits[0].line, 0, "name-only hit: no line");
        assert_eq!(ix.search("kernel aeth", 10).len(), 1, "every word must match");
        assert!(ix.search("", 10).is_empty() && ix.search("zzz", 10).is_empty());
        let big = &ix.search("big", 10)[0];
        assert!(big.hash.is_some() && big.line == 0, "hashed, but past the text limit: {big:?}");

        // Unchanged files are not read again; a changed one is.
        let again = ix.scan();
        assert_eq!(again.hashed, 0);
        fs::write(root.join("docs/readme.txt"), "changed text, longer than before\n").expect("w");
        let after = ix.scan();
        assert_eq!(after.hashed, 1);
        assert!(ix.search("aetherion", 10).is_empty());
        assert_eq!(ix.search("changed", 10).len(), 1);

        // A file changed after the scan is reported stale.
        fs::write(root.join("docs/deep/kernel-notes.md"), "different schedulers\n").expect("w");
        let hits = ix.search("schedulers", 10);
        assert!(hits[0].stale, "{hits:?}");
        fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn citations_verify_against_the_file() {
        let (root, policy) = tree();
        let r = root.to_str().expect("utf8");
        let path = format!("{r}/docs/readme.txt");
        let full = cherub_blake3::hash(&fs::read(&path).expect("read")).to_hex();
        assert!(verify(&policy, &path, &full).expect("verify"));
        assert!(verify(&policy, &path, &full[..16].to_uppercase()).expect("prefix"));
        assert!(!verify(&policy, &path, &full[..15]).expect("too short"));
        assert!(!verify(&policy, &path, &"0".repeat(64)).expect("wrong"));
        let keys = format!("{r}/etc/sovereign-ai/keys");
        let kh = cherub_blake3::hash(&fs::read(&keys).expect("read")).to_hex();
        assert!(!verify(&policy, &keys, &kh).expect("excluded"), "keys never verify");
        fs::write(&path, "edited").expect("w");
        assert!(!verify(&policy, &path, &full).expect("changed"));
        fs::remove_dir_all(&root).expect("cleanup");
    }
}
