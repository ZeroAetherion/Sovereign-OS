// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `sovereign-ai`: the assistant behind the Quick Box.
//!
//! Headless: the compositor owns the Quick Box and the approval prompts
//! and talks to `/bin/sovereign-ai` over a private socket ([`ipc`]). The
//! [`engine`] holds a conversation with one [`provider`] (Claude, Gemini,
//! xAI or a local OpenAI-compatible server), streams its answers over
//! [`transport`] (TCP through `gabriel-net-angel`, TLS 1.3 in this process),
//! runs its tool calls by [`tools::Tier`], snapshots before Tier-3 actions,
//! and records every step in a hash-chained [`audit`] log and the chat
//! [`history`]. API keys are [`secret::Secret`]s: redacted from every text
//! that leaves the engine.
//!
//! In the Nine-Choir Kingdom (`sovereign_choir`) it is a desktop-session
//! program, not an Angel: the compositor supervises it. Its Tier-2/Tier-3
//! approval gates are Michael's ([`tools::GATE`]); its hash-chained audit
//! trail is the Ophanim's record ([`audit::CHOIR`], rank 3); its network
//! traffic (through `gabriel-net-angel`) and its `/dev/aetherion-bus` intents
//! (`app.fs.search`, answered by Uriel's `uriel-index-angel`) are Gabriel's
//! domain; each deck is a realm of the Principalities ([`decks::DeckId::realm`]);
//! each piece of work is labelled with a worker: a Scout inspects (Tier 1),
//! a Scribe writes (Tier 2), a Sentinel guards a snapshotted change
//! (Tier 3), a Watcher polls a sign-in, refreshes a token or waits for a
//! page it opened. Sovereign Browser is reached through [`browser`] (the
//! `app.ai.browser.*` intents of `sovereign-bridge`): page content is
//! untrusted data, and opening anything is Tier 2 at Michael's gate. The Powers
//! (rank 6, the planned `power-shield-angel` under Michael) are the
//! security, antivirus and sandbox tier still to come.
#![forbid(unsafe_code)]

pub mod audit;
pub mod browser;
pub mod config;
pub mod decks;
pub mod diff;
pub mod engine;
pub mod flight;
pub mod history;
pub mod http;
pub mod ipc;
pub mod oauth;
pub mod probe;
pub mod provider;
pub mod secret;
pub mod selftest;
pub mod signin;
pub mod snapshot;
pub mod sse;
pub mod tools;
pub mod transport;
