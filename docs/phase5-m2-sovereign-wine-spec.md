# Phase 5 M2: `ZeroAetherion/sovereign-wine`, scaffold and build specification

Drafted 2026-12-17 on branch `phase-5-m1-compat`, after the user approved
decisions D-W1 to D-W4 (`docs/phase5-m2-wine-preflight.md`). Its own questions
W-S1 to W-S4 were approved the same day (section 10). It is a specification
only:

- the repository `ZeroAetherion/sovereign-wine` is **not created**;
- no Wine source or binary is committed to Sovereign OS;
- nothing here is built yet.

The Sovereign OS side it describes (`xtask/src/wine.rs`, the `virtue-compat`
Wine profile, the double-click route) is future work, and each part is listed
under the milestone that brings it.

## 1. What it implements

| Decision | In this specification |
|---|---|
| D-W1: opt-in W^X flip, off by default, only for `virtue-compat` processes | Section 6.4: the Wine profile turns it on once PUI-42 ships |
| D-W2: `winesovereign.drv` speaking `sovereign-wire` to the compositor | Section 8 |
| D-W3: PUI-41, Linux's selectors `0x23`/`0x2b`/`0x33`, 32-bit TLS and signals | Section 9: M2a's 32-bit step waits on it |
| D-W4: Wine 11.0 pure WoW64 from source, own LGPL-2.1 repository, hashed MANIFEST releases, never linked into a core binary | Sections 2 to 5 |

Already done in Sovereign OS: `virtue-compat run` keeps capability kind
`Ntsync`, and no native program holds it (`sovereign_sdk::caps::ntsync`;
pre-flight P2-1). Wine 11 therefore uses Aetherion's in-kernel NT sync from
its first run.

## 2. Repository

- **Name:** `ZeroAetherion/sovereign-wine`, private until its first release,
  like `sovereign-browser`.
- **Licence:** `LGPL-2.1-or-later` for the whole repository: Wine's own
  licence, which applies to our patches and the new driver too.
  - Root `LICENSE` = Wine's `COPYING.LIB`, verbatim.
  - `NOTICE` holds `Copyright (c) 2026 Bobby "Zero" Spicer and The Sovereign
    OS Project Developers` for our changes, beside Wine's `AUTHORS`.
  - `TRADEMARKS.md` as in Sovereign OS. "Wine" is the Wine project's name: we
    say "built from Wine 11.0" and never present the build as Wine itself.
- **Contributions:** DCO 1.1 sign-off. Vulnerabilities go through GitHub
  Security Advisories.

### Layout

```
sovereign-wine/
├── LICENSE                     Wine's COPYING.LIB, verbatim
├── NOTICE  TRADEMARKS.md  CONTRIBUTING.md  DCO  SECURITY.md  README.md
├── pins.toml                   every input: URL, size, SHA-256 (section 3.1)
├── wine/                       Wine 11.0 source, unmodified (git subtree of the
│                               wine-11.0 tag, db11d0fe6a169c457e23d007e20404643d067aa8)
├── patches/                    our changes, applied in order at build time
│   ├── 0001-winesovereign.drv-new-user-driver.patch
│   ├── 0002-configure-sovereign-driver.patch
│   └── ...                     one concern per patch; each says why
├── drv/winesovereign.drv/      the driver's source (section 8); a patch copies it
│                               into wine/dlls/ so it can be reviewed as files
├── deps/                       recipes for what Wine loads (FreeType, ...)
├── tests/                      our own Windows test programs (MIT): hello.exe,
│                               hello32.exe, gdi-window.exe, ntsync-wait.exe
├── tools/
│   ├── build.sh                the whole build, offline after fetch (section 3)
│   ├── fetch.sh                inputs from pins.toml into a cache, hash-checked
│   ├── sbom.py                 SPDX 2.3 from the inputs and Wine's bundled libraries
│   ├── manifest.sh             MANIFEST (section 4.2)
│   └── release.sh              build, check, and stage a release (section 4)
└── docs/
    ├── build.md                how to reproduce a release byte for byte
    └── driver.md               winesovereign.drv's design and its wire coverage
```

`wine/` is kept unmodified so the patches are the whole difference. A Wine
point release (11.0.x) is a subtree update plus a patch rebase.

## 3. Build

The builds run locally with a compile cache, as the browser's do. CI never
builds Wine, and no paid Actions minutes are used. Everything is
cross-compiled on an x86_64 Linux host; nothing built runs on the host except
Wine's own build tools.

### 3.1 Pinned inputs (`pins.toml`)

Each input has a URL, a size and a SHA-256. `fetch.sh` refuses a mismatch.

| Input | Use | Licence |
|---|---|---|
| Wine 11.0 source tarball (checked against the subtree) | the build | LGPL-2.1-or-later |
| LLVM/clang release (one version, pinned) | the Unix side for `x86_64-linux-musl` | Apache-2.0 WITH LLVM-exception |
| `llvm-mingw` release (same LLVM major) | the PE side, `i686-w64-mingw32` and `x86_64-w64-mingw32` | Apache-2.0 WITH LLVM-exception, mingw-w64 headers (ZPL/public domain) |
| Alpine v3.25 `musl-dev` 1.2.6-r7 (the same musl as the `virtue-compat` tree) | the sysroot | MIT |
| FreeType 2.x source | font rendering (dlopen'ed by `win32u`) | FTL (chosen from FTL OR GPL-2.0) |
| LLVM `libunwind` (from the LLVM pin) | Unix-side unwinding | Apache-2.0 WITH LLVM-exception |

Wine also builds its own copies of libraries into PE DLLs (`wine/libs/`:
zlib, libpng, libjpeg, lcms2, libxml2, libxslt, mpg123, FAudio, vkd3d, musl's
libm and others in 11.0). Their licences come from each directory's licence
file. `sbom.py` lists them, and the build stops on a library it cannot
classify.

### 3.2 Two stages

1. **Host tools.** `wine/configure --without-x --without-freetype ...` for
   the host, then `make __tooldeps__`. This builds `winebuild`, `widl`,
   `wrc`, `winegcc` and `wmc` for the host. They are never shipped.
2. **Target.** The sysroot is musl, the Unix side is built with clang, and
   the PE side with llvm-mingw:

```
CC="clang --target=x86_64-linux-musl --sysroot=$SYSROOT -rtlib=compiler-rt -unwindlib=libunwind" \
x86_64_CC=x86_64-w64-mingw32-clang i386_CC=i686-w64-mingw32-clang \
./configure --host=x86_64-linux-musl --with-wine-tools=$HOSTTOOLS \
  --prefix=/usr/lib/sovereign-wine --enable-archs=i386,x86_64 \
  --with-mingw --with-freetype --with-pthread --with-unwind --with-inotify \
  --without-x --without-wayland --without-opengl --without-vulkan \
  --without-alsa --without-pulse --without-oss --without-coreaudio \
  --without-gstreamer --without-ffmpeg --without-cups --without-dbus \
  --without-fontconfig --without-gnutls --without-krb5 --without-gssapi \
  --without-sane --without-gphoto --without-v4l2 --without-pcap \
  --without-usb --without-udev --without-sdl --without-capi \
  --without-netapi --without-opencl --without-pcsclite --without-hwloc
make && make install DESTDIR=$STAGE
```

How the flags were chosen:

- `--enable-archs=i386,x86_64` is pure WoW64. The Unix side is 64-bit only,
  and the 32-bit PE code runs through `wow64*.dll`. There is no i386 Unix
  library and no i386 host sysroot.
- `--with-inotify`: the headers are musl's. Until PUI-44 lands, Wine's
  `inotify_init1` fails and directory-change notification reports an error,
  as on any kernel without inotify.
- `--without-gnutls`: decision W-S1 (section 10): no GnuTLS in M2. Without
  it, `secur32` and `bcrypt` lose TLS and part of their algorithms.
- `--without-vulkan` and `--without-opengl` for M2: pre-flight P2-2 (lavapipe)
  comes later.
- No `--with-wine64`: the build is pure WoW64, never the old two-tree build.

The result is dynamically linked against musl: its `PT_INTERP` is
`/lib/ld-musl-x86_64.so.1`, the `virtue-compat` tree's loader. Wine needs
`dlopen` for its own Unix libraries, which a static musl binary cannot do.
`virtue-compat`'s ELF check already accepts exactly that loader. No
`libgcc_s` is needed: clang's compiler-rt and LLVM's libunwind take its
place, so the C side avoids the problem that made `compat-cli-mock` static.

### 3.3 Reproducibility

- `SOURCE_DATE_EPOCH` is the tag's commit time.
- `-ffile-prefix-map=$PWD=.` is applied on both sides.
- Unix `.so` files and programs are `llvm-strip --strip-unneeded`, and
  `winebuild` writes no timestamps into PE files.
- Two clean builds must give the same MANIFEST. `docs/build.md` says how to
  check this, and `release.sh` refuses a release whose second build differs.

## 4. Releases

### 4.1 Tag and assets

- **Tag:** `vMAJOR.MINOR.PATCH` of the Sovereign build, not Wine's number.
  `v0.1.0` is the first (Wine 11.0 + patches), and the release notes name
  the Wine version and the patch list.
- **Assets:**
  - the files of the staged tree, each named by its path's basename where
    unique, or as `PATH` with `/` replaced by `__` otherwise;
  - `MANIFEST`;
  - `sbom.spdx.json`;
  - `LICENSES.txt`, every licence text of what the tree contains;
  - `sovereign-wine-vX.Y.Z-source.tar.zst`, the corresponding source: `wine/`,
    `patches/`, `drv/`, `deps/` recipes with their pinned source tarballs, and
    `tools/`. This is the corresponding source LGPL-2.1 §4 asks for, shipped
    beside the binaries instead of a written offer.

### 4.2 MANIFEST

It uses the browser's format: one line per file, `sha256  size  path`,
sorted by path, with absolute paths on the image:

```
<sha256>  <size>  /usr/lib/sovereign-wine/bin/wine
<sha256>  <size>  /usr/lib/sovereign-wine/bin/wineserver
<sha256>  <size>  /usr/lib/sovereign-wine/lib/wine/x86_64-unix/ntdll.so
<sha256>  <size>  /usr/lib/sovereign-wine/lib/wine/x86_64-unix/winesovereign.so
<sha256>  <size>  /usr/lib/sovereign-wine/lib/wine/x86_64-windows/kernel32.dll
<sha256>  <size>  /usr/lib/sovereign-wine/lib/wine/i386-windows/kernel32.dll
<sha256>  <size>  /usr/lib/sovereign-wine/lib/libfreetype.so.6
<sha256>  <size>  /usr/lib/sovereign-wine/share/wine/wine.inf
<sha256>  <size>  /usr/share/licenses/sovereign-wine/LICENSES.txt
...
```

Rules that `xtask` enforces on Sovereign OS's side:

- Files live only under `/usr/lib/sovereign-wine/` and
  `/usr/share/licenses/sovereign-wine/`. There is no `/bin` entry: Wine is
  started through `virtue-compat run`, never as a native program.
- Symbolic links are not in the MANIFEST, since the tree has none of its
  own.
- The MANIFEST itself is pinned by its SHA-256.

### 4.3 SBOM and the licence exception

`sbom.spdx.json` is SPDX 2.3 and names `wine`'s SHA-256, like the browser's
does. Sovereign OS will accept licences within the core gate's list plus a
`WINE_ONLY` set, scoped to this prebuilt alone:

- `LGPL-2.1-or-later` (Wine, mpg123, vkd3d, ...);
- `FTL` (FreeType);
- `Apache-2.0 WITH LLVM-exception` (libunwind, compiler-rt);
- the bundled libraries' permissive licences (`Zlib`, `libpng-2.0`, `IJG`,
  `MIT`, `BSD-3-Clause`).

Never allowed: `GPL-*`, `AGPL-*`, and `LGPL-3.0*` (W-S1: no GnuTLS, so no
Nettle or GMP).
The `virtue-compat` tree's licences stay as they are.

## 5. Sovereign OS side: `xtask/src/wine.rs` (M2a)

It mirrors `xtask/src/browser.rs`:

- `TAG`, `MANIFEST_SHA256`;
- found in `target/sovereign-wine/TAG`, `$SOVEREIGN_WINE_DIST`,
  `~/.cache/sovereign-wine/TAG` (what `tools/release.sh` writes) or the GitHub
  release (`gh release download`);
- `cargo xtask fetch-wine`;
- every file checked by size and SHA-256;
- the SBOM checked against `WINE_ONLY`;
- `cargo xtask check` verifies the pin.

On images, decision W-S2: opt-in. The staged tree is roughly 0.5 GB before
compression, and the root volume is copied into RAM at boot, so M2a ships it
only on an image built with `--wine` (RAM-root images), never by default. `qemu --smoke --wine` and a `[wine]`
stage of `cargo xtask ci` boot with more guest RAM.

Also on the Sovereign side:

- `sovereign-fs-ux`'s policy adds `/usr/lib/sovereign-wine` beside
  `/usr/lib/virtue-compat`: it is never indexed or changed by the assistant.
- `/usr/share/licenses/sovereign-wine/` joins `licence::image_files`, and
  the smoke test's `wc` check covers it.

## 6. The `virtue-compat` Wine profile (M2a)

`virtue-compat run wine [ARGS]` is the only way Wine starts. `wine` is a
built-in profile name, not an installed vendor program. The profile:

1. **Environment**, built from nothing like any `run`:
   - `WINEPREFIX=$HOME/.local/share/virtue-compat/wine/default` (one prefix
     for M2; per-program prefixes later);
   - `WINEDEBUG=-all`;
   - `WINEDLLOVERRIDES=mscoree,mshtml=`: no Mono or Gecko download prompt,
     since neither is shipped;
   - `PATH` gains `/usr/lib/sovereign-wine/bin`;
   - `TMPDIR=/tmp`. `wineserver`'s socket directory is
     `/tmp/.wine-$UID/server-*`, inside the Landlock rules.
2. **Auto-prefix.** On the first run, when `$WINEPREFIX/system.reg` is
   missing:
   - run `wineboot --init` headless (`Graphics=null`), logged
     `virtue-compat: creating the Wine prefix (wineboot)`;
   - write `HKCU\Software\Wine\Drivers\Graphics` = `sovereign` (`null` on a
     console with no session, or while the image's Wine has no
     `winesovereign.so`), which `explorer` reads to load `winesovereign.drv`.
     `SOVEREIGN_WINE_GRAPHICS=null|sovereign` chooses instead and is written
     into an existing prefix too (`sovereign` refused without the driver);
   - `dosdevices/c:` is the prefix's `drive_c`. `z:` stays mapped to `/`,
     because Wine resolves Unix paths through it; Landlock bounds what it can
     reach.

   The prefix lives on the RAM root (decision D3) until `virtue-compat`'s
   state moves to `SOVDATA` (#27c).
3. **Capabilities:** `run`'s scope (Volume, Net, Ntsync READ|WRITE; nothing
   else). `Ntsync` is already kept for every `run` (pre-flight P2-1, done):
   `wineserver` opens `/dev/ntsync` and passes its descriptor to every Wine
   process.
4. **W^X (D-W1).** Once PUI-42 ships, the profile turns the flip on just
   before the exec, for Wine and what it starts. The run line says so (`...,
   W^X flip on (D-W1)`). Until then, a program that asks for RWX fails as
   pre-flight P1-1 says.
5. **Landlock**, `run`'s rules plus:
   - `/usr/lib/sovereign-wine` read-execute;
   - the prefix read-write-execute (it is under the home already);
   - `/dev/ntsync` read (already in every `run`'s rules);
   - for a double-clicked program, that one `.exe` file read-execute
     (section 7).
6. **`doctor wine`** reports:
   - the prebuilt's tree (MANIFEST-checked);
   - the prefix;
   - `/dev/ntsync` (the row exists today);
   - the P0-b items (`compat-cs32`, `compat-tls`, `int80-ldt`, from
     `compat-probe`);
   - the W^X flip once PUI-42 ships.
7. **`compat-probe`** gains one row per draft PUI (41 to 46), gated by
   `virtue_compat::probe::CHECKS` against the pinned release, as today.

## 7. Double-click routing for `.exe` files (M2b)

The path a double-click takes has to stay on the NT-sync line
(`sovereign_sdk::caps::ntsync::LINE`). `sovereign-files` is not on it, and
must not start programs itself.

1. In Files, activating a file whose name ends in `.exe` (case-insensitive)
   whose first two bytes are `MZ` calls a new intent,
   `app.session.run_windows`, with the path.
2. `sovereign-shell` serves the intent (in `sovereign_bridge::session`, beside
   `app.session.open_url`). It is granted to `/bin/sovereign-files` alone (by
   `/proc/PID/exe`, `-EPERM` for anyone else) and takes one absolute path
   under the RAM root, <= 4096 bytes (`-EINVAL` otherwise).
3. The shell shows a confirmation window the first time a given file
   (BLAKE3) runs in this boot: "Run the Windows program NAME under
   virtue-compat? SHA-256 ...". Approve or Cancel; Esc cancels. Decision
   W-S4.
4. On approval the shell starts `/bin/virtue-compat run wine --file PATH`
   through `caps::ntsync::spawn`. The shell is a carrier, and
   `/bin/virtue-compat` is on the line.
5. `run` adds the one file rule (read-execute, the file alone, not its
   directory) and starts `wine start /unix PATH`.
6. Logging: `app.session.run_windows for sovereign-files (pid N): PATH
   (sha256 ...)` in the shell, and `run`'s usual line.

M2a's path is the terminal (`virtue-compat run wine prog.exe`). Steps 1 to 4
come in M2b, with the driver.

## 8. `winesovereign.drv` (D-W2, M2b)

The driver is a Wine user driver in the LGPL repository, structured like
`winewayland.drv` (≈ 7700 lines in 11.0). That driver is the closest model,
because Wayland's `wl_shm` buffers are memfds just as `sovereign-wire`'s
surfaces are.

**Written from a document, not from our Rust.** `sovereign-wire` is MPL-2.0.
The driver is written in C from a protocol document, never by porting the
crate's code. Its prerequisite in Sovereign OS (M2b) is
[`docs/sovereign-wire.md`](sovereign-wire.md) (2026-12-19): the version 5
protocol written out byte for byte (framing, every request and event with its
opcode, size and layout, the limits, the surface and sealing rules, keys and
pointer events, popups, the clipboard), checked against `crates/sovereign-wire`
by `sovereign_wire::tests::the_document_matches_the_crate` so the two cannot
drift.

| Wine side | Wire side |
|---|---|
| A visible top-level `HWND` | `CreateWindow` + `SetTitle`. Child windows draw into their top-level's surface |
| `window_surface` (Wine's per-window pixels) | one sealed memfd per wire window, `Attach` at its size; `Commit` with Wine's damage bounds (<= 32 rectangles, merged beyond) |
| `WS_THICKFRAME` / resizable | `Resizable` with the minimum track size |
| Menus, drop-down lists, tooltips (`WS_POPUP` owned by a shown window) | `CreatePopup` (v5): `GRAB` for a menu or list, `PASSIVE` for a tooltip, `SCREEN` for Wine's screen coordinates; `Placed` gives each window's screen origin, `Dismissed` ends a popup the compositor removed |
| `Configure` event | `SetWindowPos` to the new size, then `Attach` + `Commit` of exactly that size |
| `Key`, `Motion`, `Button`, `Scroll` | `NtUserSendHardwareInput` (keyboard by Linux key code → scan code, pointer in window coordinates) |
| `Focus`, `Closed` | `WM_ACTIVATE`, `WM_CLOSE` |
| Clipboard (`CF_UNICODETEXT`) | `SetClipboard` / `RequestPaste` + `Paste` chunks (v4): text only in M2b |
| Monitor | one monitor at `Welcome`'s width × height |

Limits that bind the driver:

- the compositor's 16 windows and 4 screens of pixels per client;
- one commit in flight per window (`Done`);
- no positioning of top-level windows: the compositor places them itself
  (`Placed` reports where);
- popups at most 8 deep, inside the work area, a `GRAB` popup only for the
  window with the keyboard.

Wine programs open menus, tooltips and combo boxes as top-level popups at
exact screen positions. Wire v5's positioned popups (decision W-S3, landed
2026-12-19 in the compositor, the client library and the shell) carry them;
the driver speaks version 5.

Not in M2b:

- OpenGL and Vulkan surfaces (with lavapipe, pre-flight P2-2);
- cursor shapes (the wire has none: the compositor's arrow);
- IME;
- non-text clipboard formats;
- several monitors.

## 9. Milestones

### M2a: Wine runs, in a terminal

Needs Aetherion v4.2.2 (hard links `link` + `linkat`, `waitid`).

1. **Repository** created, with the user's approval at that time.
   `sovereign-wine` v0.1.0 built and released as above, with
   `--without-wayland` and `Graphics=null` only (no driver yet).
2. **Sovereign side:**
   - `xtask/src/wine.rs`, `fetch-wine`, the `--wine` image flag;
   - the `virtue-compat` Wine profile and auto-prefix;
   - the `doctor wine` and `compat-probe` rows.
3. **Gate, 64-bit:**
   - `virtue-compat run wine tests/hello.exe` prints in a desktop terminal;
   - `wineboot --init` completes;
   - `ntsync-wait.exe` waits on an event another thread sets, through
     `/dev/ntsync` (the smoke checks `wineserver` opened it);
   - smoke stage `[wine]`.
4. **Gate, 32-bit**, after PUI-41 (D-W3) ships: `hello32.exe` prints.
   Until then its `compat-probe` rows are gaps, and nothing works around them
   (pre-flight P0-b).

### M2b: Wine on the desktop

1. `docs/sovereign-wire.md` (Sovereign OS).
2. `winesovereign.drv` in `sovereign-wine` v0.2.0, with
   `Graphics=sovereign`.
3. The `.exe` double-click route (section 7): the Files activation,
   `app.session.run_windows`, the shell's confirmation.
4. The W^X flip in the profile, after PUI-42 (D-W1).
5. **Gate:**
   - `gdi-window.exe` opens a resizable window, compared pixel for pixel
     with a host render through the same driver against the compositor lib,
     the way the browser's frames are;
   - a click and a typed key reach it;
   - Super+Left snaps it (`Configure`);
   - text copied in Notes pastes into it;
   - double-clicking it in Files asks, then runs it.

Borg Soft-Start (`raphael-heal-angel`, the faulted-thread sandbox and the
assistant's shims) follows M2b and is out of this specification.

## 10. Decisions (approved by the user, 2026-12-17)

- **W-S1: TLS and crypto inside Wine. Approved: no GnuTLS in M2** (option
  (a)). GnuTLS is LGPL-2.1, but its own dependencies are not: Nettle and GMP
  are `LGPL-3.0-or-later OR GPL-2.0-or-later`, and libunistring and libidn2
  have the same kind of licence. Shipping them would widen the exception to
  LGPL-3. So M2a and M2b build `--without-gnutls`: `secur32` has no TLS, and
  `bcrypt` lacks the algorithms it takes from GnuTLS. `LGPL-3.0*` stays
  refused by the SBOM check. Revisit with the first program that needs it;
  the options then are LGPL-3 for this prebuilt only, or a GnuTLS-compatible
  shim backed by `rustls` in a separate library.
- **W-S2: Wine on images. Approved: opt-in.** About 0.5 GB in RAM on the
  RAM root, so only an image built with `usb-image --wine` (and
  `qemu --smoke --wine`) carries it, until the root can stay on storage.
  `cargo xtask ci` gains a `[wine]` stage that builds and boots such an
  image.
- **W-S3: the wire's answer to popups. Approved: wire v5 adds a positioned
  popup window**, placed relative to a parent and kept inside the screen by
  the compositor. Landed 2026-12-19 as wire v5 (`docs/sovereign-wire.md`
  section 6); wire v5 is popups alone, so the buffer sharing planned as D9
  moves to a later version.
- **W-S4: the double-click confirmation. Approved: the shell asks** the
  first time each double-clicked `.exe` (by its BLAKE3) runs in a boot. It
  is the person's own action, so it is the shell's prompt, not the
  assistant's and not Michael's gate.
