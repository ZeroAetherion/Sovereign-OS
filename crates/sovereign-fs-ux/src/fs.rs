// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! What the file manager does to files, behind a trait: [`RealFs`] is the
//! volume (std + the SDK's directory snapshots), [`MemFs`] a deterministic
//! tree in memory for tests and the smoke test's reference frames.

use std::collections::BTreeMap;
use std::io;

/// One directory entry as the file manager lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    /// File name.
    pub name: String,
    /// A directory.
    pub dir: bool,
    /// Size in bytes (0 for directories).
    pub size: u64,
}

/// One snapshot of a directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapInfo {
    /// Its id.
    pub id: u64,
    /// The volume generation it captured.
    pub generation: u64,
    /// The directory's content digest then.
    pub digest: [u8; 32],
}

/// File operations the file manager needs. Paths are absolute.
pub trait Fs {
    /// The entries of `dir`: directories first, then by name.
    fn list(&self, dir: &str) -> io::Result<Vec<DirEntry>>;
    /// Whether `path` is a directory.
    fn is_dir(&self, path: &str) -> bool;
    /// Whether `path` exists.
    fn exists(&self, path: &str) -> bool;
    /// Make directory `path`.
    fn mkdir(&mut self, path: &str) -> io::Result<()>;
    /// Rename `from` to `to` (refused if `to` exists).
    fn rename(&mut self, from: &str, to: &str) -> io::Result<()>;
    /// Remove `path`, and everything under it.
    fn remove(&mut self, path: &str) -> io::Result<()>;
    /// The snapshots of directory `dir`.
    fn snapshots(&self, dir: &str) -> io::Result<Vec<SnapInfo>>;
    /// Snapshot directory `dir`.
    fn snapshot(&mut self, dir: &str) -> io::Result<SnapInfo>;
    /// Roll `dir` back to snapshot `id`.
    fn rollback(&mut self, dir: &str, id: u64) -> io::Result<()>;
    /// Delete snapshot `id` of `dir`.
    fn drop_snapshot(&mut self, dir: &str, id: u64) -> io::Result<()>;
    /// The first `n` bytes of file `path` (fewer for a smaller one).
    fn head(&self, path: &str, n: usize) -> io::Result<Vec<u8>>;
}

/// Sort as the file manager shows entries.
pub fn sort_entries(v: &mut [DirEntry]) {
    v.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
}

/// `dir` joined with `name`.
pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

/// The parent of `path` (`/` stays `/`).
pub fn parent(path: &str) -> String {
    match path.trim_end_matches('/').rsplit_once('/') {
        Some(("", _)) | None => "/".into(),
        Some((p, _)) => p.into(),
    }
}

/// Whether `name` can be a file name here (no `/`, not `.`/`..`, no
/// control characters, at most 255 bytes).
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.chars().any(char::is_control)
}

/// The volume.
#[derive(Debug, Default)]
pub struct RealFs;

impl Fs for RealFs {
    fn list(&self, dir: &str) -> io::Result<Vec<DirEntry>> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            let Ok(name) = e.file_name().into_string() else { continue };
            let meta = std::fs::symlink_metadata(e.path())?;
            out.push(DirEntry { name, dir: meta.is_dir(), size: if meta.is_dir() { 0 } else { meta.len() } });
        }
        sort_entries(&mut out);
        Ok(out)
    }

    fn is_dir(&self, path: &str) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
    }

    fn exists(&self, path: &str) -> bool {
        std::fs::symlink_metadata(path).is_ok()
    }

    fn mkdir(&mut self, path: &str) -> io::Result<()> {
        std::fs::create_dir(path)
    }

    fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
        if self.exists(to) {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        std::fs::rename(from, to)
    }

    fn remove(&mut self, path: &str) -> io::Result<()> {
        if self.is_dir(path) { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) }
    }

    fn snapshots(&self, dir: &str) -> io::Result<Vec<SnapInfo>> {
        let d = sovereign_sdk::snapshot::Dir::open(dir)?;
        Ok(d.list()?.into_iter().map(|e| SnapInfo { id: e.id, generation: e.generation, digest: e.digest }).collect())
    }

    fn snapshot(&mut self, dir: &str) -> io::Result<SnapInfo> {
        let d = sovereign_sdk::snapshot::Dir::open(dir)?;
        let s = d.create()?;
        let generation = d.list()?.into_iter().find(|e| e.id == s.id).map_or(0, |e| e.generation);
        Ok(SnapInfo { id: s.id, generation, digest: s.digest })
    }

    fn rollback(&mut self, dir: &str, id: u64) -> io::Result<()> {
        sovereign_sdk::snapshot::Dir::open(dir)?.rollback(id)
    }

    fn drop_snapshot(&mut self, dir: &str, id: u64) -> io::Result<()> {
        sovereign_sdk::snapshot::Dir::open(dir)?.drop_snapshot(id)
    }

    fn head(&self, path: &str, n: usize) -> io::Result<Vec<u8>> {
        use std::io::Read;
        let mut out = Vec::new();
        std::fs::File::open(path)?.take(n as u64).read_to_end(&mut out)?;
        Ok(out)
    }
}

/// Path -> (is a directory, size).
type Tree = BTreeMap<String, (bool, u64)>;

/// A file tree in memory: path -> (is a directory, size).
#[derive(Clone, Debug)]
pub struct MemFs {
    nodes: Tree,
    /// The bytes of the files given some ([`MemFs::file_with`]); the
    /// others read as empty.
    data: BTreeMap<String, Vec<u8>>,
    snaps: BTreeMap<String, Vec<(SnapInfo, Tree)>>,
    next_id: u64,
    generation: u64,
}

impl Default for MemFs {
    fn default() -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert("/".into(), (true, 0));
        Self { nodes, data: BTreeMap::new(), snaps: BTreeMap::new(), next_id: 1, generation: 1 }
    }
}

fn not_found() -> io::Error {
    io::Error::from(io::ErrorKind::NotFound)
}

impl MemFs {
    /// An empty tree (just `/`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a file of `size` bytes (and its parent directories).
    pub fn file(&mut self, path: &str, size: u64) {
        self.dirs(&parent(path));
        self.nodes.insert(path.into(), (false, size));
    }

    /// Add a file holding `bytes` (and its parent directories).
    pub fn file_with(&mut self, path: &str, bytes: &[u8]) {
        self.file(path, bytes.len() as u64);
        self.data.insert(path.into(), bytes.to_vec());
    }

    /// Add directory `path` and its parents.
    pub fn dirs(&mut self, path: &str) {
        let mut p = String::new();
        for part in path.split('/').filter(|s| !s.is_empty()) {
            p.push('/');
            p.push_str(part);
            self.nodes.entry(p.clone()).or_insert((true, 0));
        }
    }

    fn under(path: &str, root: &str) -> bool {
        path == root || path.starts_with(&format!("{}/", root.trim_end_matches('/'))) || root == "/"
    }

    fn subtree(&self, dir: &str) -> BTreeMap<String, (bool, u64)> {
        self.nodes.iter().filter(|(p, _)| Self::under(p, dir)).map(|(p, v)| (p.clone(), *v)).collect()
    }

    fn digest(tree: &BTreeMap<String, (bool, u64)>) -> [u8; 32] {
        let mut h = cherub_blake3::Hasher::new();
        for (p, (d, s)) in tree {
            h.update(format!("{p}\0{d}\0{s}\n").as_bytes());
        }
        *h.finalize().as_bytes()
    }
}

impl Fs for MemFs {
    fn list(&self, dir: &str) -> io::Result<Vec<DirEntry>> {
        if !self.is_dir(dir) {
            return Err(not_found());
        }
        let mut out: Vec<DirEntry> = self
            .nodes
            .iter()
            .filter(|(p, _)| p.as_str() != "/" && parent(p) == dir)
            .map(|(p, (d, s))| DirEntry { name: p.rsplit('/').next().unwrap_or("").into(), dir: *d, size: *s })
            .collect();
        sort_entries(&mut out);
        Ok(out)
    }

    fn is_dir(&self, path: &str) -> bool {
        self.nodes.get(path).is_some_and(|n| n.0)
    }

    fn exists(&self, path: &str) -> bool {
        self.nodes.contains_key(path)
    }

    fn mkdir(&mut self, path: &str) -> io::Result<()> {
        if self.exists(path) {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        if !self.is_dir(&parent(path)) {
            return Err(not_found());
        }
        self.nodes.insert(path.into(), (true, 0));
        self.generation += 1;
        Ok(())
    }

    fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
        if !self.exists(from) {
            return Err(not_found());
        }
        if self.exists(to) {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        let moved: Vec<(String, (bool, u64))> = self
            .nodes
            .iter()
            .filter(|(p, _)| Self::under(p, from) && from != "/")
            .map(|(p, v)| (p.clone(), *v))
            .collect();
        for (p, v) in moved {
            self.nodes.remove(&p);
            self.nodes.insert(format!("{to}{}", &p[from.len()..]), v);
        }
        self.generation += 1;
        Ok(())
    }

    fn remove(&mut self, path: &str) -> io::Result<()> {
        if path == "/" || !self.exists(path) {
            return Err(not_found());
        }
        self.nodes.retain(|p, _| !Self::under(p, path));
        self.generation += 1;
        Ok(())
    }

    fn snapshots(&self, dir: &str) -> io::Result<Vec<SnapInfo>> {
        if !self.is_dir(dir) {
            return Err(not_found());
        }
        Ok(self.snaps.get(dir).map(|v| v.iter().map(|s| s.0).collect()).unwrap_or_default())
    }

    fn snapshot(&mut self, dir: &str) -> io::Result<SnapInfo> {
        if !self.is_dir(dir) {
            return Err(not_found());
        }
        let tree = self.subtree(dir);
        let info = SnapInfo { id: self.next_id, generation: self.generation, digest: Self::digest(&tree) };
        self.next_id += 1;
        self.snaps.entry(dir.into()).or_default().push((info, tree));
        Ok(info)
    }

    fn rollback(&mut self, dir: &str, id: u64) -> io::Result<()> {
        let tree = self
            .snaps
            .get(dir)
            .and_then(|v| v.iter().find(|s| s.0.id == id))
            .map(|s| s.1.clone())
            .ok_or_else(not_found)?;
        self.nodes.retain(|p, _| !Self::under(p, dir) || p == dir);
        self.nodes.extend(tree);
        self.generation += 1;
        Ok(())
    }

    fn drop_snapshot(&mut self, dir: &str, id: u64) -> io::Result<()> {
        let v = self.snaps.get_mut(dir).ok_or_else(not_found)?;
        let before = v.len();
        v.retain(|s| s.0.id != id);
        if v.len() == before { Err(not_found()) } else { Ok(()) }
    }

    fn head(&self, path: &str, n: usize) -> io::Result<Vec<u8>> {
        match self.nodes.get(path) {
            Some((false, _)) => Ok(self.data.get(path).map(|d| d[..d.len().min(n)].to_vec()).unwrap_or_default()),
            Some((true, _)) => Err(io::Error::from(io::ErrorKind::IsADirectory)),
            None => Err(not_found()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(join("/", "a"), "/a");
        assert_eq!(join("/a", "b"), "/a/b");
        assert_eq!(parent("/a/b"), "/a");
        assert_eq!(parent("/a"), "/");
        assert_eq!(parent("/"), "/");
        assert!(valid_name("notes.txt") && !valid_name("a/b") && !valid_name("..") && !valid_name(""));
    }

    #[test]
    fn mem_tree_and_snapshots() {
        let mut fs = MemFs::new();
        fs.file("/home/user/b.txt", 3);
        fs.file("/home/user/A.txt", 5);
        fs.dirs("/home/user/zdir");
        let names: Vec<String> = fs.list("/home/user").expect("list").into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["zdir", "A.txt", "b.txt"], "directories first, then by name");
        let s = fs.snapshot("/home/user").expect("snap");
        fs.remove("/home/user/A.txt").expect("rm");
        fs.mkdir("/home/user/new").expect("mkdir");
        fs.rename("/home/user/zdir", "/home/user/ydir").expect("mv");
        assert!(fs.rename("/home/user/b.txt", "/home/user/ydir").is_err(), "target exists");
        fs.rollback("/home/user", s.id).expect("rollback");
        let names: Vec<String> = fs.list("/home/user").expect("list").into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["zdir", "A.txt", "b.txt"]);
        assert_eq!(fs.snapshots("/home/user").expect("list").len(), 1);
        fs.drop_snapshot("/home/user", s.id).expect("drop");
        assert!(fs.snapshots("/home/user").expect("list").is_empty());
        assert!(fs.rollback("/home/user", s.id).is_err());
    }
}
