# rootfs/

Static files copied into the AetherionFS root volume by `cargo xtask build`
(`target/sovereign/rootfs.img`), at the same path relative to this directory.
This README is not copied. Binaries (`/sbin/init`, `/bin/sovereign-sh`,
`/bin/sh`, the Angels, `/bin/angelctl`) and empty directories (`/root`,
`/tmp`, `/var`, `/var/log`, `/run`) are added by xtask.

`etc/angels/*.angel` are the Angel manifests `dominion-init` reads at boot
(format: `crates/sovereign-choir`); `cargo xtask check` validates them.
