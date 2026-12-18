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
use virtue_compat::layout::Layout;
use virtue_compat::{CHOIR, doctor, elf, env, scope, vendor};

const USAGE: &str = "usage:
  virtue-compat doctor [NAME]                           what NAME (claude) still needs here
  virtue-compat install NAME --from FILE --manifest M   install FILE as NAME, checked against the vendor's manifest.json M
  virtue-compat run [--unconfined] NAME [ARGS..]        run NAME in its environment, capability scope and Landlock rules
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
fn narrow() -> Result<(), String> {
    if !caps::supported() {
        return Ok(());
    }
    for kind in Kind::RESTRICTABLE {
        let keep = scope::keep(kind);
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
    narrow()?;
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
