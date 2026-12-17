//! Forge integrations. #1: Gravatar avatars with a disk cache. #4: the forge providers (GitLab,
//! GitHub, Forgejo) over personal access tokens, implementing `gitvolt_core::forge`'s contract.

pub mod gravatar;

pub mod avatar_cache;
pub mod capped;
pub mod endpoints;
pub mod http;
pub mod images;
pub mod known_names;
/// Settings › Network: every agent's TLS and proxy.
pub mod net;
pub mod pipelines;
#[cfg(test)]
pub(crate) mod test_server;
pub mod time;
pub mod tokens;
/// GitVolt's own releases (the update check).
pub mod updates;
/// The contract these implement (core's, re-exported for callers of this crate).
pub use gitvolt_core::forge;
pub mod connector;
pub mod detect;
pub mod forgejo;
pub mod github;
pub mod gitlab;
