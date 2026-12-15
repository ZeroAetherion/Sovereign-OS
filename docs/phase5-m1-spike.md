# Phase 5 M1 spike: the official Linux AI CLIs on Aetherion's Linux personality

Measured 2026-12-14 on the development host (Linux 6.6 under WSL2), before any
Phase 5 code. The question: what do Anthropic's Linux `claude` and Google's
Gemini CLI need from the kernel and from user space, compared with what
Aetherion v4.0.1's `virtue-linux` offers? Nothing here ran on Aetherion yet;
the next step does (see the end).

## Method

- **Programs.** `claude` 2.1.347 from Anthropic's release bucket, both Linux
  builds (`linux-x64` (glibc) and `linux-x64-musl`), each checked against
  the SHA-256 in that release's `manifest.json`. Gemini CLI 0.73.0 from npm
  (`@google/gemini-cli`) on Node.js 22.24.0 (`linux-x64`, checked against
  `SHASUMS256.txt`). Neither is shipped or redistributed by Sovereign OS.
- **Runs.** `--version`; `-p hello` without a login; the interactive
  interface for 20 s in a pseudo-terminal. Each with a throw-away `HOME`
  (no real credentials were read or used), under `strace -f` 7.3 (built
  from its release source).
- **Comparison.** Every traced system call, by number, against the
  numbers `virtue-linux/src/syscalls.rs` (v4.0.1) names: a number it does
  not name falls through to `ENOSYS`.
- **Fault injection.** The same runs with every call Aetherion lacks
  answered `ENOSYS` (`strace -e inject=...:error=ENOSYS`), to see which
  ones the programs survive without.

## Results

| | `claude` (glibc) | `claude` (musl) | Gemini CLI (Node, glibc) |
|---|---|---|---|
| Loader | `/lib64/ld-linux-x86-64.so.2` + libc, libm, libpthread, libdl, librt | `/lib/ld-musl-x86_64.so.1` (musl's `libc.so`, MIT) and nothing else | `/lib64/ld-linux-x86-64.so.2` + libstdc++, libgcc_s, libc, libm, libdl, libpthread |
| Distinct system calls | 92 (union of the runs) | not traced (no musl loader on the host: next step) | 91 |
| Not in Aetherion | `close_range`, `epoll_pwait2` (its event loop: 350 calls in 20 s), `inotify_*`, `link`, `pidfd_open`, `preadv2`, `rseq`, `rt_sigsuspend`, `sendmmsg`, `signalfd4`, `utimensat` (+ `statx`, quietly `ENOSYS`) | | `capget`, `io_uring_setup`/`enter`, `rseq`, `sendmmsg`, `utimensat` (+ `statx`, `copy_file_range`) |
| With those `ENOSYS` | Starts and draws its interface; **name lookups fail** (`EAI_AGAIN`) without `sendmmsg` (glibc's resolver); with `sendmmsg` alone answered, it reaches its first screen | | Starts, prints, draws its interface |
| Writable + executable memory | **None.** It turns on `PR_SET_MDWE` (`REFUSE_EXEC_GAIN`) itself and maps no executable anonymous memory: its JavaScript engine runs without a JIT | | **Yes: V8 maps code pages `PROT_READ|PROT_WRITE|PROT_EXEC`** (61 in 20 s). `--jitless` removes them but also removes WebAssembly, and its HTTP client (undici) then fails at start |
| Sockets | `AF_INET`/`AF_INET6` TCP (443) and UDP (DNS on 53), `AF_NETLINK` (interface list), `AF_UNIX` (it listens on its own socket under `$XDG_RUNTIME_DIR`) | | `AF_INET`/`AF_INET6` TCP and UDP, `AF_NETLINK`, `AF_UNIX` |
| Signal handlers | `SIGINT`, `SIGTERM`, `SIGHUP`, `SIGWINCH`, `SIGUSR1`/`2`, `SIGALRM`, `SIGIO`, ... (asynchronous) and the fault signals | | the same, plus `SIGCHLD` (libuv learns of child exits from it) |
| Shell | **bash or zsh only**: a `CLAUDE_CODE_SHELL` override must be "a valid bash/zsh path", else it detects one, else "No suitable shell found. Claude CLI requires a Posix shell environment" | | **`bash -c` by name** on every non-Windows system (`getShellConfiguration`); it also runs `/bin/sh`, `ps`, `grep`, `awk` and `git` while starting |
| Other | runs a Windows program to detect WSL (not on Aetherion) | | — |

## What it means

**Kernel (Aetherion issues, drafted only after the guest run below
confirms each one on the personality itself):**
1. **Internet sockets for unmodified programs.** Both CLIs open `AF_INET`
   and `AF_INET6` TCP and UDP sockets; Aetherion has `AF_UNIX` only, and
   TCP/IP is `gabriel-net-angel`'s in Ring 3. The fix belongs in the
   personality: `socket(AF_INET, ...)` and its calls (`connect`, `send*`,
   `recv*`, `sendmmsg`, `getsockopt`, `poll`/`epoll` readiness) served by a
   registered Ring-3 network service through a kernel-brokered channel.
   Programs keep calling Linux, and no shim is loaded into them. Loopback is
   needed too (sign-in callbacks), and `AF_NETLINK` interface listing (or
   a clean `EAFNOSUPPORT` the programs survive: to measure).
2. **Asynchronous signal handlers.** Aetherion runs user handlers only for
   Syscall-User-Dispatch `SIGSYS` and the fault signals; every other signal
   takes its default action. Node's libuv needs `SIGCHLD` delivered to its
   handler to notice that a child ended; `SIGWINCH` resizes, `SIGINT` and
   `SIGTERM` end cleanly.
3. **`sendmmsg`** (glibc's resolver). Without it name lookups fail.
4. **Child processes without `pidfd_open` / `signalfd4`.** The startup
   paths survive `ENOSYS`, but running a command through the shell tool
   was not exercised (it needs a signed-in session). To measure on the
   guest.
5. **Real dynamic loaders.** The personality loads `PT_INTERP` programs, but
   "real ld-musl is not tested yet". The musl `claude` needs only musl's
   `libc.so` (MIT), so a permissive image can carry its loader.
6. **`PR_SET_MDWE`.** `claude` asks for it; the personality should accept
   it, since Aetherion already enforces what it asks for.
7. **Writable + executable memory (Gemini on Node).** Aetherion's W^X is a
   security invariant, not a gap: no request to weaken it. Gemini CLI on
   Node does not run under it (V8's code pages; `--jitless` breaks its HTTP
   client). The candidates are a JavaScript runtime that keeps W^X, as the
   `claude` binary's does, to be measured, or Gemini CLI waits. This is the
   user's decision; nothing is bent around the kernel.

**User space (`virtue-compat`):**
- **A shell named `bash`.** GNU bash is GPL-3 and stays off the image (the
  user's decision, 2026-12-14). Nushell or a plain `/bin/sh` do not satisfy
  either CLI. Candidates for the next step: **brush** (a bash-compatible
  shell in Rust, MIT) installed as `bash` in the compat environment, to be
  checked against both CLIs' shell tools; zsh (a permissive MIT-style
  licence, C) satisfies `claude` but not Gemini, which asks for `bash` by
  name.
- **The compat file tree:** `/etc/resolv.conf`, `/etc/hosts`,
  `/etc/ssl/certs`, `/etc/passwd`, `$XDG_RUNTIME_DIR`, `HOME`, and the musl
  loader (MIT). The vendors' binaries are installed by the user, checked
  against their published SHA-256, into `/var/lib/virtue-compat`. That
  directory persists on the stick's data partition once PUI-26 lands.
- **The terminal:** both draw full-screen interfaces that query the
  terminal (`OSC 11` background colour, primary device attributes `CSI c`, the kitty keyboard query `CSI ? u`); `sovereign-terminal`'s
  `vt::Screen` must answer or ignore them cleanly.

## Next steps

1. Trace the musl `claude` with musl's loader built from source.
2. Check **brush** as `bash` against `claude`'s and Gemini's shell tools
   (needs a signed-in session: the user's call).
3. The decisive run: `claude --version` on the QEMU guest, then `-p`, under
   `virtue-compat` with the musl loader. Each kernel item above is
   confirmed there before its issue is drafted.
