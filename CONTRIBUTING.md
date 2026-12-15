# Contributing to Sovereign OS

Thanks for your interest! Bug reports, documentation fixes, tests, hardware reports and design
discussions are all welcome. If you are unsure whether something is wanted, open an issue first
and ask; we would rather talk early than have you spend time on a change we can't take.

## Before you start

- Read [README.md](README.md) for the build setup and the layout of the repository.
- [`CLAUDE.md`](CLAUDE.md) is the complete rulebook and design record. It is long; you don't need
  to memorize it, but check the section for the area you're changing. Pull requests are reviewed
  against it.
- Security issues: please **don't** open a public issue. See [SECURITY.md](SECURITY.md).
- Hardware reports: `baremetal-probe --issue` (from Terminal) prints a report sized for an issue,
  with no MAC address or drive serial in it.

## The rules that matter most

### 1. `unsafe` lives only in `sovereign-sdk`'s `sys` module

Every crate under `crates/` is `#![forbid(unsafe_code)]` and inherits the workspace lints
(`[lints] workspace = true`). The one exception is `sovereign-sdk`: it is `#![deny(unsafe_code)]`,
and its `unsafe` is confined to `src/sys.rs` and `src/sys/`, each block under a `// SAFETY:`
comment, with no `unsafe fn`. Memory another process can write never becomes a Rust slice. If a
safe crate seems to need `unsafe`, propose a small, sound wrapper in the SDK instead.

### 2. Pure Rust, permissive dependencies

User space compiles no C or C++ and links no system library. Third-party crates must carry
permissive licenses (the list is in [LICENSING.md](LICENSING.md)); copyleft licenses, GPL-3.0
and AGPL-3.0 above all, are refused. `cargo xtask check` enforces both.

### 3. The kernel is pinned, never patched here

`kernel/aetherion` is a read-only submodule pinned to an Aetherion release tag. If you find a
kernel bug or a missing interface, describe it in
[`docs/aetherion-upstream-issues.md`](docs/aetherion-upstream-issues.md) and report it to
[Aetherion](https://github.com/ZeroAetherion/Aetherion); do not work around it in user space.
`cargo xtask check` fails if the submodule has any modified, untracked or ignored file.

### 4. Names follow the Nine-Choir Kingdom

Programs that `dominion-init` supervises are Angels (`/etc/angels/<name>.angel` plus a binary
named `/bin/<name>-angel`), under one of the four Archangels. See the naming section of
[`CLAUDE.md`](CLAUDE.md); `cargo xtask check` refuses retired names.

### 5. No hard-coded hardware

Probe displays, drives and network cards at run time. Never hard-code a resolution, a PCI id or a
drive. Never touch an installed operating system's disk.

## Writing code

- Put logic in host-testable libraries and add host tests; drive programs through traits with
  mocks (`FrameLink`, `DisplayBackend`, `Fs`, `MockTransport`) rather than real devices.
- Start every new source file with the copyright and license header of its crate:

  ```rust
  // Copyright (c) 2026 Bobby "Zero" Spicer
  // SPDX-License-Identifier: MPL-2.0
  ```

  `MIT OR Apache-2.0` in `sovereign-sdk`, `sovereign-net` and `cherub-blake3`; `GPL-2.0-only` in
  `xtask/`. `cargo xtask check` refuses a file without it. You keep the copyright in your own
  contributions; the project's notices cover them as "The Sovereign OS Project Developers".
- Keys, tokens and other secrets never enter the repository, a log or an audit line.

## Before opening a pull request

Run the full gate. All of it must pass:

```sh
cargo xtask ci    # check + fmt + clippy -D warnings (host + musl) + host tests
                  # + QEMU smoke tests on emulated Intel and AMD machines
```

For a quicker loop while you work: `cargo xtask check`, `cargo fmt --all --check`,
`cargo clippy --workspace --all-targets -- -D warnings` and `cargo xtask test`.

In the pull request, describe **what** changed and **why**, which rules it touches, and how you
tested it. Keep unrelated changes in separate pull requests.

## Signing off your commits (DCO)

Sovereign OS uses the [Developer Certificate of Origin 1.1](DCO) instead of a contributor
license agreement. By adding a `Signed-off-by` line to each commit, you certify that you wrote
the change or otherwise have the right to submit it under the project's licenses. Git adds it for
you:

```sh
git commit -s -m "sovereign-fs-ux: add a test for snapshot rollback"
```

This appends `Signed-off-by: Your Name <you@example.com>` using your `user.name` and
`user.email`. Use your real name (or the name you are known by in the community). Forgot it? Run
`git commit --amend -s` for the last commit, or `git rebase --signoff main` for a branch.

## Licensing of contributions

Contributions are accepted under the license of the files they touch:

- the Sovereign OS core (`crates/*` except the three below, and the rest of the repository):
  **MPL-2.0**;
- `crates/sovereign-sdk`, `crates/sovereign-net`, `crates/cherub-blake3`: **MIT OR Apache-2.0**;
- `xtask/`: **GPL-2.0-only**.

See [LICENSING.md](LICENSING.md) for what that means, and [TRADEMARKS.md](TRADEMARKS.md) for the
project's names.
