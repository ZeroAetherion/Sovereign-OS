# Security policy

## Reporting a vulnerability

Please report vulnerabilities **privately**, through **GitHub Private Vulnerability Reporting**
(GitHub Security Advisories). Do not open a public issue, pull request or discussion for them.

Open the repository's **Security** tab and choose **Report a vulnerability**, or go to
`https://github.com/ZeroAetherion/Sovereign-OS/security/advisories/new`. Only you and the
maintainers can see the report, and the fix can be prepared in a private fork linked to the
advisory.

Please include the affected commit or tag, the component (crate and file if you know them), the
impact as you understand it, and steps or a proof of concept to reproduce it (a host test or a
QEMU smoke step is ideal). We will acknowledge your report, keep you informed while we work on a
fix, and credit you in the advisory unless you prefer to stay anonymous. Please give us a
reasonable time to release a fix before disclosing publicly.

A vulnerability in the kernel belongs to [Aetherion](https://github.com/ZeroAetherion/Aetherion)
(its own security policy), and one in the browser engine to Sovereign Browser's repository. If you
are unsure where it belongs, report it here and we will route it.

### Supported versions

Sovereign OS is pre-1.0 research software. Fixes go to the `main` branch and the latest phase
tag. Older tags are not maintained.

## The trusted computing base

All of Sovereign OS's user space is safe Rust: every crate is `#![forbid(unsafe_code)]` except
`sovereign-sdk`, whose `unsafe` is confined to its private `sys` module (ioctls, memory mappings,
the `pre_exec` hook), each block under a `// SAFETY:` comment. `cargo xtask check` enforces this.
That module is user space's trusted computing base. **A way for safe code to cause undefined
behaviour through an SDK API is a security vulnerability**, even if no exploit is known. So is
any way around the guarantees below.

Also in the TCB: the Aetherion kernel, the Rust compiler and standard library, the Limine
bootloader, UEFI firmware, CPU microcode and the hardware itself.

## Security guarantees

What Sovereign OS is designed to enforce, checked by host tests and QEMU smoke tests:

- **Shared memory is never trusted.** Window surfaces pass between processes as sealed memfds;
  the compositor maps a client's surface read-only and copies it out, and refuses one that is not
  fully sealed or is too small. A protocol error disconnects the client.
- **The assistant asks first.** Tier 1 tools only inspect; a Tier 2 change shows its diff and
  waits for your approval; a Tier 3 change also takes a snapshot first and can be rolled back. At
  start the assistant gives up every kernel capability but the root volume. Every action is
  recorded in a hash-chained audit log that is verified when opened.
- **Keys stay secret.** API keys and sign-in tokens live in RAM only, are sent only to their
  issuer, and are redacted from everything the assistant outputs: answers, tool results, errors,
  history and the audit log.
- **TLS in the calling process.** TLS 1.3 (rustls) runs inside each program; the network Angel
  carries bytes and never sees keys or plaintext. It also enforces a port and network deny list
  and sinkholes telemetry and ad/tracker domains at DNS.
- **Read-only boot medium.** The USB image is never written; the root volume is a copy in RAM,
  discarded at power-off. Installed operating systems' drives are never mounted or written.
- **Web content is data.** Page text reaches the assistant only between untrusted-content
  markers, and every outward action (opening a page, drafting an issue) is approved by you.

## Known limits

Please read these before relying on Sovereign OS for anything that matters:

- **Not audited.** Neither Sovereign OS nor its in-tree cryptography (`cherub-blake3`) has had an
  independent security audit.
- **Early hardware support.** Everything is verified under QEMU; one desktop has booted it on bare
  metal. The kernel's own limits apply (see Aetherion's security policy).
- **No per-application sandbox yet.** The assistant and some Angels narrow their own kernel
  capabilities at start; other programs keep the capabilities they inherit. The planned Powers
  tier (`power-shield-angel`) is not built.
- **A process cannot drop its own intent capabilities** once acquired (an open kernel item,
  PUI-16), so programs acquire only the ones they need.
- **Cloud models see what you send them.** Requests to a cloud provider leave the machine through
  that provider's API; use a local model on your network if that matters to you.

Reports about these limits are still welcome, especially if one turns out to be worse than
described here.
