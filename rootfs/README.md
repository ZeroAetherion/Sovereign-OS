# rootfs/

Static files copied into the AetherionFS root volume by `cargo xtask build`
(`target/sovereign/rootfs.img`), at the same path relative to this directory.
This README is not copied. Binaries (`/sbin/init`, `/bin/sovereign-sh`,
`/bin/sh`, the Angels, `/bin/angelctl`) and empty directories (`/root`,
`/tmp`, `/var`, `/var/log`, `/run`) are added by xtask, and so are the
licence texts in `/usr/share/licenses/` (`xtask/src/licence.rs`, with
`THIRD_PARTY_LICENSES.txt` from `xtask/src/third_party.rs`).

`etc/angels/*.angel` are the Angel manifests `dominion-init` reads at boot
(format: `crates/sovereign-choir`); `cargo xtask check` validates them.

`etc/hosts`, `etc/passwd`, `etc/group` and `etc/resolv.conf` are for the
foreign Linux programs `virtue-compat` runs (their musl reads them); the
rest of the `virtue-compat` tree (musl, brush, the uutils, the CA bundle)
comes from pinned downloads (`xtask/src/compat.rs`). `resolv.conf` names
the net angel's DNS stub on the kernel's loopback (`127.0.0.53`, UDP and
TCP, since Aetherion v4.2.0's `AF_INET`, PUI-27), where the sinkhole and the
blocklist apply to every program's lookups.

`/etc/os-release` and `/etc/motd` (the console banner) are not here: xtask
writes them (`rootfs::release_files`) from `rootfs::OS_VERSION` /
`OS_PHASE` and the pinned kernel's version, so they always name the
release and the Aetherion the image boots.
