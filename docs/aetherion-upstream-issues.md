# Aetherion upstream issues

Sovereign OS pins `kernel/aetherion` read-only at **v4.3.3 (`d8df290`)** and never
patches it (CLAUDE.md, guardrail 2). Kernel gaps found while building on it are
recorded here and filed on `ZeroAetherion/Aetherion` as requests for an upstream
release. Each entry lists what we observed (with the source location in the
release we were pinned to), why Sovereign OS needs it, the proposed change, how
to accept it, and what changed on the Sovereign side.

Sovereign program names here follow the Nine-Choir Kingdom naming
convention (2026-12-14, CLAUDE.md): `dominion-init` is PID 1 (still
installed as `/sbin/init`), `gabriel-net-angel` the TCP/IP stack,
`uriel-index-angel` the file index and `cherub-blake3` user space's BLAKE3.
Issues filed on GitHub before that date use the names those programs had
then.

Aetherion is the kernel's name since v4.0.0: the same repository
(`ZeroAetherion/Aetherion`; it moved to that address in December 2026,
GitHub redirects the old one and issue numbers did not change, so every
reference below uses the current `ZeroAetherion/Aetherion#N` form), whose v3.x tags
and issues #1-#22 predate the rename. v4.0.0 also named every kernel crate
after its Nine-Choir rank (1-6). Entries below use today's names for
crates, devices and paths (`virtue-linux`, `/dev/aetherion-net`,
AetherionFS, ...); in the release an entry was found on, the same crate or
device carried the kernel's former name, and line numbers refer to that
release.

PUI-1 to PUI-5 were found on v3.1.0 (`c80aedb`), and v3.1.1 fixed four of them.
PUI-6 to PUI-8 were found on v3.1.1 while planning Phase 2 (the graphical
desktop) and were requested for **v3.1.2**. PUI-9 was found on v3.1.1 by the
Phase 2 milestone 2 smoke test and was requested for **v3.1.2** too. v3.1.2
fixed all four (PUI-6 to PUI-9); PUI-3 stays open. PUI-10 was found on
v3.1.2 by Phase 2 milestone 4 (the terminal ending a shell's session); it
has a Sovereign-side workaround and is requested for a later release.
PUI-11 to PUI-13 were found on v3.1.2 while planning Phase 3 (native
networking, the Quick Box and the tiered AI assistant) and are requested for
**v3.2.0**. PUI-14 was found on v3.1.2 by the Phase 3 milestone 2 smoke
test (`sovereign-ai --selftest` on the guest) and was requested for
**v3.2.0** too. v3.2.0 fixed all four (PUI-11 to PUI-14); the
consumer-control half of PUI-12 (`KEY_ASSISTANT`) moved to its own
follow-up issue, PUI-15 (ZeroAetherion/Aetherion#17). PUI-16 was found on v3.2.0
while building Phase 3 milestone 4 (`sovereign-ai` dropping its
capabilities); it is recorded as an open item and not filed yet.
v3.2.1 fixed PUI-10 (real process groups) and PUI-15 (`KEY_ASSISTANT`).
PUI-17 and PUI-18 were found while planning Phase 4 (Sovereign Browser on
Servo) and are requested for **v3.2.2**. PUI-19 was found by Phase 4
milestone 2 (the Workload Decks' hardware profile) and is requested for
**v3.2.2** too. PUI-20 was found by Phase 4 milestone 3 (Sovereign Browser
on the guest), is unchanged in v3.3.0 and is requested for **v3.3.1**
(ZeroAetherion/Aetherion#21). v3.3.0 fixed PUI-3 (devices behind USB2 hubs).
v3.4.0 fixed PUI-17 (`eventfd`/`timerfd`), PUI-18 (fault signals to user
handlers) and PUI-19 (`/sys` hardware inventory, real `/proc/cpuinfo`);
v3.4.1 fixed PUI-20 (demand-paged program loading). PUI-21 was found on
v3.4.1 by the first guest run of Sovereign Browser (a page load over the
network never completes) and was requested for **v3.4.2**, which fixed it;
v4.0.0 (the rename, see above) is pinned with that fix. PUI-22 to PUI-24
were found by the first bare-metal run of v4.0.0 on the 9800X3D (a USB
mouse decoded with the wrong report layout; no kernel log and no USB
inventory for the bare-metal probe) and were requested for **v4.0.1**
(ZeroAetherion/Aetherion#23, #24, #25). v4.0.1 (`6824f58`, pinned until 2026-12-15) fixed
PUI-22; PUI-23 and PUI-24 are not in it and stay open. PUI-16 is still
open and not filed. PUI-25 (the RTL8125D never reaches the network) was
found by the second bare-metal run on the 9800X3D (v4.0.1) and PUI-26 (Ring
3 cannot write USB storage) while building the dev-only flight recorder and
planning Phase 5's persistence; both were filed for **v4.1.0** on
2026-12-14 as ZeroAetherion/Aetherion#26 and #27. The branch
`v4.1-hardening` (`73694ec`, pinned 2026-12-15 ahead of the v4.1.0 tag)
fixes PUI-25 (#26) and the first two parts of PUI-26 (#27a read-only USB
mass storage, #27b the `SOVLOGS` record files written in place); the
9800X3D confirmed all three on 2026-12-15 (two boots of the `--dev-probe`
image, which closed Phase 4). #27c, the persistent AetherionFS data volume,
stays queued. PUI-32 (`pwritev2`) was found by the `[logs]` smoke stage and
PUI-33 (`MemTotal` over-counts RAM) by the 9800X3D's flight records; both
were filed on 2026-12-15 (#36, #37), and the `aetherion-bus.md` kind-11
documentation note under PUI-26 was posted as a comment on #27.
Phase 5 M1's kernel package (PUI-27 to PUI-29, PUI-31, PUI-34 to PUI-37 and
a comment for #27c) was re-checked against `73694ec` and measured on the QEMU
guest on 2026-12-15 (step 0), and filed the same day, with the user's
approval, as one `[v4.2.0]` batch with PUI-32 and PUI-33 (#28-#37). The guest
run found a new blocker (PUI-37: Bun's start-up check of page 0) and showed
that musl's loader works, so PUI-30 is not filed. PUI-38 (record locks,
#38) was filed on 2026-12-16 for v4.1.1, which was never cut.

**Aetherion v4.2.0 (`0562f48`, pinned 2026-12-16) closes the batch:**
PUI-23 (#24, `/dev/kmsg` + `syslog`), PUI-26c (#27c, the persistent and
optionally encrypted `/data`), PUI-27 (#29), PUI-28 (#31), PUI-29 (#33),
PUI-31 (#35), PUI-32 (#36), PUI-33 (#37), PUI-34's symbolic links (#30),
PUI-35 (#32, but see PUI-39), PUI-36 (#34), PUI-37 (#28) and PUI-38 (#38).
Every one that a program can check is checked on the QEMU guest by
`/bin/compat-probe` in every smoke test (`virtue_compat::probe::CHECKS`,
each row `ok` from the release its fix shipped in): on v4.2.0, 24 rows say
`ok` and three stay gaps, PUI-24 (`/sys/bus/usb`, #25, still open, no
release named), PUI-34's hard links (`link`/`linkat` stay `ENOSYS`: the
symlink commit `2555e5f` defers them) and `landlock-scope`: Landlock
itself works (`landlock` reads ABI 3), but `prctl(PR_SET_NO_NEW_PRIVS)`
answers `EINVAL`, and Linux, so every Landlock user, sets it before
`landlock_restrict_self` (**PUI-39**, filed as ZeroAetherion/Aetherion#39
for v4.2.1). PUI-33 needs the 9800X3D (QEMU has no PCI hole under its RAM to over-count) and PUI-26c needs a stick with `SOVDATA`,
which Sovereign's images do not carry yet. PUI-16 is still open and not
filed.

**Aetherion v4.2.1 (`f7fd3d9`, pinned 2026-12-17) closes PUI-39 and
PUI-24:** `prctl(PR_SET_NO_NEW_PRIVS)` / `PR_GET_NO_NEW_PRIVS` answer as on
Linux (`5160b84`, #39 closed) and `/sys/bus/usb/devices` is built from the
live xHCI enumeration (`de6a4a1`, #25 closed); it also brings `mremap`
(`MREMAP_MAYMOVE`, `MREMAP_FIXED`), `MAP_SHARED | MAP_ANONYMOUS` memory with
futexes shared across processes, and the futex table released with its last
queue. On v4.2.1 `compat-probe` says 26 `ok`, one gap (`hardlink`: PUI-34's
hard links, still deferred), none failed, and `virtue-compat run` confines
every program with Landlock (`scope::LANDLOCK`, the smoke test's confined
shell). Still open: PUI-16 (not filed) and PUI-34's hard links. The
v4.2.1 guest run found **PUI-40** (`waitid` is `ENOSYS`: brush, the `bash`
of the `virtue-compat` tree, cannot start any external command), filed
2026-12-17 as ZeroAetherion/Aetherion#40 for v4.2.2; `compat-probe`'s new
`waitid` row tracks it, so
v4.2.1 reads 26 `ok`, 2 gaps (`hardlink`, `waitid`), none failed.

**Aetherion v4.2.2 (`a1fd0e7`, pinned 2026-12-17) closes PUI-40 and
PUI-34's hard links:** `waitid` (247: `P_PID`/`P_PGID`/`P_ALL`, `WEXITED`,
`WNOHANG`, `WNOWAIT`, Linux's `siginfo_t` fields; `6fba018`) and `link`
(86) / `linkat` (265) on AetherionFS with `st_nlink` and
`FEATURE_HARDLINK` (`8d73930`). On v4.2.2 `compat-probe` says 28 `ok`, no
gap, none failed, and brush starts external commands, natively and under
`virtue-compat run` (the smoke test). `pidfd_open` (434) stays `ENOSYS`,
which tokio survives (it falls back to `SIGCHLD`). Still open: PUI-16 (not
filed).

**Aetherion v4.3.1 (`710835b`, tag object `ab3801e`, pinned 2026-12-19)
fixes PUI-47, PUI-48 and PUI-49**, each checked on the guest: `statfs`
reports the volume's blocks (`stat -f /`: 163840 blocks, 38030 free;
`5a71a0a`), an open but unlinked file maps `MAP_SHARED` and lives until its
last close (all eight cases of Wine's USD remap pass; `e8bcd29`), and
`/proc/self`, `/proc/PID/exe` and `cwd` are symbolic links to `lstat`
(`realpath /proc/self/exe` resolves; `1b702d5`). ZeroAetherion/Aetherion#41,
#42 and #43 were closed on 2026-12-19 with the guest's results. With PUI-48 fixed, every Wine process starts, NT sync is in use
(`wineserver` holds `/dev/ntsync` and hundreds of NT sync objects) and
`wineboot --init` runs its setup programs, and the same boot found
**PUI-50**: a `MAP_PRIVATE` file mapping is a copy taken at `mmap` time, so
it never sees the file change afterwards; Wine 11's session memory depends
on it, so no window class registers, `explorer.exe /desktop` never creates
the desktop, `wineboot --init` leaves the prefix empty and no Windows
program starts (filed 2026-12-19 as ZeroAetherion/Aetherion#44 for v4.3.2).

**Aetherion v4.3.2 (`7673203`, tag object `bfb49c0`, pinned 2026-12-19)
fixes PUI-50** (`f726178`): a `MAP_PRIVATE` mapping of a volume file or memfd
shows the file's live cached pages until the process writes one, which is
then copied for it alone. Checked on the guest (`--wine` image, debug kernel,
Intel VT-d, 4 GiB): `privprobe` says `seen` for all six cases; under
`virtue-compat run wine`, `wineboot --init` exits 0 with a full prefix
(`system.reg` 3.0 MB, `user.reg`, 795 entries in `system32`, `kernel32.dll`
in `system32` and `syswow64`), one `explorer.exe` and no `Session object id`
errors; `hello64.exe` and `hello32.exe` print their greeting, `wx64.exe` and
`wx32.exe` print `code written to an RWX page returned 42`, each exiting 0;
`wineserver` holds `/dev/ntsync` (fd 9) and 90 to 270 live NT sync objects
while a program runs. Neither the `wineserver` general-protection fault nor
the `explorer.exe` signal-frame and `SIGBUS` kills of the v4.3.1 boot came
back (none in the whole boot). ZeroAetherion/Aetherion#44 was closed upstream
the same day, and our guest results are posted on it. The same boot found **PUI-51**: the descriptor table is capped at 1024 and
`setrlimit(RLIMIT_NOFILE)` returns 0 without raising it, while `wineserver`
with NT sync holds one descriptor per sync object (826 in steady state, a
sampled peak of 997 while a prefix is made); at the cap a client's
`SCM_RIGHTS` reply pipe is dropped and that process (two services of each
new prefix, twice in three) waits forever (filed 2026-12-19 as
ZeroAetherion/Aetherion#45 for v4.3.3).

**Aetherion v4.3.3 (`d8df290`, tag object `3967019`, pinned 2026-12-19)
fixes PUI-51**: `RLIMIT_NOFILE` is per process as on Linux (soft 1024, hard
524288 by default, up to 1048576 with `setrlimit` / `prlimit64`, inherited
across `fork` and `execve`), the descriptor table grows on demand, every call
that hands out a descriptor stops at the soft limit with Linux's error,
`/proc/PID/limits` is Linux's layout and `stat` of `/proc/PID/fd/N` follows
the link (`docs/abi/aetherion-compat.md` section 4). Only `virtue-linux` and
that ABI section changed (toolchain, `LICENSE`, `LICENSING.md`, `cherub-fs`
and its on-disk format, `usb.rs` and `ophanim-attest` unchanged);
`cargo xtask build --release` matched the published kernel SHA-256
`a3e3e169…`, image `17ec19e7…` and PCR 8 `9974af4e…`. Checked on the guest
(`--wine` image, release kernel, Intel VT-d, 4 GiB); the results are in
[PUI-51](#pui-51-the-descriptor-table-is-capped-at-1024-and-setrlimitrlimit_nofile-cannot-raise-it-so-wineserver-loses-clients-zeroaetherionaetherion45).

Checked and found sufficient (no issue needed): milestone 3's client surfaces
rely on `memfd_create` with `MFD_ALLOW_SEALING`, `F_ADD_SEALS`/`F_GET_SEALS`
(`SEAL`, `SHRINK`, `GROW`, `FUTURE_WRITE`), read-only `MAP_SHARED` of a
sealed memfd and `SCM_RIGHTS` over `AF_UNIX` streams. v3.1.1 implements them
as Linux does (`crates/virtue-linux/src/shm.rs`, `unix.rs`), and
`/bin/wiretest` re-checks them on every smoke run.

| ID | Title | Priority | Status | Issue |
|----|-------|----------|--------|-------|
| [PUI-1](#pui-1-root-volume-from-a-limine-module-writable-in-ram) | Root volume from a Limine module, writable in RAM | **P0** | **Fixed in v3.1.1** | ZeroAetherion/Aetherion#1 |
| [PUI-2](#pui-2-ctrlletter-never-reaches-the-terminal-as-a-control-character) | Ctrl+letter never reaches the terminal as a control character | P1 | **Fixed in v3.1.1** | ZeroAetherion/Aetherion#2 |
| [PUI-3](#pui-3-usb-devices-behind-hubs-are-not-enumerated) | USB devices behind hubs are not enumerated | P1 | **Fixed in v3.3.0** | ZeroAetherion/Aetherion#3 |
| [PUI-4](#pui-4-version-strings-still-say-v30) | Version strings still say v3.0 | P3 | **Fixed in v3.1.1** | ZeroAetherion/Aetherion#4 |
| [PUI-5](#pui-5-tiocgwinsz-always-reports-80x25) | `TIOCGWINSZ` always reports 80x25 | P3 | **Fixed in v3.1.1** | ZeroAetherion/Aetherion#5 |
| [PUI-6](#pui-6-no-pseudo-terminals) | No pseudo-terminals (`/dev/ptmx`, `/dev/pts/N`) | **P0** | **Fixed in v3.1.2** | ZeroAetherion/Aetherion#7 |
| [PUI-7](#pui-7-eviocgrab-does-not-stop-console-text) | `EVIOCGRAB` does not stop typed text reaching the console | P1 | **Fixed in v3.1.2** | ZeroAetherion/Aetherion#8 |
| [PUI-8](#pui-8-cpu-time-is-never-accounted) | CPU time is never accounted (`/proc/stat`, `getrusage`, ...) | P1 | **Fixed in v3.1.2** | ZeroAetherion/Aetherion#9 |
| [PUI-9](#pui-9-the-console-keeps-drawing-over-a-gop-client-during-a-log-drain) | The console keeps drawing over a GOP client during a log drain | P1 | **Fixed in v3.1.2** | ZeroAetherion/Aetherion#10 |
| [PUI-10](#pui-10-process-groups-are-single-processes-kill-pgid-returns-eperm) | Process groups are single processes: `kill(-pgid)` returns `EPERM` | P2 | **Fixed in v3.2.1** | ZeroAetherion/Aetherion#12 |
| [PUI-11](#pui-11-devaetherion-net-carries-only-pcm1-udp-streams) | `/dev/aetherion-net` carries only PCM1 UDP streams: no raw-frame lane, no user-space policy edits | **P0** | **Fixed in v3.2.0** | ZeroAetherion/Aetherion#13 |
| [PUI-12](#pui-12-f13-f24-and-the-assistant-key-never-reach-evdev) | F13-F24 (usages past `0x65`) and consumer-control `KEY_ASSISTANT` never reach evdev | P2 | **Fixed in v3.2.0** (F13-F24; `KEY_ASSISTANT` -> PUI-15) | ZeroAetherion/Aetherion#14 |
| [PUI-13](#pui-13-no-user-space-bus-intents-capability-scopes-or-snapshots) | No user-space access to dominion-bus intents, capability scopes or AetherionFS snapshots | P1 | **Fixed in v3.2.0** | ZeroAetherion/Aetherion#15 |
| [PUI-14](#pui-14-no-chmod-family-file-modes-are-not-modelled) | No `chmod`/`fchmod`/`fchmodat`/`chown` family (ENOSYS): `std::fs::copy` fails; file modes are not modelled | P2 | **Fixed in v3.2.0** | ZeroAetherion/Aetherion#16 |
| [PUI-15](#pui-15-the-assistant-key-consumer-control-page) | Consumer-control `KEY_ASSISTANT` never reaches evdev (PUI-12 part 2) | P3 | **Fixed in v3.2.1** | ZeroAetherion/Aetherion#17 |
| [PUI-16](#pui-16-a-process-cannot-drop-its-own-intent-capabilities) | A process cannot drop its own `INTENT` capabilities (`RESTRICT` takes kinds 1..=11 only) | P3 | **Open (not filed)** | — |
| [PUI-17](#pui-17-no-eventfd-or-timerfd) | No `eventfd` or `timerfd`: Linux event loops (mio/tokio) cannot start | P1 | **Fixed in v3.4.0** | ZeroAetherion/Aetherion#18 |
| [PUI-18](#pui-18-fault-signals-never-reach-user-handlers) | Synchronous fault signals (`SIGSEGV`/`SIGBUS`/...) never reach user handlers | P1 | **Fixed in v3.4.0** | ZeroAetherion/Aetherion#19 |
| [PUI-19](#pui-19-no-hardware-inventory-in-sys-or-proccpuinfo) | `/sys` has no hardware inventory and `/proc/cpuinfo` names no CPU model | P3 | **Fixed in v3.4.0** | ZeroAetherion/Aetherion#20 |
| [PUI-20](#pui-20-exec-refuses-programs-over-64-mib-and-loads-them-eagerly) | `execve` refuses programs over 64 MiB (`ENOMEM`) and populates every file page at load | **P1** | **Fixed in v3.4.1** | ZeroAetherion/Aetherion#21 |
| [PUI-21](#pui-21-epoll-misses-descriptors-added-during-a-wait-and-ignores-epollet) | `epoll_wait` misses descriptors added during a wait, ignores `EPOLLET`, and keeps closed descriptors | **P1** | **Fixed in v3.4.2** | ZeroAetherion/Aetherion#22 |
| [PUI-22](#pui-22-a-usb-mouse-whose-reports-carry-a-report-id-is-decoded-as-a-boot-mouse) | A USB mouse whose reports carry a Report ID is decoded as a boot mouse | **P1** | **Fixed in v4.0.1** | ZeroAetherion/Aetherion#23 |
| [PUI-23](#pui-23-ring-3-cannot-read-the-kernel-log) | Ring 3 cannot read the kernel log | P2 | **Fixed in v4.2.0** (`0e34b2c`); `/dev/kmsg` read by the flight recorder (kind 13) on the guest | ZeroAetherion/Aetherion#24 (closed) |
| [PUI-24](#pui-24-sys-lists-no-usb-devices) | `/sys` lists no USB devices | P3 | **Fixed in v4.2.1** (`de6a4a1`; `sys-bus-usb` ok on the guest) | ZeroAetherion/Aetherion#25 (closed) |
| [PUI-25](#pui-25-the-rtl8125d-never-reaches-the-network) | The RTL8125D never reaches the network: no out-of-band handover, PHY power-up or RTL8125D start-up | **P0** | **Fixed in v4.1-hardening (`73694ec`)**; confirmed on the 9800X3D (2026-12-15) | ZeroAetherion/Aetherion#26 |
| [PUI-26](#pui-26-ring-3-cannot-write-usb-storage) | Ring 3 cannot write USB storage: no log partition, no persistent data volume on the boot stick | **P1** | **26a (read-only mass storage) and 26b (`SOVLOGS` in-place writes) fixed in v4.1-hardening (`73694ec`)**, confirmed on the 9800X3D (2026-12-15); 26c (persistent, optionally encrypted `/data` on `SOVDATA`) **fixed in v4.2.0** (`16435e8`, `b3ef1b3`), not yet used by Sovereign's images | ZeroAetherion/Aetherion#27 (#27a, #27b, #27c; closed) |
| [PUI-32](#pui-32-pwritev2-is-enosys-so-every-musl-pwrite-is-refused-first) | `pwritev2` (328) is `ENOSYS`: musl's `pwrite` tries it first, so every `pwrite` costs a refused call (and the boot log one `not implemented` line) | P3 | **Fixed in v4.2.0** (`abafa65`); `compat-probe` `pwritev2` ok on the guest | ZeroAetherion/Aetherion#36 (closed) |
| [PUI-33](#pui-33-memtotal-counts-the-physical-address-span-not-ram) | `MemTotal` (and `sysinfo`'s `totalram`) counts the physical address span up to the top of RAM, holes included: 34046 MiB on a 32 GiB machine | P3 | **Fixed in v4.2.0** (`1df5101`: usable-RAM total); to confirm on the 9800X3D | ZeroAetherion/Aetherion#37 (closed) |
| [PUI-37](#pui-37-madvise-and-msync-succeed-on-unmapped-ranges-and-mincore-is-enosys) | `madvise`/`msync` succeed on unmapped ranges and `mincore` is `ENOSYS`: the musl `claude` (Bun) refuses to start | **P0** | **Fixed in v4.2.0** (`abafa65`); `compat-probe` `mincore`, `madvise-unmapped`, `msync-unmapped`, `mmap-min-addr` ok on the guest | ZeroAetherion/Aetherion#28 (closed) |
| [PUI-27](#pui-27-af_inet-sockets-for-unmodified-linux-programs) | `AF_INET` sockets for unmodified programs: loopback in the kernel, the rest through a registered Ring-3 provider | **P0** | **Fixed in v4.2.0** (`cebdea1` loopback, `ef87134` the `/dev/aetherion-inet` provider); `tcp-loopback`, `udp-loopback` ok on the guest; Sovereign's provider is `gabriel-net-angel` (workstream G, Sprint 2: `/dev/aetherion-inet`, the DNS stub on `127.0.0.53`, `localhost` relayed to loopback) | ZeroAetherion/Aetherion#29 (closed) |
| [PUI-28](#pui-28-asynchronous-signals-to-user-handlers) | Asynchronous signals to user handlers (`SIGCHLD`, `SIGWINCH` on resize, ...), `rt_sigsuspend` | **P1** | **Fixed in v4.2.0** (`d691dd7`); `signal-handler`, `sigchld`, `sigwinch`, `sa-restart`, `rt-sigsuspend` ok on the guest | ZeroAetherion/Aetherion#31 (closed) |
| [PUI-29](#pui-29-utimensat-close_range-and-the-other-calls-the-linux-ai-clis-make) | `utimensat`, `close_range`, `epoll_pwait2`, `membarrier`, `sendmmsg`/`recvmmsg` | P2-P3 | **Fixed in v4.2.0** (`abafa65`, `1df5101` mtimes); `utimensat`, `close-range`, `epoll-pwait2`, `membarrier`, `sendmmsg` ok on the guest | ZeroAetherion/Aetherion#33 (closed) |
| [PUI-30](#pui-30-musls-dynamic-loader-not-filed-it-works) | musl's dynamic loader | — | **Not needed**: works on the guest (2026-12-15) | — |
| [PUI-31](#pui-31-pr_set_mdwe-and-pr_get_mdwe) | `prctl(PR_SET_MDWE)`/`PR_GET_MDWE` answer `EINVAL` (tolerated) | P3 | **Fixed in v4.2.0** (`abafa65`); `mdwe` ok on the guest | ZeroAetherion/Aetherion#35 (closed) |
| [PUI-34](#pui-34-symbolic-and-hard-links-on-aetherionfs) | Symbolic links on AetherionFS (the vendor's `claude install` needs them); hard links later | **P1** (symbolic), P3 (hard) | **Symbolic links fixed in v4.2.0** (`2555e5f`, `FEATURE_SYMLINK`; `symlink` ok on the guest); **hard links fixed in v4.2.2** (`8d73930`, `FEATURE_HARDLINK`; `hardlink` ok on the guest) | ZeroAetherion/Aetherion#30 (closed) |
| [PUI-35](#pui-35-landlock-backed-by-the-cherubims-directory-scoped-volume-capabilities) | Landlock, backed by the Cherubim's directory-scoped volume capabilities | **P1** | **Fixed in v4.2.0** (`ed3077e`, Landlock ABI 3 over directory scopes; `landlock` ok on the guest), with `PR_SET_NO_NEW_PRIVS` in v4.2.1 (PUI-39; `landlock-scope` ok, `virtue-compat run` confines) | ZeroAetherion/Aetherion#32 (closed) |
| [PUI-36](#pui-36-the-console-terminal-types-nothing-for-arrows-homeend-delete-or-f-keys) | The console terminal types nothing for arrows, Home/End, Delete or F-keys | P2 | **Fixed in v4.2.0** (`e3901f6`); `console-keys` (Up typed on the console) ok on the guest | ZeroAetherion/Aetherion#34 (closed) |
| [PUI-38](#pui-38-f_getlk-never-reports-f_unlck-so-sqlite-wal-databases-never-open) | `F_GETLK` never reports `F_UNLCK` (record locks are accepted and ignored): SQLite WAL databases never open, so Sovereign Browser's `localStorage` stalls every page that uses it (claude.ai) | **P0** | **Fixed in v4.2.0** (`db7c799`; filed for v4.1.1, never cut); `getlk-unlocked`, `lock-conflict` ok on the guest | [#38](https://github.com/ZeroAetherion/Aetherion/issues/38) (closed) |
| [PUI-39](#pui-39-prctlpr_set_no_new_privs-answers-einval-so-no-landlock-user-can-restrict-itself) | `prctl(PR_SET_NO_NEW_PRIVS)` answers `EINVAL`: every Landlock user sets it before `landlock_restrict_self`, so none can confine itself | **P1** | **Fixed in v4.2.1** (`5160b84`; `landlock-scope` ok on the guest, `scope::LANDLOCK` on) | ZeroAetherion/Aetherion#39 (closed) |
| [PUI-40](#pui-40-waitid-is-enosys-so-brush-runs-no-external-command) | `waitid` is `ENOSYS`, so brush (the `bash` Claude Code runs commands with) starts no external command | **P0** | **Fixed in v4.2.2** (`6fba018`; found on v4.2.1); `compat-probe` `waitid` ok on the guest, brush runs external commands | ZeroAetherion/Aetherion#40 |
| [PUI-47](#pui-47-statfs-reports-no-blocks-so-no-program-can-see-free-space-zeroaetherionaetherion41) | `statfs` reports no blocks, so no program can see free space | P2 | **Fixed in v4.3.1** (`5a71a0a`); `stat -f /` reports the volume's blocks on the guest | ZeroAetherion/Aetherion#41 (closed) |
| [PUI-48](#pui-48-mmapmap_shared-of-an-open-but-unlinked-file-fails-with-enoent-so-no-wine-process-starts-zeroaetherionaetherion42) | `mmap(MAP_SHARED)` of an open but unlinked file fails with `ENOENT`, so no Wine process starts | **P0** | **Fixed in v4.3.1** (`e8bcd29`); the USD probe's eight cases pass, every Wine process starts | ZeroAetherion/Aetherion#42 (closed) |
| [PUI-49](#pui-49-lstat-of-procself-procselfexe-and-procselfcwd-reports-no-symbolic-link-zeroaetherionaetherion43) | `lstat` of `/proc/self`, `/proc/PID/exe` and `cwd` reports no symbolic link | P2 | **Fixed in v4.3.1** (`1b702d5`); `realpath /proc/self/exe` resolves on the guest | ZeroAetherion/Aetherion#43 (closed) |
| [PUI-50](#pui-50-a-map_private-file-mapping-never-sees-the-file-change-so-wine-11-registers-no-window-class-zeroaetherionaetherion44) | A `MAP_PRIVATE` file mapping never sees the file change after `mmap`, so Wine 11 registers no window class and no Windows program starts | **P0** | **Fixed in v4.3.2** (`f726178`); `privprobe` 6/6, `wineboot --init` and the four test programs pass on the guest | ZeroAetherion/Aetherion#44 (closed) |
| [PUI-51](#pui-51-the-descriptor-table-is-capped-at-1024-and-setrlimitrlimit_nofile-cannot-raise-it-so-wineserver-loses-clients-zeroaetherionaetherion45) | The descriptor table is capped at 1024 and `setrlimit(RLIMIT_NOFILE)` cannot raise it, so `wineserver` with NT sync loses clients | P1 | **Fixed in v4.3.3** (`d8df290`); `fdprobe` 20/20 on the guest, `wineserver` past 1024 descriptors, no Wine process left behind | ZeroAetherion/Aetherion#45 |

---

## PUI-1: Root volume from a Limine module, writable in RAM

**Priority:** P0. **Status: fixed in v3.1.1** (ZeroAetherion/Aetherion#1).

**Observed (v3.1.0).**
- The kernel ignores Limine modules. `boot/limine.conf` loads only
  `boot():/boot/aetherion-kernel`, and nothing in `seraph-frame/src/boot/`
  requests modules.
- The only root is the first AetherionFS volume on an **NVMe namespace 1**
  (`aetherion-kernel/src/storage.rs`, `storage::init`). `linux::run_init` then
  runs `/sbin/init` from it (`aetherion-kernel/src/linux.rs:648`).
- `seraph-usb` enumerates USB mass storage but has no class driver, so the
  boot stick itself cannot hold the root either.
- On the reference desktop (9800X3D) the only NVMe drive is the Windows
  drive. Aetherion correctly leaves it untouched ("holds no AetherionFS volume ...
  never written"), and so boots without `/sbin/init`.

**Why Sovereign OS needs it.** The Phase 1 exit gate is: read-only Limine
UEFI USB -> Aetherion -> `dominion-init` -> `sovereign-sh` on the 9800X3D.
Guardrail 4 forbids writing any host NVMe drive in Phases 1-5, so the root
volume has to come from the USB stick.

**Proposed change.**
1. `seraph-frame`: add the Limine module request. Expose each module's path
   string and its bytes as an owned, read-only view (or copy it into owned
   frames).
2. `storage::init`: if **no NVMe controller holds a valid AetherionFS volume**
   and a module whose path ends in `.pfs` or `rootfs.img` exists:
   - copy it into a heap- or frame-backed `cherub_fs::MemDisk` (the type
     already exists in `cherub-fs/src/block.rs`);
   - mount that copy as the root volume.
3. **The RAM volume must be writable in memory, and volatile.** Writes,
   commits and snapshots go to the in-RAM copy only, so `/tmp`, `/var`, the
   boot counter and shell redirections work on a bare-metal USB boot.
   Everything is discarded at power-off or reboot:
   - the USB stick and the module bytes are never written back;
   - a `reboot`/`poweroff` "commit" targets the RAM copy only.
4. Log it clearly, e.g. `aetherionfs mounted module /boot/sovereign-rootfs.img
   in RAM (volatile, N MiB)`, and show it on the inventory screen.
5. Keep all existing rules:
   - an NVMe volume, when present, still wins;
   - nothing is ever formatted at boot;
   - non-Aetherion drives are never written;
   - the volume key stays per boot without a TPM.

**Acceptance.**
- With `module_path: boot():/boot/sovereign-rootfs.img` in `limine.conf`,
  QEMU **without any NVMe device** boots to `/sbin/init`.
- A file written under `/tmp` can be read back during that boot.
- After a reboot, that file is gone and the module bytes on the ESP are
  unchanged (same BLAKE3).
- Zero-leak accounting across 3 runs, as Aetherion's other self-tests require.

**Fixed in v3.1.1.** With no AetherionFS volume on NVMe, a Limine module whose
path ends in `.pfs` or `rootfs.img` is copied into owned frames and mounted
as the root, writable and volatile. The kernel logs `aetherionfs mounted module
/boot/rootfs.img in RAM (volatile, N MiB)` and `writes stay in RAM, the module
is never written`. An NVMe volume still wins, and a drive without AetherionFS is
still never written.

**Sovereign side (done).**
- `cargo xtask usb-image` ships `rootfs.img` as `/boot/rootfs.img` on the ESP.
  `boot/limine.conf` has `module_path: boot():/boot/rootfs.img`, and xtask
  refuses to build an image whose config lacks it.
- The QEMU smoke test boots the stick with no NVMe at all (Intel VT-d) and with
  a decoy non-AetherionFS NVMe drive (AMD-Vi). It checks:
  - the RAM-root log lines;
  - that `/tmp` is writable;
  - that the decoy drive is byte-identical after the run.
- The bare-metal exit gate is testable.

---

## PUI-2: Ctrl+letter never reaches the terminal as a control character

**Priority:** P1. **Status: fixed in v3.1.1** (ZeroAetherion/Aetherion#2).

**Observed (v3.1.0).**
- `seraph_usb::hid::ascii` (`seraph-usb/src/hid.rs:62`) looks only at
  Shift. `Keyboard::report` passes `ascii(k, shift)` for every press and
  ignores the Ctrl bits (`0x11`) of the modifier byte.
- So Ctrl+C reaches the console terminal as the text `c`, never `0x03`.
- As a result, the line discipline's `ISIG` (`VINTR`), `VEOF` (`^D`) and
  `VKILL` (`^U`) can never fire from a USB keyboard. The QEMU smoke test
  showed `c` echoed where `^C` was expected.

**Proposed change.** In `Keyboard::report`, when a Ctrl modifier is held and
the usage is a letter (`0x04..=0x1d`), emit `letter & 0x1f` (Ctrl+A..Z ->
`0x01..0x1a`). Optionally also map Ctrl+`[` -> ESC, Ctrl+`\` -> `0x1c`, and
emit ESC (`0x1b`) for usage `0x29`. Add a host test next to the existing HID
decoding tests.

**Acceptance.** The xhci/desktop self-tests inject Ctrl+C over QMP:
- the foreground process ends with `SIGINT`;
- `^C` is echoed;
- Ctrl+D at an empty canonical line gives end-of-file.

**Fixed in v3.1.1.**
- `hid::typed` maps Ctrl+letter to its control character (`0x01..0x1a`), and
  Ctrl+`[`/`\`/`]` and Esc to `0x1b`/`0x1c`/`0x1d`/`0x1b`.
- The line discipline echoes control characters as `^X` (`ECHOCTL`).

**Sovereign side (done).**
- The evdev workaround is removed: `crates/sovereign-sh/src/interrupt.rs`,
  `sovereign_sdk::evdev::InterruptKeys` and `sovereign_sdk::process::interrupt`.
  `^C`, `^D` and `^U` are the kernel line discipline's.
- The shell still hands the terminal to each foreground child (`TIOCSPGRP`).
- The smoke test presses Ctrl+U, Ctrl+C and Ctrl+D on the USB keyboard:
  - Ctrl+U: the erased line does not run;
  - Ctrl+C: `^C` is echoed and the child ends with status 130;
  - Ctrl+D: the shell exits 0 and init restarts it.

---

## PUI-3: USB devices behind hubs are not enumerated

**Priority:** P1. **Status: fixed in v3.3.0** (`f40dfd1`, ZeroAetherion/Aetherion#3 closed): devices behind USB2 hubs are enumerated (route strings, up to five tiers, transaction translators with Multi-TT, hot plug); USB3 hubs are listed only, their USB2 half is enumerated.

**Observed (v3.1.0, unchanged in v3.1.1 and v3.1.2).** `usb::init` enumerates root ports only. Devices
behind hubs are not enumerated (hubs are only listed). See CLAUDE.md §3 and
`seraph-usb`.

**Why.** Desktop front-panel ports, monitor hubs and many keyboards (those
with a built-in hub) sit behind a hub. On such a port, the Phase 1 console
has no keyboard.

**Proposed change.** Add hub class support: power the hub's ports, handle
port status changes, and address the devices behind it with route strings.
HID boot keyboards and mice behind one level of hub are enough for Phase 1-2.

**Interim (retired with the v3.3.0 pin).**
- Documentation and `cargo xtask usb-image` told users to plug the keyboard into a rear-panel root port; they no longer do.
- `dominion-init` still prints a hint when the console keeps reading end-of-file, without the root-port advice.

---

## PUI-4: Version strings still say v3.0

**Priority:** P3. **Status: fixed in v3.1.1** (ZeroAetherion/Aetherion#4).

**Observed.** The v3.1.0 tag still reports v3.0 in several places:
- boot banner `Aetherion v3.0 Framekernel: Ring 0 Online` and `BOOT_COMPLETE`
  (`aetherion-kernel/src/main.rs:75-79`);
- the matching xtask constants;
- `workspace.package.version = "3.0.0"`;
- README "Status: v3.0".

**Proposed change.** Bump them together (the kernel and xtask constants are
matched verbatim), or make the banner phase/version-neutral.

**Fixed in v3.1.1.**
- The banner is version-free: `Aetherion Framekernel: Ring 0 Online` and
  `Aetherion Framekernel: Boot complete`.
- The release is printed on its own line, `aetherion   v3.1.1 (<commit>)`. The
  commit comes from `AETHERION_COMMIT` at build time.

**Sovereign side (done).**
- `xtask/src/kernel.rs` sets `AETHERION_COMMIT` to the pinned commit.
- `xtask/src/qemu.rs` matches the version-free `BANNER`.
- It also requires `aetherion   v3.1.1 (e94f209a3581)`, built from the guardrail
  pin, so a pin bump updates the expectation.

---

## PUI-5: `TIOCGWINSZ` always reports 80x25

**Priority:** P3. **Status: fixed in v3.1.1** (ZeroAetherion/Aetherion#5).

**Observed.** The console terminal's `TIOCGWINSZ`
(`virtue-linux/src/input.rs`) always returns 25 rows x 80 columns,
whatever the framebuffer console grid really is (2560x1440 gives a much
larger grid).

**Proposed change.** Report the framebuffer console's actual rows and
columns (they are already computed for the inventory screen). Fall back to
80x25 for serial-only boots.

**Fixed in v3.1.1.** `TIOCGWINSZ` reports the framebuffer console's grid, as
the `console CxR cells` boot line shows it (80x25 on a serial-only boot).

**Sovereign side (done).**
- `sovereign-sh`'s `ls` lays out columns with `sovereign_sdk::console::size()`.
- The new `stty size` builtin prints `ROWS COLUMNS`.
- The smoke test checks that `stty size` matches the boot line's grid. A
  2560x1440 desktop should show `90 320`.

---

## PUI-6: No pseudo-terminals

**Priority:** P0 for the Terminal window. **Status: fixed in v3.1.2**
(ZeroAetherion/Aetherion#7).

**Observed (v3.1.1).**
- The device table (`virtue-linux/src/vfs.rs:87`) has `/dev/tty` and
  `/dev/console`, but no `/dev/ptmx` and no `/dev/pts`.
- The only terminal is the console (`input.rs:163`, `Input::tty`).
- `TIOCSCTTY` is a no-op.

**Why.** `sovereign-terminal` must run `sovereign-sh` with line editing, `^C`,
`^D` and its own window size. Over pipes, the shell would get no echo and no
editing, and `^C` would have to be faked with `kill(2)`.

**Proposed change.**
- Unix98 ptys: `/dev/ptmx` (5:2) with `TIOCGPTN` and `TIOCSPTLCK`, and
  `/dev/pts/N` (136:N).
- Each slave gets its own instance of the console's line discipline:
  termios, `ISIG` to its own foreground group, `ECHOCTL`, `TIOCGWINSZ` and
  `TIOCSWINSZ`.
- `poll`/`epoll` and `O_NONBLOCK` on both ends.
- Hang-up semantics as on Linux.
- `setsid` + `TIOCSCTTY` gives a controlling terminal.

**Acceptance.** Host tests for line editing, `^C`/`^D`, window size per pair,
hang-up, epoll and no leftover pairs. A QEMU test runs `/bin/sh` on a pty.

**Fixed in v3.1.2.**
- `/dev/ptmx` (5:2) creates a locked pair (at most 64, then `ENOSPC`) and
  returns the master: `TIOCGPTN`, `TIOCSPTLCK`, `TIOCGPTLCK`. `/dev/pts/N`
  (136:N) is listed while the pair exists; opening a locked or hung-up
  pair's slave fails with `EIO`.
- Each slave has its own instance of the console's line discipline:
  termios, canonical editing and echo, `ECHOCTL`, `^C` (`ISIG`) to the
  pair's own foreground group, `^D`, `TIOCGWINSZ`/`TIOCSWINSZ` (a new pair
  is 0x0 until set). Slave output reaches the master with `\n` as `\r\n`
  (`OPOST|ONLCR`, the default).
- 4 KiB each way; a writer to a full side blocks, or gets `EAGAIN` with
  `O_NONBLOCK`; `poll`/`epoll` on both ends.
- Hang-up: after the master's last close, slave reads see end of file and
  slave writes fail with `EIO`; **no `SIGHUP` is sent**. After every slave
  description has closed, master reads drain, then fail with `EIO` (poll
  reports `HUP`).
- Sessions and controlling terminals: `setsid` detaches (`EPERM` only for
  a session leader, since every process leads its own process group);
  opening a slave without `O_NOCTTY`, or `TIOCSCTTY`, makes it the session
  leader's controlling terminal and foreground group; `/dev/tty` follows
  it (`ENXIO` with none); `/proc/<pid>/stat` reports session, `tty_nr` and
  `tpgid`.

**Sovereign side (done, Phase 2 milestone 4).**
- `sovereign-sdk::pty::spawn` opens `/dev/ptmx`, unlocks it, opens
  `/dev/pts/N` and sets the size, all in the parent. The child runs
  `setsid` + `TIOCSCTTY` in a `pre_exec` hook. That hook is the one new
  `unsafe` block, in `sys/pty.rs`; it makes two raw syscalls and does not
  allocate.
- Aetherion refuses `kill(-pgid)` (`EPERM`; every process is its own group).
  So `Child::terminate` first signals the leader's group, then signals
  each process whose `/proc/<pid>/stat` session is the child's. `ESRCH`
  counts as already gone. After a grace period it sends `SIGKILL` and
  reaps the leader.
- `sovereign-terminal` ends the session itself when its window closes or
  the compositor goes. It closes its window when the shell exits.
- The smoke test checks both paths. It closes a terminal running
  `sh -c 'sleep 600'` and expects at least 2 signals, then checks that
  `ps` shows no `sh` left after the desktop.

---

## PUI-7: `EVIOCGRAB` does not stop console text

**Priority:** P1. **Status: fixed in v3.1.2** (ZeroAetherion/Aetherion#8).

**Observed (v3.1.1).** A grab gives the grabber the keyboard's evdev events
exclusively (`input.rs:304`). However, `linux::input`
(`aetherion-kernel/src/linux.rs:619`) still hands every report's text to the
console terminal (`tty_input`), including `ISIG`.

So text typed into a graphical window piles up in the console's line buffer.
`^C` typed in the GUI also signals the console's foreground process group. If
the compositor had been started from the console shell, that group would be
the compositor itself.

**Proposed change.** While event0 is grabbed, drop the console's text and
`ISIG` processing. Resume when the grab is released or its description is
closed. Optionally, discard a partial line when the grab starts.

**Fixed in v3.1.2.** While a description grabs the keyboard (event0),
typed text never reaches the console terminal: no line, no echo, no `^C`
or `^D`, and the kernel's own key echo is off. Starting the grab discards a
half-typed console line. Text reaches the terminal again once the grab is
released or its description closes (its process dying included).

**Sovereign side (done).**
- The workarounds are gone: `dominion-init` no longer discards console
  input before a console session that follows the desktop, and `drmtest`
  (which grabs the keyboard) no longer discards it when it ends.
  `sovereign-sh`'s `keytest` still does, because it reads evdev without a
  grab.
- `dominion-init` still runs one session at a time and starts the
  compositor itself, so the keyboard has one owner.
- The smoke test checks it: none of the text typed into Notes may appear on
  the console, neither as the kernel's echo nor as a line the console shell
  runs after Ctrl+Alt+Backspace. On v3.1.1 the echo appeared in the serial
  log.

---

## PUI-8: CPU time is never accounted

**Priority:** P1 for the System Monitor (Phase 2 milestone 4). **Status:
fixed in v3.1.2** (ZeroAetherion/Aetherion#9).

**Observed (v3.1.1).** These all report zeros or constants:
- `/proc/stat` is `cpu  0 0 0 ...`, with no `cpuN` lines and `btime 0`
  (`procfs.rs:106`);
- `utime` and `stime` in `/proc/<pid>/stat` (`procfs.rs:135`);
- `/proc/loadavg`, which is always `0.00` (`procfs.rs:105`);
- `getrusage` and `times` (`syscalls.rs:685-693`);
- the CPU-time clocks, which return the monotonic clock.

**Proposed change.**
- The scheduler accounts user, system, idle and irq ticks per CPU, and user
  and system ticks per thread and per process, with children's time added at
  reap.
- `/proc/stat` and `/proc/<pid>/stat`, `getrusage`, `times` and the CPU-time
  clocks report those counters.
- Optionally, a real `loadavg`.

**Fixed in v3.1.2.** The scheduler keeps exact TSC accounting: every
switch charges the CPU's previous occupant, Ring-3 time is measured around
each user run, idle time is measured around `hlt`, and a CPU's system time
is the rest.
- `/proc/stat`: the `cpu` line is the sum of the `cpuN` lines (one per
  active CPU), in `USER_HZ` (100) ticks; **`nice`, `iowait`, `irq`,
  `softirq`, `steal` and the guest fields are always 0**. Also `ctxt`,
  `btime`, `processes`, `procs_running`.
- `/proc/<pid>/stat` fields 14-17 (`utime`, `stime`, `cutime`, `cstime`);
  a reaped child's time moves to its parent at `wait4`.
- `getrusage` (`RUSAGE_SELF`, `RUSAGE_CHILDREN`, `RUSAGE_THREAD`), `times`,
  `CLOCK_PROCESS_CPUTIME_ID`, `CLOCK_THREAD_CPUTIME_ID`.
- `/proc/loadavg`: the Linux fixed-point 1/5/15-minute averages, sampled
  every 5 s.

**Sovereign side (done, Phase 2 milestone 4).**
- `sovereign-sdk::sysinfo` parses `/proc/stat` (`CpuTimes`, every field),
  `/proc/loadavg` and the session and CPU-tick fields of
  `/proc/<pid>/stat`.
- Usage is the share of busy ticks between two samples: Δ(total − idle −
  iowait) / Δtotal.
- `irq`, `softirq` and `steal` count as busy time on a kernel that reports
  them. Aetherion reports 0, so they add nothing. They are never shown.
- No tick between two samples, or only one sample, means no reading: `--`,
  never 0 % and never a division by zero.
- The compositor's bar tray samples once a second and shows `CPU 12%  RAM
  0.4/1.0G`. `sovereign-monitor` shows overall and per-CPU usage, memory,
  load, uptime, and per-process CPU% (ticks over one CPU's ticks) and
  resident memory.

---

## PUI-9: The console keeps drawing over a GOP client during a log drain

**Priority:** P1 for the desktop (the compositor's screen gets the boot log
drawn over it). **Status: fixed in v3.1.2** (ZeroAetherion/Aetherion#10).

**Observed (v3.1.1).** On the GOP fallback, a client's `SETCRTC` sets
`gpu::GOP_ACTIVE`, and the console is meant to stop drawing on the
framebuffer. But the decision is taken once per write:
`console::Outputs::current()` (`aetherion-kernel/src/console.rs:28`) reads
`GOP_ACTIVE` and captures the framebuffer *before* `LogPipe::write` pumps.
`LogPipe::pump` (`seraph-console/src/lib.rs:161`) keeps the drain token and
loops while other writers append bytes, all through that same sink. A drain
that began before the client took the screen therefore draws every later
line onto the framebuffer, the client's own log lines included, and each
console scroll repaints the whole text area over the client's frame.

Seen in the Sovereign QEMU smoke test: `dominion-init` starts the
compositor a few milliseconds after `/sbin/init started as pid 1`, while the
boot log is still draining. The first screenshot showed the whole boot log
and the compositor's `ready` line over the desktop. `drmtest` in
milestone 1 never hit it, because it ran long after boot with no backlog.

**Proposed change.** Decide per byte, not per drain: `Outputs::put` checks
`GOP_ACTIVE` (and `PANIC_MODE`) before `FBCON.put_byte`, or the drain
re-evaluates its sink between chunks. Text drained while a client owns the
screen still goes to serial and stays in the console's own buffer.

**How to accept.** A client that sets a scanout while another CPU is
draining a large backlog gets no console pixels on screen afterwards. A host
test of the sink with the flag flipped mid-drain covers it.

**Fixed in v3.1.2.**
- The console decides per byte whether the framebuffer is shown.
- A client's `SETCRTC` waits for a console draw in progress, so a scroll
  can't paint over its first frame.
- While hidden, the console keeps its text grid up to date and repaints
  it in full when the client releases the screen.
- Aetherion's desktop self-test holds a scanout while two CPUs drain a
  backlog, and checks that the client's picture stays pixel for pixel.

**Sovereign side (done).** The compositor's start-up repaints
(`CONSOLE_GUARD_MS`, six full-screen repaints in the first 5 s) are gone:
the compositor draws its first frame once and repaints only damage. The
smoke test's pixel-for-pixel screenshots, starting with the first desktop
frame, find any console pixel over the desktop.

---

## PUI-10: Process groups are single processes: `kill(-pgid)` returns `EPERM`

**Priority:** P2 (Sovereign works around it). **Status: fixed in v3.2.1** (ZeroAetherion/Aetherion#12).

**Observed (v3.1.2, `d0576be`).** The Linux personality has sessions but
no process groups beyond the process itself:
- `kill(pid, sig)` with `pid <= 0` fails with `EPERM`
  (`crates/virtue-linux/src/syscalls.rs:634`): `kill(-pgid)` (a
  group), `kill(0)` (the caller's group) and `kill(-1)` (everything
  permitted) all fail, so does `killpg`.
- `getpgrp()` is the caller's pid, and so is `getpgid(pid)` for *any*
  `pid` (`syscalls.rs:577`): `getpgid(child)` answers for the caller, where
  Linux answers with the child's group (or `ESRCH`).
- `setpgid` succeeds and does nothing (`syscalls.rs:580`); a child never
  inherits its parent's group, and `setsid` does not make one.
- `/proc/<pid>/stat` field 5 (`pgrp`) is the pid (`procfs.rs:178`), while
  field 6 (`session`) is right.
- The line discipline's `^C` ends only the foreground *process*
  (`tty.rs:296`); children it started keep running.

Seen in Sovereign Phase 2 milestone 4: `sovereign-terminal` starts
`sovereign-sh` as a session leader on a pty (`setsid` + `TIOCSCTTY`). Closing
the window must end everything the shell started, and Aetherion sends no
`SIGHUP` when the master closes (PUI-6). On Linux that is one
`kill(-sid, SIGTERM)`, because the leader's group is the session's first
group and its children inherit it. On Aetherion it fails with `EPERM`.

**Proposed change.** Real process groups:
- each process has a `pgid`, inherited at `fork`/`clone`, set by
  `setpgid` (same-session rules) and by `setsid` (= the new sid);
- `getpgrp`, `getpgid(pid)` and `/proc/<pid>/stat` field 5 report it;
- `kill(0, sig)`, `kill(-pgid, sig)` and `killpg` signal every live member
  of the group (`ESRCH` when it has none, `EPERM` only for a permission
  failure); `kill(-1, sig)` everything but init and the caller;
- the tty foreground group (`TIOCSPGRP`, `tpgid`) and `^C`/`^\` signal
  the whole group.

**How to accept.** A host test: a session leader forks two children and a
grandchild; `getpgid(child) == leader`; `kill(-leader, SIGTERM)` ends all
four, then fails with `ESRCH`; `kill(0, 0)` from a member succeeds;
`setpgid(child, child)` moves only that child; `^C` on a pty whose
foreground group is a parent and its child ends both.

**Sovereign side (worked around, Phase 2 milestone 4).**
`sovereign_sdk::pty::Child::terminate` signals the session's group first
(`kill_process_group`; `Ok` counts, `ESRCH` means already gone, any other
error such as Aetherion's `EPERM` falls through), then sweeps `/proc` for every
live process whose `session` (field 6) is the child's and signals each one:
`SIGTERM`, a grace period, then `SIGKILL`. The smoke test checks that
closing a terminal ends a `sh -c 'sleep 600'` and its `sleep`, and that
`ps` shows nothing of the desktop afterwards. Once groups are real the
sweep stays as a fallback; nothing has to change.

**Fixed in v3.2.1.** Real process groups: a child inherits its parent's
group; `setpgid` follows Linux's rules, including `EACCES` once the child
has exec'd; `TIOCSPGRP` takes only a live group of the caller's session;
`kill(0)`, `kill(-pgid)`/`killpg` and `kill(-1)` signal every live member
(`ESRCH` when none); `wait4` by group; `^C`/`^\` (`SIGQUIT`) go to the
whole foreground group; `SIG_IGN` is honoured.

**Sovereign side (done with the v3.2.1 pin bump).**
- **The shell starts each external command in its own group.** Under real
  groups a child joins the shell's group, so the shell's
  `TIOCSPGRP(child)` would be refused, and `^C` would hit the shell
  together with the child. `sovereign-sh` therefore starts each external
  command in its own group (`CommandExt::process_group(0)`, joined before
  the child's `exec`) and then hands it the terminal.
- **`terminate` keeps its sweep.** `pty::Child::terminate` now reaches the
  leader's group directly and keeps the `/proc` sweep, which also covers
  jobs in their own groups.

---

## PUI-11: `/dev/aetherion-net` carries only PCM1 UDP streams

**Priority:** **P0** for Phase 3 milestone 3 (live networking); no
workaround. **Status: fixed in v3.2.0** (`03c970c`, ZeroAetherion/Aetherion#13).

**Observed (v3.1.2, `d0576be`).** User programs have no general network path:
- the personality has no `AF_INET`/`AF_INET6`/`AF_PACKET` sockets; the only
  path is `/dev/aetherion-net` (`crates/virtue-linux/src/netdev.rs`);
- `OPEN` (`aetherion_net_open`, `netdev.rs:96`) names a fixed remote
  `ip:port`; every `OP_SEND` payload gets a PCM1 header and kernel-built
  UDP/IPv4/Ethernet headers (`power-net-mesh/src/mesh.rs:622-640`);
- each NIC's address is hard-coded to `10.77.0.(i + 1)`
  (`aetherion-kernel/src/net.rs:177`); there is no ARP (a peer that is not a
  local NIC gets the broadcast MAC, `mesh.rs:498`);
- receive (`mesh.rs` `collect_rx`) delivers only valid PCM1 UDP frames for
  the stream's exact ports and remote: ARP, DHCP, DNS and all TCP are
  dropped; one receiving stream per NIC;
- policy edits need WRITE on `Object::NetPolicy`, held only by `init`
  (`net.rs:209`) and never delegated to the personality.

So no frame a user-space stack (smoltcp) builds can leave the machine and
no reply can come back: DHCP, DNS, TCP and TLS cannot be built.

**Proposed change.** (1) A raw-frame lane mode on `/dev/aetherion-net` (a
`mode` byte in today's reserved, must-be-zero tail of `aetherion_net_open`;
one raw lane per NIC): `OP_SEND` takes a whole Ethernet II frame, which
the kernel copies, checks (source MAC = the NIC's, parses ARP/IPv4 +
TCP/UDP/ICMP), judges with the blackhole policy and the `power-ext`
filter hook before DMA (blocked: `-EPERM`, audited `NetBlocked`); every
accepted frame no PCM1 stream claims completes to the raw lane zero-copy as
today's receive entries; a lane ioctl for MAC, link state, speed and MTU;
user space owns addressing (DHCP) on a NIC with a raw lane. (2) Policy
ioctls (add in front, remove, list) gated by a delegated
`Object::NetPolicy` capability, separate from `Object::Net`; built-in rules
stay unremovable.

**How to accept.** Host tests: ARP request/reply on a raw lane; UDP and
TCP round trips between two NICs; a raw TCP SYN to port 4317 blackholed by
a built-in rule (`-EPERM`, never DMA'd); a spoofed source MAC gives
`-EINVAL`; a PCM1 stream and a raw lane on one NIC each see only their own
frames; a second raw lane gives `EBUSY`. A selftest gets a DHCP lease from
QEMU user networking on a `virtio-net-pci,iommu_platform=on` NIC, resolves
a name and opens a TCP connection (3 runs, zero leaks). Policy ioctls: an
added rule blocks the next match, removing a built-in rule is refused,
`EACCES` without `NetPolicy`.

**Fixed in v3.2.0.** `OPEN` with `mode = 1` gives a raw lane (one per
NIC): `OP_SEND` takes a whole Ethernet II frame (14..=1514 bytes, source
MAC = the NIC's, ARP or unfragmented IPv4 TCP/UDP/ICMP, else `-EPERM`),
judged by the blackhole before DMA; frames no PCM1 stream claims complete to
the lane. `NIC_INFO` (MAC, link, MTU, speed, driver), `SET_IPV4` (the
address and gateway MAC user space leased), and Ring-3 block rules
(`POLICY_ADD`/`DEL`/`LIST`, up to 32) under a delegated `NetPolicy`
capability; the five built-in rules stay. The kernel answers no ARP and
computes no checksums. ABI: `docs/abi/aetherion-net.md`.

**Sovereign side.** Phase 3 milestone 2 built `gabriel-net-angel` on a
`FrameLink` trait, host-tested against an in-memory link, with its own DNS
sinkhole and IP/port deny list on top of the Ring-0 built-ins. Milestone 3
runs it on a raw lane: `sovereign-sdk::net` (written from the ABI document,
not linked to GPL `dominion-ring`) maps the lane's rings and buffers;
smoltcp is built IPv4-only, so the net angel sends no IPv6 frame the kernel
would refuse; it mirrors its deny nets into the kernel as TCP block rules and
reports `SET_IPV4` after its DHCP lease. `dominion-init` runs it as one of
Gabriel's Angels. The smoke test leases from QEMU user networking on
`virtio-net-pci,iommu_platform=on`, resolves a name, runs a TCP echo and
1 MiB of TLS 1.3 HTTPS, and checks that the kernel refused none of the net
angel's frames.

---

## PUI-12: F13-F24 and the assistant key never reach evdev

**Priority:** P2 (Ctrl+Space works). **Status: fixed in v3.2.0** for
F13-F24 (`fe5e3dd`, ZeroAetherion/Aetherion#14); `KEY_ASSISTANT` moved to
PUI-15 (ZeroAetherion/Aetherion#17).

**Observed (v3.1.2, `d0576be`).**
- `seraph_usb::hid::linux_key` (`crates/seraph-usb/src/hid.rs:38`) maps
  keyboard-page usages `0x04..=0x65` and the modifiers only; everything
  else maps to 0 and never reaches `/dev/input/event0`, including `0x66`
  (Power), `0x67` (Keypad =) and `0x68..=0x73` (F13..F24).
- The "Copilot"/AI key sends Left Meta + Left Shift + F23 (usage `0x72`):
  Meta and Shift arrive, F23 is dropped.
- Dedicated assistant keys report on the consumer-control page (`0x0C`,
  usage `0x1CB` = `KEY_ASSISTANT`, 583) through a report-protocol
  interface; Aetherion configures boot-protocol keyboards and mice only.

**Proposed change.** (1) Extend `linux_key` to Linux's `hid_keyboard`
table past `0x65` (at least `KEY_POWER`, `KEY_KPEQUAL`, `KEY_F13..KEY_F24`
= 183..=194) and list them in `EVIOCGBIT(EV_KEY)`. (2) Later: configure a
keyboard's consumer-control interface and report at least `0x1CB` as
`KEY_ASSISTANT`.

**How to accept.** Host tests: usage `0x72` -> 193; a report with LMeta +
LShift + `0x72` gives presses of 125, 42, 193 in order; `EVIOCGBIT` lists
183..=194. Part 2: a simulated consumer-control interface reports 583.

**Sovereign side.** Phase 3 milestone 1 binds Ctrl+Space, Super+Shift+F23
and `KEY_ASSISTANT` to the Quick Box (`sovereign-compositor`
`quickbox::Hotkey`); on v3.1.2 only Ctrl+Space could fire. On v3.2.0
Super+Shift+F23 reaches evdev too, with no Sovereign change (milestone 4
adds it to the smoke test); `KEY_ASSISTANT` waits for PUI-15.

---

## PUI-13: No user-space bus intents, capability scopes or snapshots

**Priority:** P1 (Sovereign stands in with user-space checks, not
kernel-enforced). **Status: fixed in v3.2.0** (`5d7a77a`,
ZeroAetherion/Aetherion#15): `/dev/aetherion-bus` (`docs/abi/aetherion-bus.md`; user
intents live under `app.*`), `prctl(PR_AETHERION_CAPS)`, and the `'P'`
directory-snapshot ioctls (dropping one needs `WRITE | EXECUTE`; rollback
answers `EBUSY` while a `MAP_SHARED` file cache exists under the
directory). There is no `net.status` intent: network status is
`/dev/aetherion-net` `STATUS`/`NIC_INFO`.

**Observed (v3.1.2, `d0576be`).**
- dominion-bus intents (`sys.status`, `agent.query`,
  `file.snapshot.create`/`rollback`, `net.status`, ...) are reachable only
  by kernel agents: `virtue-linux` never references `dominion_bus`, and
  the personality's device table (`vfs.rs:94-104`) has no bus device.
- Each Linux process holds attenuated capabilities chosen at spawn
  (`linux.rs` ~853) but cannot list or attenuate them, or start a child
  with fewer rights than its own.
- AetherionFS has O(1) snapshots and `restore_subtree`, but a user program
  cannot create, roll back, list or drop one (NVMe volume or RAM root).

**Proposed change.** (1) `/dev/aetherion-bus` (gated by delegated
`Object::Namespace`/`Object::Intent` capabilities): send an intent and read
the reply; register an intent in a namespace held WRITE and answer
invocations; all audited. (2) Process capability scopes: list, attenuate
irreversibly, spawn a child with a chosen subset; revocation cascades.
(3) Directory-scoped snapshots from user space: create, roll back
(`restore_subtree` + `tree_digest` check), list, drop; on the RAM root too.

**How to accept.** Host tests: a user program sends `sys.status`; a second
registers `ai.inspect` and answers the first; no EXECUTE gives `EACCES`,
audited. A process drops WRITE irreversibly and a READ-only child cannot
write; revoking the parent's capability reaches the child. A selftest
snapshots `/tmp/scope`, changes files inside and outside, rolls back: the
scope is restored (digest equal), the outside untouched; 3 runs, zero leaks.

**Sovereign side.** Until this ships, `sovereign-ai`'s tiers are enforced in
user space: a broker process, compositor-drawn Tier-2 approvals, a
hash-chained audit log, Tier 3 as copy-backup/restore of the touched files.
Milestone 4 moves Tier 1/2 helpers under attenuated kernel capabilities,
tools onto `app.ai.*` bus intents and Tier 3 onto real snapshots.

## PUI-14: No `chmod` family; file modes are not modelled

**Priority:** P2 (worked around). **Status: fixed in v3.2.0** (`dbcc1b1`,
ZeroAetherion/Aetherion#16): modes are stored per inode and the `chmod`/`chown`
family is implemented, so `std::fs::copy` works.

**Observed (v3.1.2, `d0576be`).** `chmod` (90), `fchmod` (91), `fchmodat`
(268), `chown` (92), `fchown` (93), `lchown` (94) and `fchownat` (260) are
not in `virtue-linux`'s syscall table (`system call 91 not implemented
(ENOSYS)`). Modes are synthesized from the file kind (`vfs.rs` ~226: files
are always `0o100755`); `open`'s mode and the stored `umask` are ignored.
Rust's `std::fs::copy` sets the copy's mode with `fchmod` after copying the
data, so it fails; so does anything that keeps permissions.

**Proposed change.** Minimal: accept the family as validated no-ops (path
or fd must exist; `0`). Full: store mode bits per inode, apply `umask` and
`open`'s mode, report them in `stat`, implement `chmod`/`fchmod`/`fchmodat`
(ownership stays uid/gid 0, `chown` to 0 accepted).

**How to accept.** `fs::copy` on the RAM root succeeds with equal bytes;
the family returns 0 on an existing file and `ENOENT` on a missing one;
with the full change `stat` reports the mode set, and a file created
`0o600` under umask `0o022` reports `0o600`.

**Sovereign side.** `sovereign-ai`'s Tier-3 snapshots copy contents with
read/write and do not keep modes; nothing in Sovereign calls `fs::copy`.
Milestone 4 replaces those copies with the kernel's directory snapshots
(PUI-13).

---

## PUI-15: The assistant key (consumer-control page)

**Priority:** P3 (Ctrl+Space and Super+Shift+F23 work). **Status: fixed in
v3.2.1** (ZeroAetherion/Aetherion#17), split from PUI-12.

**Observed (v3.2.0, `fa8eaaa`).** Dedicated assistant keys report usage
`0x1CB` on the consumer-control page (`0x0C`) through a report-protocol
interface; Aetherion configures boot-protocol keyboards and mice only, so
`KEY_ASSISTANT` (583) never reaches `/dev/input/event0`.

**Proposed change.** Configure a keyboard's consumer-control interface and
report at least `0x1CB` as `KEY_ASSISTANT`.

**How to accept.** A simulated consumer-control interface reports 583.

**Sovereign side.** The compositor already binds `KEY_ASSISTANT` to the
Quick Box; it fires as soon as this ships.

**Fixed in v3.2.1.** The kernel now configures report-protocol interfaces
whose report descriptor has Consumer-page keys, with a bounded parser. It
reads seven keys as keyboard keys on event0: Mute, Volume Down/Up,
Next/Previous Track, Play/Pause and `0x1CB` -> `KEY_ASSISTANT` (583).

**Sovereign side.** Nothing to change: the compositor's existing binding
applies. QEMU's `usb-kbd` exposes no Consumer interface, so the smoke test
cannot press it. The combined bare-metal run checks it on a keyboard with
an assistant/Copilot key.

## PUI-16: A process cannot drop its own intent capabilities

**Priority:** P3 (the intents involved are read-only kernel queries).
**Status: open, not filed yet.**

**Observed (v3.2.0, `fa8eaaa`).** `docs/abi/aetherion-bus.md` section 4:
`RESTRICT(kind, keep)` accepts kinds 1..=10 only (`EINVAL` otherwise), and
`virtue-linux/src/caps.rs` `Proc::cap_of` maps no slot for kind 16
(`INTENT`). `SET_CHILD_SCOPE(16, mask)` covers only the process's
*children*. So a process that wants least privilege keeps the `INTENT`
capabilities it started with: EXECUTE on the kernel intents `sys.status`
(milliseconds since boot) and `agent.query` (whether an agent is alive).
It also gains a new one whenever it calls a `PUBLIC` `app.*` intent, and
cannot give that up either. `sovereign-ai` drops every other capability at
start and reports `kept volume rwx, intent --x, intent --x`.

**Why Sovereign OS needs it.** The assistant (`sovereign-ai`) should hold exactly what
its tools use. Neither kernel intent leaks anything sensitive today, but a
narrowed process should be able to refuse future `PUBLIC` intents too, and
an audit of its capabilities should show only what it chose to keep.

**Proposed change.** Either accept kind 16 in `RESTRICT` (drop or narrow
every `INTENT` capability the process holds, and refuse gaining new ones
afterwards unless granted), or add an op that drops one capability by the
`handle` that `LIST` reports.

**How to accept.** A process restricts kind 16 to 0: `LIST` shows no
`INTENT` entry, `CALL sys.status` answers `EACCES` (audited
`IntentDenied`), and a first `CALL` of a `PUBLIC` intent no longer mints a
capability.

**Sovereign side.** None needed now: `sovereign-ai` never opens
`/dev/aetherion-bus`, and its tools are enforced in the assistant. Once this
ships, `drop_capabilities` restricts kind 16 too.

## PUI-17: No `eventfd` or `timerfd`

**Priority:** P1 (blocks Sovereign Browser). **Status: fixed in v3.4.0**
(`f6114c8`, ZeroAetherion/Aetherion#18 closed): `eventfd` and `timerfd` are open
file descriptions with epoll/poll readiness.

**Observed (v3.2.0, unchanged in v3.2.1 `460a761`).**
- `eventfd`/`eventfd2` (284/290) and `timerfd_create`/`settime`/`gettime`
  (283/286/287) are missing from `virtue-linux/src/syscalls.rs`
  (`mod nr`). They fall through to the default arm (`syscalls.rs:874-880`)
  and fail with `ENOSYS`.
- Nothing in `virtue-linux` produces such a file.

**Why Sovereign OS needs it.**
- mio's Linux `Waker` is an `eventfd` by default. Without it a default
  tokio runtime cannot start, and Servo's resource and network threads run
  on tokio. A pipe waker exists only behind mio's opt-in, explicitly
  unsupported `--cfg mio_unsupported_force_waker_pipe`. That flag is the
  interim workaround for the browser build, not a fix.
- `timerfd` is how other epoll loops arm timers.

**Proposed change.**
- `eventfd2`/`eventfd`: a 64-bit counter with `EFD_CLOEXEC`,
  `EFD_NONBLOCK` and `EFD_SEMAPHORE`. Reads and writes of 8 bytes, Linux's
  blocking and overflow rules, `EPOLLIN`/`EPOLLOUT`.
- `timerfd_*`: monotonic, realtime and boottime clocks; one-shot,
  periodic and `TFD_TIMER_ABSTIME`. A read returns the expiration count;
  `EPOLLIN` while any are pending.
- Both objects follow the existing fd rules (`dup`, `fork`, `CLOEXEC`,
  leak accounting).

**How to accept.**
- Host tests: counter and semaphore, `EAGAIN`/overflow, cross-thread wake,
  epoll, timer one-shot/periodic/absolute, missed periods, disarm.
- A QEMU `linux-test` case: an epoll loop is woken by an eventfd written
  from a second thread, and a 10 ms periodic timerfd reports at least 9
  expirations in 100 ms.
- Zero leaks across 3 runs.

**Sovereign side.** Needed by Phase 4 milestone 3, when Servo runs on the
guest. Until it ships, the browser is built with
`--cfg mio_unsupported_force_waker_pipe`. Our own Angels use epoll with pipes and
sockets and do not need it. The pinned browser release v0.1.0 still uses the
pipe waker (it works on v3.4.1 too); a later browser release can drop the flag.

## PUI-18: Fault signals never reach user handlers

**Priority:** P1 (blocks Sovereign Browser). **Status: fixed in v3.4.0**
(`f6114c8`, ZeroAetherion/Aetherion#19 closed): `SIGSEGV`, `SIGBUS`, `SIGILL`,
`SIGFPE` and `SIGTRAP` reach user handlers with Linux's `si_code`/`si_addr`
and the trap registers.

**Observed (v3.2.0, unchanged in v3.2.1 `460a761`).**
- User handlers run only for a Syscall-User-Dispatch `SIGSYS`
  (`virtue-linux/src/signals.rs`, module docs).
- A user fault that demand paging cannot serve kills the whole process
  (`linux.rs`, `Linux::fault`, from line 1375). Vector 14 becomes
  `SIGSEGV`, 17 `SIGBUS`, 6 `SIGILL`, 0/16/19 `SIGFPE` and 1/3 `SIGTRAP`.
- Yet `rt_sigaction` accepts an `SA_SIGINFO` handler for these signals,
  so a program believes its handler is installed.
- `seraph-frame/src/signal.rs` already builds and validates the
  `rt_sigframe`.

**Why Sovereign OS needs it.**
- SpiderMonkey (Servo's JavaScript engine) turns WebAssembly
  out-of-bounds accesses on guard pages into catchable traps with a
  `SIGSEGV`/`SIGBUS` handler that moves `RIP` in the `ucontext`. On Aetherion,
  one bad access in a page's WebAssembly would kill the whole browser.
- Rust's std reports stack overflows the same way, from a handler on a
  `sigaltstack`.

**Proposed change.** Deliver synchronous fault signals to an installed
handler on the faulting thread, as Linux does:
- `siginfo` with `si_code` (`SEGV_MAPERR`/`SEGV_ACCERR`, `BUS_ADRERR`, ...)
  and `si_addr`;
- the full `ucontext`, including `REG_TRAPNO`/`REG_ERR`, which the handler
  may change before `rt_sigreturn`;
- `SA_ONSTACK`, `SA_NODEFER` and `sa_mask`.

Blocked, default or ignored fault signals still kill the process, as do a
frame that cannot be written and a fault inside its own handler.
Asynchronous delivery is not requested.

**How to accept.**
- Host tests of the frame contents, `SA_ONSTACK`, masks and nesting, a
  handler that skips the faulting instruction, and the kill paths.
- QEMU `linux-test` cases:
  - a `PROT_NONE` read is caught (`SEGV_ACCERR`) and the process resumes;
  - an unmapped address gives `SEGV_MAPERR`;
  - a stack overflow prints std's message;
  - a fault inside the handler kills the process.
- Zero leaks across 3 runs.

**Sovereign side.** Needed by Phase 4 milestone 3. If it is late,
SpiderMonkey would need explicit WebAssembly bounds checks, and an
out-of-bounds access must not kill the browser. The host spike checks
whether that configuration is available. The pinned browser release v0.1.0
keeps WebAssembly off; a later browser release can turn it on now that the
traps reach SpiderMonkey's handler.

## PUI-19: No hardware inventory in `/sys` or `/proc/cpuinfo`

**Priority:** P3 (worked around). **Status: fixed in v3.4.0** (`f6114c8`,
ZeroAetherion/Aetherion#20 closed): a read-only `/sys` hardware inventory (CPU
topology and caches, PCI ids, NVMe, DRM, network and input nodes) and a real
`/proc/cpuinfo` (CPUID identity; AVX family, XSAVE and FSGSBASE masked, as
Ring 3 has FXSAVE state only).

**Observed (v3.2.1 `460a761`).**
- `sys_open` (`virtue-linux/src/procfs.rs`, line 297) serves only
  `devices/system/cpu/{online,possible,present,kernel_max}` and
  `kernel/{osrelease,personality}`. There is no `/sys/bus/pci`,
  `/sys/block`, `/sys/class/{nvme,drm,net,input}` or per-CPU
  topology/cache directory.
- `/proc/cpuinfo` (`procfs.rs`, line 88) reads `vendor_id: Aetherion` and
  `model name: x86-64-v3` with a fixed flag list on every machine.
- The kernel knows the answers: `seraph-hal/src/topology.rs`
  (`CacheDomain`, line 290; `vcache_domains`, line 343) and the PCI, NVMe,
  GPU, NIC and USB drivers' enumeration.

**Why Sovereign OS needs it.** The Workload Decks adapt to the machine
(CPU model, threads, V-Cache, display, NICs, NVMe). Linux programs learn
that from `/proc/cpuinfo` and `/sys`; PCI ids, NVMe models and which CCD
holds the V-Cache cannot be probed from user space at all.

**Proposed change.** Read-only, Linux-compatible nodes from the kernel's
existing inventory: a real `/proc/cpuinfo` (vendor, family/model/stepping,
the CPUID brand string, topology fields, cache size, real flags);
`/sys/devices/system/cpu/cpuN/{topology,cache}`;
`/sys/bus/pci/devices/*/{vendor,device,class,subsystem_*}`;
`/sys/class/nvme/nvmeN/{model,serial,firmware_rev}` and
`/sys/block/nvmeNnM/size`; `/sys/class/drm/card0*`;
`/sys/class/net/*/{address,operstate,speed,mtu}`;
`/sys/class/input/eventN/device/name`. All mode `0444`.

**How to accept.** Host tests from a fake CPUID/topology and inventory; a
QEMU `linux-test` case (`model name` = the CPUID brand string, the
virtio-net and xHCI functions under `/sys/bus/pci/devices`, the NIC's MAC
under `/sys/class/net`, the NVMe size when a drive is attached, writes
refused); zero leaks across 3 runs.

**Sovereign side.** `sovereign_ai::decks::probe_host` reads the brand
string with CPUID and the thread count from
`/sys/devices/system/cpu/online`; the compositor adds the display (DRM),
input names (evdev) and NICs (`/dev/aetherion-net` `NIC_INFO`). With v3.4.0
pinned, the PCI ids, the NVMe model and the V-Cache CCD can be read from
`/sys`; the probes move there in a later milestone.

---

## PUI-20: `execve` refuses programs over 64 MiB and loads them eagerly

**Priority:** P1 (blocks Sovereign Browser on the guest). **Status: fixed
in v3.4.1** (`c85f0ca`, ZeroAetherion/Aetherion#21 closed): `execve` streams the
program once (SHA-256 for PCR 9, a BLAKE3 digest per 64 KiB chunk) and pages
its read-only segments in on demand; programs up to 1 GiB; clean file-backed
and private pages are counted separately (2 GiB each).

**Observed (v3.2.1 `460a761`; the same lines in v3.3.0 `f40dfd1`).**
- `read_program` (`virtue-linux/src/jobs.rs`, line 824) refuses any
  file over `MAX_PROGRAM = 64 MiB` (line 825) with `ENOMEM` (line 836),
  and reads the whole file into one kernel-heap `Vec` before parsing it
  (the heap is 450 MiB).
- `Mm::load_image` / `load_segments` (`virtue-linux/src/mm.rs`,
  lines 784 and 795) populate every page that holds file data at load;
  only `.bss` is on demand. Every such page counts against `MAX_PAGES =
  1 << 16` (line 42: 256 MiB populated per address space), and a `fork`
  copies them all.
- `mmap` of a file copies at most `MAX_FILE_MAP = 64 MiB`
  (`syscalls.rs`, line 217); the rest reads as zeros.

**Why Sovereign OS needs it.** Sovereign Browser (Servo + SpiderMonkey,
static musl) is a 107 MB executable: 66 MB `.text`, 25 MB `.rodata`, 8 MB
`.eh_frame`. Started from the desktop it fails at once:
`cannot start /bin/sovereign-browser: Out of memory (os error 12)` on a
2 GiB guest. On a Linux host the same binary peaks at 79 MB resident for
a page, because Linux maps it on demand; on Aetherion the whole image would
also be populated at load and charged to the 256 MiB cap, leaving about
150 MiB for the engine's heap, SWGL's frame buffers and thread stacks.

**Proposed change.**
1. Load programs from AetherionFS through the file instead of one heap
   copy: parse the headers, then populate file-backed pages on the first
   fault (read-only and executable segments can share the volume's
   cached pages); keep W^X, the overlap checks and the PCR 9 measurement
   (hash the file while reading it, before the program runs).
2. Raise or remove `MAX_PROGRAM` (at least 512 MiB) once loading no
   longer needs the whole file on the heap.
3. Count file-backed pages that were never written separately from
   anonymous memory, or raise `MAX_PAGES` (at least 2 GiB, or a share of
   RAM), so a large program still has room for its heap.

**How to accept.** Host tests: an executable larger than 64 MiB (sparse
segments) loads; only touched pages are populated; the measurement equals
the file's SHA-256. A QEMU `linux-test` case runs a 128 MiB static
program that touches a page near its end, then forks and execs it again;
zero leaks across 3 runs.

**Sovereign side.** No workaround, by decision: the kernel is fixed, the
browser is not cut down to fit. (Measured for the record: opt-level `s` +
fat LTO + one codegen unit gives 81 MB, still over the cap; only dropping
panic unwinding or ICU/`Intl` could get under it, which is rejected.) While
v3.3.0 was pinned, the smoke test held back the guest's browser steps
(`TODO(PUI-20)` in `xtask/src/qemu.rs`). With v3.4.1 pinned they run: the
107 MB `/bin/sovereign-browser` starts from the Apps menu and headless on the
guest, and its start page is compared with the host renders. Its page loads
over the network then hung on an epoll gap (PUI-21), so those steps were held
back in turn until v3.4.2 fixed it.

---

## PUI-21: `epoll` misses descriptors added during a wait and ignores `EPOLLET`

**Priority:** P1 (blocks Sovereign Browser's network on the guest).
**Status: fixed in v3.4.2** (`bf77685`, ZeroAetherion/Aetherion#22, closed); pinned with v4.0.0 (`9b93cc0`).

**Observed (v3.4.1 `c85f0ca`).** `virtue-linux`'s epoll differs from
Linux in three ways:
1. **No wake-up for interest added during a wait.** `epoll_wait`
   (`syscalls.rs`, line 1803) collects the files of the interest list when
   it is called and, if none is ready, blocks on exactly those files
   (`wait_on`, `files.rs` line 1001). `epoll_ctl` (`syscalls.rs`, line 1769)
   changes the interest map and wakes no one. A descriptor that another
   thread adds while the wait is blocked, ready at once or later, is seen
   only when the wait's timeout runs out or an older descriptor wakes it.
   With no timeout it is never seen.
2. **`EPOLLET` is ignored.** The flag (`files.rs`, line 58) is stored and
   never read: every registration is level-triggered. A descriptor that
   stays ready is reported by every `epoll_wait`.
3. **Closing a descriptor keeps its interest.** The interest map is keyed
   by descriptor number and only `EPOLL_CTL_DEL` removes an entry. After a
   `close` without `DEL`, a new file that gets the same number cannot be
   added (`EEXIST`). Linux drops the entry when the file is closed.

Measured on v3.4.1 with a static musl test program (rustix, socketpairs; it
passes all four on a Linux host):

| Check | Linux | Aetherion v3.4.1 |
|---|---|---|
| A thread waits 3 s on an empty epoll; another adds a socket at 300 ms and writes to its peer at 400 ms | 1 event after ~400 ms | 1 event after 3004 ms (the timeout) |
| The same with the socket already readable when it is added at 300 ms | 1 event after ~300 ms | 1 event after 3003 ms |
| `EPOLLIN | EPOLLET`, one write, three waits (the third after a second write) | 1, 0, 1 events | 1, 1, 1 |
| `close` a registered descriptor without `DEL`, add a new one with the same number | `Ok` | `EEXIST` |

**Why Sovereign OS needs it.** tokio (mio) relies on all three: Servo's
network stack runs on a multi-thread tokio runtime.
- One worker sleeps in `epoll_wait` (no timeout) holding the I/O driver
  while another registers each new connection to `gabriel-net-angel`. Its
  reply is never seen, so on the guest Sovereign Browser's first page load
  over the network hangs until the browser gives up. Small tokio programs
  often pass only because a pending timer wakes the driver.
- mio's waker (pipe or eventfd) is registered edge-triggered and never
  drained. Level-triggered, it stays readable after the first wake-up, so
  an idle tokio runtime then spins a whole CPU: 501 of 500 ticks over 5 s on
  the guest, 0 on Linux. Every tokio program on Aetherion (the browser, any
  future async program) burns a CPU this way.
- Libraries that close without `DEL` (relying on Linux's cleanup) fail
  with `EEXIST` once descriptor numbers are reused.

**Proposed change.**
1. Wait on the epoll instance, not on a snapshot of its files: an
   `epoll_ctl` `ADD`/`MOD` wakes every thread blocked in `epoll_wait` on
   that instance, which then re-checks the whole interest list; and a file
   that becomes ready wakes the waiters of every epoll instance that holds
   it, including entries added after the wait began.
2. Honour `EPOLLET`: report an edge-triggered entry once per change to "not
   ready -> ready" or per new data or space (as Linux: each write to a pipe,
   socket or eventfd is a new edge), and not again while it stays ready.
   `EPOLLONESHOT` and `EPOLLEXCLUSIVE` keep Linux's meaning.
3. Remove a file's entries from every epoll instance when its last
   descriptor is closed (Linux keys entries by open file description).

**How to accept.**
- Host tests: a wait blocked before an `ADD` is woken by the added
  descriptor (ready at once and ready later), and by a `MOD` that widens the
  mask; edge-triggered entries fire once per edge (pipe, `AF_UNIX` stream and
  datagram, eventfd, timerfd, pty), level-triggered entries keep firing;
  `close` without `DEL` frees the number for a new `ADD`; a file shared by
  `dup` or `fork` stays registered until its last descriptor is closed.
- A QEMU `linux-test` case with the four checks above, plus a tokio-style
  run: a multi-thread waiter, a socket registered by another thread with no
  timer pending, an idle runtime using no CPU after a wake-up.
- Zero leaks across 3 runs.

**Sovereign side.** No workaround (the kernel is fixed, never bent around).
While v3.4.1 was pinned, the smoke test held back the guest browser's
network loads (`GUEST_BROWSER_NET`, `TODO(PUI-21)` in `xtask/src/qemu.rs`).
With v4.0.0 pinned the gate is gone and they run in every smoke test: the
test page typed into the address bar and fetched over plain HTTP through
the net angel, compared pixel for pixel, and the headless HTTPS render
(TLS 1.3 in the browser against the TEST-ONLY CA) with the host render's
SHA-256 and title (our own Angels use level-triggered epoll on one thread
and were never affected).

## PUI-22: A USB mouse whose reports carry a Report ID is decoded as a boot mouse

**Priority:** P1 (bare metal: the pointer is unusable with such a mouse; the
keyboard drives the desktop meanwhile).
**Status: fixed in v4.0.1** (`d21aac5`, ZeroAetherion/Aetherion#23); pinned (`6824f58`).

**Observed (v4.0.0, `9b93cc0`, first 9800X3D run).** With the reference
machine's USB mouse:
- moving it up or down does not move the pointer;
- moving it left or right moves the pointer up or down;
- pressing a button and moving sends the pointer to the right.

Each symptom is a report that begins with a 1-byte Report ID being decoded
as the boot layout `[buttons, dx, dy, wheel]`:
- the ID reads as buttons (an odd ID would read as `BTN_LEFT` held);
- the buttons read as `REL_X`;
- X reads as `REL_Y`;
- Y reads as `REL_WHEEL`.

`seraph-usb/src/hid.rs` `Mouse::report` (line 245) assumes the boot layout
for every report of a protocol-2 interface. `xhci.rs` `configure_hid`
(line 1295) sends `SET_PROTOCOL(boot)` and ignores the result, never checks
it with `GET_PROTOCOL`, and never reads a boot interface's report
descriptor. Line 1793 hands every report to `Mouse::report` unchanged.
Many current mice (gaming mice, wireless receivers) keep report protocol
after `SET_PROTOCOL(boot)` or stall it. QEMU's `usb-mouse` honours boot
protocol, so no QEMU run shows the fault.

**Proposed change.** Read the report descriptor of boot mouse interfaces
too and parse the mouse fields with `crate::report`: buttons, X, Y and
wheel, each with its Report ID, bit offset, size and signedness. Decode by
the descriptor whenever it is not the boot layout: Report IDs, 12/16-bit
X/Y, or another order. Strip the ID, ignore other IDs, and sign-extend.
Keep plain boot decoding when the descriptor is the boot layout or is
missing. Optionally confirm with `GET_PROTOCOL`, and count reports by mode.

**How to accept.**
- Simulation tests: a mouse with Report ID 1 (`[1, buttons, x, y, wheel]`)
  and one with 16-bit X/Y give the right buttons and motion; a report with
  another ID changes nothing; a plain boot mouse is unchanged.
- QEMU's `usb-mouse` is unchanged.
- On the 9800X3D the pointer follows the mouse.

**Sovereign side.** Nothing is worked around: the compositor reads evdev
`REL_X`/`REL_Y`/`BTN_*` as they come. Until v4.0.1, the Apps menu can be
driven from the keyboard (Super, Up/Down, Enter, Esc). The
bare-metal probe lists the input devices; with PUI-24 it will name the
mouse's vendor and product.

**Fixed in v4.0.1** (`d21aac5`). After `SET_CONFIGURATION` the kernel reads
a boot mouse's report descriptor. If it has a relative pointer report, the
kernel sends `SET_PROTOCOL(report)` and decodes that layout, as Linux reads
every mouse: report ID, buttons 1-3, X/Y at any offset and width (12/16
bits), and the wheel. Otherwise it keeps `SET_PROTOCOL(boot)` and the boot
layout. The kernel's device line says which protocol is in use. Ten new
host tests are in `seraph-usb/src/tests_mouse.rs`. QEMU's `usb-mouse` has a
pointer report too, so on v4.0.1 it is read in report protocol (the boot
log says `"QEMU USB Mouse" (HID report protocol)`). The smoke test's
pointer clicks, drags and reference frames pass unchanged on Intel and AMD,
so they exercise the new path. The pointer on the 9800X3D is checked by
the next bare-metal run.

## PUI-23: Ring 3 cannot read the kernel log

**Priority:** P2 (bare-metal diagnosis: what the kernel saw of a device is
only on the screen or the serial port).
**Status: fixed in v4.2.0** (`0e34b2c`, ZeroAetherion/Aetherion#24 closed;
requested for v4.0.1, not in v4.0.1 or v4.1.0): a read-only `/dev/kmsg`
(1:11) and `syslog(2)` over a 128 KiB record log of the console's lines,
gated by capability kind 13 (`KernelLog`, READ, writers only). Sovereign
side (2026-12-16): `dominion-init` closes kind 13 for every child and
opens it, READ, only around the fork of `raphael-flight`
(`KERNEL_LOG_READERS`); the flight recorder reads the boot's records
(`sovereign_ai::flight::kmsg`) into its record's `## Kernel` section
(release, PCR 8 checked against the image's kernel, SMEP/SMAP/UMIP, the
IOMMU and its interrupt remapping, NVMe with serials removed, warnings)
and the bundle's `log/kernel.txt` on the stick's `SOVLOGS`; the console
shell is refused it (`cat /dev/kmsg`: `Permission denied`), all checked by
ci's `[logs]` stage. The record log is the whole console: after
`/sbin/init` starts, Ring 3's console lines are in it too and every record
has level 6, so the facts are read from the kernel's boot section alone.
The inventory screen is printed only after `/sbin/init` ends, so Ring 3
never sees it.

**Observed (v4.0.0, `9b93cc0`).** The kernel prints through
`aetherion-kernel/src/console.rs` `_print` into a lock-free 16 KiB ring that
is flushed to the serial port and the framebuffer console only. The Linux
personality offers no way to read it: `virtue-linux/src/vfs.rs` `DEVICES`
has no `kmsg`, `procfs.rs` `TOP_FILES` has no `kmsg`, and `syslog(2)`
(103) falls through to `ENOSYS` in `syscalls.rs` (the default arm of the
dispatch). On a machine without a serial port (the 9800X3D), the kernel's
messages about its devices (USB enumeration, NVMe, the IOMMU, the NIC) are
lost once they scroll off the console, and a desktop session hides the
console entirely.

**Why Sovereign OS needs it.** `/bin/baremetal-probe` (Raphael's
diagnostics: a read-only Scout) collects a report to review or post as a
GitHub issue after a bare-metal run. It can show the `/sys` inventory and
the Angels but not why a device misbehaved: that is in the kernel log.

**Proposed change.** A read-only `/dev/kmsg` (major 1, minor 11) with
Linux's record format (`PRIORITY,SEQ,USEC,-;TEXT\n`, one record per
`read`, `EAGAIN` at the end with `O_NONBLOCK`, `lseek(SEEK_DATA)`/
`SEEK_SET` to the oldest), backed by the console ring or a larger record
ring beside it; readable only by a process holding a capability the kernel
already has for diagnostics (for example `attest` or a new `log` kind),
so the log never leaks to an untrusted program. Optionally `syslog(2)`
`SYSLOG_ACTION_READ_ALL`/`SIZE_BUFFER` over the same ring.

**How to accept.** A process with the capability reads `/dev/kmsg` with
`O_NONBLOCK` and gets the boot's records from the oldest kept one, then
`EAGAIN`; a process without it gets `EACCES`; the records include the
xHCI/HID, NVMe and NIC attach lines that the console shows at boot.

**Sovereign side.** `baremetal-probe` reports the gap (`TODO(PUI-23)`:
"not readable from Ring 3 on this kernel") and reads the last records once
this ships.

## PUI-24: `/sys` lists no USB devices

**Priority:** P3 (input devices are visible through `class/input`).
**Status: fixed in v4.2.1** (`de6a4a1`, pinned 2026-12-17;
ZeroAetherion/Aetherion#25 closed). Requested for v4.0.1; not in v4.0.1
(`6824f58`: `bus` still holds `pci` only), v4.1.0 or v4.2.0. Since v4.2.1
`compat-probe`'s `sys-bus-usb` row is `ok` on the guest.

**Observed (v4.0.0, `9b93cc0`).** `virtue-linux/src/sysfs.rs`: the layout
(module documentation) and `[] => dir(&["block", "bus", "class", "devices",
"kernel"])` with `bus` holding `pci` only; `Inventory` has `cpu`, `cpus`,
`pci`, `nvme`, `gpu` and `nics` but no USB devices, although `seraph-usb`
enumerates every device (with its descriptors) behind xHCI root ports and
USB2 hubs. Ring 3 sees a USB keyboard or mouse only as
`class/input/eventN/device/name`, and sees nothing of a device the kernel
attached no driver to.

**Why Sovereign OS needs it.** The bare-metal probe should list what is on
the USB bus (vendor:product, class, speed, port path), so a report from a
machine where a device misbehaves (the first 9800X3D run's mouse) names the
device exactly.

**Proposed change.** `bus/usb/devices/<busnum>-<port path>/{idVendor,
idProduct,bDeviceClass,speed,busnum,devnum,manufacturer,product}` from
`seraph-usb`'s enumeration, read-only like the rest of `/sys`, with serial
numbers left out (or readable only as NVMe serials are).

**How to accept.** On QEMU with `usb-kbd` and `usb-mouse`, `/sys/bus/usb/
devices` lists both with QEMU's vendor and product ids; on bare metal a
hub's children appear under their port path.

**Sovereign side.** `baremetal-probe` already reads that layout when it
exists; until then it says `no /sys/bus/usb on this kernel (TODO(PUI-24))`
and lists the input devices.

## PUI-25: The RTL8125D never reaches the network

**Priority:** P0 (Phase 4 closes, and Phase 3's deferred gate runs, only
with live networking on the reference machine).
**Status: fixed in v4.1-hardening (`73694ec`, pinned 2026-12-15);
confirmed on the 9800X3D on 2026-12-15** (QEMU has no RTL8125 model, so
only bare metal exercises it; see "Confirmed on bare metal" below). Filed 2026-12-14 as
ZeroAetherion/Aetherion#26, `[v4.1.0] RTL8125D (10ec:8125 rev 0c) never
reaches the network: no out-of-band handover, PHY bring-up or RTL8125D
start-up, and no XID at boot`.

**Fix (`0b964f6`, `783e7d3`).** The RTL8125 family's bring-up is
transcribed from Linux `r8169` per variant (8125A/B/D/CP/BP by the
`TxConfig` XID; unknown XIDs driven as the 8125D): out-of-band mode cleared,
RSS and multi-queue off, chip and link ASPM/CLKREQ off (on the device's bus
and its upstream port), RXDV gate + FIFO drain, a clock-bounded soft reset,
MAC-OCP and PHY-OCP access, the PHY woken from power-down with 10 M to
2.5 G and pause advertised and auto-negotiation restarted when the PHY was
down, the advertisement changed or the link is down (the state a Windows
shutdown with Fast Startup and Wake-on-LAN leaves). Each step and timeout
is reported on a `net <bdf> bring-up:` boot line and a second inventory
`ethernet` line; none is fatal. AMD-Vi now programs IVRS DMA aliases, and
a boot that blocked DMA shows a `dma faults` inventory line (IVMD-covered
faults first). Host-tested against a mock RTL8125 (dirty firmware, a
powered-down PHY, 100 M-only advertisement, stuck FIFOs).

**Observed (v4.0.1, `6824f58`).** On the 9800X3D (Gigabyte B850M C, BIOS
F5) Sovereign OS boots cleanly, mouse and keyboard included, but has no
live network: no DHCP lease. The board's 2.5 GbE port, as Windows reports it
on the same machine: `PCI\VEN_10EC&DEV_8125&SUBSYS_E0001458&REV_0C`
(Realtek PCIe 2.5GbE Family Controller, Windows driver 1125.28.20.1224 of
2025-12-23), PCI bus 7, link up at 2.5 Gbps full duplex. Windows leaves it
armed for wake-up when it shuts down: Fast Startup on
(`HiberbootEnabled = 1`), Wake on Magic Packet and on pattern match on,
**Shutdown Wake-On-LAN enabled with `WOL & Shutdown Link Speed` = `10 Mbps
First`**, Green Ethernet on, EEE and Advanced EEE off. The kernel's boot
lines for the NIC were not captured (no serial port; Ring 3 cannot read
the kernel log, PUI-23), so it is not yet known whether the NIC failed to
attach, attached with the link down, or attached with a link that passes
no frames. The XID (0x688 or 0x689) cannot be read from Windows; both
are RTL8125D.

In the driver (`power-net-mesh/src/rtl8125.rs`), compared with Linux's
`r8169`:
- The module documentation (line 30): "The PHY keeps its power-on
  auto-negotiation; no PHY firmware is loaded." The driver never touches the
  PHY: there is no MDIO/PHY OCP access in the crate, so a PHY that firmware
  or another OS left powered down (`BMCR.PDOWN`) or advertising 10 Mb/s only
  stays that way. `r8169`'s `rtl8169_init_phy` calls `phy_init_hw`,
  `phy_resume`, `r8169_hw_phy_config` (the chip's PHY parameters and, for
  the RTL8125D, the firmware patch `rtl_nic/rtl8125d-1.fw` for XID 0x688 or
  `rtl8125d-2.fw` for 0x689), `phy_speed_up` and `genphy_soft_reset`.
- `reset` (line 327) soft-resets the MAC through `ChipCmd` only. There is no
  handover from the out-of-band (wake-up) firmware: `r8169`'s
  `rtl_hw_init_8125` (run for every chip from `RTL_GIGA_MAC_VER_61` on,
  before anything else) enables the RXDV gate, clears `CmdTxEnb | CmdRxEnb`,
  waits 1 ms, clears `NOW_IS_OOB` (bit 7) in the `MCU` register, clears bit
  14 of MAC OCP `0xe8de`, waits for `MCU.LINK_LIST_RDY` (the shared FIFO),
  writes MAC OCP `0xc0aa = 0x07d0`, `0xc0a6 = 0x0150`, `0xc01e = 0x5555`
  and waits for `LINK_LIST_RDY` again (checked verbatim against Linux
  master's `r8169_main.c`, 2026-12-14). A NIC that Windows armed for
  Shutdown Wake-On-LAN is exactly in that state.
- `bring_up` (line 352) has none of `rtl_hw_start_8125_common`'s start-up
  writes (verbatim in `r8169`: `rtl_pcie_state_l2l3_disable`,
  `RTL_W16(tp, 0x382, 0x221b)`, UPS off through MAC OCP `0xd40a`, `0xe614`,
  `0xe098`, the `0xe00e` wait, then `rtl_disable_rxdvgate`), and
  `RX_CONFIG` (line 177) lacks `RX_PAUSE_SLOT_ON`, which `r8169` sets for
  every chip from `RTL_GIGA_MAC_VER_63` on (the RTL8125D is VER_64).
- `chip_name` maps XID 0x688 and 0x689 to the same "RTL8125D" (as `r8169`
  does: `xid = (TxConfig >> 20) & 0xfcf`, matched under mask `0x7cf`; both
  are `RTL_GIGA_MAC_VER_64`, started by `rtl_hw_start_8125d`) and the boot
  line prints only the name, so the XID (which selects the firmware) is not
  visible anywhere; `NIC_INFO` carries no chip identity for Ring 3 either.
- QEMU has no RTL8125 model: this driver has run only against
  `rtl_tests.rs`'s mock register file, never on silicon.

**Why Sovereign OS needs it.** The RTL8125D is the reference machine's only
wired NIC (its other network function, `10ec:8922` Wi-Fi 7, has no Aetherion
driver: Phase 6). Phase 4's close-out, Phase 3's deferred bare-metal gate
(a Tier-2 action over live networking) and every Phase 5 milestone need it.

**Proposed change.**
1. Identity first: print the raw `TxConfig` XID, `PHYstatus` and whether
   the NIC came up in out-of-band mode on the boot line and the inventory
   screen, and add the XID to `NIC_INFO`, so a run records exactly which
   chip it was.
2. Out-of-band handover at attach, as `rtl_hw_init_8125`: leave OOB mode
   (`MCU.NOW_IS_OOB`), wait for the shared FIFO, disable UPS and wake-up
   (PME) left armed by firmware or Windows, then the MAC OCP set-up.
3. The PHY: OCP/MDIO access, power it up and reset it, the RTL8125D's PHY
   parameters (and the firmware patch for its XID if the PHY needs it,
   with its licence reviewed for the image), restart auto-negotiation
   advertising 10 to 2500 Mb/s, and follow link changes from the
   interrupt.
4. `rtl_hw_start_8125d`'s start-up writes and `RxConfig` with the pause
   slot for VER_63 and later.
5. Host tests on the mock register file for each step (OOB set at attach,
   a powered-down PHY, a 10 Mb/s-only advertisement left by Windows).

**How to accept.** On the 9800X3D after a Windows shutdown with Fast
Startup and Shutdown Wake-On-LAN on, and again after a cold power cycle: the
boot line shows the RTL8125D's XID and link up at 2500 (or 1000) Mb/s, and
Sovereign OS's `nettest status` shows a DHCP lease within 10 s of boot.

**Sovereign side.** The dev-only flight recorder (`cargo xtask usb-image
--dev-probe`, `/bin/raphael-flight-angel`) records the Ring-3 side of the
next run: the PCI function, whether the kernel drives a NIC for it, link
state over time, the net angel's frame counters and lease, with findings.
Since the `73694ec` pin it also writes each boot's record to the stick's
`SOVLOGS` partition (PUI-26b), so the 9800X3D run's evidence survives
power-off. No Ring-3 workaround: the fix is the driver's. PUI-23 still keeps
the new `bring-up:` line out of Ring 3's reach; it shows on the screen.

**Confirmed on bare metal (2026-12-15).** Two boots of the `--dev-probe`
image on the 9800X3D, each after a Windows session, recorded on the stick
(`RECORD00.LOG`, `RECORD01.LOG`) and read back with `cargo xtask
flight-logs`: Aetherion's `rtl8125` driver attached `10ec:8125` rev `0c`
(subsystem `1458:e000`, `0000:07:00.0`), the link came up at 2500 Mb/s,
and `gabriel-net-angel` held a DHCP lease (`10.0.0.205/24`, gateway
`10.0.0.1`) 1.1 s after it started. Over boot 2's 10.5 minutes it
received 2557 frames and sent 265, none lost or refused by the kernel, and
Sovereign Browser loaded `https://www.google.com/` over it. Not captured:
the `bring-up:` line with the XID (PUI-23; no photo of the screen), and
whether either boot followed a cold power cycle.

## PUI-26: Ring 3 cannot write USB storage

**Priority:** P1 (Phase 5 needs persistence that never touches the
machine's Windows NVMe; bare-metal runs need a record that survives
power-off).
**Status: parts a and b fixed in v4.1-hardening (`73694ec`, pinned
2026-12-15) and confirmed on the 9800X3D on 2026-12-15; part c fixed in
v4.2.0** (`16435e8`: `/data` on the boot stick's `SOVDATA` partition,
capability kind 14; `b3ef1b3`: encrypted at rest, unlocked through
`/dev/aetherion-data`). Sovereign's images carry no `SOVDATA` yet (the
SDK knows kind 14, `Kind::DataVolume`); using it for `virtue-compat`'s
state is its own step (decision D3).
Filed 2026-12-14 as ZeroAetherion/Aetherion#27, `[v4.1.0] USB mass
storage: a log partition and a persistent AetherionFS data volume on the
boot stick`, worked upstream as #27a, #27b and #27c.

- **26a / #27a (`801297e`), fixed:** read-only USB mass storage. Bulk-Only
  Transport + SCSI (`INQUIRY`, `TEST UNIT READY`, `REQUEST SENSE`,
  `READ CAPACITY (10/16)`, `READ (10/16)`) behind the controller's IOMMU
  domain, a strict GPT reader, and the boot disk found by identity: the GPT
  disk GUID and partition GUID Limine reported must both match, and a
  cloned stick (two matches) makes neither the boot disk.
- **26b / #27b (`90299ca`), fixed:** the `SOVLOGS` record files written in
  place. The partition named exactly `SOVLOGS` (basic data, FAT32 with at
  least 65525 clusters, mirrored FATs agreeing) on the boot disk only; its
  preallocated root-directory files are served as
  `/dev/aetherion-logs/<name>` (`docs/abi/aetherion-logs.md`), gated by the
  new `Object::Logs` capability (`PR_AETHERION_CAPS` kind 11: READ to read,
  READ | WRITE to write, checked on every call). Writes are in place only:
  no create (`EROFS`), truncate (`EPERM`), growth or append (`ENOSPC`), or
  `mmap` (`ENODEV`); each write is synchronous (`WRITE (10/16)` then
  `SYNCHRONIZE CACHE`). The USB driver refuses any block outside the files'
  extents before sending a command: the GPT, the ESP, the FAT metadata,
  other USB disks and every NVMe drive are never written. Aetherion's own
  `xtask --logs` makes the layout (40 MiB, 512-byte clusters,
  `RECORD00.LOG` .. `RECORD07.LOG`, 256 KiB, zeroed).
- **26c / #27c, queued:** the persistent AetherionFS data partition on the
  boot stick (Phase 5's `/var/lib/virtue-compat`). Not in `73694ec`.

Documentation note for upstream (not a new issue; posted as a comment on
#27 on 2026-12-15): `docs/abi/aetherion-bus.md`
section 2 and the `RESTRICT` / `SET_CHILD_SCOPE` rows still list kinds
1..=10; the code (`virtue-linux/src/caps.rs`, `kind::LAST = LOGS`) and
`aetherion-logs.md` take kind 11 as well.

**Observed (v4.0.1, `6824f58`).** `seraph-usb` enumerates a USB stick but
only names its class (`spec.rs` line 517, `0x08 => "mass storage"`): there
is no Bulk-Only or UAS transport and no SCSI command set, so no block device
exists for it. Storage is NVMe namespace 1 or the RAM copy of the boot
module (`aetherion-kernel/src/storage.rs` `RamDisk`), whose module bytes
are never written. Ring 3 has no way to write anything that survives
power-off except an AetherionFS volume on an NVMe drive.

**Why Sovereign OS needs it.**
1. The dev-only flight recorder writes its record (`boot-latest.json`,
   `boot-latest.md`) on the RAM root; a dev image already carries a FAT32
   `SOVLOGS` partition (GPT name `SOVLOGS`, Microsoft basic data) with the
   two files preallocated at 256 KiB each, so the record could be read on
   another computer after the run.
2. Phase 5 persists installed programs and their sign-ins
   (`/var/lib/virtue-compat`) on a dedicated AetherionFS data partition on
   the boot stick or a second test drive, never on the Windows NVMe
   (Sovereign OS guardrail 4).

**Proposed change.** USB mass storage (Bulk-Only Transport; `TEST UNIT
READY`, `INQUIRY`, `READ CAPACITY (16)`, `READ (10)`, `WRITE (10)`,
`REQUEST SENSE`) in `seraph-usb` behind the controller's IOMMU domain, and a
strict policy for what is served: only the disk Limine booted from, and on
it only GPT partitions of two kinds:
- an AetherionFS **data** partition (a type GUID of Aetherion's), mounted as
  a second volume with its own capability (the RAM root stays the root);
- a **log** partition (named `SOVLOGS`, basic data) served raw within its
  bounds to a process holding a new capability kind, for in-place writes of
  preallocated files (the FAT stays Ring 3's business);
never the ESP (read-only) and never another USB disk.

**How to accept.** On QEMU with the dev image as `usb-storage`: the recorder
writes `boot-latest.json` into SOVLOGS and the host reads it back from the
image file; the ESP's bytes are unchanged; a second stick attached is never
written; the foreign NVMe stays byte-identical. A data partition survives a
reboot with its files.

**Sovereign side (since the `73694ec` pin).** `cargo xtask usb-image
--logs` (implied by `--dev-probe`) builds Aetherion's exact layout
(`xtask/src/esp.rs` follows Aetherion's `usb.rs`). `dominion-init` sets
every child's `Logs` scope to nothing and opens it, READ | WRITE, only for
the fork of `raphael-flight-angel`, which keeps `Logs` when it narrows its
capabilities and writes one boot per record file
(`sovereign-flight-slot/1`: a header with a sequence number and the
payload's SHA-256, `boot-latest.md`, the `aetherion-hw-probe/1` bundle,
`boot-latest.json`, an end line, zeros after it); the stick keeps the last
eight boots. `cargo xtask flight-logs` unpacks them on the host. `cargo
xtask ci`'s `[logs]` stage boots such a stick twice on QEMU and checks that
only `RECORD00.LOG` and `RECORD01.LOG` changed, that the console shell is
refused the records, and that the foreign NVMe is unchanged.

**Confirmed on bare metal (2026-12-15).** On the 9800X3D, boot 1 wrote
`RECORD00.LOG` (sequence 1, written twice: at start and at the lease) and
boot 2 `RECORD01.LOG` (sequence 2, written four times: the changes and the
5-minute refresh), leaving `RECORD00.LOG` byte-identical; `RECORD02.LOG`
to `RECORD07.LOG` stayed zero. Copied off read-only on Windows (which
mounts `SOVLOGS` as a removable FAT32 drive and had added its own
`System Volume Information` folder before the first boot; Aetherion
served the record files with it there), both decoded with `cargo xtask
flight-logs`, every bundle file matching its `MANIFEST.txt`, no MAC
address. The stick's GPT and ESP were not compared on bare metal (the
`[logs]` stage checks them on QEMU).

## Phase 5 M1 kernel package: PUI-27 to PUI-29, PUI-31, PUI-34 to PUI-37 (filed 2026-12-15 as #28-#35)

**Status: fixed in v4.2.0** (`0562f48`, pinned 2026-12-16; every issue
closed; checked by `compat-probe` on the guest, hard links excepted: see
the table). **Filed on 2026-12-15 as one `[v4.2.0]` batch, with the user's
approval:** PUI-37 = #28, PUI-27 = #29, PUI-34 = #30, PUI-28 = #31,
PUI-35 = #32, PUI-29 = #33, PUI-36 = #34, PUI-31 = #35, and with them PUI-32
= #36 and PUI-33 = #37; the kind-11 note and the #27c note were posted as
comments on #27. The sections below are the drafts as reviewed; the issues
carry the same content, written for Aetherion's readers. Running the vendor's own Linux `claude`, unmodified, inside
`virtue-compat` (Phase 5 M1a), signed in with a Claude subscription through
Sovereign Browser, needs the items below from `virtue-linux`. They were
checked again on 2026-12-15 against the pinned `v4.1-hardening` (`73694ec`):
every line number below is from that commit. The evidence comes from four
sources:
- the host traces in `docs/phase5-m1-spike.md`;
- host traces of `claude` 2.1.347 on 2026-12-15, with a throw-away `HOME`:
  - `claude auth login` (`linux-x64`, with a stand-in `xdg-open`; no
    sign-in was completed);
  - the musl build (`linux-x64-musl`, SHA-256 checked against the release
    manifest) on musl 1.2.6 (Alpine v3.25 `musl-1.2.6-r7`, SHA-256 checked
    against the package index), with every call Aetherion lacks answered
    as Aetherion answers it (strace fault injection, `/proc/sys` hidden in a
    user and mount namespace);
- **the musl `claude` on the QEMU guest** (step 0, 2026-12-15): a
  development image (`cargo xtask qemu --compat-dev`, never released) with
  musl's loader as two regular files (`/lib/ld-musl-x86_64.so.1` and
  `/lib/libc.musl-x86_64.so.1`, since AetherionFS has no links) and the
  vendor's binary on the RAM root, booted under AMD-Vi with 4 GiB;
- reading the personality's source.

**What step 0 settled.**
- **musl's loader works on Aetherion.** The guest ran the musl `claude`
  through `PT_INTERP` into Bun's own start-up code. PUI-30 is not filed.
- **A new blocker, PUI-37.** Bun refuses to run its compiled code because
  it cannot tell that page 0 is unmapped: `madvise` and `msync` succeed on
  unmapped ranges, `mincore` is `ENOSYS` and there is no
  `/proc/sys/vm/mmap_min_addr`. The message and the cause were reproduced
  exactly on the host. With a working `mincore` and everything else as
  Aetherion answers it today, `claude --version` and `claude --help` run.
- **The vendor's installer needs symbolic links** (PUI-34 becomes P1).
- **`PR_SET_MDWE` refused with `EINVAL` is tolerated** (PUI-31 stays P3).
- The musl `claude` makes no `sendmmsg` call and opens no `AF_NETLINK`
  socket, and its event loop stops calling `epoll_pwait2` after the first
  `ENOSYS`.
- The kernel logs only the **first** refusal of each system call number per
  boot (`syscalls.rs` lines 887-892), so no refused call floods the console.
  PUI-29 and PUI-32 are corrected accordingly.

**Filing plan (approved and carried out 2026-12-15).**
1. Step 0 is done (above). `compat-probe`, our own static Rust test
   program, stays in the plan as the regression check of each accepted fix.
2. Then the batch is filed together on `ZeroAetherion/Aetherion`. The
   proposed target is `[v4.2.0]`, so that #27c keeps v4.1.0 to itself.
3. With the batch, the earlier drafts are filed or posted:
   - PUI-32 and PUI-33, as `[v4.2.0]` issues;
   - the kind-11 note, as a comment on #27;
   - the #27c note below, as a comment on #27.
4. Every body follows the house style: it opens with "Found during
   Sovereign-OS Phase 5 M1 ...", it is self-contained, and it links to no
   Sovereign branch or document.

| Draft | GitHub title (proposed) | Priority | Blocks | Evidence |
|---|---|---|---|---|
| PUI-37 (#28) | `[v4.2.0] madvise and msync succeed on unmapped ranges and mincore is ENOSYS: Bun-compiled programs refuse to start` | **P0** | the musl `claude` starting at all | **guest**: the start-up error; reproduced on the host |
| PUI-27 (#29) | `[v4.2.0] AF_INET sockets for unmodified programs: loopback in the kernel, everything else through a registered Ring-3 network provider` | **P0** | API calls, DNS, the sign-in callback | source (`EAFNOSUPPORT`); host trace |
| PUI-34 (#30) | `[v4.2.0] Symbolic links on AetherionFS (hard links later)` | **P1** symbolic, P3 hard | the vendor's `claude install` (it stops without `symlink`), updates, `ln -s`, archives, Bun's `node_modules/.bin` (M1b) | source (`ENOSYS`); host trace of `claude install` |
| PUI-28 (#31) | `[v4.2.0] Asynchronous signals to user handlers: SIGCHLD, SIGWINCH on a size change, SIGINT/SIGTERM/SIGHUP; rt_sigsuspend` | **P1** | child exits seen by Bun's event loop, resizes, clean exits | source; host trace (`rt_sigsuspend`) |
| PUI-35 (#32) | `[v4.2.0] Landlock for Linux programs, backed by directory-scoped volume capabilities (Cherubim)` | **P1** | keeping a third-party CLI and its model-driven shell away from Sovereign's keys | source (`ENOSYS`) |
| PUI-29 (#33) | `[v4.2.0] utimensat, close_range, epoll_pwait2, membarrier, sendmmsg/recvmmsg and the other calls the Linux AI CLIs make` | P2 (`utimensat`), P3 (rest) | lock-file and archive mtimes; one console line each per boot | host trace of the musl `claude` |
| PUI-36 (#34) | `[v4.2.0] The console terminal types nothing for arrows, Home/End, Delete or F-keys` | P2 | `sovereign-sh` line editing on the console (the recovery shell) | source (`hid.rs`) |
| PUI-31 (#35) | `[v4.2.0] Accept prctl(PR_SET_MDWE) and PR_GET_MDWE` | P3 | nothing (the `EINVAL` is tolerated) | host trace |
| ~~PUI-30~~ | not filed: musl's dynamic loader works | none | none | **guest** |

### PUI-37: `madvise` and `msync` succeed on unmapped ranges and `mincore` is `ENOSYS`

**Observed on the guest (`73694ec`, 2026-12-15).** The vendor's musl
`claude` 2.1.347, run unmodified from the console shell, logs:

```
linux: pid 9 (claude): system call 436 not implemented (ENOSYS)
linux: pid 9 (claude): system call 27 not implemented (ENOSYS)
error: can't run this executable's compiled code: it needs the lowest pages of the address space to be unmapped, and this system maps them or doesn't let a program ask
```

and exits with status 1. The program is Bun with its code compiled ahead of
time into the executable. Before it maps that code, Bun checks that pages
`0x0`, `0x1000`, `0x2000` and `0x3000` are unmapped, so that its compiled
null checks fault. It first reads `/proc/sys/vm/mmap_min_addr`; when that
is missing it asks about each page in turn (host trace):
1. `madvise(page, 4096, MADV_NORMAL)`; Linux answers `ENOMEM` for an
   unmapped page;
2. if that succeeded, `msync(page, 4096, MS_ASYNC)`; Linux answers
   `ENOMEM`;
3. if that succeeded too, `mincore(page, 4096, vec)`; Linux answers
   `ENOMEM`;
4. then `mmap(page, 4096, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS |
   MAP_FIXED)`, which must fail (Linux: `EPERM` below `mmap_min_addr`).

On Aetherion:
- there is no `/proc/sys` (`procfs.rs`);
- `madvise` answers 0 for any range (`syscalls.rs` line 631);
- `msync` answers 0 for an unmapped range (`shm.rs` lines 464-488: it only
  writes back the file caches mapped in the range);
- `mincore` (27) is not named, so it answers `ENOSYS`;
- `mmap` with `MAP_FIXED` below `USER_BOTTOM` (`0x1_0000`) answers `ENOMEM`
  (`mm.rs` line 996). Bun accepts that.

So step 3 has no answer, and Bun stops.

**Reproduced on the host.** The same binary on Linux 6.6 with `/proc/sys`
hidden, `madvise` and `msync` answered 0 and `mincore` answered `ENOSYS`
prints the same error. Any one of the answers Linux gives is enough:
`madvise` answering `ENOMEM`, `msync` answering `ENOMEM`, `mincore`
answering `ENOMEM`, or a readable `mmap_min_addr`. With a working `mincore`
and everything else answered as Aetherion answers it today (every call
PUI-29 lists `ENOSYS`, `prctl` options 65/66 `EINVAL`, `madvise` and `msync`
0, the `MAP_FIXED` probes `ENOMEM`), `claude --version` and `claude --help`
run.

**Proposed change.** Linux's answers for unmapped memory:
- `madvise` answers `ENOMEM` when any part of the range is unmapped (Linux
  applies the advice to the mapped parts first); it keeps answering 0 for
  a mapped range;
- `msync` answers `ENOMEM` when any part of the range is unmapped;
- `mincore`: `EINVAL` for an unaligned `addr`, `ENOMEM` for a range with an
  unmapped page, otherwise one byte per page with bit 0 set when the page is
  resident (filled in);
- a read-only `/proc/sys/vm/mmap_min_addr` that reads `65536` (the
  personality's `USER_BOTTOM`);
- optional: `MAP_FIXED` below `USER_BOTTOM` answers `EPERM`, as Linux does
  below `mmap_min_addr`.

**How to accept.**
- A test program sees `ENOMEM` from `madvise`, `msync` and `mincore` on page
  0 and on a range that ends in an unmapped page, and 0 on a mapped range.
- `mincore` sets bit 0 for a touched anonymous page and clears it for an
  untouched one.
- `cat /proc/sys/vm/mmap_min_addr` prints `65536`.
- The vendor's musl `claude --version` prints its version on the guest.

**Sovereign side.** Nothing to change: the binary is the vendor's,
unmodified, and its check is right. No Ring-3 workaround (such as a
patched binary or a forced `BUN_*` setting; this build ignores
`BUN_JSC_useAOT`).

### PUI-27: `AF_INET` sockets for unmodified Linux programs

**Observed (`73694ec`).**
- `socket_kind` (`virtue-linux/src/unix.rs` lines 341-343) answers every
  domain but `AF_UNIX` with `EAFNOSUPPORT`. TCP/IP lives in Ring 3, in
  Sovereign's network service on a raw lane of `/dev/aetherion-net`
  (PUI-11).
- Measured on the host:
  - `claude auth login` binds `AF_INET` `127.0.0.1` port 0, calls
    `listen(fd, 512)`, and runs `xdg-open` with an authorize address whose
    `redirect_uri` is `http://localhost:<that port>/callback`. The
    sign-in returns to it.
  - `claude` reaches its API over TCP port 443.
  - It looks names up over UDP port 53, at the `nameserver` that
    `/etc/resolv.conf` names (the musl build with `sendto`, never
    `sendmmsg`).
  - The glibc build binds an `AF_NETLINK` socket (the interface list). The
    musl build opens none.
  - The musl build's only `AF_INET6` use is musl's address-selection probe
    (a UDP `connect` to `::1`), which treats a failure as "no IPv6".
  - It also binds an `AF_UNIX` path, `/tmp/cc-socks/<pid>.sock`, which
    the personality already supports (`unix.rs` lines 6-12).

**Proposed change.** Programs keep calling Linux. No library is loaded into
them, and none could be: the programs are static, or are loaded by musl.
1. **Loopback in the kernel.** Sockets bound or connected to `127.0.0.0/8`
   are served wholly by the personality, in the same way as its `AF_UNIX`
   streams and datagrams:
   - `bind`, port 0 included (an ephemeral port), and `getsockname`;
   - `listen` and `accept4`;
   - `connect`, non-blocking (`EINPROGRESS`, then `SO_ERROR`);
   - the `send*`/`recv*` family and `shutdown`;
   - `SO_REUSEADDR`; `TCP_NODELAY` and `SO_KEEPALIVE` accepted;
   - `EADDRINUSE`, `ECONNREFUSED`;
   - readiness in `poll`/`epoll`.

   No Ring-3 service is involved. Loopback still works while the network
   service restarts, and costs no round trip.
2. **Everything else through a registered Ring-3 provider.** A new device
   and ABI document (for example `/dev/aetherion-inet`, `aetherion-inet.md`):
   - One process holding a new capability kind (for example 12,
     `InetProvider`) registers as the provider.
   - Every operation on a non-loopback `AF_INET` socket becomes a request on
     the provider's ring: the caller's pid, a socket id, the operation and
     the address. The provider answers with a completion or an errno, and
     moves payload through per-socket byte rings.
   - Blocking, `EINTR`, `O_NONBLOCK` and `epoll` readiness stay the
     kernel's.
   - With no provider registered, `connect`/`sendto` answer `ENETUNREACH`.
   - Leaving loopback requires the caller to hold `NET` (kind 8); otherwise
     `connect`/`sendto` answer `EACCES`. Loopback needs no capability.
   - The provider may refuse with an errno, which is how a deny list
     applies.
3. **`AF_NETLINK`** can stay `EAFNOSUPPORT`: the musl build opens none.
   `NETLINK_ROUTE` (`RTM_GETLINK`/`RTM_GETADDR` with `lo` plus the
   provider's interface) is for glibc programs later.
4. **`AF_INET6`** can stay `EAFNOSUPPORT`: musl's address selection takes
   it as "no IPv6" and the program uses IPv4. `::1` loopback is optional.

**How to accept.** With a test program:
- a loopback TCP echo between two processes; an ephemeral `bind` whose port
  `getsockname` reports; readiness through `epoll`;
- a UDP datagram over loopback;
- with no provider, `ENETUNREACH`;
- with a test provider registered, a TCP connection to a QEMU user-network
  address, and `EACCES` for a caller without `NET` while its loopback still
  works.

**Sovereign side.**
- `gabriel-net-angel` becomes the provider, so its deny list, DNS sinkhole
  and ad/tracker blocklist apply to every program.
- It serves a stub resolver at `127.0.0.53:53` (UDP and TCP) on the kernel's
  loopback. That stub also closes the `TC`-fallback backlog item.
- When the browser asks the net angel to connect to `localhost`, the angel
  opens a kernel loopback connection, so the sign-in redirect reaches
  `claude`.

### PUI-28: Asynchronous signals to user handlers

**Observed (`73694ec`).**
- `signals.rs` (module documentation, lines 3-19) runs handlers only for a
  Syscall-User-Dispatch `SIGSYS` and for synchronous faults: "Every other
  signal still takes its default action (`kill` of a process that installed
  a handler terminates it)".
- `Linux::deliver` (`tty.rs` lines 555-569) drops `SIGCHLD`, `SIGCONT`,
  `SIGURG` and `SIGWINCH` and ends the process for every other signal,
  unless it is `SIG_IGN`.
- `TIOCSWINSZ` sends no `SIGWINCH` (`input.rs` line 32).
- `rt_sigsuspend` (130) is not named, so the default arm answers `ENOSYS`
  (`syscalls.rs` line 1629).
- Both CLIs install handlers for `SIGINT`, `SIGTERM`, `SIGHUP`, `SIGWINCH`,
  `SIGUSR1`/`2`, `SIGALRM`, `SIGIO` and `SIGCHLD`, and the spike traced
  `claude` calling `rt_sigsuspend`.

**Proposed change.**
- Deliver any unblocked signal that has a handler at the thread's next
  return to user mode. Use the frame, mask, `SA_NODEFER`, `SA_RESETHAND`
  and `sigaltstack` logic that exists for faults.
- A process-directed signal picks a thread that does not block it.
- `SA_RESTART` restarts `read`, `write`, `wait4`, `futex` and the socket
  calls. Without it they answer `EINTR`, and `epoll_wait`/`poll`/`nanosleep`
  answer `EINTR` as in Linux.
- `SIGCHLD` goes to the parent when a child exits or stops.
- `SIGWINCH` goes to a tty's foreground process group when `TIOCSWINSZ`
  changes the size (the pty slave and the console).
- Add `rt_sigsuspend`, `rt_sigpending` and `rt_sigtimedwait`.

**How to accept.**
- A test program sees `SIGCHLD` for an exited child.
- It sees `SIGWINCH` after a `TIOCSWINSZ` on its pty.
- It sees `SIGINT` from `^C` on a pty in cooked mode.
- A `read` interrupted under `SA_RESTART` resumes; without `SA_RESTART` it
  answers `EINTR`.
- `rt_sigsuspend` returns after the handler runs.

### PUI-29: `utimensat`, `close_range` and the other calls the Linux AI CLIs make

**Observed (`73694ec`).** None of the calls below is named, so the default
arm answers `ENOSYS` (`syscalls.rs` line 1629). The first refusal of each
number in a boot logs `linux: pid N (...): system call N not implemented
(ENOSYS)` on the console (lines 887-892); later ones are only counted.

The musl `claude` 2.1.347 on the host, with each call answered `ENOSYS`
(its interface drew the same, and its configuration was written):
- **`utimensat` (280):** it sets the mtime of `~/.claude.json.lock`; file
  tools and archive extraction set mtimes with it too. P2.
- **`close_range` (436):** the first call of its start-up, and the
  process-spawn path; it falls back to closing each descriptor. P3.
- **`epoll_pwait2` (441):** the event loop calls it about 300 times a run
  when it works; after one `ENOSYS` it uses `epoll_pwait` for good. P3.
- **`membarrier` (324), `pidfd_open` (434), `inotify_init1` (294)/
  `inotify_add_watch`/`inotify_rm_watch`:** all have fallbacks. P3.
- **`sendmmsg` (307)/`recvmmsg` (299):** the musl build never calls them
  (musl's resolver uses `sendto`). glibc's resolver needs `sendmmsg`, and
  without it lookups fail with `EAI_AGAIN`. P3 for M1.
- **`signalfd4` (289) and `rt_sigtimedwait` (128)** came only from helper
  programs (`timeout`), never from `claude`; `rt_sigsuspend` is PUI-28.
- `statx` stays `ENOSYS` by design (line 521; musl falls back to `fstatat`);
  `preadv2`/`pwritev2` are PUI-32; `link` is PUI-34; `mincore` is PUI-37.

**Proposed change.** Implement `utimensat` (AetherionFS keeps mtime;
`UTIME_NOW`/`UTIME_OMIT`, `AT_EMPTY_PATH` for `futimens`), `close_range`
(with `CLOSE_RANGE_CLOEXEC`), `epoll_pwait2` (the `epoll_pwait` path with a
`timespec`), `membarrier` (`MEMBARRIER_CMD_QUERY` and the private expedited
commands), and `sendmmsg`/`recvmmsg` (loops over `sendmsg`/`recvmsg`, for
`AF_UNIX` and, with PUI-27, `AF_INET`). `pidfd_open` and `inotify` can wait.

**How to accept.**
- A test program calls each of these calls with Linux's results.
- The guest log of `claude --version` and `claude -p` has no
  `not implemented` line for them.

### PUI-30: musl's dynamic loader (not filed: it works)

**Observed on the guest (`73694ec`, 2026-12-15).** `execve` loads a
`PT_INTERP` interpreter at its own base and starts it with `AT_PHDR`,
`AT_ENTRY` and `AT_BASE` (`jobs.rs` lines 1152-1170). The musl `claude`
names `/lib/ld-musl-x86_64.so.1` and needs only `libc.musl-x86_64.so.1`
(`readelf -d`: one `NEEDED`; its C++ runtime is linked in statically, so no
`libstdc++.so.6` or `libgcc_s.so.1`; its five undefined symbols musl lacks
are all weak). Both names are musl's one `libc.so` (MIT, musl 1.2.6), placed
as two regular files because AetherionFS has no links (PUI-34). On the
guest the loader mapped the program, relocated it, set up its `PT_TLS` and
ran it into Bun's own start-up code, where PUI-37 stopped it. Nothing to
file. If a later run shows a loader failure, this number is reused.

### PUI-31: `PR_SET_MDWE` and `PR_GET_MDWE`

**Observed (`73694ec`).**
- `prctl` (`syscalls.rs` lines 1045-1064) accepts options 1, 3, 4, 15, 16,
  Syscall User Dispatch and `0x53564d41`. It answers `EINVAL` for 65
  (`PR_SET_MDWE`) and 66 (`PR_GET_MDWE`).
- `claude` calls `PR_GET_MDWE`, then sets `PR_MDWE_REFUSE_EXEC_GAIN |
  PR_MDWE_NO_INHERIT` itself. Measured on the host with both answered
  `EINVAL` (as Linux before 6.3 answers): it carries on, and its interface
  draws the same. So this is P3: the request is that a program which asks
  for the protection gets it.

**Proposed change.**
- Accept and record the flags. Aetherion's W^X already refuses writable and
  executable memory.
- For a process that set `REFUSE_EXEC_GAIN`, also refuse `RW -> RX`
  `mprotect` with `EACCES`, as Linux does.
- `NO_INHERIT` clears the flags in children.
- `PR_GET_MDWE` returns the flags.

**How to accept.** `PR_GET_MDWE` returns what was set. After
`REFUSE_EXEC_GAIN`, an `RW -> RX` `mprotect` answers `EACCES`. A child of a
`NO_INHERIT` process reads 0.

### PUI-34: Symbolic and hard links on AetherionFS

**Status: fixed.** Symbolic links in v4.2.0 (`2555e5f`, `FEATURE_SYMLINK`),
hard links in v4.2.2 (`8d73930`, `FEATURE_HARDLINK`); #30 closed.
`compat-probe`'s `symlink` and `hardlink` rows are `ok` on the guest.

**Observed (`73694ec`).**
- The personality states that "nothing on the volume is a link"
  (`syscalls.rs` line 482).
- `symlink` (88), `symlinkat` (266), `link` (86) and `linkat` (265) are not
  named, so they answer `ENOSYS`.
- The vendor's install script downloads the binary, checks its SHA-256
  against the release manifest and then runs `claude install`. On Linux that
  command puts the version at `~/.local/share/claude/versions/<version>` and
  makes `~/.local/bin/claude` a **symbolic link** to it; updates move the
  link.
- Measured on the host with `symlink`/`symlinkat`/`link`/`linkat` answered
  `ENOSYS`: `claude install` stops with "Couldn't install Claude Code.
  Failed to create executable at ~/.local/bin/claude". So the vendor's own
  install and update path needs symbolic links (P1 for M1a). Hard links are
  only used for `~/.claude.json` (a temporary file, then `link`), which
  falls back to `rename` (P3).
- Bun's package installs (M1b) put symlinks in `node_modules/.bin`, and
  `ln -s` and archives are everyday shell-tool work.

**Proposed change.**
- Symbolic links in AetherionFS, as an inode kind (a format revision of
  `cherub-fs`), with `symlink`/`symlinkat`, `readlink` of a real link,
  `lstat`, `O_NOFOLLOW` and `AT_SYMLINK_NOFOLLOW`, and `ELOOP` after 40
  hops.
- Snapshots and rollback (`'P'`) carry links as links.
- Hard links (`link`/`linkat`, `st_nlink`) are P3 and may come later.

**How to accept.**
- `ln -s` and `readlink` on the guest; a dangling link stats as a link.
- A snapshot rolled back restores a link.
- The vendor's `claude install` completes on the guest and
  `~/.local/bin/claude --version` runs through the link.

### PUI-35: Landlock, backed by the Cherubim's directory-scoped volume capabilities

**Observed (`73694ec`).**
- The `Volume` capability (kind 1, `caps.rs` line 52; `Object::Volume` in
  `ophanim-agent/src/agent.rs`) covers the whole volume: READ, WRITE or
  both, never a subtree.
- `cherub-fs` already derives an `Object::File` capability from the volume
  capability for every open (`service.rs` lines 13-17: the rights never
  exceed the parent's, and revoking the parent closes the file). The
  derivation chain exists, but no step in it narrows the reach to a part of
  the tree.
- `landlock_create_ruleset` (444), `landlock_add_rule` (445) and
  `landlock_restrict_self` (446) answer `ENOSYS`.
- So a process that may write its own data may also read every file of the
  RAM root, Sovereign AI's API keys (`/etc/sovereign-ai/keys`) included.

**Why Sovereign OS needs it.**
- `virtue-compat` runs a third-party binary.
- That binary's model-directed shell tool runs arbitrary commands.
- It must reach only its own home and program tree, the musl loader, the
  certificates, the resolver files and `/tmp`, and nothing of Sovereign's
  state.

**Proposed change.** Two layers, so that the kernel's native model stays the
authority and Linux programs keep the Linux API.
1. **The Cherubim: directory-scoped volume capabilities.** `cherub-cap`
   derives an `Object::Volume` capability *scoped to a directory object*,
   with a subset of the rights, as every derivation attenuates.
   - `cherub-fs` checks the scope on every path resolution and open: the
     target must lie beneath the scope's directory, `..` never leaves it, and
     `rename`/`link` across scopes answer `EXDEV`.
   - Files opened through a scoped capability derive from it, so revoking it
     closes them.
   - A process may hold several scoped capabilities; access is allowed when
     one of them covers the path with the rights asked for.
   - `PR_AETHERION_CAPS` `LIST` shows the scope, and `RESTRICT` can replace
     the whole-volume capability by a set of scoped ones.
2. **The Virtues: Linux's Landlock ABI on top.**
   - `landlock_create_ruleset`/`add_rule` (`LANDLOCK_RULE_PATH_BENEATH`)
     collect directory and rights pairs, with Linux's ABI 1-3 file-system
     rights (read, write, execute, make, remove, refer, truncate) mapped onto
     READ/WRITE/EXECUTE.
   - `landlock_restrict_self` makes the process's volume capability that set
     of directory-scoped derivations. It is irreversible (`no_new_privs`
     semantics), inherited by children and across `execve`, and a second
     restriction can only narrow.
   - Paths with no rule are refused with `EACCES`.
   - `LANDLOCK_ACCESS_NET_*` (ABI 4) is optional, because the provider in
     PUI-27 already sees every connection.

**How to accept.**
- A process restricted to `/home/test` cannot open `/etc/sovereign-ai/keys`
  (`EACCES`) and can create files under `/home/test`.
- `..` out of the scope and `rename` across scopes are refused.
- Its children are restricted too.
- A second `landlock_restrict_self` can only narrow the access.
- `PR_AETHERION_CAPS` `LIST` shows the scoped capabilities.
- Revoking the personality's volume capability still reaches every file
  opened through a scoped one.

### PUI-36: The console terminal types nothing for arrows, Home/End, Delete or F-keys

**Observed (`73694ec`).**
- The console's typed bytes come from `seraph_usb::hid::typed`/`ascii`
  (`seraph-usb/src/hid.rs` lines 117-160): letters, digits, punctuation,
  Enter, Backspace, Tab, Esc and the Ctrl characters.
- Every other key gives `None`: the arrows, Home/End, Insert/Delete,
  PgUp/PgDn and F1-F12. It reaches evdev but never the terminal, so
  `/dev/console` cannot carry a line editor's cursor keys.
- Alt sends no `ESC` prefix.

**Why Sovereign OS needs it.** `sovereign-sh` gains line editing (cursor
movement, history) for the desktop terminal, where the terminal emulator
produces the sequences. The console shell is the recovery path and must edit
lines the same way.

**Proposed change.** Linux's console keymap for those keys, typed through the
console's line discipline:
- `ESC [ A/B/C/D` for the arrows (`ESC O A..D` while the application asks for
  cursor-key mode with `ESC [ ? 1 h`);
- `ESC [ 1~`/`4~` (or `H`/`F`) for Home/End;
- `ESC [ 2~`/`3~`/`5~`/`6~` for Insert/Delete/PgUp/PgDn;
- `ESC [ [A..E` and `ESC [ 17~...` for F1-F12, as Linux's console does;
- Alt+key as `ESC` + key.

In canonical mode with `ECHOCTL` the `ESC` echoes as `^[`, as it does today.

**How to accept.** In raw mode the console reads `1b 5b 41` for Up and `1b 5b
33 7e` for Delete. A program in canonical mode sees them inside the line, as
on Linux.

### Comment for #27c (the persistent data volume; posted on #27 on 2026-12-15)

Sovereign's Phase 5 will keep `/var/lib/virtue-compat` on #27c's volume:
the installed `claude`, its versions, and the OAuth refresh token of a Claude
subscription. Three requests while #27c is still being designed:
1. **A fixed mount point** named in the ABI document (proposal: `/data`).
   Ring 3 has no `mount(2)` and AetherionFS has no links, so Ring 3 cannot
   place it itself.
2. **Its own capability kind**, so that `dominion-init` and the launcher can
   grant the data volume to compat programs alone.
3. **Encryption at rest.** The stick is removable, and the volume holds
   long-lived sign-in tokens. Proposal: a passphrase typed at boot (Argon2id
   to a volume key, AES-256-XTS or a per-block AEAD with `cherub-crypto`).
   Otherwise say that it is out of scope, so that Sovereign documents the
   risk.

## PUI-32: `pwritev2` is `ENOSYS`, so every musl `pwrite` is refused first

**Priority:** P3 (nothing fails; the console log fills).
**Status: fixed in v4.2.0** (`abafa65`, ZeroAetherion/Aetherion#36 closed;
`compat-probe`'s `pwritev2` row is `ok` on the guest). Filed 2026-12-15 (found 2026-12-15 by the `[logs]` stage on
`v4.1-hardening`, `73694ec`; filed only with the user's approval).

**Observed.** The first in-place write of a `SOVLOGS` record file
(`raphael-flight-angel`, Rust `FileExt::write_all_at`) logs
`linux: pid 3 (raphael-flight-): system call 328 not implemented (ENOSYS)`,
then succeeds. The line appears once per boot: the personality logs only
the first refusal of each system call number (`syscalls.rs` lines
887-892) and counts the rest. The musl that Rust's `x86_64-unknown-linux-musl` target
bundles (pinned toolchain `nightly-2026-12-10`) implements `pwrite()` as
`pwritev2(fd, iov, 1, off, RWF_NOAPPEND)` (syscall 328, flag `0x20`) and
falls back to `pwrite64` on `ENOSYS` or `EOPNOTSUPP` (read from the
disassembly of a static musl binary). So every `pwrite` of every musl
program costs a refused system call (two system calls instead of one), and
the boot log carries one misleading `not implemented` line. The musl
`claude` calls `preadv2` (327) as well.

**Proposed change.** `virtue-linux` implements `pwritev2` and `preadv2`
(327) as Linux does for flags 0 and `RWF_NOAPPEND` (on a file opened
`O_APPEND`, write at the given offset), and returns `EOPNOTSUPP` for flags
it does not support. `RWF_HIPRI`, `RWF_DSYNC`/`RWF_SYNC` and `RWF_NOWAIT`
can be `EOPNOTSUPP` at first (musl falls back on it too).

**How to accept.** A static musl program's `pwrite` makes one system call
and logs no `not implemented` line, and Sovereign OS's `[logs]` stage log
has none.

**Sovereign side.** Nothing to change: the fallback works, and the guest
log line is the only symptom. No Ring-3 workaround (such as calling the
system call directly).

## PUI-33: `MemTotal` counts the physical address span, not RAM

**Priority:** P3 (nothing fails; every memory figure Ring 3 shows is too
high).
**Status: fixed in v4.2.0** (`1df5101`, ZeroAetherion/Aetherion#37 closed),
to confirm on the 9800X3D (QEMU's RAM has no hole to over-count). Filed 2026-12-15 (found 2026-12-15 by the 9800X3D's flight
records on `v4.1-hardening`, `73694ec`; filed only with the user's
approval).

**Observed.** The 9800X3D has 32 GiB of RAM (34359738368 bytes, as Windows'
`Win32_PhysicalMemory` reports on the same machine). On both bare-metal
boots, `/proc/meminfo` said `MemTotal` = 34046 MiB, about 1278 MiB more
than is installed; the bare-metal probe only divides the kernel's kB by
1024. In the kernel, `aetherion-kernel/src/linux.rs` `system()` (line 229)
sets `mem_total` to `cherub_mm::frames()`'s `bitmap().capacity() * 4096`,
and `capacity()` (`cherub-mm/src/frame_alloc.rs` line 60) is the number of
frames the bitmap *tracks* (`words.len() * 64`). The bitmap spans physical
address 0 up to `top_of_ram` (`cherub-mm/src/lib.rs` line 125: the exclusive
end of the highest usable or reclaimable range). So the total counts the
PCI/MMIO hole below 4 GiB (whose RAM the firmware remaps above 4 GiB, which
on this AM5 board is about 1.25 GiB), firmware-reserved ranges and the
rounding to 64 frames as memory. `procfs.rs` (line 83) prints it as
`MemTotal`, and `sysinfo(2)`'s `totalram` (`syscalls.rs` line 742) reports
the same figure. `MemFree`/`MemAvailable` come from `free_frames()` and look
right (31678 MiB available after boot).

**Why Sovereign OS needs it.** The bar's RAM tray, Monitor, the Workload
Decks' hardware profile and the bare-metal probe show the kernel's
figures: the machine appears to have 33.2 GiB, and "used" (total minus
available) is about 1.25 GiB higher than it is.

**Proposed change.** Count usable frames, not the span: `MemTotal` and
`totalram` = the usable (plus reclaimed) ranges of the memory map, as
Linux's `totalram_pages` (which also leaves out memory the kernel reserved
for itself). The bitmap can keep spanning `top_of_ram`.

Also seen on QEMU (2026-12-15): a guest with 4 GiB (`-m 4G`, which QEMU
splits into RAM below the 4 GiB hole and RAM above it) reports about
5600 MiB.

**How to accept.** On the 9800X3D, `MemTotal` is at most 32768 MiB (Linux
on the same machine reports about 31 GiB); a QEMU guest with `-m 2G`
reports at most 2048 MiB; a host test on a memory map with a hole below
4 GiB.

**Sovereign side.** Nothing to change: Ring 3 shows what the kernel
reports. No Ring-3 correction (such as subtracting a guessed hole).

## PUI-38: `F_GETLK` never reports `F_UNLCK`, so SQLite WAL databases never open

**Priority:** P0 (Sovereign Browser cannot load claude.ai, so `claude`'s
sign-in through the browser cannot finish). **Status: fixed in v4.2.0**
(`db7c799`: POSIX and OFD record locks, `F_GETLK` answers `F_UNLCK`;
`compat-probe`'s `getlk-unlocked` and `lock-conflict` rows are `ok` on the
guest; claude.ai in Sovereign Browser is to re-check on the guest and the
9800X3D). Filed 2026-12-16 as ZeroAetherion/Aetherion#38,
`[v4.1.1] F_GETLK never reports F_UNLCK: SQLite WAL databases never open`
(it may fold into v4.2.0 if no 4.1.1 patch release is planned).

Found during Sovereign-OS Phase 5 M1, loading `https://claude.ai/login` in
Sovereign Browser (Servo) on the guest and on the 9800X3D.

**Observed.** `virtue-linux/src/syscalls.rs` `fcntl()` (line 988) answers
every record-lock command with 0 and does nothing:
`5..=7 | 36..=38 => 0, // record locks: no contention to arbitrate`.
For `F_SETLK`/`F_SETLKW` that is a consistent answer while no lock is ever
refused, but `F_GETLK` (5) and `F_OFD_GETLK` (36) must also *say* there is
no conflict: Linux writes `l_type = F_UNLCK` into the caller's
`struct flock` when nothing conflicts (fcntl(2)). Aetherion leaves the
structure as passed in, so the caller reads back the lock type it asked
about and concludes that another process holds that lock.

A probe (static musl, run on the guest, identical on the host):

| Check | Linux 6.6 | Aetherion v4.1.0 |
|---|---|---|
| `F_GETLK` (`l_type = F_WRLCK`) on a byte nobody locked | ret 0, `l_type` = `F_UNLCK` (2) | ret 0, `l_type` = `F_WRLCK` (1) |
| `F_SETLK` write lock | ret 0 | ret 0 |
| a child's `F_GETLK` on the parent's locked byte | `F_WRLCK`, `l_pid` = parent | `F_WRLCK` (the input, unchanged) |
| `MAP_SHARED` of the file: store, then `pread` / `pwrite`, then load / second mapping / a child's store | all coherent | all coherent |

**Why it matters.** SQLite's Unix VFS opens a WAL database's `-shm` index
with `unixLockSharedMemory()`: it asks `F_GETLK` about the DMS byte with
`l_type = F_WRLCK` and only initialises the index when the answer is
`F_UNLCK`; any other answer is `SQLITE_BUSY`. SQLite then retries for
about ten seconds and fails with `SQLITE_PROTOCOL` ("locking protocol").
Servo keeps `localStorage` in SQLite in WAL mode (`components/storage`,
`PRAGMA journal_mode = WAL`), so on Aetherion every `localStorage` access
blocks the page's script thread for about ten seconds and then finds no
storage. claude.ai's sign-in page touches `localStorage` early: on the guest
the page never paints, no further request leaves and Servo logs
`storage::webstorage: Failed to get storage environment: SqliteFailure(...
FileLockingProtocolFailed ..., "locking protocol")` eleven seconds after the
page's first requests. The same binary on Linux paints in 0.2 s and
finishes in 0.7 s. Any program using SQLite in WAL mode (the default for
many) hits the same wall.

**Proposed change.** Real POSIX record locks in the Linux personality,
as Linux has them:
- `F_SETLK`/`F_SETLKW`/`F_GETLK` per process (locks of one process never
  conflict with each other; split and merge ranges; released on any close
  of the file by that process and at exit), `F_OFD_*` per open file
  description (released on its last close);
- `F_GETLK` writes back `F_UNLCK` when nothing conflicts, else the first
  conflicting lock (`l_type`, `l_start`, `l_len`, `l_pid`, -1 for an OFD
  lock);
- `F_SETLK` answers `EAGAIN` on conflict; `F_SETLKW` blocks (interruptible,
  `EDEADLK` for a simple deadlock cycle).

The minimum that unblocks SQLite in one process is `F_GETLK` writing back
`F_UNLCK`, but two processes sharing a WAL database without real locks
would corrupt it, so the whole of it belongs in the kernel.

**How to accept.** The probe's lines match Linux's; a host test of the
lock table (ranges, merge/split, per-process vs OFD, release on close and
exit, `EAGAIN`, `F_SETLKW` wake-up); on the guest, Sovereign Browser loads
`https://claude.ai/login` (it paints and its load completes) and Servo logs
no `webstorage` failure.

**Sovereign side.** Nothing to change: no Ring-3 workaround (such as an
in-memory `localStorage` or another journal mode in the browser). No
smoke step loads claude.ai today, so nothing needs a `TODO(PUI-38)` gate;
the 9800X3D run after the fix checks it.

## PUI-39: `prctl(PR_SET_NO_NEW_PRIVS)` answers `EINVAL`, so no Landlock user can restrict itself

**Status: fixed in v4.2.1** (`5160b84`, pinned 2026-12-17;
ZeroAetherion/Aetherion#39 closed): a per-process flag, kept by `fork` and
`execve`, `NoNewPrivs:` in `/proc/<pid>/status`; `landlock_restrict_self`
still does not require it (every process is uid 0 with `CAP_SYS_ADMIN`'s
standing, as Linux allows). `compat-probe`'s `landlock-scope` is `ok` on the
guest and `virtue-compat run` confines (`scope::LANDLOCK`). Filed
2026-12-17 for v4.2.1 (found 2026-12-16 by `compat-probe` on the v4.2.0 pin). Title:
`[v4.2.1] prctl(PR_SET_NO_NEW_PRIVS) answers EINVAL, so no Landlock user can restrict itself`.
`compat-probe`'s `landlock-scope` row names it (`PUI-39 #39`).

Found during Sovereign-OS Phase 5 M1, on Aetherion v4.2.0 (`0562f48`).

**Observed.** On the QEMU guest, `compat-probe`'s `landlock` check reads
Landlock ABI 3 (`landlock_create_ruleset(NULL, 0, VERSION)`), but its
`landlock-scope` check stops at `prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0)`:
`EINVAL`. `virtue-linux/src/syscalls.rs` `prctl` has no arm for 38
(`PR_SET_NO_NEW_PRIVS`) or 39 (`PR_GET_NO_NEW_PRIVS`), so both fall through
to `_ => Err(EINVAL)`. `landlock_restrict_self` does not ask for it
(`landlock.rs`), which is why the kernel's own `nt-test landlock` passes:
it never calls the `prctl`.

**Why it matters.** Linux refuses `landlock_restrict_self` with `EPERM`
unless the thread has `no_new_privs` (or `CAP_SYS_ADMIN`), so every
Landlock user sets it first and treats a failure as fatal: the `landlock`
crate's `RulesetCreated::restrict_self` (`set_no_new_privs` defaults to
on), sandboxes built on it, and Sovereign OS's own `virtue-compat run`,
which confines the Linux AI CLIs beneath their home before it execs them
(PUI-35's purpose). Today each stops at the `prctl` with `EINVAL`, before
it reaches the Landlock call that would work.

**Proposed change.** `prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0)` sets a
per-process flag and answers 0 (any other argument: `EINVAL`, as Linux);
it is inherited across `fork`/`clone` and `execve` and never cleared.
`prctl(PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0)` answers 0 or 1. Aetherion has no
set-uid programs or file capabilities, so the flag changes nothing else;
`landlock_restrict_self` may keep not requiring it (a documented
deviation, as the capability model already makes the restriction
irreversible), or require it as Linux does (`EPERM` otherwise).

**Acceptance.** A host test: the flag is 0, set to 1 and read back,
inherited by a forked child and kept across `execve`, bad arguments
`EINVAL`; `nt-test landlock` sets it before its first
`landlock_restrict_self`; Sovereign OS's `compat-probe` `landlock-scope`
answers `ok` on the guest.



## PUI-40: `waitid` is `ENOSYS`, so brush runs no external command

**Status: fixed in v4.2.2** (`6fba018`, pinned 2026-12-17; `compat-probe`'s
`waitid` row `ok` and brush running external commands on the guest). Filed
2026-12-17 as ZeroAetherion/Aetherion#40 (the user's approval), titled
`[v4.2.2] waitid is ENOSYS, so brush (bash for the Linux AI CLIs) runs no external command`.
`compat-probe`'s `waitid` row names it (`PUI-40 #40`, a gap on v4.2.1, `ok` on v4.2.2).

Found during Sovereign-OS Phase 5 M1, on Aetherion v4.2.1 (`f7fd3d9`), by
the QEMU smoke test's first Landlock-confined run of brush.

**Observed.** brush 0.5.0 (`reubeno/brush`, MIT), the shell
`virtue-compat` gives programs as `bash` (`SHELL`, `CLAUDE_CODE_SHELL`),
runs builtins, but its first external command ends the shell:

```
linux: pid 287 (tokio-rt-worker): system call 434 not implemented (ENOSYS)
linux: pid 287 (tokio-rt-worker): system call 247 not implemented (ENOSYS)
error: platform error: system error: ENOSYS: Function not implemented
```

`virtue-linux/src/syscalls.rs` has `wait4` (`nr::WAIT4`, line 915; the
handler at line 1974) but no arm for 247 (`waitid`) or 434 (`pidfd_open`),
so both fall through to `_ => Err(ENOSYS)` (line 1107). The fatal one is
`waitid`: brush-core 0.6.0 (`src/sys/unix/signal.rs`,
`poll_for_stopped_children`) polls every job with
`waitid(P_PID, pid, &info, WSTOPPED | WNOHANG)` (nix's `waitid`) after it
starts it and treats any error but `ECHILD` as fatal. `pidfd_open` is not:
tokio 1.54's process reaper (`process/unix/pidfd_reaper.rs`) remembers an
`ENOSYS` and falls back to `SIGCHLD`, which v4.2.0 delivers.

**Why it matters.** Claude Code runs every Bash tool call through the
shell named by `CLAUDE_CODE_SHELL` (brush: no GNU bash on any image, the
user's decision), and Gemini CLI does the same, so neither can run a
command. Any other program that waits with `waitid` (Python's
`os.waitid`, Go's `os.Process.Wait` on Linux, which uses `waitid` with
`WNOWAIT` before `wait4`) stops the same way.

**Proposed change.** `waitid(idtype, id, infop, options, rusage)` as Linux
has it, on the same child bookkeeping as `wait4`:
- `idtype` `P_ALL` (0), `P_PID` (1), `P_PGID` (2; `id` 0 = the caller's
  group); `P_PIDFD` (3) only with `pidfd_open`, else `EINVAL`;
- `options`: at least one of `WEXITED` (4), `WSTOPPED` (2), `WCONTINUED`
  (8), plus `WNOHANG` (1) and `WNOWAIT` (0x01000000, report without
  reaping); anything else `EINVAL`;
- `infop` filled as Linux does: `si_signo` `SIGCHLD`, `si_code`
  `CLD_EXITED` / `CLD_KILLED` / `CLD_DUMPED`, `si_pid`, `si_uid` 0,
  `si_status` (the exit code or the signal); with `WNOHANG` and nothing to
  report, answer 0 with `si_pid` 0 (and `si_signo` 0);
- `ECHILD` when no child matches; blocking like `wait4` otherwise
  (interrupted by a handled signal: `EINTR`); `rusage` as `wait4` fills it.

Aetherion has no job control (stop signals kill), so `WSTOPPED` /
`WCONTINUED` have nothing to report and only make the call valid. Optional,
P3: `pidfd_open` (434) with `PIDFD_NONBLOCK`, pollable for the child's exit
(tokio, Bun and libuv prefer it but fall back without it).

**Acceptance.** Host tests: `P_PID` with `WSTOPPED | WNOHANG` on a running
child answers 0 and `si_pid` 0; `WEXITED` reaps it with `CLD_EXITED` and the
exit code; `WNOWAIT` leaves it for a later `wait4`; a killed child reports
`CLD_KILLED` and the signal; `P_PGID`, `P_ALL`, `ECHILD`, `EINVAL` for bad
`idtype`/`options`. On the guest: Sovereign OS's `compat-probe` `waitid`
row answers `ok`, and `bash -c 'cat /etc/hosts'` (brush) prints the file.

## PUI-41, PUI-42, PUI-43: Wine 11's pure WoW64 (closed in v4.3.0)

**Status:** closed in Aetherion v4.3.0 (`0b6aa48`, tag object `ab85b87`),
pinned 2026-12-19. Drafted in `docs/phase5-m2-wine-preflight.md`; the
shipped interface is `kernel/aetherion/docs/abi/aetherion-compat.md`.

- **PUI-41** (P0): 32-bit user code on Linux's selectors (`0x23`, `0x2b`,
  `0x33`), `set_thread_area`/`get_thread_area` TLS slots 12-14,
  `modify_ldt` with 32-bit data descriptors only, `int $0x80` for the i386
  calls pure WoW64 makes, `REG_CSGSFS` signal frames, compat `SYSCALL` as
  `SIGILL`, `SYSENTER` as a fault.
- **PUI-42** (P1, decision D-W1): capability kind 15 (`WX_COMPAT`, EXECUTE)
  and `prctl(PR_AETHERION_WX, ENABLE)` (`0x5043_0002`): private W+X
  mappings for a process that opted in; refused under MDWE, gone at
  `execve`, never in a default child scope; Ring-0 W^X unchanged. Sovereign
  OS passes kind 15 only along the session's line to `virtue-compat run
  wine` (`sovereign_sdk::caps::wx`).
- **PUI-43** (P1): 64 GiB of private memory and 64 GiB of clean file pages
  per process, a frame reserve Ring 3 never gets, Linux's OOM kill.

## PUI-47: `statfs` reports no blocks, so no program can see free space (ZeroAetherion/Aetherion#41)

**Status: fixed in v4.3.1** (`5a71a0a`, pinned 2026-12-19): `stat -f /`
on the guest reports 163840 blocks of 4096 bytes, 38030 free. Filed
2026-12-19 as ZeroAetherion/Aetherion#41 (closed 2026-12-19), P2, found
while wiring Phase 5 M2's Wine prefixes.

**What happens.** `statfs` (137) and `fstatfs` (138) in `virtue-linux`
(`crates/virtue-linux/src/syscalls.rs`, the `nr::STATFS | nr::FSTATFS` arm)
fill only `f_type` (`0x48544541`), `f_bsize`, `f_namelen` (255) and
`f_frsize`: `f_blocks`, `f_bfree`, `f_bavail`, `f_files` and `f_ffree` are
0 for every file system, the RAM root and `/data` (SOVDATA) alike. `df`
shows 0 bytes, and a program asking `statvfs` whether there is room sees a
full disk.

**Why it matters.** `virtue-compat run wine` puts a new Wine prefix (about
150 MiB once `wineboot --init` filled it) on the encrypted `/data` only
when `/data` has at least 256 MiB free (`virtue_compat::wine::DATA_MIN_FREE`),
so a small data volume never fills up with a prefix. Without free-space
figures it cannot tell, and every new prefix stays on the RAM root (gone
at power-off) even on a large `/data` (logged `virtue-compat: /data does
not report its free space (PUI-47, #41): prefix NAME on the RAM root`).
Installers (Wine's, Steam's) and package managers check free space the same
way before they write.

**Proposed change.** Fill the counts as Linux does, from the mounted
volume: `f_blocks` = the volume's size in `f_frsize` units, `f_bfree` = its
free blocks, `f_bavail` = `f_bfree` (no reserved blocks), `f_files` /
`f_ffree` = object-table slots in use / free (or 0 / 0 if AetherionFS has
no such limit), `f_fsid` per volume, `f_flags` with `ST_RDONLY` for a
read-only mount; the RAM root reports its RAM-backed capacity.

**Acceptance.** Host test: `statfs` on a volume of N blocks with M free
answers `f_blocks` N and `f_bavail` M, both before and after a file of K
blocks is written (M - K). On the guest: `df /data` (coreutils, in the
`virtue-compat` tree) shows SOVDATA's size and free space; Sovereign OS's
`sovereign_sdk::sysinfo::space("/data")` answers `Some`, and `virtue-compat
run wine` places a new prefix on a 1 GiB `/data`.

## PUI-48: `mmap(MAP_SHARED)` of an open but unlinked file fails with `ENOENT`, so no Wine process starts (ZeroAetherion/Aetherion#42)

**Status: fixed in v4.3.1** (`e8bcd29`, pinned 2026-12-19): on the guest
`usdprobe` passes all eight cases and every Wine process starts (the next
gap is PUI-50). Filed 2026-12-19 as ZeroAetherion/Aetherion#42 (closed
2026-12-19), **P0 for Phase 5 M2** (Wine 11 on Aetherion), found by the first live boot
of Sovereign Wine `v0.1.0-m2a` on Aetherion v4.3.0. Sovereign Wine takes no
workaround (the user's decision of 2026-12-19): the kernel fixes it.

**What happens.** A process opens a regular file on the volume, unlinks it
and keeps the descriptor (the usual "anonymous temporary file"). `read`,
`write`, `fstat` and `ftruncate` on it work, but `mmap(..., MAP_SHARED, fd,
0)` answers `ENOENT`. A shared mapping goes through the file's shared cache,
and `cache_for` (`crates/virtue-linux/src/shm.rs`, line 466) builds that cache
with a **second open of the file by its path** (`FsJob::Open { path, flags:
RDWR, .. }`) for the personality's own read-write handle. An unlinked file
has no path, so the job fails and `mmap` returns its `ENOENT`. If another file
had been created at that path since, that file would be opened instead (a
cache of the wrong object). The read-only private path already handles this:
`map_file_backed` (`syscalls.rs`) checks that the object at the path is still
the descriptor's (`st.obj != obj`) and otherwise copies through the descriptor.

**Why it matters.** wineserver backs every section (`NtCreateSection`, the
user shared data page, every mapped image's shared part) with a file it makes
in its server directory, grows and then unlinks at once (`server/mapping.c`
`create_temp_file`), and passes the descriptor to its clients. The first thing
every Wine process does (`dlls/ntdll/unix/virtual.c`
`virtual_map_user_shared_data`) is `mmap(0x7ffe0000, 4096, PROT_READ,
MAP_SHARED | MAP_FIXED, fd, 0)` of the USD section. On Aetherion that fails,
so `wineboot --init` and every program stop before their first instruction.
With `WINEDEBUG=err+all` natively: `0024:err:virtual:virtual_map_user_shared_data
failed to remap the process USD: 0`. Under `virtue-compat run wine` on
v4.3.0 (Intel VT-d, 4 GiB), the 64-bit and 32-bit test programs and both
W^X test programs exit silently, and `wineboot --init` fails with exit
status 1. Because no client gets far enough to create a sync object, NT sync
(`/dev/ntsync`) and the W^X opt-in (kind 15, PUI-42) cannot be shown working
in Wine until this is fixed.

**Reproducer** (`usdprobe`, a static musl C program, kept outside the
repository: create a 4 KiB file in a directory, write a marker, then map it
in each of these ways):

| Case | Linux 6.18 | Aetherion v4.3.0 |
|---|---|---|
| shared, file still linked, anywhere | ok | ok |
| shared, unlinked, anywhere | ok | `ENOENT` |
| shared, unlinked, `MAP_FIXED` at `0x7ffe0000` (empty) | ok | `ENOENT` |
| anonymous rw at `0x7ffe0000` | ok | ok |
| shared, unlinked, `MAP_FIXED` over that anonymous mapping | ok | `ENOENT` |
| `PROT_NONE` reservation at `0x7ffe0000` | ok | ok |
| shared, unlinked, `MAP_FIXED` over the reservation | ok | `ENOENT` |
| shared, unlinked, `MAP_FIXED` over a high reservation | ok | `ENOENT` |

**Proposed change.** Build the shared cache from the descriptor's own
object rather than its path: the personality takes its read-write handle
from the open file description (a duplicate of its volume capability, or a
reopen by object id), never through a name. A description opened read-only
keeps `MAP_SHARED` with `PROT_WRITE` refused with `EACCES`, as Linux does.
The cache then lives as long as its mappings, even after the last name and
the last descriptor are gone, and its write-back goes to that object (whose
blocks are freed when the last holder drops it). The same rule for every
path-based reopen in the personality: `memfd`s already work; a hard-linked
file whose first name was removed (`FEATURE_HARDLINK`) must map too.

**Acceptance.** Host tests: a file opened, unlinked and mapped `MAP_SHARED`
reads its bytes; a write through the mapping is seen by `pread` on the
descriptor and by a second process mapping the descriptor passed over
`SCM_RIGHTS`; the cache survives `close` of the last descriptor while it is
mapped; a new file created at the old path is not the one mapped; a
read-only descriptor refuses `PROT_WRITE`. On the guest: every `usdprobe`
row `ok`; under Sovereign OS `virtue-compat run wine`, `wineboot --init`
makes the prefix, the 64-bit and 32-bit `hello` programs print their line,
and the two W^X test programs return 42, with wineserver holding
`/dev/ntsync` (`/proc/PID/fd`).

## PUI-49: `lstat` of `/proc/self`, `/proc/self/exe` and `/proc/self/cwd` reports no symbolic link (ZeroAetherion/Aetherion#43)

**Status: fixed in v4.3.1** (`1b702d5`, pinned 2026-12-19): on the guest
`ls -ld` shows `lrwxrwxrwx` for `/proc/self`, `/proc/self/exe` and
`/proc/self/cwd`, and `realpath`/`readlink -f /proc/self/exe` print the
program's path. Filed 2026-12-19 as ZeroAetherion/Aetherion#43 (closed
2026-12-19), P2, found on the same Wine boot (Aetherion v4.3.0). Nothing is blocked
today: `virtue-compat` starts Wine by its full path.

**What happens.** On Linux, `/proc/self`, `/proc/PID/exe`, `/proc/PID/cwd`
and `/proc/PID/fd/N` are symbolic links to `lstat`. In `virtue-linux` only
`fd/N` is: `procfs::lookup` (`crates/virtue-linux/src/procfs.rs`, from line
228) answers `/proc/self` as a directory (it opens as one), `exe` as a
regular file carrying its target's inode and size, and `cwd` as a directory.
`readdir` already lists all three as links (lines 72 and 161) and `readlink`
resolves them (`/proc/self` -> the pid, `exe` -> the program's path), so the
answers disagree. On the guest:

```
readlink /proc/self/exe:    /usr/lib/virtue-compat/bin/arch
readlink -f /proc/self/exe: /proc/self/exe
realpath /proc/self/exe:    /proc/self/exe
readlink /proc/self:        56
drwxr-xr-x 1 root root        0 Jan  1  1970 /proc/self
-rwxr-xr-x 1 root root 13681760 Jan  1  1970 /proc/self/exe
```

(uutils coreutils 0.13.0, the tree's `ls`; Linux answers the target for both
`readlink -f` and `realpath`, and `lrwxrwxrwx` for both lines of `ls -l`.)

**Why it matters.** Every resolver that decides with `lstat` whether a
component is a link (uutils' `realpath`/`readlink -f`, Rust's own path
walkers, `find -L`, Python's `os.path.realpath`) leaves `/proc/self/exe`
unresolved, so a program that finds its own directory that way finds
`/proc/self`. Wine's loader looks for `ntdll.so` beside its real path; on
Aetherion it falls back to `argv[0]`, so `wine` started by a bare name from
`PATH` fails with `wine: could not load ntdll.so: (null)` (by its full path it
works). Node, Bun and Electron-style launchers locate their resources the same
way.

**Proposed change.** `lookup` with no-follow semantics (`lstat`,
`fstatat(AT_SYMLINK_NOFOLLOW)`, `statx` with it) answers `S_IFLNK` (`0777`,
size = the target's length, as Linux) for `/proc/self`, `/proc/thread-self` if
served, and `/proc/PID/{exe,cwd,root}`; `stat` (following) keeps answering the
target's metadata (a directory for `self` and `cwd`, the program's file for
`exe`). Opening through them is unchanged.

**Acceptance.** Host test: `lstat` of each answers `S_IFLNK` with the
target's length as its size, `stat` of each its target, `readdir` and
`lstat` agree. On the guest: `readlink -f /proc/self/exe` and `realpath
/proc/self/exe` print the program's path, `ls -ld /proc/self` shows
`lrwxrwxrwx ... /proc/self -> PID`, and `wine` run by its bare name under
`virtue-compat run wine` finds `ntdll.so`.

## PUI-50: A `MAP_PRIVATE` file mapping never sees the file change, so Wine 11 registers no window class (ZeroAetherion/Aetherion#44)

**Status: fixed in v4.3.2** (`f726178`, pinned 2026-12-19): on the guest
`privprobe` says `seen` for all six cases, `wineboot --init` makes a full
prefix and the four test programs pass (see the v4.3.2 paragraph above).
Filed 2026-12-19 as ZeroAetherion/Aetherion#44 for v4.3.2,
**P0 for Phase 5 M2** (Wine 11 on Aetherion). Found on 2026-12-19 by the
first Wine boot on Aetherion v4.3.1 (`710835b`), once PUI-48's fix let every
Wine process start. Sovereign Wine takes no workaround (the user's decision
of 2026-12-19): the kernel fixes it.

**What happens.** On Linux a private file mapping shares the file's page
cache until the process writes a page (copy-on-write per page): a page it
has not written shows the file as it is now, including changes made later
through another process's `MAP_SHARED` mapping or by `write(2)`. On
Aetherion a `MAP_PRIVATE` mapping is a copy taken at `mmap` time
(`virtue-linux/src/syscalls.rs`, `mmap`): of the file's shared cache when
one exists ("a private mapping of a cached file copies the cache",
`shm_mmap(.., shared = false, ..)`), else of the file's bytes, read now
(writable) or page by page from the personality's own handle (read-only,
`map_file_backed`). None of them sees a later change. `privprobe` (a
scratch probe, never committed: a file mapped `MAP_SHARED` by one process,
`MAP_PRIVATE` by a forked one, which then waits while the first writes a
marker at offset 4112, through its mapping or by `pwrite`, then reads its
view), on the guest:

| File | Private view | Changed by | Linux 6.18 (WSL2) | Aetherion v4.3.1 |
|---|---|---|---|---|
| unlinked | `PROT_READ \| PROT_WRITE` (Wine's read-only view) | the other process's `MAP_SHARED` | seen | **not seen** |
| unlinked | `PROT_READ` | the other process's `MAP_SHARED` | seen | **not seen** |
| unlinked | `PROT_READ` | `pwrite` | seen | **not seen** |
| named | `PROT_READ \| PROT_WRITE` | the other process's `MAP_SHARED` | seen | **not seen** |
| named | `PROT_READ` | the other process's `MAP_SHARED` | seen | **not seen** |
| named | `PROT_READ` | `pwrite` | seen | **not seen** |

**Why it matters.** Wine 11 keeps the window manager's shared state (the
desktop, each thread's message queue, window classes) in one section,
`\KernelObjects\__wine_session`: `wineserver` creates it as an unlinked
temporary file, maps it `MAP_SHARED` read-write and writes each object into
it (`server/mapping.c`, `set_session_mapping`, `alloc_shared_object`); every
Wine process maps it once, read-only, at start (`dlls/win32u/winstation.c`,
`shared_session_init`, `map_shared_session_block`) and then finds each new
object in that view by offset and id. A read-only section view is mapped
`MAP_PRIVATE` on Linux, on purpose (`dlls/ntdll/unix/virtual.c`,
`map_file_into_view`: "changes to the file are not guaranteed to be visible
in read-only MAP_PRIVATE mappings, but they are on Linux so we take
advantage of it"). On Aetherion the view holds the section as it was when
the process started, so every object `wineserver` creates later is missing:

```
002c:warn:winstation:find_shared_session_object Session object id doesn't match expected id 1
002c:err:class:NtUserRegisterClassExWOW Failed to get shared session object for window class
002c:err:win:get_desktop_window failed to create desktop window
```

No window class registers, `explorer.exe /desktop` never creates the desktop
(it stays blocked, and each Wine process that needs the desktop starts
another one: 80 to 100 of them per `wineboot`; under NT sync the objects held
by `wineserver` reach its 1024-descriptor limit, then `c000011f`,
`STATUS_TOO_MANY_OPENED_FILES`), setupapi's `InstallHinfSection` never
completes, so `wineboot --init` exits 31 (under `virtue-compat run wine`) or
53 (natively) with a 10.5 KB `system.reg` and an empty
`C:\windows\system32`, and every Windows program then stops at `wine: could
not load kernel32.dll, status c0000135` (exit 53): `hello64.exe`,
`hello32.exe`, `wx64.exe` and `wx32.exe` alike. The same happens without NT
sync and without the W^X opt-in (Wine started by the tree's brush, off the
line), so neither is involved.

**Proposed change.** A private mapping of a volume file shares the file's
pages until the process writes one, as on Linux: a read fault maps the
file's current page (the shared cache's when the file has one; a file
without a cache gets one as soon as it is both privately mapped and
changed, by `write`/`pwrite`/`ftruncate` or a `MAP_SHARED` mapping), and the
first write to a page copies it for that process alone (later changes to
the file no longer show in that page). Pages past the end of the file stay
as Linux has them (`SIGBUS` beyond the last page). Executable private
mappings (ELF segments) may keep today's behaviour if the kernel's W^X model
needs it, as long as read-only and read-write data mappings follow the file.

**Acceptance.** Host test: a file mapped `MAP_SHARED` by one process and
`MAP_PRIVATE` (read-only, and read-write without writing) by another sees a
change made afterwards through the shared mapping, by `pwrite` and by
`ftruncate` growth, for a named and an unlinked file; a page the private
mapping wrote keeps its own bytes; `munmap` and the last close release
everything. On the guest: `privprobe` says `seen` for all six cases;
`virtue-compat run wine --prefix P wineboot --init` exits 0 with a full
prefix (`system.reg`, `C:\windows\system32` populated) and leaves no
`explorer.exe` behind; `hello64.exe`, `hello32.exe`, `wx64.exe` and
`wx32.exe` print their output (the last two 42).

**Seen on the same boot, to re-check once PUI-50 is fixed** (each may be a
consequence of the endless `explorer.exe` starts):

- `wineserver` killed once by a general-protection fault (`vector 13 at rip
  0x5555555a4eb5, addr 0x7fffbef7c000, error 0x0`), on the first run.
- Two `explorer.exe` killed with `no room for the signal 7 frame at
  0x7ffcfe00` / `signal 11 frame` (`vector 14`), and one by `SIGBUS` on an
  instruction fetch (`vector 14 at rip 0x7fffbf7ae60b, error 0x14`), in the
  run without the W^X opt-in.
- `ENOSYS` (harmless so far): 190 `fsetxattr`, 191 `getxattr`, 193
  `fgetxattr` (Wine's DOS attributes), 275 `splice`, besides 323
  `userfaultfd`, 141 `setpriority`, 221 `fadvise64`, 195 `llistxattr` and
  434 `pidfd_open`.

**Re-checked on v4.3.2:** neither the general-protection fault nor the
`explorer.exe` signal-frame and `SIGBUS` kills came back (no such line in
the whole boot, which ran `wineboot --init` three times, the four test
programs and `timeout.exe` four times). The same `ENOSYS` numbers show, plus
23 `select` (`winedevice.exe`) and 199 `fremovexattr` (`rundll32.exe`); no
program failed on any of them.

## PUI-51: The descriptor table is capped at 1024 and `setrlimit(RLIMIT_NOFILE)` cannot raise it, so `wineserver` loses clients (ZeroAetherion/Aetherion#45)

**Status:** **fixed in v4.3.3** (`d8df290`, pinned 2026-12-19; see
[Fixed in v4.3.3](#pui-51-fixed-in-v433) below). Filed 2026-12-19 as
ZeroAetherion/Aetherion#45 for v4.3.3, P1 for Phase 5 M2. The `/proc/PID/fd` observation below is in the issue as a
separate diagnostic note. Found on 2026-12-19 by the first passing Wine boot on Aetherion
v4.3.2 (`7673203`). Sovereign Wine takes no workaround: the kernel fixes it.

**What happens.** A process's descriptor table holds at most 1024 entries
(`virtue-linux/src/files.rs`, `MAX_FDS`), `getrlimit(RLIMIT_NOFILE)` reports
1024 for both limits, and `setrlimit` / `prlimit64` return 0 without changing
anything (`virtue-linux/src/syscalls.rs`, `GETRLIMIT | PRLIMIT64 |
SETRLIMIT`: the new value is never read). Linux's own default hard limit is
4096, and systemd sets 524288 (`ulimit -Hn` on the WSL2 host: 1048576).
`wineserver` raises its soft limit to the hard limit at start
(`server/main.c`, lines 223-237) because with NT sync it keeps one descriptor
per event, mutex and semaphore (`server/inproc_sync.c`), beside each
thread's pipes and the files of every mapping. `fdprobe` (a scratch probe,
never committed), on the guest and on Linux 6.18 (WSL2):

| Check | Linux 6.18 (WSL2) | Aetherion v4.3.2 |
|---|---|---|
| `getrlimit(RLIMIT_NOFILE)` | 1048576 / 1048576 | 1024 / 1024 |
| `setrlimit(RLIMIT_NOFILE, 65536)` | 0; now 65536 / 65536 | 0; still 1024 / 1024 |
| `open` until it fails | 8192 more opened (the probe stops there) | 1021 more, then `EMFILE` |
| `SCM_RIGHTS` into a full table | descriptor dropped, `MSG_CTRUNC` set | the same |

The last row is Linux's behaviour too, and it is how Wine is hurt: a new
Wine process sends its reply and wait pipes to `wineserver` over
`SCM_RIGHTS`, then blocks reading its reply pipe for the answer to
`init_first_thread` (`dlls/ntdll/unix/server.c`, `server_init_process`; it
still holds that pipe's write end, so it never sees end of file). When the
server's table is full the pipes are dropped, `init_thread` fails with
`STATUS_TOO_MANY_OPENED_FILES` (`server/thread.c`) and the server has no
pipe to answer on. The process never gets a `unix_pid`, so at shutdown the
server neither signals it nor waits for it (`kill_thread`,
`start_sigkill_timer`), and it waits forever: one thread, about 720 kB
resident, its name still `wine`.

On the guest, under `virtue-compat run wine` (NT sync and the W^X opt-in
in scope): in steady state (a prefix made, `timeout.exe` running, with
`services`, `explorer`, `plugplay`, `svchost`, two `winedevice` and `rpcss`)
`wineserver` holds 826 descriptors, 270 of them NT sync objects. While
`wineboot --init` makes a new prefix it rises to a sampled peak of 997 (read
every 2 s). Two of three new prefixes left `plugplay.exe` and `svchost.exe`
in that state after `wineserver` exited; `kill` ends them. A Linux
`wineserver` without NT sync (the same tree in a chroot, the same steps)
holds 246 in steady state and peaks at 335.

Also seen, not part of this issue: 273 to 435 of the guest `wineserver`'s
descriptors are listed by `/proc/PID/fd` but `readlink` and `stat` of them
fail (`ENOENT`), with no counterpart on Linux. `fdprobe` and `fdclose` (a
second scratch probe) found no descriptor kind that does this: regular,
unlinked, `O_PATH`, relative (`openat`, `fchdir` + `open`) and received
files, directories, memfds, eventfds, epoll, pipes and sockets are all
named, and every closed descriptor leaves `/proc/self/fd` and is reused,
mapped or not. To narrow down before filing.

**Why it matters.** Wine 11 uses NT sync for every wait, so a busy prefix
needs thousands of descriptors in `wineserver` (Proton's esync, NT sync's
predecessor, asked for a raised descriptor limit for the same reason). Today an ordinary prefix
already runs within a few dozen of the cap, so a real program (more threads,
events and mappings) will exhaust it and start losing processes.

**Proposed change.** `RLIMIT_NOFILE` as on Linux: a per-process soft and
hard limit inherited across `fork` and `execve`, `setrlimit` / `prlimit64`
raising the soft limit up to the hard one (and lowering either), a default
hard limit of at least 524288 (systemd's) or a documented system ceiling no
lower than Linux's `nr_open` default (1048576), with the descriptor table
grown on demand rather than fixed. `EMFILE` past the soft limit; `poll` and
`select` keep their own limits.

**Acceptance.** Host test: `getrlimit` reports the default; `setrlimit` to
65536 succeeds and `open` then reaches 65535; lowering the soft limit makes
`open` fail with `EMFILE` past it; a child inherits the limits; `SCM_RIGHTS`
into a full table still drops the descriptor with `MSG_CTRUNC`. On the
guest: `fdprobe` says `ok` for its first three rows, and three new prefixes
under `virtue-compat run wine` leave no Wine process behind once
`wineserver` exits.

### PUI-51: fixed in v4.3.3

Checked on 2026-12-19 on a `--wine` guest (Sovereign Wine `v0.1.0-m2b`,
Aetherion v4.3.3's published release kernel, Intel VT-d, 4 GiB; the stick on
EHCI for that run only on this WSL2 host, never committed). `fdprobe` (the
scratch probe, rewritten for the fix's ABI, never committed), run natively
from a desktop terminal: **20 of 20 `ok`**.

| Check | Aetherion v4.3.3 |
|---|---|
| defaults (`getrlimit`, `/proc/self/limits` `Max open files`) | 1024 / 524288 |
| soft raised to 4096, `open` until it fails | 4093 opened, highest fd 4095, then `EMFILE`; `/proc/self/fd` lists 4095 |
| soft raised to 100000 | 20000 descriptors held (highest 20002) |
| soft lowered to 64 | `open` stops at fd 63 (`EMFILE`), `dup2(0, 64)` `EBADF`, `F_DUPFD` from 64 `EINVAL`, `pipe` `EMFILE` |
| `SCM_RIGHTS` into a full table | dropped, `MSG_CTRUNC` set, as on Linux |
| soft > hard; hard 1048576; hard 1048577; `RLIM_INFINITY` | `EINVAL`; accepted; `EPERM`; `EPERM` |
| a child after `setrlimit(2000)` | inherits 2000; `prlimit64` on its pid reads 2000 and sets 3000 (its `/proc/PID/limits` says 3000); `prlimit64(0)` reads the caller |
| `/proc/self/fd/N` of `/etc/hosts`; of a pipe | `lstat` a link, `stat` follows to the file (same inode as `fstat`), `readlink` `/etc/hosts`; `stat` a FIFO, `readlink` `pipe:[N]` |

**Wine.** `wineserver` raises its own soft limit: its `/proc/PID/limits`
says 524288 / 524288. Sampled every ~10 s from a second terminal while
`virtue-compat run wine wineboot --init` made a new prefix (Graphics
`sovereign`), `wineserver` held 324, 310, 310, 467, 747 and then a peak of **1001
descriptors, highest fd 1025**, past the old cap (694 of them
`anon_inode:ntsync`, 184 pipes, 13 sockets, `/dev/ntsync` at fd 9).
`wineboot --init` exited 0 and, once it ended, no Wine process was left
(`wineserver` had exited too): the `plugplay.exe` / `svchost.exe` hang is
gone. Only that prefix was checked for leftovers (two more were made in the
boot, not checked).

**The two diagnostics asked for.** The descriptor count is still well above
a Linux `wineserver` without NT sync (a peak of 1001 here, 997 on v4.3.2,
against 335 on Linux): that is NT sync's one descriptor per object, now
within the limit, not a kernel leak. The unresolvable `/proc/PID/fd`
entries are gone as a class: across 6 samples of 310 to 1001 entries, 0 to
2 per sample failed `readlink` and `stat` with `ENOENT` (v4.3.2: 273 to
435), consistent with descriptors the busy server closed between the
listing and the lookup. The whole guest log is kept outside the repository.

**Draft PUI-52 (not filed; found 2026-12-19 while checking the fix).**
Walking `/proc/<wineserver>/fd` while Wine 11 makes a prefix breaks that
prefix's 32-bit half. Two `--wine` boots of the same image (Sovereign Wine
`v0.1.0-m2b`, `sovereign-usb-wine.img` `38c626d4…` for the second; Aetherion
v4.3.3 release kernel; `qemu-system-x86_64 -machine q35 -m 4G -smp 4
-device intel-iommu`, KVM `-cpu host`, the stick read-only on `usb-ehci`
for this WSL2 host only, keyboard and mouse on `qemu-xhci`, virtio-net),
prefixes under `/var/lib/virtue-compat/home/.local/share/virtue-compat/wine/`:

| Boot | Prefix | What ran before or during its creation | Result |
|---|---|---|---|
| 1 | `m2b-boot` | `fdprobe` (20,000 descriptors) earlier; `fdprobe procs wineserver` every ~10 s during it | abort, `syswow64` empty |
| 1 | `m2b-null` | (after `m2b-boot`'s failure and the GUI runs) nothing during it | abort, `syswow64` empty |
| 2 | `clean1` | nothing | ok, 839 entries |
| 2 | `after1` | `fdprobe` (20,000 descriptors) just before | ok |
| 2 | `samp1` | `fdprobe procs wineserver` every ~8 s during it | abort, `syswow64` empty |
| 2 | `post1` | (after `samp1`'s failure, console session) nothing during it | ok, 839 entries |

The abort is always the same: `wine: Call from 7BDB3039 to unimplemented
function shell32.dll.SHGetSpecialFolderPathW, aborting` (thread `00e4`),
while the release's 32-bit `shell32.dll` exports that name and still
hashes `87f0744b…` on the guest afterwards (`read` is intact). After it,
every 32-bit program in that prefix fails the same way; on `samp1` with
`WINEDEBUG=+loaddll,+module`: `hello32.exe` loaded at `00400000` (native),
32-bit `ntdll.dll` builtin at `7BF50000`, then `load_dll looking for
L"kernel32.dll" in (null)` -> `Failed to load module L"kernel32.dll";
status=c0000135`. The `wineboot -u` trace could not be taken: on the console
session `virtue-compat`'s `reg add ... /f` step stayed blocked (with
`conhost.exe` and the prefix's services) for minutes. Suspect: v4.3.3's
`stat` of `/proc/PID/fd/N` following to the open file (new in this release)
disturbing a description, or page-cache view, that Wine's 32-bit setup is
using at that moment; `m2b-null` shows it is not only the walk. To narrow
down with Aetherion before filing (the user's approval first).

