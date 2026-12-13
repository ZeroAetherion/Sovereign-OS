//! Tier-3 snapshots: before a guarded action runs, copy everything it can
//! touch; [`Snapshots::rollback`] puts it back.
//!
//! This is a copy (Phase 3 milestone 4 moves it to the kernel's directory
//! snapshots, Popcorn v3.2.0, PUI-13): each path (a file, or a directory
//! tree up to [`MAX_FILES`] files and [`MAX_BYTES`] bytes) is copied under
//! the snapshot directory, and a manifest records what existed. Rollback
//! restores the copies and removes what did not exist before. File modes
//! are not kept (Popcorn before v3.2.0 had no `chmod` family, PUI-14).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Most files one snapshot copies.
pub const MAX_FILES: usize = 2000;
/// Most bytes one snapshot copies.
pub const MAX_BYTES: u64 = 64 << 20;

/// What a snapshot holds for one path.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Saved {
    /// The original path.
    pub path: String,
    /// Whether it existed.
    pub existed: bool,
}

/// The snapshot store.
#[derive(Debug)]
pub struct Snapshots {
    dir: PathBuf,
    next: u32,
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
        // Contents only (`fs::copy` also sets the mode with `fchmod`,
        // missing before Popcorn v3.2.0, PUI-14).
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

impl Snapshots {
    /// A store under `dir`.
    pub fn new(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let next = fs::read_dir(dir)?
            .filter_map(|e| e.ok()?.file_name().to_str()?.strip_prefix("snap-")?.parse::<u32>().ok())
            .max()
            .map_or(1, |n| n + 1);
        Ok(Self { dir: dir.to_path_buf(), next })
    }

    /// Copy `paths` (absolute); returns the snapshot's id.
    pub fn take(&mut self, paths: &[&str]) -> io::Result<String> {
        let (mut files, mut bytes) = (0, 0);
        for p in paths {
            if Path::new(p).exists() {
                count(Path::new(p), &mut files, &mut bytes)?;
            }
        }
        let id = format!("snap-{}", self.next);
        self.next += 1;
        let root = self.dir.join(&id);
        fs::create_dir_all(&root)?;
        let mut manifest = Vec::new();
        for (i, p) in paths.iter().enumerate() {
            let src = Path::new(p);
            let existed = fs::symlink_metadata(src).is_ok();
            if existed {
                copy_tree(src, &root.join(i.to_string()))?;
            }
            manifest.push(Saved { path: p.to_string(), existed });
        }
        fs::write(root.join("manifest.json"), serde_json::to_vec(&manifest).map_err(io::Error::other)?)?;
        Ok(id)
    }

    /// What snapshot `id` holds.
    pub fn manifest(&self, id: &str) -> io::Result<Vec<Saved>> {
        if !id.starts_with("snap-") || id.contains('/') {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "no such snapshot"));
        }
        let text = fs::read(self.dir.join(id).join("manifest.json"))?;
        serde_json::from_slice(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Put everything snapshot `id` saw back as it was.
    pub fn rollback(&self, id: &str) -> io::Result<Vec<Saved>> {
        let manifest = self.manifest(id)?;
        let root = self.dir.join(id);
        for (i, s) in manifest.iter().enumerate() {
            let dst = Path::new(&s.path);
            remove_any(dst)?;
            if s.existed {
                copy_tree(&root.join(i.to_string()), dst)?;
            }
        }
        Ok(manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_and_roll_back() {
        let base = std::env::temp_dir().join(format!("sovereign-ai-snap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let work = base.join("work");
        fs::create_dir_all(work.join("tree/sub")).expect("mkdir");
        fs::write(work.join("tree/a.txt"), "A").expect("write");
        fs::write(work.join("tree/sub/b.txt"), "B").expect("write");
        fs::write(work.join("file.txt"), "old").expect("write");
        let mut s = Snapshots::new(&base.join("snaps")).expect("store");
        let tree = work.join("tree");
        let file = work.join("file.txt");
        let new = work.join("new.txt");
        let paths = [tree.to_str().expect("utf8"), file.to_str().expect("utf8"), new.to_str().expect("utf8")];
        let id = s.take(&paths).expect("snapshot");
        assert_eq!(id, "snap-1");
        fs::remove_dir_all(&tree).expect("rm");
        fs::write(&file, "changed").expect("write");
        fs::write(&new, "created").expect("write");
        let m = s.rollback(&id).expect("rollback");
        assert_eq!(m.iter().map(|x| x.existed).collect::<Vec<_>>(), [true, true, false]);
        assert_eq!(fs::read_to_string(tree.join("sub/b.txt")).expect("restored"), "B");
        assert_eq!(fs::read_to_string(&file).expect("restored"), "old");
        assert!(!new.exists(), "what did not exist is removed");
        assert!(s.rollback("snap-9").is_err());
        assert!(s.rollback("../etc").is_err());
        assert_eq!(Snapshots::new(&base.join("snaps")).expect("reopen").take(&[]).expect("empty"), "snap-2");
        let _ = fs::remove_dir_all(&base);
    }
}
