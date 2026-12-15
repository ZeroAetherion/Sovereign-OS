// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The Nine-Choir Sovereign Kingdom: how Sovereign OS (and its map of
//! Aetherion) names and organises what runs.
//!
//! * [`kingdom`]: three [`Sphere`]s of three [`Choir`]s, ranked 1 to 9
//!   (Seraphim, Cherubim, Ophanim, Dominions, Virtues, Powers,
//!   Principalities, Archangels, Angels), each with its Ring-0 (Aetherion) and
//!   Ring-3 (Sovereign OS) members; the Principalities rule the four realms
//!   of the Workload Decks ([`PrincipalitySpec`], [`Realm`]).
//! * Four **Archangels** ([`Archangel`]) are the subsystems: Michael
//!   (security), Gabriel (networking), Raphael (system health and recovery)
//!   and Uriel (files). They are fixed: this enum is the whole set.
//! * An **Angel** is one long-running program under an Archangel, declared
//!   by a `NAME.angel` manifest in [`MANIFEST_DIR`] ([`AngelSpec`]) and kept
//!   running by `dominion-init` (the Dominions, rank 4): `gabriel-net`
//!   (`/bin/gabriel-net-angel`), `uriel-index` (`/bin/uriel-index-angel`).
//!   A manifest names its Choir: the Angels, or the Powers (rank 6, always
//!   under Michael; the planned `power-shield-angel`). [`ArchangelSpec`]
//!   groups the manifests under their Archangel.
//! * **Workers** ([`WorkerKind`]) label short-lived pieces of work inside a
//!   program: Scout (inspect), Scribe (write), Sentinel (guarded change),
//!   Watcher (wait on something outside).
//!
//! Init publishes what it supervises in [`STATUS_PATH`] ([`status`]);
//! `angelctl` reads the manifests and that record. Nothing here does I/O
//! but [`load_dir`].

#![forbid(unsafe_code)]

use std::fmt;
use std::path::Path;

pub mod kingdom;
pub mod status;

pub use kingdom::{Choir, KERNEL, PRINCIPALITIES, PrincipalitySpec, Realm, Sphere};

/// Where the manifests live on the root volume.
pub const MANIFEST_DIR: &str = "/etc/angels";
/// A manifest's file extension.
pub const EXTENSION: &str = "angel";
/// Suffix of every Angel's program name.
pub const BINARY_SUFFIX: &str = "-angel";
/// Where init publishes its supervision record.
pub const STATUS_PATH: &str = "/run/angels/status";
/// Largest manifest.
pub const MAX_MANIFEST: usize = 4096;
/// Most manifests init reads.
pub const MAX_ANGELS: usize = 32;
/// Longest Angel name.
pub const MAX_NAME: usize = 32;
/// Longest description.
pub const MAX_DESCRIPTION: usize = 200;

/// One of the four subsystems.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Archangel {
    /// Security: attestation, capability policy, the assistant's gates.
    Michael,
    /// Networking: the TCP/IP stack, DNS/TLS filtering, bus intent traffic.
    Gabriel,
    /// System health: telemetry, crash recovery, diagnostics.
    Raphael,
    /// Files: the BLAKE3 index, snapshots and rollback, verified search.
    Uriel,
}

impl Archangel {
    /// All four, in the order init starts their Angels.
    pub const ALL: [Archangel; 4] = [Self::Michael, Self::Gabriel, Self::Raphael, Self::Uriel];

    /// `Michael`, ...
    pub const fn name(self) -> &'static str {
        match self {
            Self::Michael => "Michael",
            Self::Gabriel => "Gabriel",
            Self::Raphael => "Raphael",
            Self::Uriel => "Uriel",
        }
    }

    /// `michael`, ...: the prefix of its Angels' names.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Michael => "michael",
            Self::Gabriel => "gabriel",
            Self::Raphael => "raphael",
            Self::Uriel => "uriel",
        }
    }

    /// What it is responsible for.
    pub const fn domain(self) -> &'static str {
        match self {
            Self::Michael => {
                "security: attestation (ophanim-attest), capability policy (cherub-cap), \
                 the assistant's Tier-2/Tier-3 approval gates"
            }
            Self::Gabriel => {
                "networking: TCP/IP over a raw lane, DHCP, DNS sinkhole and deny list (TLS stays in \
                 programs), dominion-bus intent traffic"
            }
            Self::Raphael => "system health: /proc and /sys telemetry, crash recovery (restart back-off), diagnostics",
            Self::Uriel => {
                "files: the deterministic BLAKE3 index, copy-on-write snapshots and rollback, verified search"
            }
        }
    }

    /// By [`id`](Self::id), any case.
    pub fn from_id(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.id().eq_ignore_ascii_case(s))
    }
}

impl fmt::Display for Archangel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A short-lived piece of work inside a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorkerKind {
    /// Reads and inspects (the assistant's Tier 1).
    Scout,
    /// Writes: an index pass, an approved change (the assistant's Tier 2).
    Scribe,
    /// A hard-to-undo change: snapshot first, rollback after (Tier 3).
    Sentinel,
    /// Waits on something outside: a sign-in poll, a token refresh.
    Watcher,
}

impl WorkerKind {
    /// All four.
    pub const ALL: [WorkerKind; 4] = [Self::Scout, Self::Scribe, Self::Sentinel, Self::Watcher];

    /// `Scout`, ...
    pub const fn name(self) -> &'static str {
        match self {
            Self::Scout => "Scout",
            Self::Scribe => "Scribe",
            Self::Sentinel => "Sentinel",
            Self::Watcher => "Watcher",
        }
    }

    /// What it does.
    pub const fn role(self) -> &'static str {
        match self {
            Self::Scout => "reads and inspects (tier 1)",
            Self::Scribe => "writes: an index pass, an approved change (tier 2)",
            Self::Sentinel => "guards a hard-to-undo change: snapshot first, rollback after (tier 3)",
            Self::Watcher => "waits on something outside: a sign-in poll, a token refresh",
        }
    }
}

impl fmt::Display for WorkerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A manifest that cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestError {
    /// The manifest's file name.
    pub file: String,
    /// The line, from 1 (0: the whole file).
    pub line: usize,
    /// What is wrong.
    pub what: String,
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            write!(f, "{}: {}", self.file, self.what)
        } else {
            write!(f, "{}:{}: {}", self.file, self.line, self.what)
        }
    }
}

impl std::error::Error for ManifestError {}

/// One Angel, as its manifest declares it.
///
/// ```text
/// # /etc/angels/gabriel-net.angel
/// name = gabriel-net
/// choir = angels
/// archangel = gabriel
/// exec = /bin/gabriel-net-angel
/// description = the TCP/IP stack on the first NIC with link
/// ```
///
/// `choir` is `angels` or `powers` (the Choirs init supervises); the Powers
/// stand under Michael. `name` is `<archangel>-<role>` for an Angel and
/// `power-<role>` for one of the Powers ([`name_prefix`]; lower-case
/// letters, digits, single hyphens, at most [`MAX_NAME`] bytes) and the file
/// is `<name>.angel`; `exec` is exactly `/bin/<name>-angel`; `description`
/// is optional. Blank lines and `#` comments are skipped; unknown or
/// repeated keys are refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AngelSpec {
    /// `gabriel-net`.
    pub name: String,
    /// Its Choir: [`Choir::Angels`] or [`Choir::Powers`].
    pub choir: Choir,
    /// The Archangel it serves (always Michael for the Powers).
    pub archangel: Archangel,
    /// `/bin/gabriel-net-angel`.
    pub exec: String,
    /// For people.
    pub description: String,
}

/// What a supervised program's name starts with: its Archangel's id for
/// an Angel (`gabriel-net`), `power` for one of the Powers (`power-shield`).
pub const fn name_prefix(choir: Choir, archangel: Archangel) -> &'static str {
    match choir {
        Choir::Powers => "power",
        _ => archangel.id(),
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
}

impl AngelSpec {
    /// Parse the manifest `file` (its file name) holding `text`.
    pub fn parse(file: &str, text: &str) -> Result<Self, ManifestError> {
        let err = |line: usize, what: String| ManifestError { file: file.to_string(), line, what };
        if text.len() > MAX_MANIFEST {
            return Err(err(0, format!("larger than {MAX_MANIFEST} bytes")));
        }
        let (mut name, mut choir, mut archangel, mut exec, mut description) = (None, None, None, None, None);
        for (i, raw) in text.lines().enumerate() {
            let n = i + 1;
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(err(n, "expected `key = value`".into()));
            };
            let (key, value) = (key.trim(), value.trim());
            if value.is_empty() {
                return Err(err(n, format!("`{key}` is empty")));
            }
            if value.chars().any(char::is_control) {
                return Err(err(n, format!("`{key}` holds a control character")));
            }
            let slot = match key {
                "name" => &mut name,
                "choir" => &mut choir,
                "archangel" => &mut archangel,
                "exec" => &mut exec,
                "description" => &mut description,
                other => return Err(err(n, format!("unknown key `{other}`"))),
            };
            if slot.is_some() {
                return Err(err(n, format!("`{key}` given twice")));
            }
            *slot = Some((n, value.to_string()));
        }
        let (name_line, name) = name.ok_or_else(|| err(0, "no `name`".into()))?;
        let (choir_line, choir) = choir.ok_or_else(|| err(0, "no `choir`".into()))?;
        let (arch_line, arch) = archangel.ok_or_else(|| err(0, "no `archangel`".into()))?;
        let (exec_line, exec) = exec.ok_or_else(|| err(0, "no `exec`".into()))?;
        let archangel = Archangel::from_id(&arch).ok_or_else(|| {
            err(arch_line, format!("unknown archangel `{arch}` (michael, gabriel, raphael or uriel)"))
        })?;
        let choir = Choir::from_id(&choir).ok_or_else(|| err(choir_line, format!("unknown choir `{choir}`")))?;
        if !choir.supervised() {
            return Err(err(
                choir_line,
                format!("init supervises only the Angels and the Powers, not the {choir} (rank {})", choir.rank()),
            ));
        }
        if choir == Choir::Powers && archangel != Archangel::Michael {
            return Err(err(arch_line, "the Powers stand under Michael".into()));
        }
        if !valid_name(&name) {
            return Err(err(name_line, format!("bad name `{name}`: lower-case letters, digits and single hyphens")));
        }
        let prefix = name_prefix(choir, archangel);
        if !name.strip_prefix(prefix).is_some_and(|rest| rest.len() > 1 && rest.starts_with('-')) {
            return Err(err(name_line, format!("`{name}` must be `{prefix}-<role>`")));
        }
        if file != format!("{name}.{EXTENSION}") {
            return Err(err(0, format!("an Angel named `{name}` lives in `{name}.{EXTENSION}`")));
        }
        let want = format!("/bin/{name}{BINARY_SUFFIX}");
        if exec != want {
            return Err(err(exec_line, format!("`exec` must be `{want}`")));
        }
        let description = description.map(|(_, d)| d).unwrap_or_default();
        if description.len() > MAX_DESCRIPTION {
            return Err(err(0, format!("description longer than {MAX_DESCRIPTION} bytes")));
        }
        Ok(Self { name, choir, archangel, exec, description })
    }

    /// `argv[0]` and the program's name: `gabriel-net-angel`.
    pub fn binary(&self) -> &str {
        self.exec.rsplit('/').next().unwrap_or(&self.exec)
    }

    /// The manifest text that parses back to this spec.
    pub fn render(&self) -> String {
        let mut s = format!(
            "name = {}\nchoir = {}\narchangel = {}\nexec = {}\n",
            self.name,
            self.choir.id(),
            self.archangel.id(),
            self.exec
        );
        if !self.description.is_empty() {
            s.push_str(&format!("description = {}\n", self.description));
        }
        s
    }
}

/// An Archangel and the Angels declared under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchangelSpec {
    /// Which.
    pub archangel: Archangel,
    /// Its Angels, by name.
    pub angels: Vec<AngelSpec>,
}

impl ArchangelSpec {
    /// All four Archangels in [`Archangel::ALL`] order, each with its Angels
    /// from `specs` sorted by name.
    pub fn hierarchy(specs: &[AngelSpec]) -> Vec<ArchangelSpec> {
        Archangel::ALL
            .into_iter()
            .map(|archangel| {
                let mut angels: Vec<AngelSpec> = specs.iter().filter(|s| s.archangel == archangel).cloned().collect();
                angels.sort_by(|a, b| a.name.cmp(&b.name));
                ArchangelSpec { archangel, angels }
            })
            .collect()
    }

    /// One line for logs: `Michael (no angels), Gabriel (gabriel-net), ...`.
    pub fn summary(hierarchy: &[ArchangelSpec]) -> String {
        hierarchy
            .iter()
            .map(|h| {
                let names: Vec<&str> = h.angels.iter().map(|a| a.name.as_str()).collect();
                let names = if names.is_empty() { "no angels".to_string() } else { names.join(", ") };
                format!("{} ({names})", h.archangel)
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Parse the manifests `(file name, text)`: the good ones (in
/// [`ArchangelSpec::hierarchy`] order) and one error per refused file.
/// Beyond [`MAX_ANGELS`] files, or a second Angel of the same name, is
/// refused too.
pub fn parse_all(files: &[(String, String)]) -> (Vec<AngelSpec>, Vec<ManifestError>) {
    let mut good: Vec<AngelSpec> = Vec::new();
    let mut bad = Vec::new();
    let mut files: Vec<&(String, String)> = files.iter().collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    for (i, (file, text)) in files.into_iter().enumerate() {
        if i >= MAX_ANGELS {
            bad.push(ManifestError { file: file.clone(), line: 0, what: format!("more than {MAX_ANGELS} manifests") });
            continue;
        }
        match AngelSpec::parse(file, text) {
            Ok(spec) if good.iter().any(|g| g.name == spec.name) => {
                bad.push(ManifestError { file: file.clone(), line: 0, what: format!("`{}` declared twice", spec.name) })
            }
            Ok(spec) => good.push(spec),
            Err(e) => bad.push(e),
        }
    }
    let ordered = ArchangelSpec::hierarchy(&good).into_iter().flat_map(|h| h.angels).collect();
    (ordered, bad)
}

/// Read every `*.angel` file in `dir` (normally [`MANIFEST_DIR`]) and
/// [`parse_all`] them. A missing directory is no Angels; an unreadable file
/// is an error for that file.
pub fn load_dir(dir: &Path) -> (Vec<AngelSpec>, Vec<ManifestError>) {
    let mut files = Vec::new();
    let mut bad = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return (Vec::new(), Vec::new()) };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != EXTENSION) {
            continue;
        }
        let file = entry.file_name().to_string_lossy().into_owned();
        match std::fs::metadata(&path) {
            Ok(m) if m.len() > MAX_MANIFEST as u64 => {
                bad.push(ManifestError { file, line: 0, what: format!("larger than {MAX_MANIFEST} bytes") });
                continue;
            }
            Ok(m) if !m.is_file() => {
                bad.push(ManifestError { file, line: 0, what: "not a regular file".into() });
                continue;
            }
            _ => {}
        }
        match std::fs::read_to_string(&path) {
            Ok(text) => files.push((file, text)),
            Err(e) => bad.push(ManifestError { file, line: 0, what: e.to_string() }),
        }
    }
    let (good, mut refused) = parse_all(&files);
    bad.append(&mut refused);
    (good, bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NET: &str = "# the network\nname = gabriel-net\nchoir = angels\narchangel = gabriel\nexec = /bin/gabriel-net-angel\n\
                       description = TCP/IP\n";

    fn spec(name: &str, a: Archangel) -> AngelSpec {
        AngelSpec {
            name: name.into(),
            choir: Choir::Angels,
            archangel: a,
            exec: format!("/bin/{name}-angel"),
            description: String::new(),
        }
    }

    #[test]
    fn archangels_and_workers() {
        assert_eq!(Archangel::ALL.map(Archangel::name), ["Michael", "Gabriel", "Raphael", "Uriel"]);
        for a in Archangel::ALL {
            assert_eq!(Archangel::from_id(a.id()), Some(a));
            assert_eq!(Archangel::from_id(a.name()), Some(a), "any case");
            assert!(!a.domain().is_empty());
        }
        assert_eq!(Archangel::from_id("lucifer"), None);
        assert_eq!(WorkerKind::ALL.map(WorkerKind::name), ["Scout", "Scribe", "Sentinel", "Watcher"]);
    }

    #[test]
    fn a_manifest_parses_and_renders_back() {
        let s = AngelSpec::parse("gabriel-net.angel", NET).expect("valid");
        assert_eq!(s.name, "gabriel-net");
        assert_eq!(s.archangel, Archangel::Gabriel);
        assert_eq!(s.choir, Choir::Angels);
        assert_eq!(s.binary(), "gabriel-net-angel");
        assert_eq!(s.description, "TCP/IP");
        assert_eq!(AngelSpec::parse("gabriel-net.angel", &s.render()), Ok(s));
    }

    #[test]
    fn bad_manifests_are_refused() {
        let cases: &[(&str, &str, &str)] = &[
            ("gabriel-net.angel", "name = gabriel-net\nchoir = angels\narchangel = gabriel\n", "no `exec`"),
            ("x.angel", "name = x\nname = y\n", "given twice"),
            ("gabriel-net.angel", "name = gabriel-net\nuser = root\n", "unknown key"),
            ("gabriel-net.angel", "name gabriel-net\n", "key = value"),
            ("gabriel-net.angel", "name =\n", "is empty"),
            (
                "gabriel-net.angel",
                "name = gabriel-net\nchoir = angels\narchangel = lucifer\nexec = /bin/gabriel-net-angel\n",
                "unknown archangel",
            ),
            (
                "uriel-net.angel",
                "name = uriel-net\nchoir = angels\narchangel = gabriel\nexec = /bin/uriel-net-angel\n",
                "must be `gabriel-<role>`",
            ),
            (
                "gabriel.angel",
                "name = gabriel\nchoir = angels\narchangel = gabriel\nexec = /bin/gabriel-angel\n",
                "must be `gabriel-<role>`",
            ),
            (
                "gabriel-Net.angel",
                "name = gabriel-Net\nchoir = angels\narchangel = gabriel\nexec = /bin/gabriel-Net-angel\n",
                "bad name",
            ),
            (
                "gabriel--net.angel",
                "name = gabriel--net\nchoir = angels\narchangel = gabriel\nexec = /bin/gabriel--net-angel\n",
                "bad name",
            ),
            ("net.angel", NET, "lives in `gabriel-net.angel`"),
            (
                "gabriel-net.angel",
                "name = gabriel-net\nchoir = angels\narchangel = gabriel\nexec = /bin/sovereign-net\n",
                "`exec` must be",
            ),
            (
                "gabriel-net.angel",
                "name = gabriel-net\nchoir = angels\narchangel = gabriel\nexec = /sbin/gabriel-net-angel\n",
                "`exec` must be",
            ),
        ];
        let choirs: &[(&str, &str, &str)] = &[
            (
                "gabriel-net.angel",
                "name = gabriel-net\narchangel = gabriel\nexec = /bin/gabriel-net-angel\n",
                "no `choir`",
            ),
            (
                "gabriel-net.angel",
                "name = gabriel-net\nchoir = nephilim\narchangel = gabriel\nexec = /bin/gabriel-net-angel\n",
                "unknown choir",
            ),
            (
                "gabriel-net.angel",
                "name = gabriel-net\nchoir = dominions\narchangel = gabriel\nexec = /bin/gabriel-net-angel\n",
                "only the Angels and the Powers",
            ),
            (
                "power-shield.angel",
                "name = power-shield\nchoir = powers\narchangel = gabriel\nexec = /bin/power-shield-angel\n",
                "under Michael",
            ),
            (
                "michael-shield.angel",
                "name = michael-shield\nchoir = powers\narchangel = michael\nexec = /bin/michael-shield-angel\n",
                "must be `power-<role>`",
            ),
        ];
        for (file, text, want) in cases.iter().chain(choirs) {
            let e = AngelSpec::parse(file, text).expect_err(text);
            assert!(e.to_string().contains(want), "{text:?}: {e} (wanted {want})");
        }
        let long = format!("{NET}description = {}\n", "x".repeat(MAX_DESCRIPTION + 1));
        assert!(AngelSpec::parse("gabriel-net.angel", &long).is_err());
        assert!(AngelSpec::parse("gabriel-net.angel", &"#".repeat(MAX_MANIFEST + 1)).is_err());
    }

    #[test]
    fn a_power_stands_under_michael() {
        let text = "name = power-shield\nchoir = powers\narchangel = michael\nexec = /bin/power-shield-angel\n";
        let s = AngelSpec::parse("power-shield.angel", text).expect("valid");
        assert_eq!((s.choir, s.archangel, s.binary()), (Choir::Powers, Archangel::Michael, "power-shield-angel"));
        assert_eq!(s.render(), text);
        assert_eq!(name_prefix(Choir::Angels, Archangel::Uriel), "uriel");
    }

    #[test]
    fn hierarchy_orders_by_archangel_then_name() {
        let specs = [
            spec("uriel-index", Archangel::Uriel),
            spec("gabriel-net", Archangel::Gabriel),
            spec("gabriel-mesh", Archangel::Gabriel),
        ];
        let h = ArchangelSpec::hierarchy(&specs);
        assert_eq!(h.len(), 4);
        assert_eq!(h[1].angels.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["gabriel-mesh", "gabriel-net"]);
        assert_eq!(
            ArchangelSpec::summary(&h),
            "Michael (no angels), Gabriel (gabriel-mesh, gabriel-net), Raphael (no angels), Uriel (uriel-index)"
        );
    }

    #[test]
    fn parse_all_refuses_duplicates_and_orders() {
        let files = vec![
            ("uriel-index.angel".to_string(), spec("uriel-index", Archangel::Uriel).render()),
            ("gabriel-net.angel".to_string(), NET.to_string()),
            ("bad.angel".to_string(), "oops\n".to_string()),
        ];
        let (good, bad) = parse_all(&files);
        assert_eq!(good.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["gabriel-net", "uriel-index"]);
        assert_eq!(bad.len(), 1);
        assert_eq!(bad[0].file, "bad.angel");
        let twice = vec![
            ("gabriel-net.angel".to_string(), NET.to_string()),
            ("gabriel-net.angel".to_string(), NET.to_string()),
        ];
        assert_eq!(parse_all(&twice).1.len(), 1);
    }

    #[test]
    fn shipped_manifests_are_valid() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rootfs/etc/angels");
        let (good, bad) = load_dir(&dir);
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(good.iter().map(|s| s.binary()).collect::<Vec<_>>(), ["gabriel-net-angel", "uriel-index-angel"]);
    }
}
