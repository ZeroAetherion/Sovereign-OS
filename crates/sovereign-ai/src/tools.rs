//! What the model may do, and at which tier.
//!
//! * **Tier 1, inspect** (runs at once): `system_info`, `hardware`,
//!   `list_processes`, `network_status`, `list_dir`, `read_file`.
//! * **Tier 2, confirm** (runs after the person approves a diff):
//!   `write_file` outside system directories.
//! * **Tier 3, guarded** (approval, then a snapshot of everything it can
//!   touch, then it runs; the snapshot can roll it back): `delete_path`,
//!   and `write_file` under `/etc`, `/bin`, `/sbin`, `/usr`, `/lib*`,
//!   `/opt`, `/var` or directly under `/`.
//!
//! Never: anything under `/proc` (writes), `/sys`, `/dev`, `/boot`;
//! process environments and memory; the AI's own keys and state. Every
//! argument is checked against the tool's schema before anything runs.

use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};

use crate::diff;
use crate::provider::{ToolCall, ToolSpec};

/// Largest file `read_file` returns (the rest is cut).
pub const READ_LIMIT: usize = 64 << 10;
/// Largest file `write_file` writes.
pub const WRITE_LIMIT: usize = 1 << 20;
/// Largest tool result sent to a model.
pub const RESULT_LIMIT: usize = 24 << 10;

/// How much care an action needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// Read-only: runs at once.
    Inspect = 1,
    /// Changes something: runs after approval of a diff.
    Confirm = 2,
    /// Changes something hard to undo: approval, snapshot, then runs.
    Guarded = 3,
}

impl Tier {
    /// 1, 2 or 3.
    pub fn number(self) -> u8 {
        self as u8
    }

    /// By number.
    pub fn from_number(n: u8) -> Option<Self> {
        match n {
            1 => Some(Self::Inspect),
            2 => Some(Self::Confirm),
            3 => Some(Self::Guarded),
            _ => None,
        }
    }
}

impl fmt::Display for Tier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "tier {}", self.number())
    }
}

/// What a planned action does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// A read-only tool.
    Inspect {
        /// Which.
        tool: String,
        /// Its path argument, if any.
        path: Option<String>,
    },
    /// Create or replace a file.
    Write {
        /// Absolute path.
        path: String,
        /// New contents.
        content: String,
    },
    /// Delete a file or directory tree.
    Delete {
        /// Absolute path.
        path: String,
    },
}

/// A checked tool call, ready to approve or run.
#[derive(Debug, Clone)]
pub struct Plan {
    /// Its tier.
    pub tier: Tier,
    /// One line for people.
    pub summary: String,
    /// What it changes, as a unified diff (Tier 2/3).
    pub diff: String,
    /// What a Tier-3 snapshot must cover.
    pub paths: Vec<String>,
    /// The action.
    pub action: Action,
}

const NEVER: &[&str] = &["/sys", "/dev", "/boot"];
const SYSTEM: &[&str] = &["/etc", "/bin", "/sbin", "/usr", "/lib", "/lib64", "/opt", "/var"];

fn under(path: &str, dir: &str) -> bool {
    path == dir || path.starts_with(&format!("{dir}/"))
}

/// The tools and the places they must not touch.
#[derive(Debug, Clone)]
pub struct Tools {
    /// The AI's own state (history, audit, snapshots): never touched.
    pub state_dir: PathBuf,
    /// The AI's keys: never read.
    pub keys_dir: PathBuf,
    /// netd's socket, for `network_status`.
    pub net_socket: String,
}

fn obj(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required, "additionalProperties": false})
}

/// The tool specifications models see.
pub fn specs() -> Vec<ToolSpec> {
    let path = json!({"type": "string", "description": "Absolute path"});
    vec![
        ToolSpec {
            name: "system_info",
            description: "Tier 1 (read-only). CPU model and count, memory, kernel, uptime and load of this machine.",
            schema: obj(json!({}), &[]),
        },
        ToolSpec {
            name: "hardware",
            description: "Tier 1 (read-only). PCI devices, block devices, input devices and displays this machine reports.",
            schema: obj(json!({}), &[]),
        },
        ToolSpec {
            name: "list_processes",
            description: "Tier 1 (read-only). Running processes: pid, state and name.",
            schema: obj(json!({}), &[]),
        },
        ToolSpec {
            name: "network_status",
            description: "Tier 1 (read-only). The network link, address, gateway and DNS servers.",
            schema: obj(json!({}), &[]),
        },
        ToolSpec {
            name: "list_dir",
            description: "Tier 1 (read-only). Entries of a directory with their kind and size.",
            schema: obj(json!({"path": path}), &["path"]),
        },
        ToolSpec {
            name: "read_file",
            description: "Tier 1 (read-only). A text file's contents (the first 64 KiB).",
            schema: obj(json!({"path": path}), &["path"]),
        },
        ToolSpec {
            name: "write_file",
            description: "Tier 2, or tier 3 under system directories. Create or replace a text file. The person sees the diff and must approve it first.",
            schema: obj(
                json!({"path": path, "content": {"type": "string", "description": "The whole new contents"}}),
                &["path", "content"],
            ),
        },
        ToolSpec {
            name: "delete_path",
            description: "Tier 3. Delete a file or directory tree. The person must approve it; a snapshot is taken first so it can be rolled back.",
            schema: obj(json!({"path": path}), &["path"]),
        },
    ]
}

/// The call's arguments checked against its schema: every required
/// property present with its type, nothing else.
fn validate(call: &ToolCall) -> Result<(), String> {
    if let Some(raw) = &call.invalid {
        return Err(format!("{{\"INVALID_JSON\": {}}}", Value::String(raw.clone())));
    }
    let spec =
        specs().into_iter().find(|s| s.name == call.name).ok_or_else(|| format!("no tool named {:?}", call.name))?;
    let input = call.input.as_object().ok_or("arguments must be an object")?;
    let props = spec.schema["properties"].as_object().cloned().unwrap_or_default();
    for (k, v) in input {
        let p = props.get(k).ok_or_else(|| format!("unknown argument {k:?}"))?;
        if p["type"] == "string" && !v.is_string() {
            return Err(format!("argument {k:?} must be a string"));
        }
    }
    for r in spec.schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if !input.contains_key(r) {
            return Err(format!("missing argument {r:?}"));
        }
    }
    Ok(())
}

/// `path` cleaned: absolute, no `.`/`..`, no NUL, no doubled slashes.
pub fn clean_path(path: &str) -> Result<String, String> {
    if path.len() > 4096 || path.contains('\0') {
        return Err("bad path".into());
    }
    let p = Path::new(path);
    if !p.is_absolute() {
        return Err(format!("{path:?} is not an absolute path"));
    }
    let mut out = String::new();
    for c in p.components() {
        match c {
            Component::RootDir => {}
            Component::Normal(s) => {
                out.push('/');
                out.push_str(s.to_str().ok_or("path is not UTF-8")?);
            }
            Component::CurDir | Component::ParentDir | Component::Prefix(_) => {
                return Err(format!("{path:?}: `.` and `..` are not allowed"));
            }
        }
    }
    Ok(if out.is_empty() { "/".into() } else { out })
}

fn read_text(path: &str, limit: usize) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let bytes = &bytes[..bytes.len().min(limit)];
    Some(String::from_utf8_lossy(bytes).into_owned())
}

fn first_line_with(text: &str, key: &str) -> Option<String> {
    text.lines().find(|l| l.starts_with(key)).and_then(|l| l.split_once(':')).map(|(_, v)| v.trim().to_string())
}

impl Tools {
    /// Tools for a system whose AI state is under `state_dir` and keys
    /// under `keys_dir`.
    pub fn new(state_dir: &Path, keys_dir: &Path) -> Self {
        Self {
            state_dir: state_dir.to_path_buf(),
            keys_dir: keys_dir.to_path_buf(),
            net_socket: sovereign_net::proto::SOCKET.into(),
        }
    }

    fn own(&self, path: &str) -> bool {
        let state = self.state_dir.to_string_lossy();
        let keys = self.keys_dir.to_string_lossy();
        under(path, &state) || under(path, &keys)
    }

    fn readable(&self, path: &str) -> Result<(), String> {
        if under(path, &self.keys_dir.to_string_lossy()) {
            return Err("the AI's keys are never read".into());
        }
        let parts: Vec<&str> = path.split('/').collect();
        if under(path, "/proc") && parts.len() >= 4 && ["environ", "mem", "maps", "cmdline"].contains(&parts[3]) {
            return Err("process environments and memory are never read".into());
        }
        if path == "/proc/kcore" || under(path, "/dev") {
            return Err("device and kernel memory are never read".into());
        }
        Ok(())
    }

    fn writable(&self, path: &str) -> Result<Tier, String> {
        if path == "/" || under(path, "/proc") || NEVER.iter().any(|d| under(path, d)) {
            return Err(format!("{path} is never changed"));
        }
        if self.own(path) {
            return Err("the AI's own state and keys are never changed".into());
        }
        let top_level = path.matches('/').count() == 1;
        if top_level || SYSTEM.iter().any(|d| under(path, d)) { Ok(Tier::Guarded) } else { Ok(Tier::Confirm) }
    }

    /// Check `call` and plan it.
    pub fn plan(&self, call: &ToolCall) -> Result<Plan, String> {
        validate(call)?;
        let arg = |k: &str| call.input.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        match call.name.as_str() {
            "system_info" | "hardware" | "list_processes" | "network_status" => Ok(Plan {
                tier: Tier::Inspect,
                summary: call.name.clone(),
                diff: String::new(),
                paths: vec![],
                action: Action::Inspect { tool: call.name.clone(), path: None },
            }),
            "list_dir" | "read_file" => {
                let path = clean_path(&arg("path"))?;
                self.readable(&path)?;
                Ok(Plan {
                    tier: Tier::Inspect,
                    summary: format!("{} {path}", call.name),
                    diff: String::new(),
                    paths: vec![],
                    action: Action::Inspect { tool: call.name.clone(), path: Some(path) },
                })
            }
            "write_file" => {
                let path = clean_path(&arg("path"))?;
                let tier = self.writable(&path)?;
                let content = arg("content");
                if content.len() > WRITE_LIMIT {
                    return Err(format!("content is larger than {WRITE_LIMIT} bytes"));
                }
                if Path::new(&path).is_dir() {
                    return Err(format!("{path} is a directory"));
                }
                let old = fs::read(&path).ok();
                let diff = match &old {
                    Some(b) => match std::str::from_utf8(b) {
                        Ok(t) => diff::unified(&path, Some(t), Some(&content)),
                        Err(_) => format!(
                            "--- a{path}\n+++ b{path}\n@@ binary file ({} bytes) replaced by text ({} bytes) @@\n",
                            b.len(),
                            content.len()
                        ),
                    },
                    None => diff::unified(&path, None, Some(&content)),
                };
                let verb = if old.is_some() { "replace" } else { "create" };
                Ok(Plan {
                    tier,
                    summary: format!("{verb} {path} ({} bytes)", content.len()),
                    diff,
                    paths: vec![path.clone()],
                    action: Action::Write { path, content },
                })
            }
            "delete_path" => {
                let path = clean_path(&arg("path"))?;
                self.writable(&path)?;
                let meta = fs::symlink_metadata(&path).map_err(|e| format!("{path}: {e}"))?;
                let diff = if meta.is_dir() {
                    let n = fs::read_dir(&path).map(|d| d.count()).unwrap_or(0);
                    format!(
                        "--- a{path}/\n+++ /dev/null\n@@ directory with {n} entries removed, with everything under it @@\n"
                    )
                } else {
                    match read_text(&path, diff::MAX_LINES * 200) {
                        Some(t) if fs::read(&path).is_ok_and(|b| std::str::from_utf8(&b).is_ok()) => {
                            diff::unified(&path, Some(&t), None)
                        }
                        _ => format!("--- a{path}\n+++ /dev/null\n@@ file of {} bytes removed @@\n", meta.len()),
                    }
                };
                Ok(Plan {
                    tier: Tier::Guarded,
                    summary: format!("delete {path}"),
                    diff,
                    paths: vec![path.clone()],
                    action: Action::Delete { path },
                })
            }
            other => Err(format!("no tool named {other:?}")),
        }
    }

    /// Run a planned action (approved, if it needed approval).
    pub fn run(&self, plan: &Plan) -> Result<String, String> {
        match &plan.action {
            Action::Inspect { tool, path } => self.inspect(tool, path.as_deref()),
            Action::Write { path, content } => {
                if let Some(dir) = Path::new(path).parent() {
                    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                }
                fs::write(path, content).map_err(|e| format!("{path}: {e}"))?;
                Ok(format!("wrote {path} ({} bytes)", content.len()))
            }
            Action::Delete { path } => {
                let meta = fs::symlink_metadata(path).map_err(|e| format!("{path}: {e}"))?;
                if meta.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }
                    .map_err(|e| format!("{path}: {e}"))?;
                Ok(format!("deleted {path}"))
            }
        }
    }

    fn inspect(&self, tool: &str, path: Option<&str>) -> Result<String, String> {
        let out = match tool {
            "system_info" => system_info(),
            "hardware" => hardware(),
            "list_processes" => list_processes(),
            "network_status" => match sovereign_net::Net::at(&self.net_socket).status() {
                Ok(s) => format!("{s:?}"),
                Err(e) => format!("network unavailable: {e}"),
            },
            "list_dir" => {
                let path = path.unwrap_or("/");
                let mut entries: Vec<String> = fs::read_dir(path)
                    .map_err(|e| format!("{path}: {e}"))?
                    .filter_map(Result::ok)
                    .take(500)
                    .map(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        match e.metadata() {
                            Ok(m) if m.is_dir() => format!("{name}/"),
                            Ok(m) => format!("{name} ({} bytes)", m.len()),
                            Err(_) => name,
                        }
                    })
                    .collect();
                entries.sort();
                entries.join("\n")
            }
            "read_file" => {
                let path = path.unwrap_or("");
                let bytes = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
                let cut = bytes.len() > READ_LIMIT;
                let mut text = String::from_utf8_lossy(&bytes[..bytes.len().min(READ_LIMIT)]).into_owned();
                if cut {
                    text.push_str(&format!("\n[... cut: the file has {} bytes]", bytes.len()));
                }
                text
            }
            other => return Err(format!("no tool named {other:?}")),
        };
        Ok(out)
    }
}

fn system_info() -> String {
    let cpuinfo = read_text("/proc/cpuinfo", 1 << 20).unwrap_or_default();
    let model = first_line_with(&cpuinfo, "model name").unwrap_or_else(|| "unknown".into());
    let cpus = cpuinfo.lines().filter(|l| l.starts_with("processor")).count();
    let meminfo = read_text("/proc/meminfo", 1 << 16).unwrap_or_default();
    let mem = |k: &str| first_line_with(&meminfo, k).unwrap_or_else(|| "unknown".into());
    let kernel = read_text("/proc/version", 4096).unwrap_or_else(|| "unknown".into());
    let uptime = read_text("/proc/uptime", 256)
        .and_then(|u| u.split_whitespace().next()?.parse::<f64>().ok())
        .map_or("unknown".into(), |s| format!("{} s", s as u64));
    let load = read_text("/proc/loadavg", 256).unwrap_or_default();
    format!(
        "CPU: {model}\nLogical CPUs: {cpus}\nMemory total: {}\nMemory available: {}\nKernel: {}\nUptime: {uptime}\nLoad: {}",
        mem("MemTotal"),
        mem("MemAvailable"),
        kernel.trim(),
        load.trim()
    )
}

fn hardware() -> String {
    let mut out = Vec::new();
    let list = |dir: &str| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> =
            fs::read_dir(dir).map(|d| d.filter_map(|e| Some(e.ok()?.path())).collect()).unwrap_or_default();
        v.sort();
        v
    };
    for dev in list("/sys/bus/pci/devices").into_iter().take(64) {
        let f = |n: &str| read_text(&dev.join(n).to_string_lossy(), 64).unwrap_or_default().trim().to_string();
        out.push(format!(
            "pci {}: vendor {} device {} class {}",
            dev.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            f("vendor"),
            f("device"),
            f("class")
        ));
    }
    for b in list("/sys/block").into_iter().take(32) {
        let size = read_text(&b.join("size").to_string_lossy(), 64)
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map_or("?".into(), |s| format!("{} MiB", (s * 512) >> 20));
        out.push(format!(
            "block {}: {size}",
            b.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        ));
    }
    if let Some(input) = read_text("/proc/bus/input/devices", 1 << 16) {
        for name in input.lines().filter_map(|l| l.strip_prefix("N: Name=")).take(32) {
            out.push(format!("input: {}", name.trim_matches('"')));
        }
    }
    for d in list("/sys/class/drm").into_iter().take(16) {
        out.push(format!("display: {}", d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    }
    for d in list("/dev").into_iter().filter(|p| p.to_string_lossy().starts_with("/dev/nvme")).take(16) {
        out.push(format!("nvme: {}", d.display()));
    }
    if out.is_empty() { "No hardware details are exposed by this kernel.".into() } else { out.join("\n") }
}

fn list_processes() -> String {
    let mut rows: Vec<(u32, String)> = fs::read_dir("/proc")
        .map(|d| {
            d.filter_map(|e| {
                let pid: u32 = e.ok()?.file_name().to_str()?.parse().ok()?;
                let stat = read_text(&format!("/proc/{pid}/stat"), 4096)?;
                let (open, close) = (stat.find('(')?, stat.rfind(')')?);
                let name = &stat[open + 1..close];
                let state = stat[close + 1..].split_whitespace().next().unwrap_or("?");
                Some((pid, format!("{pid} {state} {name}")))
            })
            .collect()
        })
        .unwrap_or_default();
    rows.sort();
    rows.into_iter().take(300).map(|(_, r)| r).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, input: Value) -> ToolCall {
        ToolCall { id: "t".into(), name: name.into(), input, invalid: None }
    }

    fn tools() -> Tools {
        Tools::new(Path::new("/var/lib/sovereign-ai"), Path::new("/etc/sovereign-ai"))
    }

    #[test]
    fn tiers_and_refusals() {
        let t = tools();
        let tier = |name: &str, input: Value| t.plan(&call(name, input)).map(|p| p.tier);
        assert_eq!(tier("system_info", json!({})), Ok(Tier::Inspect));
        assert_eq!(tier("read_file", json!({"path": "/proc/cpuinfo"})), Ok(Tier::Inspect));
        assert_eq!(tier("write_file", json!({"path": "/tmp/x/notes.txt", "content": "hi"})), Ok(Tier::Confirm));
        assert_eq!(tier("write_file", json!({"path": "/etc/hostname", "content": "box"})), Ok(Tier::Guarded));
        assert_eq!(tier("write_file", json!({"path": "/notes", "content": "x"})), Ok(Tier::Guarded));
        for (name, input) in [
            ("read_file", json!({"path": "/etc/sovereign-ai/keys"})),
            ("read_file", json!({"path": "/proc/1/environ"})),
            ("read_file", json!({"path": "relative.txt"})),
            ("read_file", json!({"path": "/tmp/../etc/sovereign-ai/keys"})),
            ("write_file", json!({"path": "/boot/limine.conf", "content": ""})),
            ("write_file", json!({"path": "/proc/sys/x", "content": ""})),
            ("write_file", json!({"path": "/var/lib/sovereign-ai/audit.jsonl", "content": ""})),
            ("delete_path", json!({"path": "/"})),
            ("read_file", json!({"path": 5})),
            ("read_file", json!({})),
            ("read_file", json!({"path": "/x", "extra": 1})),
            ("format_disk", json!({})),
        ] {
            assert!(t.plan(&call(name, input.clone())).is_err(), "{name} {input}");
        }
        let bad =
            ToolCall { id: "t".into(), name: "read_file".into(), input: json!({}), invalid: Some("{\"pa".into()) };
        assert!(t.plan(&bad).expect_err("invalid").starts_with("{\"INVALID_JSON\""));
    }

    #[test]
    fn write_and_delete_plans() {
        let dir = std::env::temp_dir().join(format!("sovereign-ai-tools-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let f = format!("{}/notes.txt", dir.display());
        fs::write(&f, "one\ntwo\n").expect("write");
        let t = tools();
        let p = t.plan(&call("write_file", json!({"path": f, "content": "one\n2\n"}))).expect("plan");
        assert!(p.diff.contains("-two\n+2\n"), "{}", p.diff);
        assert!(p.summary.starts_with("replace "));
        assert_eq!(fs::read_to_string(&f).expect("read"), "one\ntwo\n", "planning changes nothing");
        t.run(&p).expect("run");
        assert_eq!(fs::read_to_string(&f).expect("read"), "one\n2\n");
        let p = t.plan(&call("delete_path", json!({"path": f}))).expect("plan");
        assert_eq!((p.tier, p.paths.clone()), (Tier::Guarded, vec![f.clone()]));
        assert!(p.diff.contains("-one\n-2\n"));
        t.run(&p).expect("run");
        assert!(!Path::new(&f).exists());
        let info = t.run(&t.plan(&call("system_info", json!({}))).expect("plan")).expect("run");
        assert!(info.contains("Logical CPUs:"));
        let _ = fs::remove_dir_all(&dir);
    }
}
