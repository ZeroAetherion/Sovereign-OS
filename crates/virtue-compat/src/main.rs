// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `/bin/virtue-compat`: install, run, list and remove foreign Linux
//! programs, and say what they still need (`doctor`). See the library.

#![forbid(unsafe_code)]

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use sovereign_sdk::caps::{self, Kind};
use sovereign_sdk::sysinfo;
use virtue_compat::layout::{DATA, Layout};
use virtue_compat::{CHOIR, doctor, elf, env, pe, scope, vendor, wine};

const USAGE: &str = "usage:
  virtue-compat doctor [NAME]                           what NAME (claude) still needs here
  virtue-compat install NAME --from FILE --manifest M   install FILE as NAME, checked against the vendor's manifest.json M
  virtue-compat run [--unconfined] NAME [ARGS..]        run NAME in its environment, capability scope and Landlock rules
  virtue-compat run [--unconfined] wine [--prefix P] [--file EXE | ARGS..]
                                                        run Wine (images built with --wine) in a prefix of its own
                                                        (EXE's own one; on /data when it is mounted)
  virtue-compat list                                    installed programs
  virtue-compat remove NAME                             remove NAME";

/// Names `install` takes (each a program whose vendor manifest we read).
const PROGRAMS: [&str; 1] = ["claude"];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let layout = Layout::ram();
    let r = match args.first().map(String::as_str) {
        Some("doctor") => {
            let name = args.get(1).map_or("claude", String::as_str);
            let checks = doctor::checks(&doctor::Real { scratch: PathBuf::from("/tmp") }, &layout, name);
            print!("{}", doctor::report(&checks));
            Ok(())
        }
        Some("install") => install(&layout, &args[1..]),
        Some("run") => run(&layout, &args[1..]),
        Some("list") => list(&layout),
        Some("remove") if args.len() == 2 => remove(&layout, &args[1]),
        Some("-h" | "--help" | "help") => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(USAGE.to_string()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("virtue-compat: {e}");
            ExitCode::from(1)
        }
    }
}

fn program_name(name: &str) -> Result<&str, String> {
    PROGRAMS
        .iter()
        .copied()
        .find(|p| *p == name)
        .ok_or_else(|| format!("{name}: not a program virtue-compat installs ({})", PROGRAMS.join(", ")))
}

/// The version `install` recorded for `name`.
fn current(layout: &Layout, name: &str) -> Option<String> {
    let p = layout.home.join(".local/share/virtue-compat").join(name).join("current");
    let v = fs::read_to_string(p).ok()?;
    let v = v.trim();
    (!v.is_empty() && v.len() <= 64).then(|| v.to_string())
}

fn install(layout: &Layout, args: &[String]) -> Result<(), String> {
    let [name, from_flag, file, manifest_flag, manifest] = args else {
        return Err(format!(
            "install NAME --from FILE --manifest MANIFEST (fetching from the vendor waits on the network path; see doctor)\n{USAGE}"
        ));
    };
    if from_flag != "--from" || manifest_flag != "--manifest" {
        return Err(USAGE.to_string());
    }
    let name = program_name(name)?;
    let mut json = Vec::new();
    fs::File::open(manifest)
        .and_then(|f| f.take(vendor::MAX_MANIFEST as u64 + 1).read_to_end(&mut json))
        .map_err(|e| format!("{manifest}: {e}"))?;
    let release = vendor::parse(&json, name)?;
    let f = fs::File::open(file).map_err(|e| format!("{file}: {e}"))?;
    let (sum, size) = vendor::sha256(f).map_err(|e| format!("{file}: {e}"))?;
    vendor::verify(&release, &sum, size).map_err(|e| format!("{file} is not {name} {}: {e}", release.version))?;
    let mut head = Vec::new();
    fs::File::open(file)
        .and_then(|f| f.take(elf::HEAD as u64).read_to_end(&mut head))
        .map_err(|e| format!("{file}: {e}"))?;
    let loader = elf::loader(&head)?;
    let dest = layout.version_path(name, &release.version);
    let parent = dest.parent().ok_or("no directory")?;
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    copy_exec(Path::new(file), &dest)?;
    // `~/.local/bin/NAME` is a symbolic link to the version, as the
    // vendors' own installers make it (AetherionFS has links since v4.2.0).
    let bin = layout.local_bin();
    fs::create_dir_all(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
    link_to(&dest, &bin.join(name))?;
    let cur = layout.home.join(".local/share/virtue-compat").join(name).join("current");
    fs::write(&cur, format!("{}\n", release.version)).map_err(|e| format!("{}: {e}", cur.display()))?;
    println!(
        "virtue-compat: installed {name} {} ({size} bytes, SHA-256 {sum} as in the manifest; loader {}) in {}",
        release.version,
        loader.unwrap_or("none, static"),
        bin.join(name).display()
    );
    if !layout.persistent {
        println!("virtue-compat: {} is on the RAM root: it is gone at power-off", layout.home.display());
    }
    Ok(())
}

/// `link` becomes a symbolic link to `target`, replacing what was there (a
/// file of an earlier install or an older link).
fn link_to(target: &Path, link: &Path) -> Result<(), String> {
    match fs::symlink_metadata(link) {
        Ok(m) if m.is_dir() => return Err(format!("{}: a directory is in the way", link.display())),
        Ok(_) => fs::remove_file(link).map_err(|e| format!("{}: {e}", link.display()))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", link.display())),
    }
    std::os::unix::fs::symlink(target, link).map_err(|e| format!("{} -> {}: {e}", link.display(), target.display()))
}

fn copy_exec(from: &Path, to: &Path) -> Result<(), String> {
    fs::copy(from, to).map_err(|e| format!("{} -> {}: {e}", from.display(), to.display()))?;
    fs::set_permissions(to, fs::Permissions::from_mode(0o755)).map_err(|e| format!("{}: {e}", to.display()))
}

fn list(layout: &Layout) -> Result<(), String> {
    let mut any = false;
    for name in PROGRAMS {
        if let Some(p) = layout.find(name, Path::is_file) {
            any = true;
            println!("{name} {} {}", current(layout, name).unwrap_or_else(|| "?".into()), p.display());
        }
    }
    if !any {
        println!("nothing installed (virtue-compat install claude --from FILE --manifest MANIFEST)");
    }
    Ok(())
}

fn remove(layout: &Layout, name: &str) -> Result<(), String> {
    let name = program_name(name)?;
    let bin = layout.local_bin().join(name);
    let share = layout.home.join(".local/share/virtue-compat").join(name);
    let mut gone = false;
    // The link (or a file an older install copied there), dangling or not.
    if fs::symlink_metadata(&bin).is_ok_and(|m| !m.is_dir()) {
        fs::remove_file(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
        gone = true;
    }
    if share.is_dir() {
        fs::remove_dir_all(&share).map_err(|e| format!("{}: {e}", share.display()))?;
        gone = true;
    }
    println!("virtue-compat: {}", if gone { format!("removed {name}") } else { format!("{name} is not installed") });
    Ok(())
}

/// Cut this process's capabilities to the program's scope, for it and
/// every process it starts. On a kernel without scopes nothing happens.
fn narrow(list: &[(Kind, u8)]) -> Result<(), String> {
    if !caps::supported() {
        return Ok(());
    }
    for kind in Kind::RESTRICTABLE {
        let keep = scope::keep_in(list, kind);
        match caps::restrict(kind, keep) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(2) => {} // not held
            Err(e) => return Err(format!("restrict {kind:?}: {e}")),
        }
        caps::set_child_scope(Some(kind), keep).map_err(|e| format!("child scope {kind:?}: {e}"))?;
    }
    // TODO(PUI-16): intent handles cannot be dropped once held; this
    // process acquires none before the exec.
    Ok(())
}

fn run(layout: &Layout, args: &[String]) -> Result<(), String> {
    let (unconfined, rest) = match args.first().map(String::as_str) {
        Some("--unconfined") => (true, &args[1..]),
        _ => (false, args),
    };
    let Some((name, prog_args)) = rest.split_first() else { return Err(USAGE.to_string()) };
    if name == wine::NAME {
        return run_wine(layout, unconfined, prog_args);
    }
    let path = layout.find(name, Path::is_file).ok_or_else(|| {
        format!("{name} is not installed (virtue-compat install {name} --from FILE --manifest MANIFEST)")
    })?;
    let mut head = Vec::new();
    fs::File::open(&path)
        .and_then(|f| f.take(elf::HEAD as u64).read_to_end(&mut head))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let loader = elf::loader(&head)?;
    for dir in [&layout.home, &layout.runtime] {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let inherited: Vec<(String, String)> = std::env::vars().collect();
    let vars = env::environment(layout, &inherited);
    narrow(&scope::KEEP)?;
    // Landlock last, once nothing outside the rules is needed any more:
    // the program, the loader and every process they start stay inside.
    let landlock = if unconfined {
        "unconfined by Landlock (--unconfined)".to_string()
    } else {
        let rules = scope::landlock_rules(&layout.home.display().to_string(), &layout.runtime.display().to_string());
        let c = scope::confine(&rules).map_err(|why| scope::unconfined_notice(name, &why).trim_end().to_string())?;
        format!("confined by Landlock (ABI {}, {} rules: its home, the tree, /tmp)", c.abi, c.rules)
    };
    let version = current(layout, name).unwrap_or_else(|| "?".into());
    let kept: Vec<String> = scope::KEEP.iter().map(|(k, _)| format!("{k:?} {}", scope::rights(*k))).collect();
    eprintln!(
        "virtue-compat: running {name} {version} (pid {}) under {CHOIR}: keeps {}, {landlock}",
        std::process::id(),
        kept.join(", ")
    );
    let mut cmd = match loader {
        Some(l) => {
            let mut c = Command::new(l);
            c.arg(&path);
            c
        }
        None => Command::new(&path),
    };
    let err = cmd.arg0(name).args(prog_args).env_clear().envs(vars).current_dir(&layout.home).exec();
    Err(format!("{}: {err}", path.display()))
}

/// The first [`HEAD`](elf::HEAD) bytes of `path` (fewer for a smaller file).
fn head(path: &Path, n: usize) -> Result<Vec<u8>, String> {
    let mut head = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(n as u64).read_to_end(&mut head))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(head)
}

/// `dir` exists, private to the user.
fn private_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|e| format!("{}: {e}", dir.display()))
}

/// `run wine`: Wine in a prefix of its own (the library's [`wine`]).
fn run_wine(layout: &Layout, unconfined: bool, args: &[String]) -> Result<(), String> {
    let (mut chosen, mut file, mut i) = (None, None, 0);
    while let Some(a) = args.get(i) {
        match a.as_str() {
            "--prefix" => chosen = Some(args.get(i + 1).ok_or(USAGE)?.clone()),
            "--file" => file = Some(PathBuf::from(args.get(i + 1).ok_or(USAGE)?)),
            _ => break,
        }
        i += 2;
    }
    let rest = &args[i..];
    if file.is_some() && !rest.is_empty() {
        return Err(format!("run wine --file EXE takes no more arguments\n{USAGE}"));
    }
    // A double-clicked program: a Windows program Wine runs, by its full path.
    let exe = match file {
        Some(f) => {
            if !f.is_absolute() || !f.is_file() {
                return Err(format!("{}: not a file given by its full path", f.display()));
            }
            let what = pe::parse(&head(&f, pe::HEAD)?).map_err(|e| format!("{}: {e}", f.display()))?;
            let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            // A 32-bit program runs through Wine's pure WoW64 on Linux's
            // 32-bit selectors (Aetherion v4.3.0, PUI-41, decision D-W3).
            eprintln!("virtue-compat: {name}: {}", what.describe());
            Some(f)
        }
        None => None,
    };
    if !Path::new(wine::WINE).is_file() {
        eprintln!("virtue-compat: {}", wine::missing());
        std::process::exit(127);
    }
    let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
    let data = if !wine::mounted(&mounts, DATA) {
        wine::Data::Absent
    } else {
        match sysinfo::space(Path::new(DATA)) {
            Ok(Some(space)) => wine::Data::Free(space.available),
            Ok(None) | Err(_) => wine::Data::Unknown,
        }
    };
    let (on_data, on_ram) = (PathBuf::from(wine::DATA_PREFIXES), wine::ram_prefixes(layout));
    let name = match chosen {
        Some(n) if wine::prefix_name_ok(&n) => n,
        Some(n) => return Err(format!("{n}: a prefix is named by 1 to 64 of a-z 0-9 . _ -")),
        None => exe.as_deref().map_or_else(|| wine::DEFAULT.to_string(), |e| wine::prefix_for(e, &[&on_data, &on_ram])),
    };
    let place = wine::place(layout, &name, data, Path::is_file);
    if let Some(note) = &place.note {
        eprintln!("virtue-compat: {note}: prefix {name} on the RAM root (gone at power-off)");
    }
    let (root, persistent) = (place.root, place.persistent);
    let prefix = root.join(&name);
    for dir in [&layout.home, &layout.runtime, &root, &prefix] {
        private_dir(dir)?;
    }
    let loader = elf::loader(&head(Path::new(wine::WINE), elf::HEAD)?)?;
    let inherited: Vec<(String, String)> = std::env::vars().collect();
    let vars = wine::environment(env::environment(layout, &inherited), &prefix);
    let graphics = wine::graphics(Path::new(wine::DRIVER).is_file(), &inherited)?;
    narrow(&scope::WINE_KEEP)?;
    let landlock = if unconfined {
        "unconfined by Landlock (--unconfined)".to_string()
    } else {
        let base = scope::landlock_rules(&layout.home.display().to_string(), &layout.runtime.display().to_string());
        let rules = wine::landlock_rules(base, &root, exe.as_deref());
        let c =
            scope::confine(&rules).map_err(|why| scope::unconfined_notice(wine::NAME, &why).trim_end().to_string())?;
        let file = if exe.is_some() { ", the program" } else { "" };
        format!(
            "confined by Landlock (ABI {}, {} rules: its home, the tree, Wine, its prefixes{file}, /tmp)",
            c.abi, c.rules
        )
    };
    let kept: Vec<String> =
        scope::WINE_KEEP.iter().map(|(k, _)| format!("{k:?} {}", scope::rights_in(&scope::WINE_KEEP, *k))).collect();
    let place = if persistent { "on the data volume" } else { "on the RAM root: gone at power-off" };
    eprintln!(
        "virtue-compat: running wine (pid {}) under {CHOIR}: keeps {}, {landlock}; prefix {name} in {} ({place}); \
         the W^X opt-in passed on to Wine and what it starts (kind 15, PUI-42, D-W1)",
        std::process::id(),
        kept.join(", "),
        root.display()
    );
    let wine_cmd = |args: &[String]| {
        let mut c = match loader {
            Some(l) => {
                let mut c = Command::new(l);
                c.arg(wine::WINE);
                c
            }
            None => Command::new(wine::WINE),
        };
        c.arg0(wine::NAME).args(args).env_clear().envs(vars.iter().cloned()).current_dir(&layout.home);
        c
    };
    let run = |what: &str, args: &[String]| {
        let st = wine_cmd(args).status().map_err(|e| format!("{what}: {e}"))?;
        if st.success() { Ok(()) } else { Err(format!("Wine prefix {name}: {what} failed ({st})")) }
    };
    let chosen = if graphics.chosen { format!(", chosen by {}", wine::GRAPHICS_VAR) } else { String::new() };
    if !prefix.join(wine::SYSTEM_REG).is_file() {
        eprintln!("virtue-compat: creating the Wine prefix (wineboot)");
        run("wineboot --init", &["wineboot".to_string(), "--init".to_string()])?;
        run("the graphics driver", &wine::graphics_command(graphics.driver))?;
        eprintln!("virtue-compat: Wine prefix {name} ready (Graphics={}{chosen})", graphics.driver);
    } else if graphics.chosen {
        run("the graphics driver", &wine::graphics_command(graphics.driver))?;
        eprintln!("virtue-compat: Wine prefix {name}: Graphics={}{chosen}", graphics.driver);
    }
    let err = wine_cmd(&wine::arguments(exe.as_deref(), rest)).exec();
    Err(format!("{}: {err}", wine::WINE))
}
