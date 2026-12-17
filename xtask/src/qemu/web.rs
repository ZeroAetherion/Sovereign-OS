// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! Sovereign Browser's reference frames, rendered on the host by the
//! pinned release itself.
//!
//! xtask never links the browser (Servo is MPL-2.0 with C++, built in its
//! own repository): the frames the guest must show come from the very
//! binary that goes on the image, run here with `--headless` (it renders
//! the window a desktop of the guest's size would show, without a
//! compositor, and prints the SHA-256 of its PPM). Its network is a
//! `gabriel-net-angel` stand-in on a private abstract socket
//! (`SOVEREIGN_NET_SOCKET`) that connects the guest's test addresses to the
//! same servers QEMU forwards them to (`cargo xtask web-serve` and
//! `cargo xtask tls-serve`, here served in process), and refuses everything
//! else: the host renders never reach the internet.

use std::io::{Read, Write};
use std::net::Ipv4Addr;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use sovereign_gfx::Image;
use sovereign_net::proto::{ErrorKind, Reply, Request};
use sovereign_net::testing;

use crate::browser::{self, Bundle};
use crate::screen::Screen;
use crate::{Result, out_dir, tls_serve, web_serve};

/// The browser's window as `sovereign-browser`'s shell crate opens it
/// (`browser::{NAME, TITLE, WINDOW, MIN_SIZE}` there).
pub const NAME: &str = "sovereign-browser";
/// Its window title before a page names itself.
pub const TITLE: &str = "Sovereign Browser";
/// Its window id.
pub const WINDOW: u32 = 1;
/// Its smallest size.
pub const MIN_SIZE: (u32, u32) = (480, 320);

/// What the desktop test types into the address bar.
pub fn plain_address() -> String {
    format!("{}{}", web_serve::ADDR, web_serve::TEST_PATH)
}

/// The address the console's headless run loads.
pub fn https_address() -> String {
    format!("https://{}{}", testing::HOST, web_serve::HTTPS_PATH)
}

/// Where the guest's headless run finds the CA and hosts file
/// (`nettest test-ca`).
pub const GUEST_CA_DIR: &str = "/tmp/browser-ca";

/// One headless render.
#[derive(Clone, Debug)]
pub struct Shot {
    /// The window's pixels.
    pub image: Image,
    /// SHA-256 of its PPM.
    pub sha256: String,
    /// The window title it set (empty: the default title).
    pub title: String,
    /// The browser's log lines (without the `sovereign-browser: ` prefix).
    pub log: Vec<String>,
}

impl Shot {
    /// The window coordinates of the last logged click whose line starts
    /// with `what` (`clicked the page at X,Y (window A,B)`, `clicked the
    /// close button of tab N (window A,B)`): the same click on a desktop.
    pub fn clicked(&self, what: &str) -> Option<(i32, i32)> {
        let line = self.log.iter().rev().find(|l| l.starts_with(what))?;
        let (a, b) = line.rsplit_once("(window ")?.1.strip_suffix(')')?.split_once(',')?;
        Some((a.parse().ok()?, b.parse().ok()?))
    }

    /// The title as the window shows it.
    pub fn window_title(&self) -> String {
        if self.title.is_empty() { TITLE.to_string() } else { self.title.clone() }
    }
}

/// The address the click test types into the address bar.
pub fn click_address() -> String {
    format!("{}{}", web_serve::ADDR, web_serve::CLICK_PATH)
}

/// The test service at `host:port`, as QEMU's `guestfwd` routes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Service {
    Web,
    Tls,
}

fn route(host: &str, port: u16) -> Option<(Ipv4Addr, Service)> {
    let ip = |a: &str| a.parse::<Ipv4Addr>().ok();
    if port == web_serve::PORT && host == web_serve::ADDR {
        return Some((ip(web_serve::ADDR)?, Service::Web));
    }
    if port == 443 && (host == tls_serve::ADDR || host == testing::HOST) {
        return Some((ip(tls_serve::ADDR)?, Service::Tls));
    }
    None
}

fn session(mut s: UnixStream) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let req = loop {
        let mut b = [0u8; 512];
        let n = s.read(&mut b)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&b[..n]);
        match Request::decode(&buf) {
            Ok(Some((req, _))) => break req,
            Ok(None) => {}
            Err(_) => return Ok(()),
        }
    };
    let refuse = |message: String| Reply::Error { kind: ErrorKind::Refused, message }.encode();
    let Request::Connect { host, port } = req else {
        return s.write_all(&refuse("the host stand-in only connects".into()));
    };
    // As gabriel-net-angel answers the browser's loopback connection on the
    // guest: relayed to the kernel's loopback, where nothing listens.
    if let Some(ip) = sovereign_net::proto::loopback_host(&host) {
        return s.write_all(&refuse(sovereign_net::proto::refused(ip, port)));
    }
    let Some((addr, service)) = route(&host, port) else {
        return s.write_all(&refuse(format!("{host}:{port} is not a test service")));
    };
    s.write_all(&Reply::Connected { addr, port }.encode())?;
    let served = match service {
        Service::Web => web_serve::serve(s.try_clone()?, s.try_clone()?),
        Service::Tls => tls_serve::serve(s.try_clone()?),
    };
    if let Err(e) = served {
        eprintln!("xtask: net-angel stand-in {host}:{port}: {e}");
    }
    s.shutdown(std::net::Shutdown::Both)
}

/// Start the stand-in (once per xtask process); its socket name.
fn stand_in() -> Result<&'static str> {
    static NAME: OnceLock<std::result::Result<String, String>> = OnceLock::new();
    let r = NAME.get_or_init(|| {
        let name = format!("sovereign-xtask/net-{}", std::process::id());
        let addr = SocketAddr::from_abstract_name(name.as_bytes()).map_err(|e| e.to_string())?;
        let l = UnixListener::bind_addr(&addr).map_err(|e| format!("net-angel stand-in {name}: {e}"))?;
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                std::thread::spawn(move || {
                    let _ = session(s);
                });
            }
        });
        Ok(name)
    });
    r.as_deref().map_err(Clone::clone)
}

fn write(p: &Path, data: &[u8]) -> Result {
    std::fs::write(p, data).map_err(|e| format!("{}: {e}", p.display()))
}

/// The release laid out as on the image, under `target/sovereign/browser-ref`.
fn stage(bundle: &Bundle) -> Result<PathBuf> {
    let root = out_dir().join("browser-ref");
    let _ = std::fs::remove_dir_all(&root);
    for e in &bundle.files {
        let to = root.join(&e.path);
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
        }
        std::fs::copy(bundle.dir.join(e.asset()), &to).map_err(|err| format!("{}: {err}", to.display()))?;
    }
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join(browser::BINARY);
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("{}: {e}", bin.display()))?;
    write(&root.join("ca.pem"), testing::pem(testing::CA_DER).as_bytes())?;
    write(&root.join("hosts"), format!("{} {}\n", tls_serve::ADDR, testing::HOST).as_bytes())?;
    Ok(root)
}

/// `headless WxH sha256 HEX title "..."` -> (sha, title).
pub fn parse_headless(out: &str) -> Option<(String, String)> {
    let rest = out.lines().rev().find_map(|l| l.split_once("sovereign-browser: headless ").map(|(_, r)| r))?;
    let rest = rest.split_once(" sha256 ")?.1;
    let (sha, title) = rest.split_once(" title ")?;
    let title = title.trim().strip_prefix('"')?.strip_suffix('"')?.replace("\\\"", "\"").replace("\\\\", "\\");
    (sha.len() == 64).then(|| (sha.to_string(), title))
}

/// The pinned browser renders the window `addresses` end on, for a
/// `screen`-sized desktop (each next address typed in once the one
/// before was shown).
pub fn render(screen: (u32, u32), addresses: &[String]) -> Result<Shot> {
    let bundle = browser::fetch()?;
    let root = stage(&bundle)?;
    let share = root.join(browser::SHARE);
    let out = root.join("shot.ppm");
    let socket = stand_in()?;
    let mut cmd = Command::new(root.join(browser::BINARY));
    cmd.arg("--headless")
        .arg("--out")
        .arg(&out)
        .arg("--screen")
        .arg(format!("{}x{}", screen.0, screen.1))
        .arg("--ca")
        .arg(root.join("ca.pem"))
        .arg("--hosts")
        .arg(root.join("hosts"))
        .args(addresses)
        .env_clear()
        .env("SOVEREIGN_BROWSER_SHARE", &share)
        .env("SOVEREIGN_BROWSER_FONTS", share.join("fonts"))
        .env("SOVEREIGN_NET_SOCKET", socket)
        .env("HOME", &root)
        .current_dir(&root);
    let o = cmd.output().map_err(|e| format!("cannot run the pinned browser: {e}"))?;
    let text = String::from_utf8_lossy(&o.stdout);
    let (sha256, title) = parse_headless(&text).filter(|_| o.status.success()).ok_or_else(|| {
        format!(
            "the pinned browser did not render {addresses:?} ({}):\n{}{}",
            o.status,
            text.trim_end(),
            String::from_utf8_lossy(&o.stderr).trim_end()
        )
    })?;
    let ppm = std::fs::read(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    if browser::sha256(&ppm) != sha256 {
        return Err(format!("{}: not the frame the browser reported", out.display()));
    }
    let screen = Screen::parse(&ppm)?;
    let mut image = Image::new(screen.width, screen.height, 0);
    for y in 0..screen.height {
        for x in 0..screen.width {
            image.row_mut(y)[x as usize] = 0xff00_0000 | screen.pixel(x, y).unwrap_or(0);
        }
    }
    let _ = std::fs::rename(&out, out_dir().join(format!("browser-ref-{}.ppm", &sha256[..16])));
    let log = text.lines().filter_map(|l| l.strip_prefix("sovereign-browser: ")).map(str::to_string).collect();
    Ok(Shot { image, sha256, title, log })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_line() {
        let out = "sovereign-browser: shown x\nsovereign-browser: headless 1024x640 sha256 \
                   0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef title \"A \\\"b\\\" - S\"\n";
        let (sha, title) = parse_headless(out).expect("parsed");
        assert_eq!(sha, "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef");
        assert_eq!(title, "A \"b\" - S");
        assert_eq!(parse_headless("sovereign-browser: headless 1x1 sha256 ab title \"\""), None);
    }

    #[test]
    fn clicks_from_the_log() {
        let shot = Shot {
            image: Image::new(1, 1, 0),
            sha256: String::new(),
            title: String::new(),
            log: vec![
                "clicked the page at 1,2 (window 3,4)".into(),
                "clicked the page at 220,72 (window 220,124)".into(),
                "clicked the close button of tab 3 (window 500,17)".into(),
            ],
        };
        assert_eq!(shot.clicked("clicked the page at 220,72 "), Some((220, 124)));
        assert_eq!(shot.clicked("clicked the page"), Some((220, 124)), "the last one");
        assert_eq!(shot.clicked("clicked the close button of tab 3"), Some((500, 17)));
        assert_eq!(shot.clicked("nothing"), None);
        assert_eq!(shot.window_title(), TITLE);
    }

    #[test]
    fn only_test_services() {
        assert_eq!(route(web_serve::ADDR, 80).map(|r| r.1), Some(Service::Web));
        assert_eq!(route(testing::HOST, 443).map(|r| r.1), Some(Service::Tls));
        assert_eq!(route(tls_serve::ADDR, 443).map(|r| r.1), Some(Service::Tls));
        assert_eq!(route(web_serve::ADDR, 443), None);
        assert_eq!(route("example.com", 443), None);
    }

    /// The pinned release renders deterministically on the host (needs
    /// the release: `cargo xtask fetch-browser`).
    #[test]
    #[ignore = "runs the pinned browser"]
    fn renders_with_the_pinned_binary() {
        let a = render((1280, 800), &["sovereign:start".into()]).expect("start page");
        let b = render((1280, 800), &["sovereign:start".into()]).expect("start page again");
        assert_eq!(a.sha256, b.sha256);
        assert_eq!((a.image.width(), a.image.height()), (1024, 640));
        let t = render((1280, 800), &["sovereign:start".into(), plain_address()]).expect("test page");
        assert_eq!(t.title, "Network test - Sovereign Browser");
        let h = render((1280, 800), &[https_address()]).expect("over TLS");
        assert_eq!(h.title, t.title);
        assert_ne!(h.sha256, t.sha256, "the address bars differ");
    }

    /// The click test on the host: an ordinary link, a `target="_blank"`
    /// link and a `window.open` popup that reports back to its opener.
    #[test]
    #[ignore = "runs the pinned browser"]
    fn the_click_test_with_the_pinned_binary() {
        use web_serve::ClickTarget;
        let at = |t: ClickTarget| format!("@click={},{}", t.point().0, t.point().1);
        let page = vec!["sovereign:start".to_string(), click_address()];
        let with = |more: &[String]| -> Shot {
            let mut s = page.clone();
            s.extend_from_slice(more);
            let shot = render((1280, 800), &s).expect("render");
            eprintln!("{s:?}: {:?}\n{}", shot.title, shot.log.join("\n"));
            shot
        };
        let p = with(&[]);
        assert_eq!(p.title, "Click test - Sovereign Browser");
        let l = with(&[at(ClickTarget::Link)]);
        assert_eq!(l.title, "Clicked: an ordinary link - Sovereign Browser");
        let b = with(&[at(ClickTarget::Blank)]);
        assert!(b.log.iter().any(|l| l == "tab 2 opened by tab 1"), "{:?}", b.log);
        assert_eq!(b.title, "Opened: a target=_blank link - Sovereign Browser");
        let w = with(&[at(ClickTarget::Popup)]);
        assert!(w.log.iter().any(|l| l == "tab 2 opened by tab 1"), "{:?}", w.log);
        assert_eq!(w.title, "Popup: window.opener kept - Sovereign Browser");
        // The smoke test's sequence: a tab closed by its button, the popup,
        // Ctrl+W, the link, new sizes, Ctrl+W on the last tab.
        let mut seq = vec![at(ClickTarget::Blank), "@close=2".into(), at(ClickTarget::Popup), "@ctrl=w".into()];
        let o = with(&seq);
        assert!(o.clicked("clicked the close button of tab 2").is_some(), "{:?}", o.log);
        assert_eq!(o.title, "Click test: the popup reported back - Sovereign Browser");
        seq.extend([at(ClickTarget::Link), "@size=1240x700".into()]);
        let m = with(&seq);
        assert_eq!((m.image.width(), m.image.height()), (1240, 700));
        assert_eq!(m.title, "Clicked: an ordinary link - Sovereign Browser");
        seq.push("@size=1024x640".into());
        let r = with(&seq);
        let l = with(&[
            at(ClickTarget::Blank),
            "@close=2".into(),
            at(ClickTarget::Popup),
            "@ctrl=w".into(),
            at(ClickTarget::Link),
        ]);
        assert_eq!(r.sha256, l.sha256, "back at its first size, as before");
        // The link after Ctrl+W navigates in place (no Ctrl left down).
        let after = l.log.iter().rposition(|x| x.starts_with("clicked the page at 220,72")).expect("clicked");
        assert!(!l.log[after..].iter().any(|x| x.contains("opened by tab")), "{:?}", l.log);
    }
}
