//! The Nine-Choir Sovereign Kingdom: three Spheres of three Choirs, ranked
//! 1 (nearest the throne) to 9, across Popcorn (Ring 0) and Sovereign OS
//! (Ring 3).
//!
//! The map is a naming convention. On the Ring-0 side it names Popcorn
//! crates as they are (the kernel is a pinned, read-only dependency and is
//! never renamed from here); on the Ring-3 side it names Sovereign OS
//! programs, and the ones still planned ([`Choir::planned`]).

use std::fmt;

/// A third of the Kingdom.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Sphere {
    /// Ranks 1-3: the kernel's core, integrity and record.
    First,
    /// Ranks 4-6: governance, compatibility, defence.
    Second,
    /// Ranks 7-9: the realms, the subsystems and the workers.
    Third,
}

impl Sphere {
    /// All three, in order.
    pub const ALL: [Sphere; 3] = [Self::First, Self::Second, Self::Third];

    /// `First Sphere`, ...
    pub const fn name(self) -> &'static str {
        match self {
            Self::First => "First Sphere",
            Self::Second => "Second Sphere",
            Self::Third => "Third Sphere",
        }
    }

    /// Its three Choirs, by rank.
    pub fn choirs(self) -> [Choir; 3] {
        let first = match self {
            Self::First => 0,
            Self::Second => 3,
            Self::Third => 6,
        };
        [Choir::ALL[first], Choir::ALL[first + 1], Choir::ALL[first + 2]]
    }
}

impl fmt::Display for Sphere {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One of the nine Choirs, in strict descending order (rank 1 first).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Choir {
    /// Rank 1: the framekernel itself.
    Seraphim = 1,
    /// Rank 2: integrity and keys.
    Cherubim,
    /// Rank 3 (Thrones): the record.
    Ophanim,
    /// Rank 4: governance and orchestration.
    Dominions,
    /// Rank 5: compatibility.
    Virtues,
    /// Rank 6: defence and sandboxing.
    Powers,
    /// Rank 7: the realms (the Workload Decks).
    Principalities,
    /// Rank 8: the four subsystems.
    Archangels,
    /// Rank 9: the workers.
    Angels,
}

impl Choir {
    /// All nine, rank 1 to 9.
    pub const ALL: [Choir; 9] = [
        Self::Seraphim,
        Self::Cherubim,
        Self::Ophanim,
        Self::Dominions,
        Self::Virtues,
        Self::Powers,
        Self::Principalities,
        Self::Archangels,
        Self::Angels,
    ];

    /// 1 to 9.
    pub const fn rank(self) -> u8 {
        self as u8
    }

    /// Its Sphere.
    pub const fn sphere(self) -> Sphere {
        match self.rank() {
            1..=3 => Sphere::First,
            4..=6 => Sphere::Second,
            _ => Sphere::Third,
        }
    }

    /// `Seraphim`, ...
    pub const fn name(self) -> &'static str {
        match self {
            Self::Seraphim => "Seraphim",
            Self::Cherubim => "Cherubim",
            Self::Ophanim => "Ophanim",
            Self::Dominions => "Dominions",
            Self::Virtues => "Virtues",
            Self::Powers => "Powers",
            Self::Principalities => "Principalities",
            Self::Archangels => "Archangels",
            Self::Angels => "Angels",
        }
    }

    /// Its other name, if it has one (the Ophanim are the Thrones).
    pub const fn also_called(self) -> Option<&'static str> {
        match self {
            Self::Ophanim => Some("Thrones"),
            _ => None,
        }
    }

    /// `seraphim`, ...: the value of a manifest's `choir` key.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Seraphim => "seraphim",
            Self::Cherubim => "cherubim",
            Self::Ophanim => "ophanim",
            Self::Dominions => "dominions",
            Self::Virtues => "virtues",
            Self::Powers => "powers",
            Self::Principalities => "principalities",
            Self::Archangels => "archangels",
            Self::Angels => "angels",
        }
    }

    /// By [`id`](Self::id), name or other name (`thrones`), any case.
    pub fn from_id(s: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|c| c.id().eq_ignore_ascii_case(s) || c.also_called().is_some_and(|a| a.eq_ignore_ascii_case(s)))
    }

    /// What it does, in a few words.
    pub const fn role(self) -> &'static str {
        match self {
            Self::Seraphim => "the throne's fire: the framekernel itself",
            Self::Cherubim => "guardians of integrity and keys",
            Self::Ophanim => "the wheels that keep the record",
            Self::Dominions => "govern and orchestrate",
            Self::Virtues => "make foreign software run",
            Self::Powers => "stand against harm: security and sandboxing",
            Self::Principalities => "rule the realms the machine is used for",
            Self::Archangels => "lead the four subsystems",
            Self::Angels => "messengers: the workers that carry it out",
        }
    }

    /// Its members in Popcorn (Ring 0), by crate.
    pub const fn ring0(self) -> &'static str {
        match self {
            Self::Seraphim => "popcorn-frame (the only crate touching raw hardware: traps, paging), popcorn-kernel",
            Self::Cherubim => "popcorn-crypto (BLAKE3, SHA-2/3, ML-KEM, ML-DSA), popcorn-attest (TPM measurements)",
            Self::Ophanim => "popcorn-agent audit logs, popcorn-bus audited dispatch, popcorn-snap sealed checkpoints",
            Self::Dominions => "popcorn-agent (processes, threads, budgets, scheduling), popcorn-mm",
            Self::Virtues => "popcorn-linux-abi, popcorn-win32-rs, popcorn-adapt, popcorn-hv",
            Self::Powers => {
                "popcorn-cap (capabilities), popcorn-iommu (DMA firewall), popcorn-ext (sandboxed extensions)"
            }
            Self::Principalities => "popcorn-bus intent namespaces (app.*, sys.*)",
            Self::Archangels => "the subsystem stacks: popcorn-net-mesh, popcorn-fs, popcorn-gpu, popcorn-npu",
            Self::Angels => "drivers and rings: popcorn-nvme, popcorn-usb, popcorn-ring, popcorn-console, popcorn-hal",
        }
    }

    /// Its members in Sovereign OS (Ring 3).
    pub const fn ring3(self) -> &'static str {
        match self {
            Self::Seraphim => "none: user space never stands this close",
            Self::Cherubim => "cherub-blake3 (BLAKE3 for user space, checked against the official vectors)",
            Self::Ophanim => "the assistant's hash-chained audit trail (sovereign-ai --audit)",
            Self::Dominions => "dominion-init (/sbin/init, PID 1): sessions, Archangels, Angels",
            Self::Virtues => "the compatibility layer (planned)",
            Self::Powers => "the security, antivirus and sandbox tier under Michael (planned)",
            Self::Principalities => "the four realms of the Workload Decks: Gaming, DevOps, Studio, SystemHealth",
            Self::Archangels => "Michael (security), Gabriel (network), Raphael (health), Uriel (files)",
            Self::Angels => "the *-angel programs init supervises, and the workers Scout, Scribe, Sentinel, Watcher",
        }
    }

    /// Ring-3 programs reserved for it and not built yet.
    pub const fn planned(self) -> &'static [&'static str] {
        match self {
            Self::Ophanim => &["ophanim-audit"],
            Self::Virtues => &["virtue-compat"],
            Self::Powers => &["power-shield-angel"],
            Self::Principalities => &["sovereign-void", "sovereign-studio"],
            _ => &[],
        }
    }

    /// Whether init supervises programs of this Choir from `*.angel`
    /// manifests: the Angels, and the Powers (each under Michael).
    pub const fn supervised(self) -> bool {
        matches!(self, Self::Angels | Self::Powers)
    }
}

impl fmt::Display for Choir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A realm of the Principalities: one of the four Workload Decks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Realm {
    /// Gaming.
    Gaming,
    /// Web server / DevOps.
    DevOps,
    /// Multimedia studio.
    Studio,
    /// System health.
    SystemHealth,
}

impl Realm {
    /// All four, in deck order.
    pub const ALL: [Realm; 4] = [Self::Gaming, Self::DevOps, Self::Studio, Self::SystemHealth];

    /// Its Principality.
    pub const fn spec(self) -> &'static PrincipalitySpec {
        match self {
            Self::Gaming => &PRINCIPALITIES[0],
            Self::DevOps => &PRINCIPALITIES[1],
            Self::Studio => &PRINCIPALITIES[2],
            Self::SystemHealth => &PRINCIPALITIES[3],
        }
    }
}

impl fmt::Display for Realm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.spec().name)
    }
}

/// A realm and what serves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrincipalitySpec {
    /// Which.
    pub realm: Realm,
    /// `Gaming`, `DevOps`, `Studio`, `SystemHealth`.
    pub name: &'static str,
    /// What it is about.
    pub focus: &'static str,
    /// Its own program, if one is planned for it.
    pub program: Option<&'static str>,
}

/// The four Principalities, in deck order.
pub const PRINCIPALITIES: [PrincipalitySpec; 4] = [
    PrincipalitySpec {
        realm: Realm::Gaming,
        name: "Gaming",
        focus: "display path, CPU and cache, input, background load",
        program: Some("sovereign-void"),
    },
    PrincipalitySpec {
        realm: Realm::DevOps,
        name: "DevOps",
        focus: "network, long-running programs, uptime",
        program: None,
    },
    PrincipalitySpec {
        realm: Realm::Studio,
        name: "Studio",
        focus: "display, memory headroom, scratch space, media",
        program: Some("sovereign-studio"),
    },
    PrincipalitySpec {
        realm: Realm::SystemHealth,
        name: "SystemHealth",
        focus: "memory, storage, the Angels, the file index",
        program: None,
    },
];

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn nine_choirs_in_three_spheres() {
        for (i, c) in Choir::ALL.into_iter().enumerate() {
            assert_eq!(usize::from(c.rank()), i + 1, "strict descending order");
            assert_eq!(Choir::from_id(c.id()), Some(c));
            assert_eq!(Choir::from_id(c.name()), Some(c));
            assert!(!c.role().is_empty() && !c.ring0().is_empty() && !c.ring3().is_empty());
        }
        let by_sphere: Vec<Choir> = Sphere::ALL.into_iter().flat_map(Sphere::choirs).collect();
        assert_eq!(by_sphere, Choir::ALL);
        assert!(Sphere::ALL.into_iter().all(|s| s.choirs().iter().all(|c| c.sphere() == s)));
        assert_eq!(Choir::Ophanim.also_called(), Some("Thrones"));
        assert_eq!(Choir::from_id("thrones"), Some(Choir::Ophanim));
        assert_eq!(
            Choir::ALL.into_iter().filter(|c| c.supervised()).collect::<Vec<_>>(),
            [Choir::Powers, Choir::Angels]
        );
        assert_eq!(Choir::Powers.planned(), ["power-shield-angel"]);
    }

    #[test]
    fn principalities_are_the_four_realms() {
        for r in Realm::ALL {
            assert_eq!(r.spec().realm, r);
        }
        assert_eq!(PRINCIPALITIES.map(|p| p.name), ["Gaming", "DevOps", "Studio", "SystemHealth"]);
        let planned = Choir::Principalities.planned();
        assert!(PRINCIPALITIES.iter().filter_map(|p| p.program).all(|p| planned.contains(&p)));
    }

    /// Every Popcorn crate the map names exists in the pinned kernel.
    #[test]
    fn ring0_names_are_popcorn_crates() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../kernel/popcorn/crates");
        if !crates.is_dir() {
            return; // submodule not checked out
        }
        for c in Choir::ALL {
            for word in c.ring0().split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-')) {
                if word.starts_with("popcorn-") {
                    assert!(crates.join(word).is_dir(), "{c}: {word} is not a Popcorn crate");
                }
            }
        }
    }
}
