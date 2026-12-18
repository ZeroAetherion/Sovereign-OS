# Phase 5 M1a plan: the vendor's `claude` on Sovereign OS, signed in through Sovereign Browser

Drafted 2026-12-15 on branch `phase-5-m1-compat` (from `main` at
`phase-4-complete`, `2305358`). The user approved D1, D3 and D9 and Step 0
on 2026-12-15; Step 0 ran the same day (results below), and the user then
approved D2 and D4-D8 and the filing of the kernel batch (`[v4.2.0]`,
ZeroAetherion/Aetherion #28-#37). It builds on `docs/phase5-m1-spike.md` and on the
kernel package in `docs/aetherion-upstream-issues.md` (PUI-27 to PUI-29,
PUI-31, PUI-34 to PUI-37; PUI-30 not needed).

## Exit gate

On the 9800X3D, booted from the stick:
1. The user opens a terminal, types `claude` and gets Claude Code's
   interactive interface in full colour, drawn correctly, at the window's
   size, and resizing with the window.
2. `/login` (or `claude auth login`) opens the Claude sign-in page in
   Sovereign Browser by itself. The user signs in with their Claude Max
   account, the browser returns the sign-in to `claude` by itself, and
   `claude` says it is signed in.
3. A prompt that makes Claude Code run a shell command (through brush as
   `bash`) and edit a file works, as on Windows.
4. After a power-off and a new boot, `claude` is still signed in and still
   installed. The Windows NVMe was never touched (guardrail 4).
5. `cargo xtask ci` is green, including a new end-to-end stage that runs the
   same chain with a stand-in program (the vendor's binary is never shipped
   or run in CI).

M1b (Gemini CLI on Bun) follows on the same base. Nothing in this plan is
specific to `claude` beyond its manifest entry.

## What the measurements fix

These come from the host (2026-12-14 spike; 2026-12-15 traces of `claude`
2.1.347, glibc and musl builds) and from Step 0 on the QEMU guest
(2026-12-15).
- **Program:** the `linux-x64-musl` build (303703176 bytes, SHA-256
  checked against the release manifest): musl's loader only (MIT), one
  `NEEDED` (`libc.musl-x86_64.so.1`), its C++ runtime linked in statically
  (no `libstdc++.so.6`, no `libgcc_s.so.1`), no writable + executable
  memory, sets `PR_SET_MDWE` itself and carries on when that is refused.
  It is Bun with code compiled ahead of time, which checks at start that
  page 0 is unmapped (PUI-37).
- **Install:** the vendor's script fetches
  `downloads.claude.ai/claude-code-releases/latest`, then `<version>/manifest.json`,
  then the binary. It checks the binary's SHA-256 against the manifest and
  runs `claude install`. It picks the musl build when
  `/lib/libc.musl-x86_64.so.1` exists.
- **Sign-in:** binds `127.0.0.1:0` and listens. It runs `xdg-open` (found on
  `PATH`) with `https://claude.com/cai/oauth/authorize?...&redirect_uri=http://localhost:<port>/callback&code_challenge=...&state=...`.
  It also prints a manual URL and `Paste code here if prompted >`, which is
  the vendor's own flow for a browser on another device.
- **Shell:** `bash` or `zsh` only. `CLAUDE_CODE_SHELL` must be "a valid
  bash/zsh path". brush 0.5.0 matched bash on 40 of 41 constructs.
- **Terminal:** it queries the terminal (`OSC 11`, `CSI c`, `CSI ? u`), and
  draws with 256/24-bit colour, Unicode symbols and cursor addressing.

## Step 0 results (2026-12-15)

- **S1, the sign-in page in Servo.** Sovereign Browser v0.2.0, headless on
  the host through a scratch stand-in for the net angel (outside the
  repository), loaded the measured authorize address. It redirects to
  `claude.ai/login?...returnTo=...`, which rendered as "Sign in or create an
  account | Claude.ai" with the Claude logo, "Continue with Google",
  "Continue with Apple" and the e-mail field. The hosts it loaded
  (`claude.com`, `claude.ai`, `assets-proxy.anthropic.com`,
  `s-cdn.anthropic.com`, `accounts.google.com`, `fonts.gstatic.com` and
  hCaptcha's) are neither on the ad/tracker blocklist nor sinkholed. **Still
  to check, by the user:** a real sign-in (hCaptcha, the Google pop-up or
  the e-mail code) in the browser on the QEMU guest. That needs no kernel
  change: v0.2.0 already loads pages on the guest.
- **S2, the musl `claude` on the host** (musl 1.2.6 from Alpine v3.25
  `musl-1.2.6-r7`, SHA-256 checked against the package index):
  - `readelf -d`: the one `NEEDED` above; `PT_INTERP`
    `/lib/ld-musl-x86_64.so.1`; `ET_EXEC` at `0x200000` with `PT_TLS`.
  - musl's loader takes `libc.musl-x86_64.so.1` as itself, so the two
    `/lib` names are two regular copies of one file until PUI-34.
  - With every call Aetherion lacks answered as Aetherion answers it, the
    interface draws the same and the configuration is written; the
    calls are in PUI-29. No `sendmmsg`, no `AF_NETLINK`; `AF_INET6` only for
    musl's address-selection probe; an `AF_UNIX` path socket
    (`/tmp/cc-socks/<pid>.sock`), which the personality supports.
  - Hosts: `api.anthropic.com`, `platform.claude.com`,
    `raw.githubusercontent.com`; none blocklisted or sinkholed.
  - Terminal: CHA (`ESC [ n G`), 24-bit SGR (`38;2`), DECSC/DECRC,
    scrolling regions, cursor show/hide; queries DA1 (twice), `OSC 11`,
    `ESC [ > 0 q`, `ESC [ ? u`, `OSC 7501`; modes `?2004`, `?2031`,
    `?1004`, `?7`, and mouse modes `?1000/1002/1003/1006/1016` (reset at
    exit). Glyphs: U+254C, U+2584, U+2588, U+2591, U+2593, U+2714, U+276F.
    A signed-in session is measured in step 4.
  - `claude install` makes `~/.local/bin/claude` a symbolic link into
    `~/.local/share/claude/versions/<version>`, and stops without
    `symlink` (PUI-34 is P1).
- **G0, the guest.** A development image (`cargo xtask qemu --compat-dev
  DIR`: musl's two `/lib` files and the vendor's binary under
  `/var/lib/virtue-compat/dev` on the RAM root; refused by `--smoke`,
  `build` and `usb-image`, never released) booted under AMD-Vi with 4 GiB.
  From the console shell, `claude --version` went through musl's loader
  (PUI-30 not needed) into Bun's start-up and stopped: "can't run this
  executable's compiled code: it needs the lowest pages of the address
  space to be unmapped, and this system maps them or doesn't let a program
  ask". The cause is PUI-37 (reproduced exactly on the host). With a working
  `mincore` and the rest of Aetherion's answers unchanged, `--version` and
  `--help` run on the host. So nothing of `claude` runs on the guest before
  PUI-37; the remaining guest checks move to step 2, after the pin bump.
- `compat-probe` (H) exists since 2026-12-16 (`crates/virtue-compat`,
  `/bin/compat-probe`): 27 checks, all gaps on v4.1.0, each named by its
  PUI; the smoke test expects `ok` for every check whose fix is filed for
  the pinned release or earlier, so each accepted fix flips its row.
  On v4.2.0 (`0562f48`, pinned 2026-12-16) 24 rows were `ok` and three
  stayed gaps: `hardlink` (hard links still `ENOSYS`), `sys-bus-usb`
  (PUI-24) and `landlock-scope` (`PR_SET_NO_NEW_PRIVS` was `EINVAL`:
  PUI-39). On v4.2.1 (`f7fd3d9`, pinned 2026-12-17; #25 and #39 closed)
  26 rows are `ok` and two are gaps: `hardlink`, and the new `waitid` row
  (PUI-40, filed as #40 for v4.2.2: `waitid` is `ENOSYS`, so brush, the CLIs'
  `bash`, starts no external command). On v4.2.2 (`a1fd0e7`, pinned
  2026-12-17: `waitid` and hard links) all 28 rows are `ok`, and brush
  starts external commands, natively and confined. `scope::LANDLOCK`
  is on: `virtue-compat run` confines every program to its home, the tree
  and `/tmp` with Landlock before the exec (`scope::confine`), and only the
  person can skip that, by `--unconfined`, each time.

## The sign-in path (target)

```
sovereign-terminal (pty) ── virtue-compat run claude ── claude (musl, Landlock + caps scoped)
                                                         │ 1 bind/listen 127.0.0.1:P   (kernel loopback, PUI-27)
                                                         │ 2 exec xdg-open URL
                                                         ▼
                                  /usr/lib/virtue-compat/bin/xdg-open  (ours: virtue-open)
                                                         │ 3 bus CALL app.session.open_url (http/https only)
                                                         ▼
                                  sovereign-shell ── 4 app.browser.open, or start /bin/sovereign-browser --open URL
                                                         ▼
                                  Sovereign Browser v0.3.0: claude.com sign-in (HTTPS via sovereign-net → gabriel)
                                                         │ 5 302 → http://localhost:P/callback?code&state (top-level navigation)
                                                         ▼
                                  gabriel-net-angel: Resolve(localhost) = 127.0.0.1 (RFC 6761, no DNS)
                                                     Connect(127.0.0.1:P) → kernel loopback connect (PUI-27)
                                                         ▼
                                  claude receives /callback, exchanges the code over HTTPS
                                  (AF_INET via the provider = gabriel, PUI-27), redirects the tab to the success page
```

The browser stays a plain browser here. It loads the loopback address as
any browser does, under a stricter rule (workstream F). It does not capture
the redirect: capture stays only for Sovereign AI's own sign-ins, and only in
tabs that Sovereign AI opened.

## Workstreams

Each workstream lists what it builds, where, how it is tested, and what it
waits on. Every new crate follows the house rules: `#![forbid(unsafe_code)]`
outside `sovereign-sdk`, `MPL-2.0` (or `MIT OR Apache-2.0` for a library the
SDK set includes), headers, and the dependency gate.

### A. `virtue-compat`: the launcher and its tree (new crate `crates/virtue-compat`, the Virtues, rank 5)

It is a session program and not an Angel: init does not supervise it. Its
binaries:
- `/bin/virtue-compat`, with `install`, `run`, `list`, `remove` and
  `doctor`;
- `/usr/lib/virtue-compat/bin/xdg-open` (`virtue-open`);
- `/bin/claude`, a two-line front that execs `virtue-compat run claude "$@"`,
  so that typing `claude` in any terminal works;
- `/bin/compat-probe`, the kernel conformance probe (step 0 and CI).

**`install claude [VERSION]`** does what the vendor's script does, in Rust:
1. Fetch `latest` (or `VERSION`) and `manifest.json` over HTTPS with
   `sovereign-net` (TLS 1.3 in process, through the net angel).
2. Fetch `linux-x64-musl/claude` and check its SHA-256 and size against the
   manifest. A mismatch stops the install.
3. Run the vendor's own `claude install` inside the scope below.
4. `--from FILE --sha256 HEX` installs offline (the user copies the binary
   onto the stick).

Nothing is ever shipped on an image.

**`run NAME [ARGS]`** sets up the environment and then execs the program
through its `PT_INTERP`:
1. The environment:
   - `HOME=/data/virtue-compat/home` (decision D3);
   - `PATH=/usr/lib/virtue-compat/bin:$HOME/.local/bin`;
   - `SHELL` and `CLAUDE_CODE_SHELL` = `/usr/lib/virtue-compat/bin/bash`;
   - `SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt`;
   - `TERM=xterm-256color`, `COLORTERM=truecolor`, `LANG=C.UTF-8`;
   - `XDG_RUNTIME_DIR=/run/virtue-compat`, in RAM.
2. The capability scope (`sovereign_sdk::caps`), kept for the program and
   its children (child scope = the same):
   - kept: `Volume` READ | WRITE, `Net` (to leave loopback through the
     provider), and the one intent handle `app.session.open_url`;
   - dropped: `Gpu`, `NtSync`, `BlockLane`, `Attest`, `Input`, `Power`,
     `NetPolicy`, `AppNamespace`, `Logs` and every other intent.
3. Landlock (PUI-35: Linux's ABI over the Cherubim's directory-scoped
   volume capabilities, through a new `sovereign_sdk::landlock`):
   - read, write and make under `$HOME`, `/run/virtue-compat` and `/tmp`;
   - read and execute under `/usr/lib/virtue-compat` and `/lib`;
   - read `/etc/ssl/certs`, `/etc/resolv.conf`, `/etc/hosts`, `/etc/passwd`,
     `/etc/group`, `/proc/self` and `/dev/null`, `/dev/tty`, `/dev/pts`;
   - nothing else: `/etc/sovereign-ai` above all.
4. Logging and the release: one line per start, `virtue-compat: running
   claude 2.1.x (pid N) under the Virtues`. On exit the exit code is passed
   through.

**`doctor`** prints what is missing, for example `no data volume (#27c)`,
`AF_INET unavailable (PUI-27)`, `not signed in`. It reads `compat-probe`'s
checks.

**The tree on the image**, from xtask. Every pinned input is checked by
SHA-256 or BLAKE3, like Limine:

| Path | What | Source | Licence |
|---|---|---|---|
| `/lib/ld-musl-x86_64.so.1`, `/lib/libc.musl-x86_64.so.1` | musl's `libc.so`, the second name a symbolic link to the first (since v4.2.0, PUI-34); the second name is also how the vendor's installer recognises musl | pinned musl package (D7) | MIT |
| `/usr/lib/virtue-compat/bin/bash` | brush 0.5.x, static musl | pinned release tarball | MIT (bundled deps incl. WTFPL: D4) |
| `/usr/lib/virtue-compat/bin/{ls,cat,cp,mv,rm,mkdir,find,...}` | the commands Claude Code's shell tool runs | uutils coreutils + findutils + diffutils, pinned (D5) | MIT |
| `/usr/lib/virtue-compat/bin/xdg-open` | ours | this crate | MPL-2.0 |
| `/etc/ssl/certs/ca-certificates.crt` | Mozilla roots as PEM | generated by xtask from the `webpki-root-certs` crate | CDLA-Permissive-2.0 |
| `/etc/resolv.conf` | `nameserver 127.0.0.53` | `rootfs/` | — |
| `/etc/hosts`, `/etc/passwd`, `/etc/group` | `localhost`; `user:x:1000:1000::/data/virtue-compat/home:/usr/lib/virtue-compat/bin/bash` | `rootfs/` | — |

**As built (2026-12-15, `xtask/src/compat.rs`):** musl 1.2.6 (`musl-1.2.6-r7`),
brush 0.5.0 and uutils coreutils 0.13.0 (all 105 commands of its musl
release, plus `[`), each pinned by size and SHA-256. Not in the tree yet:
uutils findutils 0.11.0 (its musl release compiles the Oniguruma C it
bundles for AVX2 with no runtime check; on the guest `find` died with
SIGILL at a `vpcmpeqd ymm` in `onigenc_str_bytelen_null`, as it would on
any CPU without usable AVX2) and diffutils (v0.6.0 publishes no musl
build); the user left both out of M1 (2026-12-15): Claude Code has its own
Glob and Grep, and a baseline x86-64 build (or fd) waits for a real
workflow that needs them. coreutils' `tail -f` links `notify` (CC0-1.0),
approved under D4 (2026-12-15) beside WTFPL, for the compat prebuilts
only. The `/etc` files name the
RAM-root home (`/var/lib/virtue-compat/home`, decision D3).

Each prebuilt goes through a manifest and SBOM check in `cargo xtask check`
(`xtask/src/compat.rs`, modelled on `browser.rs`). Its licences go into
`THIRD_PARTY_LICENSES.txt` and `/usr/share/licenses/`. GNU bash, git and
every other GPL/LGPL program stay off the image.

**Tests.**
- Host unit tests: manifest parsing and checks, environment construction,
  scope and rule sets (pure functions), and `xdg-open`'s argument rules.
- The guest end-to-end stage is described in "CI" below.

**Waits on:**
- PUI-27, for `install` and `run` to reach the network (the
  `sovereign-net`-based download works today, through the net angel);
- PUI-35, for Landlock;
- #27c, for `/data`.

Everything else, and every host test, can be built now.

### B. Persistence on the stick (waits on #27c)

- `cargo xtask usb-image --data SIZE` adds #27c's AetherionFS data
  partition after `SOVLOGS`, with the type GUID and layout that #27c's ABI
  document names. xtask formats it with `cherub-fs` from the submodule, as
  it does the root.
- The partition is never on the NVMe. `usb-image` already refuses `/dev`
  and device nodes and writes an image file only.
- `dominion-init` grants the data volume's capability (from #27c) only to
  `virtue-compat`'s session. The launcher keeps it for the program;
  everything else gets none.
- Layout:
  - `/data/virtue-compat/home`: the vendor's `~/.claude`, `~/.claude.json`,
    `~/.local/share/claude/versions` and its sign-in credentials file;
  - `/data/virtue-compat/programs`: what `install` fetched, with a
    `manifest` line per program (name, version, SHA-256, source).
- `claude`'s own auto-updater writes into its home on the same volume
  (decision D6).
- Encryption at rest is asked for in the #27c comment (D3). If #27c ships
  without it, the user decides before tokens are written there.
- CI: a `[data]` stage, modelled on `[logs]`:
  1. A `--data` stick is booted twice from one writable copy (AMD-Vi, with
     a foreign NVMe).
  2. Boot 1 installs the stand-in program from `web-serve` and signs it in.
  3. Boot 2 finds it installed and signed in.
  4. Only blocks inside the data partition changed. The GPT, the ESP and
     `SOVLOGS` are identical, and the NVMe is unchanged.

### C. `sovereign-sh` line editing (no kernel dependency)

- A new module `crates/sovereign-sh/src/line.rs`: our own line editor over
  a `Read`/`Write` pair, host-tested on byte streams.
- Editing:
  - Left/Right, Home/End, `^A`/`^E`;
  - Backspace/Delete, `^W`/`^U`/`^K`;
  - Up/Down history, 500 entries, in RAM, per session;
  - `^R` reverse search;
  - `^L` clear; `^C` abandons the line; `^D` on an empty line exits.
  - It is UTF-8 aware, wraps past the window's width, and redraws after
    `SIGWINCH` (with PUI-28; on the next key until then).
- Terminal modes: a new `sovereign_sdk::tty` (`tcgetattr`/`tcsetattr`
  through rustix) gives raw mode while reading a line and restores it before
  running a command.
- On the console, the editor needs PUI-36: the console terminal types no
  bytes for arrows, Home/End or Delete (`seraph-usb` `hid::typed`). Until
  that lands, the console keeps cooked lines, and the editor detects this
  because it never reads a sequence. The desktop terminal works at once,
  because the terminal emulator produces the sequences.
- The smoke test types a line, edits it with Left/Backspace, runs it,
  recalls it with Up, and compares the terminal's text.

### D. `sovereign-terminal`: an xterm-256color terminal for full-screen CLIs (no kernel dependency, except `SIGWINCH`)

**`vt::Screen`:**
- Colour: SGR 256 colours and 24-bit (`38;5`, `38;2`, `48;*`), dim,
  italic, underline, strike and hidden; 16-colour palette unchanged.
- Private modes:
  - `?25` (cursor), `?7` (autowrap) and `?6` (origin);
  - `?1049`/`?47`/`?1047`: the alternate screen;
  - `?2004`: bracketed paste;
  - `?1004`: focus in/out;
  - `?2026`: synchronized output. Repaints are held until the reset or for
    at most 150 ms.
  - `?1000`/`?1002`/`?1006`: SGR mouse reports, for full-screen modes.
- `DECSCUSR` (the cursor shape).
- Replies:
  - DA1 `CSI ? 62 ; 22 c`, DA2, and DSR `5n`/`6n`;
  - `DECRQM` for `?2026` and `?2004`;
  - `XTVERSION`;
  - `OSC 10`/`11` colour queries, answered with the real colours;
  - no answer to `CSI ? u`: Kitty's keyboard protocol is not supported, and
    the DA1 that follows the query tells the program so.
- `OSC 0`/`2` set the window title (`SetTitle`). `OSC 8` hyperlinks open
  through `app.session.open_url` on Ctrl+click. `OSC 52` writes the
  clipboard (workstream E).
- Width: wide and zero-width characters by `unicode-width` (MIT OR
  Apache-2.0, inside the gate), as two-cell glyphs.
- Glyphs:
  - Box drawing, block elements and the geometric shapes Claude Code uses
    are drawn by code in `sovereign-gfx`, at any cell size, as terminals do.
    Measured in S2 (unsigned interface): U+254C, U+2584, U+2588, U+2591,
    U+2593, U+2714, U+276F; a signed-in session adds to it in step 4.
  - Spleen keeps everything else, and a missing glyph is a visible box.
- Scrollback: 10 000 lines in the primary screen, browsed with the wheel and
  Shift+PgUp/PgDn. Output snaps back to the bottom.
- Selection by mouse drag (cells, reflowing with the text), copied with
  Ctrl+Shift+C and pasted with Ctrl+Shift+V (bracketed when `?2004` is set).

**Keys:**
- xterm sequences for:
  - Shift+Tab (`CSI Z`) and Alt+key (`ESC` prefix);
  - Ctrl/Shift/Alt with arrows, Home and End (`CSI 1;m X`);
  - F1-F12, Insert/Delete and PgUp/PgDn.
- Enter is `CR`. Shift+Enter sends the sequence Claude Code takes for a
  newline in the prompt (`ESC CR`, Alt+Enter's sequence, is the likely
  one; S2 reached no prompt without a sign-in, so it is measured in step 4
  and set in the key table then).

**Size:**
- A new window opens at 120×36 cells, or the largest that fits the work
  area. It stays resizable; snapping and `Configure` reflow as now.
- The font size is chosen by the screen's height: Spleen 8×16 below 1080
  rows, 12×24 above.
- `SIGWINCH` arrives through `TIOCSWINSZ` once PUI-28 lands. Until then a
  resize changes the grid but the program only sees it on its next query.

**Tests.**
- Host tests: one per sequence and reply, scrollback, selection and wide
  characters.
- Reference frames: a recorded Claude-Code-style byte stream is replayed by
  the smoke test into the guest's terminal and compared pixel for pixel. The
  stream is written by us from the measured sequences; no vendor output is
  committed.
  Done 2026-12-16: `xtask/src/tui.rs` (served by `web-serve`, printed by
  coreutils' `cat` in the desktop terminal, compared with the model's
  terminal), and its frames are also checked on the host against the
  SHA-256s in `xtask/testdata/tui-frames.txt`.

### E. Clipboard: `sovereign-wire` v4 (no kernel dependency)

- Needed for copying a URL or a code, pasting a prompt, and the vendor's
  paste-code sign-in fallback.
- New requests: `SetClipboard` (text, chunked, at most 64 KiB) and
  `RequestPaste`. New event: `Paste`.
- The compositor owns the clipboard (text only, in RAM). It answers a
  `RequestPaste` only for the focused window, and only within 1 s of a key
  or button press in that window, so no background reads.
- Versions 2..=4 are accepted.
- Users of the protocol:
  - `sovereign-client`;
  - the terminal (workstream D);
  - Notes;
  - the Quick Box (paste into the field);
  - Sovereign Browser v0.3.0 (Ctrl+C/Ctrl+V in pages and the address bar).
- The buffer-sharing design planned for M4 moves to wire v5.

### F. Sovereign Browser v0.3.0 (`ZeroAetherion/sovereign-browser`) and the open-URL path

**Sovereign OS side** (`sovereign-bridge`, or a small new `sovereign-session`
crate, `MIT OR Apache-2.0`, since the browser pins it):
- `app.session.open_url` (url): registered by `sovereign-shell`. It is
  answered only for callers whose `/proc/PID/exe` is
  `/usr/lib/virtue-compat/bin/xdg-open`; `-EPERM` otherwise.
  - Only `http` and `https` are accepted, at most 8 KiB.
  - If the browser has registered `app.browser.open`, the shell forwards the
    address. Otherwise it starts `/bin/sovereign-browser --open URL` as it
    does from the Apps menu.
  - The shell logs `open-url from claude (pid N): https://claude.com/...`,
    with the query string cut.
- `app.browser.open` (url): registered by the browser, answered only for
  `/bin/sovereign-shell`. It opens a new focused tab, raises the window and
  replies once the tab shows.

**The browser (its repository; v0.3.0 is built `--locked` against the
pushed Sovereign commit, then pinned in `xtask/src/browser.rs`):**
- `--open URL` and `app.browser.open`.
- Loopback: `http://localhost`, `127.0.0.0/8` and `[::1]`, any port, may be
  loaded only as a top-level navigation: typed, opened through
  `app.browser.open`, or a redirect of a top-level navigation. Never as a
  subresource, `fetch`, frame or form target from a non-loopback page
  (private-network-access rule).
- Sign-in capture (`sovereign:signin`) applies only in tabs that
  `sovereign-ai` opened with `app.ai.browser.open` while a sign-in with that
  `state` is pending. Every other loopback redirect loads normally.
- Clipboard through wire v4.
- **First thing to check (step 0, S1):** Claude's sign-in page in Servo.
  It is a JavaScript application behind bot protection, with Google sign-in
  and email-code sign-in. If any part fails in Servo, it is fixed in the
  browser, which is our own code (the browser is not the kernel, and the
  user decides each case). Meanwhile the vendor's paste-code flow (sign in
  on any device, paste the code with E) keeps the milestone moving.

**`gabriel-net-angel`:**
- `Resolve("localhost")` answers `127.0.0.1` locally.
- `Connect` to `127.0.0.0/8` opens a kernel loopback `AF_INET` connection
  and relays it (with PUI-27). It is allowed for the browser and
  `sovereign-ai` only.

### G. `gabriel-net-angel` as the `AF_INET` provider, and the DNS stub (waits on PUI-27's ABI)

**Done 2026-12-17 (Sprint 2, on Aetherion v4.2.0; host-tested, the guest
steps written and waiting for the next `cargo xtask ci`).** Init opens kind
12 (EXECUTE) only around `gabriel-net`'s fork; the angel registers on
`/dev/aetherion-inet` (`inet`: TCP and UDP on smoltcp, the ring written
from `aetherion-inet.md` in `sovereign_sdk::inet`), serves the stub on
`127.0.0.53:53` (`stub`, UDP and TCP, over the angel's resolver, so the
sinkhole, the blocklist and the TCP retry apply) and relays `localhost` /
`127/8` for the browser and the assistant (`/proc/PID/exe`). Refusals as
planned: `EACCES` for a denied net and for port 53 anywhere, `ECONNREFUSED`
for a denied port, `ENETUNREACH` before a lease, `ETIMEDOUT` after 15 s
without a free slot. Not done: per-process status counts (they would change
the `Status` reply the browser pins) and a 256-per-process cap (the kernel
caps a provider at 128 rings).

- Provider: the request ring of `aetherion-inet.md`, served by the angel's
  single epoll loop.
  - Each brokered socket maps to a smoltcp TCP or UDP socket, at most 256
    per process and 1024 in all.
  - The deny list, telemetry sinkhole and blocklist apply, and a refusal is
    answered with an errno: `ECONNREFUSED` for a denied port, `EACCES` for a
    denied network.
  - TLS stays in the program, so the angel carries ciphertext only.
- Status: `app`-level per-process counts (`nettest status` and the System
  Health deck) show who has open connections.
- DNS stub on the kernel's loopback at `127.0.0.53:53`, over UDP and TCP:
  - the sinkhole and blocklist;
  - upstream queries with EDNS0 at 1232 bytes;
  - TCP retry on `TC`. This uses the tested draft in
    `~/sovereign-backlog/dns-tcp-fallback`, reviewed and committed here.
    It closes the Phase 5 networking backlog item.
- Outbound UDP or TCP 53 to anything else, from brokered sockets, is refused
  (`EACCES`), so lookups cannot get around the sinkhole.
- Host tests: the provider's request handling against a scripted kernel
  ring (no kernel), and the stub against the mock LAN, `TC` included. The
  selftest gains both.

### H. `compat-probe` and the stand-in CLI (CI without the vendor binary)

- `compat-probe`: one check per kernel item, each printing `ok`, `gap
  PUI-N (observed ...)` or `fail`.
  - The smoke test runs it. Until a fix is pinned, a gap is expected and
    gated `TODO(PUI-N)`. After the pin bump the check must say `ok`, as
    before for PUI-21.
  - Checks:
    - loopback TCP and UDP, ephemeral bind, `epoll`;
    - outbound through the provider; `EACCES` without `Net`;
    - `SIGCHLD`, `SIGWINCH`, `SA_RESTART`, `rt_sigsuspend`;
    - `sendmmsg`, `utimensat`, `epoll_pwait2`, `close_range`;
    - `PR_SET_MDWE`;
    - `symlink`;
    - Landlock;
    - raw mode with arrow keys on the console tty (read from a scripted
      keypress).
- `compat-cli-mock` (test-only, built for the guest by xtask, never in a
  release image): a dynamically linked musl program that copies the
  sequence `claude auth login` was measured doing.
  1. Bind `127.0.0.1:0` and listen.
  2. Run `xdg-open` with an authorize address on `web-serve`.
  3. The page there redirects to `http://localhost:P/callback?code=...&state=...`.
  4. Check the `state`.
  5. Exchange the code over HTTPS with `tls-serve` (test CA through
     `SSL_CERT_FILE`).
  6. Write a credentials file under `HOME`, then draw a small 256-colour
     interface in the terminal.

  `cargo xtask web-serve` gains the authorize page and `tls-serve` gains the
  token endpoint (done 2026-12-16, `xtask/src/oauth_serve.rs`, host-tested
  end to end over TLS 1.3). **The client, done 2026-12-17 (Sprint 2):**
  `crates/compat-cli-mock`, host-tested end to end and against the server;
  its smoke steps are written and wait for the next `cargo xtask ci`. It is
  a static musl program, not a dynamic one: Rust's standard library on a
  dynamic musl needs GCC's `libgcc_s.so.1` for unwinding, which no image
  carries. The smoke test fixes its port, `state` and verifier so the host
  renders the same consent page.

## Order of work

There is one milestone with no partial releases. Independent work runs in
parallel. Everything that waits on the kernel is built and host-tested
against mocks first, so that a pin bump only switches gates on.

0. **Confirm and file** (first, short):
   - S1: Sovereign Browser v0.2.0 on the host loads the measured authorize
     address. Record what renders and what fails.
   - S2: trace the musl `claude` on the host with musl's loader. Record:
     - its exact syscall set;
     - the hosts it contacts, checked against the blocklist;
     - its terminal output (the glyph list and the queries it sends);
     - `readelf -d` and `-l`: every `NEEDED` entry, whether the C++ runtime
       (`libstdc++.so.6`, `libgcc_s.so.1`) is linked statically or must be
       on the image, and the `PT_INTERP` path.

     Until PUI-34 lands, `/lib/ld-musl-x86_64.so.1` and
     `/lib/libc.musl-x86_64.so.1` are two regular copies of the same file
     on the image, since AetherionFS has no links.
   - G0: the musl `claude` on the QEMU guest (done with `--compat-dev`;
     `compat-probe` moves to step 1).
   - Then the user reviews the package, and approved items are filed
     together. **Done 2026-12-15:** PUI-37 #28, PUI-27 #29, PUI-34 #30,
     PUI-28 #31, PUI-35 #32, PUI-29 #33, PUI-36 #34, PUI-31 #35 (with
     PUI-32 #36, PUI-33 #37 and two comments on #27).
1. **Ring 3, not waiting on the kernel:** C (line editing), D (terminal),
   E (wire v4 clipboard), A's tree, pins, installer, `xdg-open` and host
   tests, the `app.session.open_url` path in the shell, F's browser v0.3.0,
   and G's stub and provider logic host-tested on mocks.
2. **Aetherion v4.2.0 pin bump:**
   - G wired to the real provider ABI;
   - A's scope with Landlock;
   - `compat-probe` gates flipped;
   - the stand-in CLI's guest stage, end to end, in `cargo xtask ci`.
3. **#27c pin bump:** B (`--data`, init's grant, the `[data]` stage).
4. **The vendor's binary on QEMU,** a manual run by the user, never in CI:
   `virtue-compat install claude`, `claude`, `/login` through the browser, a
   shell command, a reboot. Each gap found here goes back to step 1 or a PUI.
5. **9800X3D run:** the exit gate. Then close-out: CLAUDE.md, the tag
   `phase-5-m1a-complete`, and a push only with the user's approval.

## Kernel dependency map

| Ring-3 piece | Needs |
|---|---|
| `claude` starts at all | **PUI-37** (measured on the guest) |
| any API call, `install`, DNS stub | PUI-27 (provider + loopback) |
| sign-in callback | PUI-27 (loopback `listen`/`accept`, the angel's loopback `connect`) |
| child processes (shell tool) seen ending; resize | PUI-28 |
| lock-file and archive mtimes | PUI-29 (`utimensat`) |
| vendor's `claude install` / updater layout | PUI-34 (symbolic links; measured) |
| keys and Sovereign state hidden from the CLI | PUI-35 |
| survives reboot | #27c (+ encryption decision) |
| line editing, terminal, clipboard, browser, launcher tree | nothing |

## Decisions for the user

| # | Decision | Recommendation |
|---|---|---|
| D1 | Loopback in the kernel (PUI-27 part 1) or routed through `gabriel-net-angel`? | **Approved 2026-12-15:** in the kernel. It is the Linux semantics, works while the angel restarts, and costs no round trip. Gabriel still governs everything that leaves the machine, and bridges the browser's `localhost` connections into the kernel's loopback. |
| D2 | Target release for the batch | **Approved 2026-12-15:** **`[v4.2.0]`**, so #27c keeps v4.1.0. |
| D3 | Data volume mount point and encryption | **Approved 2026-12-15:** no persistent tokens on the stick until #27c's encryption is settled. Until then the compat home lives on the RAM root (`/var/lib/virtue-compat/home`, discarded at power-off; Aetherion has no `mount(2)`, so no tmpfs is needed: the root is already RAM). Ask #27c for **`/data`** (CLAUDE.md's `/var/lib/virtue-compat` becomes `/data/virtue-compat`) and for **passphrase encryption at rest**. Until that answer, no tokens are written to the stick. |
| D4 | brush's bundled WTFPL dependency | **Approved 2026-12-15:** **Allow WTFPL for compat prebuilts only** (`COMPAT_ONLY`, like `BROWSER_ONLY`). It is permissive; the core gate is unchanged. CC0-1.0 (coreutils' `notify`) approved under D4 the same day, scoped the same way. |
| D5 | Commands for Claude Code's shell tool | **Approved 2026-12-15:** **uutils coreutils + findutils + diffutils** (MIT), pinned prebuilts in the compat tree. **No git** (GPL-2.0): Claude Code runs without it. A permissive git is a later decision. |
| D6 | `claude`'s own auto-updater | **Approved 2026-12-15:** **Allow it.** It verifies its own manifest and keeps versions, so the experience matches Windows. `virtue-compat install` stays the first install and the recovery. |
| D7 | Where musl's `libc.so` comes from | **Approved 2026-12-15:** **A pinned upstream musl binary package, checked by SHA-256** (like Limine), not built here: the C stays out of the workspace. Measured: Alpine v3.25 `musl-1.2.6-r7` (the package SHA-256 from Alpine's signed index; it worked on the host and on the guest). |
| D8 | Wire version numbering | **Approved 2026-12-15:** **v4 = clipboard**, so buffer sharing (M4) becomes v5. |
| D9 | When to file | **Approved 2026-12-15:** after Step 0. The final `[v4.2.0]` batch then goes back to the user for review before anything is filed. |

## Risks

- **Claude's sign-in page in Servo** (bot protection, Google sign-in
  pop-ups). Mitigation: S1 first. The vendor's paste-code flow with the
  clipboard is a supported fallback while the browser catches up.
- **Kernel lead time:** PUI-27 is a new ABI. Mitigation: file early (step
  0), build Ring 3 against mocks of the documented ABI, and keep the
  provider's logic independent of the transport.
- **More start-up checks behind PUI-37.** The guest stopped at the first
  one, so later guest-only differences are unseen. The host run with
  Aetherion's answers injected went through `--version` and `--help`, and
  the guest run in step 2 repeats it with `compat-probe` before the vendor's
  binary.
- **Vendor changes** (new syscalls, a new sign-in flow). `compat-probe` and
  `virtue-compat doctor` make a regression visible in one line.
- **Tokens on a removable stick:** D3.
