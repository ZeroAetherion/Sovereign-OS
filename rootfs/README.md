# rootfs/

Static files copied into the PopcornFS root volume by `cargo xtask build`
(`target/sovereign/rootfs.img`), at the same path relative to this directory.
This README is not copied. Binaries (`/sbin/init`, `/bin/sovereign-sh`,
`/bin/sh`, the Angels, `/bin/angelctl`) and empty directories (`/root`,
`/tmp`, `/var`, `/var/log`, `/run`) are added by xtask.

`etc/angels/*.angel` are the Angel manifests `sovereign-init` reads at boot
(format: `crates/sovereign-angels`); `cargo xtask check` validates them.
