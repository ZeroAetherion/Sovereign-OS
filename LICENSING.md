# Licensing

> **Copyright (c) 2026 Bobby "Zero" Spicer and The Sovereign OS Project Developers.**
>
> Sovereign OS is licensed under the **Mozilla Public License, version 2.0** (`MPL-2.0`). Its SDK
> and the two libraries every program can link, `sovereign-sdk`, `sovereign-net` and
> `cherub-blake3`, are `MIT OR Apache-2.0` instead. [`LICENSE`](LICENSE) holds the verbatim MPL-2.0
> text, which GitHub shows as the repository's license; [`licenses/`](licenses/) holds the MIT and
> Apache-2.0 texts. The names and logo are not licensed: see [TRADEMARKS.md](TRADEMARKS.md).

Sovereign OS uses two licenses, split where applications meet the system: the operating system
itself is file-level copyleft, and what applications build on is permissive.

| What | Where | License |
|------|-------|---------|
| The Sovereign OS core: init, the compositor, the shells, the Angels, the assistant, the file manager, the protocols and everything else not listed below | `crates/*` except the crates below | `MPL-2.0` |
| The SDK and shared libraries | `crates/sovereign-sdk`, `crates/sovereign-net`, `crates/cherub-blake3` | `MIT OR Apache-2.0`, at your option |
| Software 2D with baked fonts | `crates/sovereign-gfx` | `MPL-2.0 AND BSD-2-Clause` (the code is `MPL-2.0`; the generated Spleen glyph files are `BSD-2-Clause`, see [below](#third-party-material)) |
| The host build tool (never shipped on an image) | `xtask/` | `GPL-2.0-only` (it links Aetherion's `GPL-2.0-only` AetherionFS writer, `cherub-fs`) |
| Documentation, configuration and root-volume files | `docs/`, `rootfs/`, `boot/`, the files at the top level | `MPL-2.0` |
| The Aetherion kernel (a pinned submodule, not part of this repository's code) | `kernel/aetherion` | `GPL-2.0-only` with Aetherion's Syscall, User-Space & Firmware Boundary Exception (its own `LICENSING.md`) |
| Third-party material | see [below](#third-party-material) | its own license |

Every source file names its license in its first two lines:

```rust
// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
```

(`MIT OR Apache-2.0` in the three permissive crates, `GPL-2.0-only` in `xtask/`.) Cargo manifests
say the same: the workspace declares `license = "MPL-2.0"`, and the three permissive crates
declare `license = "MIT OR Apache-2.0"` explicitly. `cargo xtask check` refuses a manifest, a
source file header or a dependency that does not match this table.

> This page is a plain-language summary. It is not legal advice. Where the summary and the
> license texts differ, the license texts govern.

## In plain language

**If you write software that runs on Sovereign OS,** you can license it however you want,
including as closed source. Applications, games, user-space drivers and tools that use Sovereign
OS through its interfaces are separate works: the compositor protocol (`sovereign-wire` over
`sovereign/wire-1`), the network Angel's socket (`sovereign/net-1`), the assistant's socket
(`sovereign/ai-1`), the `app.*` intents on `/dev/aetherion-bus`, files, and the kernel's Linux
ABI. Under the kernel, Aetherion's Boundary Exception says the same for system calls, `/dev`
nodes and device firmware.

**If you build on the SDK,** `sovereign-sdk`, `sovereign-net` and `cherub-blake3` are `MIT OR
Apache-2.0`: copy them, link them, ship them in a proprietary program or driver, with no copyleft
obligations. Keep their copyright notice and license text, as those licenses ask. Their
dependency graphs contain only permissive code, and `cargo xtask check` keeps it that way (no
`MPL-2.0` crate of this workspace may enter it).

**If you link an `MPL-2.0` crate of Sovereign OS** (for example `sovereign-wire` or
`sovereign-client`) into your own program, your program may still use any license: MPL-2.0 is
copyleft per *file*, not per program (section 3.3, "Larger Work"). What you owe is the source of
the MPL-2.0 files you distribute, with any changes you made to them, under MPL-2.0.

**If you modify Sovereign OS or ship a fork,** your changes to its files stay `MPL-2.0` and their
source goes along with your binaries; files you add may use any compatible license. Keep the
copyright notices, `LICENSE` and [`NOTICE`](NOTICE). Rename your fork: the MPL grants no rights in
the project's names or logo ([TRADEMARKS.md](TRADEMARKS.md)).

**If you combine Sovereign OS code with GPL code,** you can: no file here is marked "Incompatible
With Secondary Licenses", so MPL-2.0 code may be distributed as part of a larger work under the
GPL-2.0, LGPL-2.1, AGPL-3.0 or a later version of those licenses (section 3.3). `xtask/` is such a
combination.

**If you distribute a Sovereign OS image,** it also contains the Aetherion kernel (`GPL-2.0-only`
with its exception: its source for the pinned tag must be available to your recipients, which it
is at `https://github.com/ZeroAetherion/Aetherion`), Limine (`BSD-2-Clause`) and the prebuilt
Sovereign Browser bundle (`MPL-2.0` and its components' licenses, listed in its SBOM and
`LICENSES.txt`). Keep their license texts with the image: every image built by `cargo xtask`
already carries them in `/usr/share/licenses/` (`sovereign-os/`, `aetherion/`, `limine/`,
`spleen/`, `rust/`), and the browser's in `/usr/share/sovereign-browser/`.
`/usr/share/licenses/sovereign-os/THIRD_PARTY_LICENSES.txt` lists every third-party crate compiled
into the image's programs, and the Rust runtime they link, with all their license texts.

## What user space may depend on

The dependency gate of `cargo xtask check` (`xtask/src/deps.rs`) reads every package compiled for
`crates/*` (normal, build and dev dependencies, for the musl target and the host):

- Crates of this workspace carry exactly the license in the table above.
- Third-party crates must have a license expression satisfiable by permissive licenses: MIT,
  MIT-0, Apache-2.0, BSD-2-Clause, BSD-3-Clause, ISC, 0BSD, Zlib, BSL-1.0, Unicode-3.0,
  Unicode-DFS-2016 or CDLA-Permissive-2.0. Copyleft licenses are refused in user space, `GPL-3.0`
  and `AGPL-3.0` above all; so are crates that compile C or C++ or link a system library.
- The one exception is the prebuilt Sovereign Browser bundle (`xtask/src/browser.rs`), which may
  also use `MPL-2.0` and the licenses of its C and C++ components, never GPL, LGPL or AGPL. No crate
  in `crates/*` links it.

## Notice for MPL-2.0 files (Exhibit A)

Source files carry the SPDX tag above instead of the full Exhibit A text. As Exhibit A allows,
the notice is placed here and in [`NOTICE`](NOTICE), where a recipient would look for it:

```
This Source Code Form is subject to the terms of the Mozilla Public
License, v. 2.0. If a copy of the MPL was not distributed with this
file, You can obtain one at https://mozilla.org/MPL/2.0/.
```

## Third-party material

| Material | Where | License | Notes |
|----------|-------|---------|-------|
| Spleen 2.3.0 bitmap fonts (8x16, 12x24, 16x32) | `crates/sovereign-gfx/src/font/spleen_*` (generated by `cargo xtask fonts`) | BSD-2-Clause | Copyright (c) 2018-2026, Frederic Cambus. The license is kept in [`crates/sovereign-gfx/LICENSE-SPLEEN`](crates/sovereign-gfx/LICENSE-SPLEEN) and must stay with the glyph data. |
| BLAKE3 test vectors | `crates/cherub-blake3/tests/vectors.rs` | CC0-1.0 | From `test_vectors/test_vectors.json` in BLAKE3-team/BLAKE3. Test data only. |
| Aetherion's GPT/FAT32 image writer | `xtask/src/esp.rs` | GPL-2.0-only | Copyright (C) 2026 Bobby "Zero" Spicer and The Aetherion Project Developers; adapted from Aetherion v4.0.0. Host tool only. |
| The Aetherion kernel | `kernel/aetherion` (submodule); built into `/boot/aetherion-kernel` on images | GPL-2.0-only with the Syscall, User-Space & Firmware Boundary Exception | Sovereign OS reaches it only through its documented interfaces. |
| Limine bootloader (`v8.x-binary`) | not vendored: `cargo xtask fetch-limine` clones it into `target/limine`; its `BOOTX64.EFI` is copied onto the image | BSD-2-Clause | Keep Limine's license with any image you distribute. |
| Sovereign Browser | not vendored: a pinned, prebuilt release of `ZeroAetherion/sovereign-browser`, verified by `cargo xtask fetch-browser` and installed as `/bin/sovereign-browser` and `/usr/share/sovereign-browser/` | MPL-2.0, plus its components' licenses | Its SBOM (`sbom.spdx.json`) and `LICENSES.txt` list every component. |
| Rust crates from crates.io | resolved in `Cargo.lock`, never vendored | their own licenses, within the allowlist above for user space | `cargo metadata` lists each crate's license. `webpki-roots` carries Mozilla's root certificates as data under CDLA-Permissive-2.0. |
| OVMF (UEFI firmware for QEMU) | provided by the host system, never distributed | BSD-2-Clause-Patent | Used only to boot QEMU. |

## Contributing

Every contribution is made under the license of the files it touches: `MPL-2.0` for the core,
`MIT OR Apache-2.0` for `sovereign-sdk`, `sovereign-net` and `cherub-blake3`, `GPL-2.0-only` for
`xtask/`. Signing off your commits (`git commit -s`) certifies the
[Developer Certificate of Origin 1.1](DCO). See [CONTRIBUTING.md](CONTRIBUTING.md).
