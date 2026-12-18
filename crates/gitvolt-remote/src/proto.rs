//! What the two ends say besides requests, replies and events: the hello and its answer, the
//! controls (the app's calls that need no reply) and the agent's calls back into the app.

use gitvolt_core::settings::{AppSettings, Profile};
use serde::{Deserialize, Serialize};

/// The pipe's version. Bumped by any change one end of another version would misread: a frame
/// kind, a hello field, a control or a call. The agent's folder is keyed by its version, so an
/// agent from another app version is never run; this catches one started some other way.
pub const PROTOCOL: u32 = 2;

/// The agent's first message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    pub protocol: u32,
    /// The agent's own version (its `Cargo.toml`'s: the `agent/v<version>` release line).
    pub agent_version: String,
    pub facts: RemoteFacts,
}

/// What the app needs to know about the machine the agent runs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFacts {
    /// `std::env::consts::OS` and `ARCH`: `linux`, `x86_64` or `aarch64`.
    pub os: String,
    pub arch: String,
    /// `git --version`'s line; `None` without git.
    pub git_version: Option<String>,
    /// The agent's folder (`/tmp/gitvolt-<uid>`, `$XDG_RUNTIME_DIR/gitvolt`), where its data and
    /// askpass socket are; `None` when it was started without one (a private temp dir then).
    pub folder: Option<String>,
    /// Whether the folder takes new files, and runs programs (not mounted `noexec`).
    pub folder_writable: bool,
    pub folder_exec: bool,
    pub pid: u32,
}

/// The app's answer to the hello.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Welcome {
    pub protocol: u32,
    pub settings: AgentSettings,
}

/// The app's settings the core reads, which the agent has no store for: in the welcome, and again
/// (`Control::Settings`) whenever they change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSettings {
    /// `fetch --prune` (Settings › Git).
    pub prune: bool,
    /// `push --follow-tags`.
    pub push_follow_tags: bool,
    /// The active profile's forge accounts' emails: with the repository's `user.email`, they say
    /// which branches are the user's (`me.rs`).
    pub me_emails: Vec<String>,
}

impl AgentSettings {
    /// The app's current ones.
    pub fn of(settings: &AppSettings, profile: &Profile) -> Self {
        AgentSettings {
            prune: settings.prune,
            push_follow_tags: settings.push_follow_tags,
            me_emails: profile.forge_accounts.iter().flat_map(|a| a.user.emails.clone()).collect(),
        }
    }
}

impl Default for AgentSettings {
    fn default() -> Self {
        AgentSettings::of(&AppSettings::default(), &Profile::new("default", "Default", ""))
    }
}

/// The app's calls that need no reply; each is applied before the agent reads the next message,
/// so a request sent after one sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "control", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Control {
    /// `Api::show_worktree`: the worktree a tab shows, whose WIP the watcher reads first.
    ShowWorktree { repo: u32, worktree: String },
    /// The settings changed.
    Settings(AgentSettings),
}

/// The agent's calls into the app, for what only the app has. The answer is JSON (`Kind::CallJson`)
/// or a `GbError` (`Kind::CallError`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "call", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Call {
    /// An HTTPS credential prompt's "Use SSH instead": the forge's SSH clone URL for this remote
    /// URL (a self-hosted GitLab's SSH may be on another host or port), from the app's forge
    /// accounts. Answered with a string, or `null` to derive one from the URL.
    ForgeSshUrl { url: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn controls_and_calls_are_tagged_like_requests() {
        let c = Control::ShowWorktree { repo: 2, worktree: "/w".into() };
        assert_eq!(
            serde_json::to_value(&c).unwrap(),
            json!({"control": "showWorktree", "params": {"repo": 2, "worktree": "/w"}})
        );
        let s = Control::Settings(AgentSettings { prune: false, push_follow_tags: true, me_emails: vec![] });
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            json!({"control": "settings", "params": {"prune": false, "pushFollowTags": true, "meEmails": []}})
        );
        let call = Call::ForgeSshUrl { url: "https://forge.example.test/a/b.git".into() };
        assert_eq!(
            serde_json::to_value(&call).unwrap(),
            json!({"call": "forgeSshUrl", "params": {"url": "https://forge.example.test/a/b.git"}})
        );
    }

    #[test]
    fn the_default_settings_are_the_apps() {
        let d = AgentSettings::default();
        assert!(d.prune && d.push_follow_tags && d.me_emails.is_empty(), "{d:?}");
    }
}
