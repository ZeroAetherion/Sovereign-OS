# Phase 5 M2 pre-flight: Wine 11 (pure WoW64) on Aetherion

Drafted 2026-12-17 on branch `phase-5-m1-compat`. It is read-only research: no
Wine binary was downloaded, built or run, and nothing of Wine is committed to
this repository. Wine stays a scoped LGPL-2.1 C exception in its own pinned
prebuilt repository, never linked into a core crate (CLAUDE.md, Phase 5
decisions). Kernel gaps below are **draft** PUIs, filed on
`ZeroAetherion/Aetherion` only with the user's approval. The four decisions
it asked for (D-W1 to D-W4) were approved on 2026-12-17; see the last section.

**Status (2026-12-19): PUI-41, PUI-42 and PUI-43 are closed in Aetherion
v4.3.0** (`0b6aa48`, pinned the same day; the ABI is
`kernel/aetherion/docs/abi/aetherion-compat.md`):

- **PUI-41** (P0-b): Linux's selectors `0x23`/`0x2b`/`0x33`, the three
  `set_thread_area` TLS slots, `modify_ldt` with 32-bit data descriptors
  only (code and 16-bit segments are `EINVAL`), `int $0x80` for the ten
  i386 calls pure WoW64 makes, CS/SS kept in `REG_CSGSFS` across signals
  and `rt_sigreturn`, 32-bit `SYSCALL` delivered as `SIGILL`.
- **PUI-42** (P1-1, D-W1) shipped as a capability-gated opt-in rather than
  the page flip drafted below: a process holding capability kind 15
  (`WX_COMPAT`, EXECUTE) may call `prctl(PR_AETHERION_WX = 0x5043_0002,
  ENABLE)`, after which `mmap`/`mprotect` accept W+X for *private* memory
  (anonymous, or a private copy of a file); shared memory, devices,
  memfds, ELF segments and MDWE processes stay strict, the opt-in ends at
  `execve`, and Ring-0 W^X is untouched. Kind 15 is never in a default
  child scope. Sovereign OS gives it only along the session's line to
  `virtue-compat run wine` (`sovereign_sdk::caps::wx`, `caps::line`,
  `dominion_init::wx_scope`, `virtue_compat::scope::WINE_KEEP`; checked by
  `cargo xtask check`), and Wine turns the opt-in on in its own processes.
- **PUI-43** (P1-2): 64 GiB of private memory and 64 GiB of clean file
  pages per process, a kernel frame reserve, Linux's OOM kill after a 2 s
  grace.

Still open: draft **PUI-47** (`statfs` reports no blocks), expected in
v4.3.1, and PUI-44 to PUI-46 below.

## Method

- **Wine:** tag `wine-11.0` (commit `db11d0fe6a16`, 2026-01-13; the current
  stable release, as 12.0 is at rc2), sparse clone of `loader/`, `server/`,
  `dlls/ntdll/unix/`, `dlls/wow64*/`, `dlls/winewayland.drv/`,
  `dlls/winex11.drv/`, `dlls/win32u/`, `dlls/winevulkan/`. I read what `wine`,
  `wine-preloader`, `wineserver` and `ntdll.so` ask of Linux on x86_64 in a
  pure-WoW64 build (`--enable-archs=i386,x86_64`: one 64-bit Unix side; 32-bit
  Windows code runs in the 64-bit process through `wow64.dll`/`wow64cpu.dll`).
- **Aetherion:** the pinned submodule, v4.2.1 (`f7fd3d9`), read only:
  `virtue-linux`'s dispatcher (`syscalls.rs` `dispatch`, its match arms rather
  than the `nr` constants), `mm.rs`, `signals.rs`/`asig.rs`, `unix.rs`,
  `procfs.rs`, `attest.rs`, `ntsync.rs`, and `seraph-frame`'s `gdt.rs`,
  `idt.rs`, `signal.rs` and `user.rs` rules (kernel CLAUDE.md).
- v4.2.1 answers **174 Linux system calls**. Every other number logs
  `system call N not implemented (ENOSYS)` once per process. v4.2.2 adds
  `waitid` (PUI-40, #40). Hard links (`link` 86, `linkat` 265; PUI-34's second
  half) are expected in the same release.

## Summary

A **64-bit** Windows console program needs almost nothing new from the
kernel. A **32-bit** one cannot start at all, because pure WoW64 on Linux
depends on three x86 segment features that Aetherion deliberately leaves out:

1. Linux's 32-bit user code selector `0x23`. On Aetherion, `0x23` is the
   *64-bit* user code segment, and there are no 32-bit segments at all.
2. A per-thread TLS descriptor for the 32-bit `%fs`, set with
   `set_thread_area` through `int $0x80`. On Aetherion, `int 0x80` from Ring 3
   raises #GP.
3. Signal frames and `rt_sigreturn` that keep the interrupted CS. Aetherion
   forces the 64-bit CS on return.

That is one coherent kernel feature ("compatibility-mode user code"). It is
the M2 P0, and CLAUDE.md already names "the 32-bit user code segment" as M2's
PUI. Everything else is P1/P2 and mostly has fallbacks inside Wine.

The good news:
- `/dev/ntsync` implements all 14 ioctls Wine 11 uses.
- `process_vm_readv`/`writev` let `wineserver` read its clients' memory.
- Path-bound AF_UNIX sockets with `SCM_RIGHTS` and `SO_PASSCRED`, record
  locks, epoll, futexes, every clock id 0-7, `arch_prctl` FS/GS, and fault
  signals with `REG_TRAPNO`/`ERR`/`CR2` are all in place.

## What Aetherion already gives Wine (verified in source)

| Wine needs | Where Wine uses it | Aetherion v4.2.1 |
|---|---|---|
| `/dev/ntsync`: CREATE_SEM/MUTEX/EVENT, SEM_RELEASE, MUTEX_UNLOCK/KILL, EVENT_SET/RESET/PULSE, *_READ, WAIT_ANY/ALL | `server/inproc_sync.c`, `ntdll/unix/sync.c` | all 14 (`virtue-linux/src/ntsync.rs`, gated on capability kind `Ntsync`) |
| Read and write another process's memory | `server/ptrace.c` `read_process_memory_vm` (`process_vm_readv` first, ptrace only as a fallback) | 310/311, any non-sealed target, <= 1 MiB and 1024 iovecs a call |
| Server socket `/tmp/.wine-UID/server-DEV-INO/socket`, fds passed back | `server/request.c`, `ntdll/unix/server.c` | path `bind`/`connect`, `SCM_RIGHTS`, `SO_PASSCRED` kept, `SO_PEERCRED` |
| Server lock file (`F_SETLK`) | `server/request.c` | POSIX + OFD locks (v4.2.0) |
| `epoll` main loop | `server/fd.c` | epoll with ctl wake-ups, `EPOLLET` (v3.4.2) |
| Futexes (fallback sync) | `ntdll/unix/sync.c` | `FUTEX_WAIT/WAKE/WAIT_BITSET/WAKE_OP`, shared futexes (v4.2.1) |
| TEB in GS, pthread TEB in FS | `signal_x86_64.c` (`arch_prctl(ARCH_SET_GS)`, `ARCH_SET_FS` in every handler) | `arch_prctl` 0x1001-0x1004, user half only |
| Fault classification | `signal_x86_64.c` `segv_handler` (`TRAP_sig`, `ERROR_sig`, `CR2`) | `deliver_fault` fills `REG_TRAPNO`/`ERR`/`CR2` per vector, as Linux does |
| `SA_SIGINFO|SA_ONSTACK|SA_RESTART`, `sigaltstack`, `tgkill` (wineserver signals another process's threads: `SIGUSR1` suspend, `SIGQUIT`) | `server/ptrace.c`, `signal_x86_64.c` | asynchronous signals (v4.2.0), no `kill` permission check beyond sealed enclaves |
| Address-space reservations at fixed addresses (`0x10000`, `0x110000`, `0x7f000000`, `0x7ffffe000000`), `MAP_FIXED_NOREPLACE`, `MAP_NORESERVE` | `loader/preloader.c` `preload_info`, `ntdll/unix/virtual.c:595` | `MAP_FIXED_NOREPLACE`; `mmap_min_addr` = `0x10000`, which matches Windows' lowest address; `PROT_NONE` reservations hold no pages |
| PE sections mapped `RW` private from the file, then `mprotect` to `RX` | `virtual.c` `map_image_into_view` | allowed (W^X forbids only `W+X` at once; MDWE not set by Wine) |
| Clocks `MONOTONIC_RAW`, `BOOTTIME`, `*_COARSE` | `ntdll/unix/sync.c` (performance counter) | ids 0-7 |
| `posix_spawn` (`CLONE_VM|CLONE_VFORK`), `fork`, `execve`, `waitpid` | `ntdll/unix/loader.c`, `process.c` | yes (`wait4`) |
| `dlopen` of `ntdll.so`, `win32u.so`, drivers | `ntdll/unix/loader.c` | musl's dynamic loader runs on the guest (v4.2.0; PUI-30 not needed) |
| `/proc/self/exe`, `/proc/self/maps`, `/proc/PID/stat`/`status` | `loader/main.c`, `process.c` | yes |
| `getrandom`, `memfd_create` + seals, `utimensat`, `statfs`/`fstatfs` | various | yes |
| FSGSBASE gated on `AT_HWCAP2` | `ntdll/unix/system.c:519` | CR4.FSGSBASE is off; Wine falls back to `arch_prctl`, at one system call per switch |

Not needed: Wine 11 does not use Syscall User Dispatch on Linux (Proton
does; Aetherion has it), `futex_waitv`, `signalfd`, `eventfd`/`timerfd`,
`io_uring`, `MAP_32BIT` or `mremap`. `sched_setaffinity` answers 0 and does
nothing, which is enough for Wine.

## Gap list

### P0: `wineboot` and a headless console `.exe`

Split by the Windows program's bitness. In a pure-WoW64 build `wineboot`,
`wineserver` and `start.exe` are 64-bit, so P0-a alone boots a prefix.

**P0-a, 64-bit PE (no new kernel work expected).** The paths above are all
present. What remains is proof, not code: the first guest run of `wineboot -i`
and a 64-bit `hello.exe` under `virtue-compat run`. Anything that run finds
joins this list. Two known risks:
- `link()` (`server/fd.c:2943`, `FileLinkInformation`). musl's `link()` calls
  `SYS_link` (86), not `linkat`, so v4.2.2 must land **both 86 and 265**.
  Prefix creation does not use it.
- The 2 GiB private-page cap (`mm.rs` `MAX_PAGES` = 2^19 pages) is enough for
  `wineboot`, but not for large programs (P1, below).

**P0-b, 32-bit PE through WoW64: compatibility-mode user code (draft PUI-41).**
A 32-bit `hello.exe` dies at process start today (`int $0x80` -> #GP ->
SIGSEGV). Wine 11's Linux path (`dlls/ntdll/unix/signal_x86_64.c`):

1. `cs32_sel = 0x23` (line 2853), hard-coded as Linux's `__USER32_CS`.
   `wow64cpu` far-jumps to it to run 32-bit code, and back to the 64-bit CS it
   read with `movw %cs` (`cs64_sel`, line 2772: any value works).
2. `fs32_sel = alloc_fs_sel(-1, wow_teb)` (line 2854): **`int $0x80` with
   `eax = 243` (i386 `set_thread_area`)**, issued from 64-bit mode on the
   thread's 32-bit stack. The descriptor is base = the 32-bit TEB,
   `seg_32bit | usable`, page-granular limit. The returned GDT TLS entry
   becomes `%fs` while 32-bit code runs (`leave_handler`, line 945). Every
   handler resets the 64-bit FS base with `arch_prctl` (`init_handler`,
   line 915).
3. `ldt_set_entry` (line 2722): **`int $0x80` with `eax = 123`
   (`modify_ldt`, func 0x11)** for LDT selectors (`NtSetLdtEntries`, and
   per-thread `%fs` when no GDT entry is available).
4. Signal handlers compare the frame's CS with `cs64_sel` to tell 32-bit from
   64-bit context (lines 891, 2039, 2121, 2310, 2563). Wine then edits the
   context (RIP, RSP, and CS for the 32/64 switch) and returns through
   `rt_sigreturn`.

What Aetherion needs, all in `seraph-frame` (`gdt.rs`, `user.rs`, `idt.rs`,
`signal.rs`), plus `virtue-linux`'s policy:

- **Linux's user selector layout.** `0x23` = 32-bit user code (DPL 3, D = 1,
  L = 0), `0x2b` = user data, `0x33` = 64-bit user code, with STAR's SYSRET
  base moved to match. This changes Aetherion's Ring-3 ABI: CS reads `0x33`
  and SS reads `0x2b`, as on Linux. The frame self-test's `ss == 0x1b` checks
  move with it, and anything in Ring 3 that compares selectors (none in
  Sovereign OS) would see Linux's values.
- **Per-thread GDT TLS entries** (Linux's three, entries 12-14 = selectors
  `0x63`/`0x6b`/`0x73`). They must be loaded at every switch to the thread and
  saved in `UserContext` with the user `%fs`/`%gs` *selectors* (today only the
  bases are kept). They must also be part of `ContextImage` (checkpoints, so
  `ophanim-snap` versions its image).
- **A per-process LDT** (`modify_ldt` read/write, func 0x11, entries checked
  as Linux's `fill_ldt` does: no call gates, no DPL < 3, no 64-bit code
  segments). It can be P1 if Wine always gets its GDT entry, but `ldt_set_entry`
  is P0 for 16-bit and DOS-extender programs.
- **`int $0x80` reachable from Ring 3** (a DPL-3 gate) with the i386 argument
  registers. It needs to answer exactly 243 `set_thread_area`, 244
  `get_thread_area` and 123 `modify_ldt`; every other number returns
  `-ENOSYS`. The 64-bit numbers 205 `set_thread_area`, 211 `get_thread_area`
  and 154 `modify_ldt` should answer the same, for completeness.
- **Signals from 32-bit code.**
  - `deliver`/`deliver_fault` save the interrupted CS and SS in `CSGSFS`
    (today they always write `USER_CODE`) and run the handler with the 64-bit
    CS.
  - `sigreturn` accepts CS ∈ {`0x23`, `0x33`} with SS = `0x2b`, instead of
    forcing the 64-bit selectors, and sets `UC_SIGCONTEXT_SS` /
    `UC_STRICT_RESTORE_SS` in `uc_flags` as Linux does.
- **Security closures that come with a 32-bit segment** (none of them is
  reachable today, because no 32-bit CS exists):
  - `SYSCALL` from compatibility mode lands at `CSTAR`, which is 0 today: an
    AMD CPU would jump to address 0 in Ring 0. It needs a real entry that
    answers `-ENOSYS` or SIGSEGV. Intel raises #UD there.
  - `SYSENTER_CS` stays 0, so `SYSENTER` raises #GP.
  - `user::sysret_ok` must refuse any context whose CS is not the 64-bit
    selector: SYSRETQ returns only to 64-bit mode.
  - An IRETQ to `0x23` with RIP or RSP >= 4 GiB, or a bad descriptor in
    `%fs`/`%gs`, faults *in the IRET*. That fault must become the thread's
    SIGSEGV, as Linux's bad-IRET fixup does, never a kernel trap dump.
  - `from_image` must apply the same checks to CS.

  `power-shield-angel`'s future policy can still refuse compatibility mode per
  process with a capability, if the user wants WoW64 opt-in. That would be a
  new capability kind.
- **Tests.** A Ring-3 self-test, like `nt-test`'s SUD round trip:
  far-jump to `0x23`, run 32-bit code reading `%fs:0`, take a signal in
  compatibility mode, `rt_sigreturn` back to it, return to 64-bit. Also:
  `CSTAR`/`SYSENTER`/bad-IRET refusals, and the context image round trip.

### P1: GUI, framebuffer and fidelity

| # | Gap | Wine's use | Without it | Fix |
|---|---|---|---|---|
| P1-1 | **RWX requests under strict W^X** (draft PUI-42; decision D-W1, approved) | `NtAllocateVirtualMemory(PAGE_EXECUTE_READWRITE)` (JITs: .NET, LuaJIT, Chromium-based launchers, packers); images whose file alignment is below a page get `WRITECOPY|EXEC` (`virtual.c:3086`); sections flagged write + execute | `mmap`/`mprotect` `EACCES`; Wine logs `failed to set ... protection` and the code page stays non-executable: the program crashes | Kernel-side *W^X flip*: an RWX request maps RW; an instruction fetch fault flips the page to RX, and a write fault flips it back. No page is ever writable and executable at once, so the invariant stands. Approved (D-W1): opt-in, off by default, gated by a capability right that only `virtue-compat` processes hold |
| P1-2 | **Private memory cap** 2 GiB per process (`MAX_PAGES`) | 64-bit games commit 4-16 GiB | `ENOMEM` -> `STATUS_NO_MEMORY` | Make it a per-process budget (`ophanim-agent` budgets) with a higher default on a 32 GB machine |
| P1-3 | `inotify` (253/254/255/294); `fcntl(F_NOTIFY)` is the fallback and is also absent | `server/change.c:925` (`FindFirstChangeNotification`, `ReadDirectoryChangesW`) | change notifications never fire (installers that wait on them, file dialogs) | `inotify` over AetherionFS commits (the volume already sees every change) |
| P1-4 | xattrs: `getxattr`/`fgetxattr`/`setxattr`/`fsetxattr`/`removexattr`/`listxattr` (188-199) | `user.DOSATTRIB`, hidden/system/read-only (`ntdll/unix/file.c:464-489`, `server/fd.c:2438`) | DOS attributes neither stored nor read back (the calls fail with `ENOSYS`, which Wine's checks for `ENOTSUP`/`ENODATA` do not expect) | Map `user.*` onto AetherionFS's MAC'd xattrs (`cherub-fs` has them) |
| P1-5 | `getcpu` (309), with no vDSO | `NtGetCurrentProcessorNumber` (`thread.c:2674`, `sched_getcpu`): games call it per frame | returns -1; Wine falls back, so it is correct but slow | `getcpu` plus `RDPID`/`TSC_AUX` set per CPU (an MSR write in the frame), so musl needs no system call |
| P1-6 | `getpriority`/`setpriority` (140/141) | `server/thread.c:244-269` thread priorities | priorities ignored | Map them onto the scheduler's urgency (`sched::set_urgency`) |
| P1-7 | `fallocate` (285) | `SetFileValidData` (`file.c:5310`) | musl returns `ENOSYS`, which Wine does not expect (it expects `EOPNOTSUPP`): the call fails | `fallocate` mode 0 on AetherionFS |
| P1-8 | IPv6 (`AF_INET6` is `EAFNOSUPPORT`) and `AF_NETLINK` | Winsock, `nsiproxy.sys` (interface lists) | IPv4 only; adapter enumeration falls back to `ioctl(SIOCGIF*)` | Out of M2's kernel batch; IPv4 through the net angel suffices |
| P1-9 | **Display** (Ring 3, not kernel) | `winewayland.drv` needs a Wayland compositor and `winex11.drv` an X server; Sovereign has neither | no window | Decision D-W2 (approved): `winesovereign.drv` speaking `sovereign-wire` to the compositor. Kernel needs nothing new: memfd seals, `SCM_RIGHTS` and abstract sockets are all present |

`ptrace` stays `EPERM` (Aetherion has no debugger interface). Wine uses it
for hardware breakpoints (`PTRACE_PEEKUSER` debug registers in
`server/ptrace.c` `get_thread_context`) and as a memory fallback. Without it,
`winedbg` and debug-register contexts do not work: P2. `alarm` and
`setitimer` (37/38) are only used for `wineserver`'s exit watchdog: P2.
`mlock` (149, `VirtualLock`) can answer 0 as a no-op: P2.

### P2: `/dev/ntsync`, Vulkan and DXVK

| # | Gap | Notes |
|---|---|---|
| P2-1 | `/dev/ntsync` **reachable** | The kernel side is done: all 14 ioctls, with the same results as Linux's uapi. The gap was Sovereign's: `virtue-compat run` kept only `Volume` and `Net`, so a Wine process would have lost capability kind `Ntsync` and fallen back to `wineserver`-side waits (correct but slower). **Done (2026-12-17):** `run` keeps `Ntsync` READ\|WRITE (`scope::KEEP`, `/dev/ntsync` in its Landlock rules). Only `wineserver` opens the device, but it passes the descriptor (`SCM_RIGHTS`) and the objects to every Wine process, and the kernel checks the capability on each call, so every process `run` starts keeps it. Native programs no longer hold it: each program on the session's line closes it for what it starts and opens it only for the next program of the line (`sovereign_sdk::caps::ntsync`); `cargo xtask check` and the smoke test hold that. Still to do: measure once Wine runs. |
| P2-2 | Vulkan for DXVK/VKD3D-Proton | No Vulkan driver exists (`seraph-gpu` is VirtIO-GPU 2D/3D commands and the GOP; the RTX 5070 GSP is Phase 6). A CPU path is possible now: Mesa's lavapipe (MIT) in the Wine prebuilt. Its LLVM JIT maps RW then RX, which W^X allows. Per-frame cost is high, so it only proves the path. |
| P2-3 | GPU render node (`/dev/dri/renderD128`), dma-buf | For a hardware Vulkan ICD later: Phase 6's GPU roadmap issue (M4) |
| P2-4 | `futex_waitv` (449) | Only Proton's fsync uses it; Wine 11 uses ntsync instead. Needed only if Proton is pinned. |
| P2-5 | `ptrace` debug registers, `/proc/PID/task/TID/stat` (thread times), `/proc/PID/mem` | `winedbg`, `NtQueryInformationThread(ThreadTimes)` (fallback exists) |
| P2-6 | Audio | No audio device or stack exists (`winepulse`/`winealsa`); a separate phase item |

## Sovereign OS (Ring 3) work, no kernel needed

- **The prebuilt repository** (`ZeroAetherion/sovereign-wine`, D-W4; spec in
  `docs/phase5-m2-sovereign-wine-spec.md`): Wine 11.0 built from source for `x86_64-linux-musl` with
  `--enable-archs=i386,x86_64`, with PE parts from `llvm-mingw` (no host i386
  libraries, the point of pure WoW64). It is pinned and published like
  Sovereign Browser:
  - MANIFEST plus SBOM, LGPL-2.1 with corresponding source and build scripts;
  - its own dependency licences (FreeType FTL, GnuTLS LGPL, etc.) inside the
    exception;
  - verified by `xtask` by SHA-256, never compiled by `cargo xtask ci`.

  Alpine's `wine` package (musl) is a possible bootstrap reference, not the
  source of truth.
- **`virtue-compat`** gets a Wine profile:
  - `WINEPREFIX` under the home;
  - the server directory in `/tmp`;
  - `Ntsync` kept (P2-1, done for every `run`);
  - the W^X opt-in turned on (D-W1, once PUI-42 ships);
  - Landlock rules for the prefix and the prebuilt tree;
  - `doctor` rows for the P0-b items, with matching `compat-probe` checks
    (`compat-cs32`, `compat-tls`, `int80-ldt`).
- **`compat-probe`**: one row per draft PUI below, gated by
  `virtue_compat::probe::CHECKS` as today.
- **Display driver** (D-W2: `winesovereign.drv`) and **input** (the
  compositor's key, pointer and clipboard events, translated in the driver).

## Draft kernel batch for the next Aetherion sprint (not filed)

| Draft | Title | Priority |
|---|---|---|
| PUI-41 (**closed in v4.3.0**) | Compatibility-mode user code for WoW64: Linux's selector layout (`0x23`/`0x2b`/`0x33`), per-thread GDT TLS + LDT (`set_thread_area`/`get_thread_area`/`modify_ldt`, by `int $0x80` and by their 64-bit numbers), CS/SS kept across signals and `rt_sigreturn`, `CSTAR`/`SYSENTER`/bad-IRET closed, contexts and checkpoint images carrying selectors | **P0** |
| (PUI-34b) | Hard links: `link` (86) **and** `linkat` (265), `st_nlink` (already planned for v4.2.2 with PUI-40) | P0 for M2 (`server/fd.c`), via musl's `SYS_link` |
| PUI-42 (**closed in v4.3.0**, as the kind-15 opt-in) | Opt-in W^X flip for `PROT_READ|WRITE|EXEC` requests (never W+X at once), gated by a capability right, inherited, irrevocable | P1 (D-W1 approved) |
| PUI-43 (**closed in v4.3.0**: 64 GiB) | Per-process private memory as a budget (beyond 2 GiB) | P1 |
| PUI-44 | `inotify` (`inotify_init1`, `add_watch`, `rm_watch`) on AetherionFS | P1 |
| PUI-45 | `user.*` extended attributes on AetherionFS (the `*xattr` family) | P1 |
| PUI-46 | `getcpu` + `RDPID`/`TSC_AUX`; `getpriority`/`setpriority`; `fallocate` mode 0 | P1 |
| (later) | `futex_waitv`, `ptrace` subset, `/proc/PID/task`, render nodes | P2 |

## Decisions (approved by the user, 2026-12-17)

All four were approved as recommended, and they now bind M2. The kernel items
are still **draft** PUIs, and each is filed only with the user's approval.

- **D-W1: W^X and RWX programs. Approved: an opt-in W^X escape hatch, off by
  default, scoped only to `virtue-compat` processes.**
  - What it is: PUI-42's flip. An RWX request maps RW; an instruction fetch
    turns the page RX and a write turns it back RW. No page is ever writable
    and executable at once.
  - Off by default: a process without the opt-in keeps strict W^X exactly as
    today, and every native Sovereign OS program is such a process.
  - Scoped by the kernel, not by convention: PUI-42 asks for the opt-in to be
    gated by a capability right. Sovereign closes that right the way it
    closes `Ntsync` (`sovereign_sdk::caps::ntsync`): it is open only along the
    session's line to `virtue-compat`. `virtue-compat run` then
    turns the opt-in on, just before the exec, only for a program whose
    profile asks for it (Wine's). The opt-in is inherited by that program's
    children and cannot be turned off again.
  - Logged on `run`'s line, beside the capabilities it keeps. A `doctor` row
    and a `compat-probe` check (`wx-flip`) follow.
- **D-W2: how Wine windows reach the screen. Approved: (a), a native
  `winesovereign.drv` talking directly to `sovereign-compositor`.**
  - It is a Wine user driver in the LGPL prebuilt repository
    (`ZeroAetherion/sovereign-wine`), written in C from `sovereign-wire`'s
    documented protocol (v4: sealed memfd surfaces, `Configure`, the
    clipboard), on `sovereign/wire-1`.
  - It is a wire client like any other: the compositor's per-client checks
    apply unchanged, and no core crate links it.
  - No Wayland subset in the compositor for M2.
- **D-W3: approved: PUI-41 adopts Linux's selector layout, `0x23` (32-bit
  user code), `0x2b` (user data and stack) and `0x33` (64-bit user code),
  with 32-bit TLS and signal handling.**
  - TLS: per-thread GDT TLS entries and the LDT (`set_thread_area`,
    `get_thread_area`, `modify_ldt`, by `int $0x80` and by their 64-bit
    numbers).
  - Signals: CS and SS kept across signal delivery and `rt_sigreturn`.
  - It changes the values Ring 3 reads in CS/SS on Aetherion. Nothing in
    Sovereign OS depends on today's layout (`0x23` = 64-bit user code,
    `0x1b` = user data). It is a kernel ABI change, so a minor version at
    least.
- **D-W4: Wine source. Approved: Wine 11.0, pure WoW64, built from source in
  its own repository `ZeroAetherion/sovereign-wine`, LGPL-2.1.**
  - Releases carry a hashed MANIFEST, as `sovereign-browser`'s do; `xtask`
    pins the MANIFEST by its SHA-256 and checks every file.
  - The release ships its corresponding source and build scripts.
  - It is never compiled by `cargo xtask ci` and never statically linked into
    a core Rust binary of Sovereign OS: the image carries it as separate
    programs and libraries under its own tree.
  - Alpine's musl `wine` package is a reference for the build, not its source.
  - The repository's scaffold and build specification:
    `docs/phase5-m2-sovereign-wine-spec.md`. The repository is not created
    yet.
