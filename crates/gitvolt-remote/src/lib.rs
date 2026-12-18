//! The remote agent's pipe (docs/decisions/remote-agent.md): what both ends share, and the app's end.
//!
//! - [`frame`]: frames, zstd for messages over 1 KB, 64 KB chunks put back together on arrival;
//! - [`outbox`]: one writer per end, interleaving chunks and keeping only an op's latest progress;
//! - [`proto`]: the hello and its answer, the settings the core reads, controls, the agent's calls;
//! - [`client`]: [`AgentClient`], the app's end: requests and replies by id, events, calls answered;
//! - [`bootstrap`]: starting the agent through `ssh`, `docker exec -i` or `podman exec -i`: the
//!   script, the upload, the agent's source (the release's download or a local build), the failures.
//!
//! The agent's end is `gitvolt-agent`. This crate holds no server, folder or askpass code, so the
//! app links only what it uses, and it builds on every platform the app does.

pub mod bootstrap;
pub mod client;
pub mod frame;
pub mod outbox;
pub mod proto;

pub use client::{AgentClient, AgentEvent, CallHandler, refuse_calls};
pub use proto::{AgentSettings, Call, Control, Hello, PROTOCOL, RemoteFacts, Welcome};
