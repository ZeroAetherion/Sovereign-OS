// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Tier-3 snapshots: before a guarded action runs, save everything it can
//! touch; [`Snapshots::rollback`] puts it back.
//!
//! Two ways, chosen per snapshot:
//!
//! * **Kernel** (Aetherion v3.2.0+, [`sovereign_sdk::snapshot`]): an AetherionFS
//!   snapshot of the *scope*, the directory that holds every path the
//!   action touches. It is O(1) and checked by the kernel's content digest
//!   on rollback, which rewinds that whole directory (later changes inside
//!   it included) and nothing outside it. Used when the scope is not `/`
//!   and holds none of the AI's own state or keys (a rollback must never
//!   rewind the audit log), and the kernel takes it.
//! * **Copy** (the fallback, and on other file systems): each path (a
//!   file, or a directory tree up to [`MAX_FILES`] files and [`MAX_BYTES`]
//!   bytes) is copied under the snapshot directory; rollback restores the
//!   copies and removes what did not exist before. Contents only.
//!
//! Either way the snapshot gets an id `snap-N` and a record under the
//! snapshot directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sovereign_sdk::snapshot::{self as ksnap, Dir};

/// Most files one copy snapshot copies.
pub const MAX_FILES: usize = 2000;
/// Most bytes one copy snapshot copies.
pub const MAX_BYTES: u64 = 64 << 20;
/// Kernel snapshots this store keeps (the volume allows 64 for everyone):
/// the oldest is dropped to make room.
pub const MAX_KERNEL: usize = 16;

/// What a copy snapshot holds for one path.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Saved {
    /// The original path.
    pub path: String,
    /// Whether it existed.
    pub existed: bool,
}

/// How a snapshot was taken (its record).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Record {
    /// Copies of the paths.
    Copy {
        /// Per path.
        saved: Vec<Saved>,
    },
    /// A kernel snapshot of the scope directory.
    Kernel {
        /// The directory.
        scope: String,
        /// The kernel's snapshot id.
        id: u64,
        /// Its content digest (hex).
        digest: String,
        /// The paths the action touches.
        paths: Vec<String>,
    },
}

impl Record {
    /// The paths it covers.
    pub fn paths(&self) -> Vec<String> {
        match self {
            Self::Copy { saved } => saved.iter().map(|s| s.path.clone()).collect(),
            Self::Kernel { paths, .. } => paths.clone(),
        }
    }

    /// One line for the audit log.
    pub fn describe(&self) -> String {
        match self {
            Self::Copy { saved } => format!("copy of {} path(s)", saved.len()),
            Self::Kernel { scope, id, digest, .. } => {
                format!("kernel snapshot {id} of {scope} (digest {})", &digest[..digest.len().min(16)])
            }
        }
    }

    /// Whether it is a kernel snapshot.
    pub fn is_kernel(&self) -> bool {
        matches!(self, Self::Kernel { .. })
    }
}

/// The snapshot store.
#[derive(Debug)]
pub struct Snapshots {
    dir: PathBuf,
    next: u32,
    /// Directories a kernel scope must not contain.
    protect: Vec<PathBuf>,
    /// Try kernel snapshots at all.
    kernel: bool,
    /// Why the last [`Snapshots::take`] made a copy instead of a kernel
    /// snapshot.
    fallback: Option<String>,
}

fn count(path: &Path, files: &mut usize, bytes: &mut u64) -> io::Result<()> {
    let m = fs::symlink_metadata(path)?;
    if m.is_dir() {
        for e in fs::read_dir(path)? {
            count(&e?.path(), files, bytes)?;
        }
    } else {
        *files += 1;
        *bytes += m.len();
    }
    if *files > MAX_FILES || *bytes > MAX_BYTES {
        return Err(io::Error::other(format!(
            "too large to snapshot (more than {MAX_FILES} files or {} MiB)",
            MAX_BYTES >> 20
        )));
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let m = fs::symlink_metadata(from)?;
    if m.is_dir() {
        fs::create_dir_all(to)?;
        for e in fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
    } else if m.file_type().is_symlink() {
        let target = fs::read_link(from)?;
        let _ = fs::remove_file(to);
        std::os::unix::fs::symlink(target, to)?;
    } else {
        if let Some(p) = to.parent() {
            fs::create_dir_all(p)?;
        }
        fs::write(to, fs::read(from)?)?;
    }
    Ok(())
}

fn remove_any(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
    }
}

/// The deepest directory holding every one of `paths` (absolute, clean):
/// the common ancestor of their parents.
pub fn scope_of(paths: &[&str]) -> Option<PathBuf> {
    let mut scope: Option<PathBuf> = None;
    for p in paths {
        let parent = Path::new(p).parent()?.to_path_buf();
        scope = Some(match scope {
            None => parent,
            Some(s) => {
                let mut common = PathBuf::new();
                for (a, b) in s.components().zip(parent.components()) {
                    if a != b {
                        break;
                    }
                    common.push(a);
                }
                common
            }
        });
    }
    scope
}

impl Snapshots {
    /// A store under `dir`; kernel snapshots never cover `protect`.
    pub fn new(dir: &Path, protect: &[&Path]) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let next = fs::read_dir(dir)?
            .filter_map(|e| e.ok()?.file_name().to_str()?.strip_prefix("snap-")?.parse::<u32>().ok())
            .max()
            .map_or(1, |n| n + 1);
        let mut protect: Vec<PathBuf> = protect.iter().map(|p| p.to_path_buf()).collect();
        protect.push(dir.to_path_buf());
        Ok(Self { dir: dir.to_path_buf(), next, protect, kernel: true, fallback: None })
    }

    /// Never take kernel snapshots (tests of the copy path).
    pub fn copies_only(mut self) -> Self {
        self.kernel = false;
        self
    }

    /// The kernel scope for `paths`, if they may have one.
    fn kernel_scope(&self, paths: &[&str]) -> Option<PathBuf> {
        if !self.kernel || paths.is_empty() {
            return None;
        }
        let scope = scope_of(paths)?;
        if scope.parent().is_none() || !scope.is_dir() {
            return None; // `/` or missing
        }
        if self.protect.iter().any(|p| p.starts_with(&scope)) {
            return None; // it would rewind the AI's own state
        }
        Some(scope)
    }

    fn records(&self) -> Vec<(u32, Record)> {
        let mut v: Vec<(u32, Record)> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .filter_map(|e| {
                let n = e.ok()?.file_name().to_str()?.strip_prefix("snap-")?.parse::<u32>().ok()?;
                Some((n, self.record(&format!("snap-{n}")).ok()?))
            })
            .collect();
        v.sort_by_key(|(n, _)| *n);
        v
    }

    /// Drop the oldest kernel snapshots beyond [`MAX_KERNEL`] - 1.
    fn make_room(&self) {
        let kernel: Vec<(u32, Record)> = self.records().into_iter().filter(|(_, r)| r.is_kernel()).collect();
        let excess = (kernel.len() + 1).saturating_sub(MAX_KERNEL);
        for (n, r) in kernel.into_iter().take(excess) {
            if let Record::Kernel { scope, id, .. } = r
                && Dir::open(&scope).and_then(|d| d.drop_snapshot(id)).is_ok()
            {
                let _ = fs::remove_dir_all(self.dir.join(format!("snap-{n}")));
            }
        }
    }

    fn kernel_take(&self, scope: &Path, paths: &[&str]) -> io::Result<Record> {
        let s = scope.to_str().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let dir = Dir::open(s)?;
        let snap = match dir.create() {
            Err(e) if e.raw_os_error() == Some(28) => {
                // ENOSPC: the volume's 64 are taken; free ours and retry.
                self.make_room();
                dir.create()?
            }
            r => r?,
        };
        Ok(Record::Kernel {
            scope: s.to_string(),
            id: snap.id,
            digest: ksnap::hex(&snap.digest),
            paths: paths.iter().map(|p| p.to_string()).collect(),
        })
    }

    fn copy_take(&self, root: &Path, paths: &[&str]) -> io::Result<Record> {
        let (mut files, mut bytes) = (0, 0);
        for p in paths {
            if Path::new(p).exists() {
                count(Path::new(p), &mut files, &mut bytes)?;
            }
        }
        let mut saved = Vec::new();
        for (i, p) in paths.iter().enumerate() {
            let src = Path::new(p);
            let existed = fs::symlink_metadata(src).is_ok();
            if existed {
                copy_tree(src, &root.join(i.to_string()))?;
            }
            saved.push(Saved { path: p.to_string(), existed });
        }
        Ok(Record::Copy { saved })
    }

    /// Save `paths` (absolute): a kernel snapshot of their directory when
    /// allowed and possible, else copies. Returns the id and the record.
    pub fn take(&mut self, paths: &[&str]) -> io::Result<(String, Record)> {
        let id = format!("snap-{}", self.next);
        let root = self.dir.join(&id);
        if self.kernel_scope(paths).is_some() {
            self.make_room();
        }
        self.fallback = None;
        let kernel = if !self.kernel {
            self.fallback = Some("kernel snapshots are off".into());
            None
        } else if let Some(scope) = self.kernel_scope(paths) {
            match self.kernel_take(&scope, paths) {
                Ok(r) => Some(r),
                Err(e) => {
                    self.fallback = Some(format!("the kernel refused a snapshot of {}: {e}", scope.display()));
                    None
                }
            }
        } else {
            self.fallback = Some("no directory scope that is safe to roll back".into());
            None
        };
        fs::create_dir_all(&root)?;
        let record = match kernel {
            Some(r) => r,
            None => match self.copy_take(&root, paths) {
                Ok(r) => r,
                Err(e) => {
                    let _ = fs::remove_dir_all(&root);
                    return Err(e);
                }
            },
        };
        fs::write(root.join("record.json"), serde_json::to_vec(&record).map_err(io::Error::other)?)?;
        self.next += 1;
        Ok((id, record))
    }

    /// Why the last [`Snapshots::take`] made a copy, if it did.
    pub fn fallback(&self) -> Option<&str> {
        self.fallback.as_deref()
    }

    /// What snapshot `id` holds.
    pub fn record(&self, id: &str) -> io::Result<Record> {
        if !id.starts_with("snap-") || id.contains('/') || id.len() > 16 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "no such snapshot"));
        }
        let text = fs::read(self.dir.join(id).join("record.json"))?;
        serde_json::from_slice(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Put everything snapshot `id` saw back as it was.
    pub fn rollback(&self, id: &str) -> io::Result<Record> {
        let record = self.record(id)?;
        match &record {
            Record::Kernel { scope, id: kid, .. } => {
                Dir::open(scope).and_then(|d| d.rollback(*kid)).map_err(|e| match e.raw_os_error() {
                    Some(16) => io::Error::other(
                        "the kernel refused (EBUSY): a shared file mapping is open; close it and retry",
                    ),
                    Some(74) => io::Error::other("the kernel's digest check failed after the rollback (EBADMSG)"),
                    _ => e,
                })?;
            }
            Record::Copy { saved } => {
                let root = self.dir.join(id);
                for (i, s) in saved.iter().enumerate() {
                    let dst = Path::new(&s.path);
                    remove_any(dst)?;
                    if s.existed {
                        copy_tree(&root.join(i.to_string()), dst)?;
                    }
                }
            }
        }
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes() {
        let s = |p: &[&str]| scope_of(p).map(|p| p.to_string_lossy().into_owned());
        assert_eq!(s(&["/tmp/a/b.txt"]).as_deref(), Some("/tmp/a"));
        assert_eq!(s(&["/tmp/a/b.txt", "/tmp/c/d"]).as_deref(), Some("/tmp"));
        assert_eq!(s(&["/etc/hostname", "/tmp/x"]).as_deref(), Some("/"));
        assert_eq!(s(&["/"]), None);
        let dir = std::env::temp_dir().join(format!("sovereign-ai-scope-{}", std::process::id()));
        let store = Snapshots::new(&dir, &[Path::new("/var/lib/sovereign-ai")]).expect("store");
        assert_eq!(store.kernel_scope(&["/etc/hostname", "/tmp/x"]), None, "never /");
        assert_eq!(store.kernel_scope(&["/var/lib/x.txt"]), None, "/var/lib holds the AI's state");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn take_and_roll_back() {
        let base = std::env::temp_dir().join(format!("sovereign-ai-snap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let work = base.join("work");
        fs::create_dir_all(work.join("tree/sub")).expect("mkdir");
        fs::write(work.join("tree/a.txt"), "A").expect("write");
        fs::write(work.join("tree/sub/b.txt"), "B").expect("write");
        fs::write(work.join("file.txt"), "old").expect("write");
        let mut s = Snapshots::new(&base.join("snaps"), &[]).expect("store").copies_only();
        let tree = work.join("tree");
        let file = work.join("file.txt");
        let new = work.join("new.txt");
        let paths = [tree.to_str().expect("utf8"), file.to_str().expect("utf8"), new.to_str().expect("utf8")];
        let (id, record) = s.take(&paths).expect("snapshot");
        assert_eq!(id, "snap-1");
        assert_eq!(record.describe(), "copy of 3 path(s)");
        fs::remove_dir_all(&tree).expect("rm");
        fs::write(&file, "changed").expect("write");
        fs::write(&new, "created").expect("write");
        let r = s.rollback(&id).expect("rollback");
        let Record::Copy { saved } = r else { panic!("a copy") };
        assert_eq!(saved.iter().map(|x| x.existed).collect::<Vec<_>>(), [true, true, false]);
        assert_eq!(fs::read_to_string(tree.join("sub/b.txt")).expect("restored"), "B");
        assert_eq!(fs::read_to_string(&file).expect("restored"), "old");
        assert!(!new.exists(), "what did not exist is removed");
        assert!(s.rollback("snap-9").is_err());
        assert!(s.rollback("../etc").is_err());
        // Kernel snapshots allowed, but this is not AetherionFS: it copies.
        let mut again = Snapshots::new(&base.join("snaps"), &[]).expect("reopen");
        let (id, r) = again.take(&[file.to_str().expect("utf8")]).expect("fallback");
        assert_eq!((id.as_str(), r.is_kernel()), ("snap-2", false));
        let _ = fs::remove_dir_all(&base);
    }
}
