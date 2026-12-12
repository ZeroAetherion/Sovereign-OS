# rootfs/

Static files copied into the PopcornFS root volume by `cargo xtask build`
(`target/sovereign/rootfs.img`), at the same path relative to this directory.
This README is not copied. Binaries (`/sbin/init`, `/bin/sovereign-sh`,
`/bin/sh`) and empty directories (`/root`, `/tmp`, `/var`, `/var/log`) are
added by xtask.
