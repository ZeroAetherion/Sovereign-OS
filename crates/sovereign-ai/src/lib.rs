//! `sovereign-ai`: the assistant behind the Quick Box.
//!
//! Headless: the compositor owns the Quick Box and the approval prompts
//! and talks to `/bin/sovereign-ai` over a private socket ([`ipc`]). The
//! [`engine`] holds a conversation with one [`provider`] (Claude, Gemini,
//! xAI or a local OpenAI-compatible server), streams its answers over
//! [`transport`] (TCP through `sovereign-netd`, TLS 1.3 in this process),
//! runs its tool calls by [`tools::Tier`], snapshots before Tier-3 actions,
//! and records every step in a hash-chained [`audit`] log and the chat
//! [`history`]. API keys are [`secret::Secret`]s: redacted from every text
//! that leaves the engine.
#![forbid(unsafe_code)]

pub mod audit;
pub mod config;
pub mod decks;
pub mod diff;
pub mod engine;
pub mod history;
pub mod http;
pub mod ipc;
pub mod oauth;
pub mod provider;
pub mod secret;
pub mod selftest;
pub mod signin;
pub mod snapshot;
pub mod sse;
pub mod tools;
pub mod transport;
