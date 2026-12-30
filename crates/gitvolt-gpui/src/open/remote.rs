//! The Open screen's remote form (docs/decisions/remote-agent.md, issue #41): a repository on another machine, reached
//! through the system's `ssh` or in a Docker or Podman container, served by GitVolt's agent there. What the form needs
//! is here: the hosts of `~/.ssh/config`, the running containers, what it checks, how it words a start's steps and
//! failures, and the connections the profile remembers (`remoteConnections`: how each was reached, never a secret).

use super::view::stop;
use crate::app::GitVolt;
use crate::ui::input::{InputEvent, TextInput};
use gitvolt_core::settings::RemoteTransport;
use gitvolt_remote::bootstrap::{
    AgentFolder, BootError, BootOptions, BootStep, Transport, WINDOWS_HOST, windows_folder,
};
use gpui::*;
use serde_json::{Value, json};
use std::collections::HashMap;

mod actions;
pub(crate) mod optin;
pub(super) mod view;
pub(crate) mod waiting;

#[cfg(test)]
mod container;
#[cfg(test)]
mod live;
#[cfg(test)]
pub(crate) mod tests;

/// The connections the profile keeps.
const MAX_CONNECTIONS: usize = 20;
/// The suggestions shown under a field.
pub(super) const MAX_SUGGESTIONS: usize = 8;

/// Where the agent goes on the remote, as the form offers it; the `noexec` fallbacks are asked for when needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FolderPick {
    #[default]
    Tmp,
    Runtime,
}

/// A folder of the browser's listing.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Listed {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) repo: bool,
}

/// What the agent said a folder holds (`listFolders`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Listing {
    pub(crate) path: String,
    pub(crate) parent: Option<String>,
    pub(crate) folders: Vec<Listed>,
    pub(crate) more: bool,
}

impl Listing {
    /// A Windows machine's drives (its agent lists them at `/`): a place to go through, not a folder to use.
    pub(crate) fn drives(&self) -> bool {
        self.path == "/" && self.folders.iter().any(|f| crate::os_path::is_win(&f.path))
    }
}

/// The folder browser: the machine's folders through its agent, once connected.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Browser {
    /// The connection it lists through (`backend::Connection::key`).
    pub(crate) key: String,
    /// The machine, as the browser names it.
    pub(crate) label: String,
    pub(crate) listing: Option<Listing>,
    pub(crate) error: Option<String>,
}

/// One Open tab's remote form.
pub(crate) struct RemoteForm {
    pub(crate) transport: RemoteTransport,
    pub(crate) host: Entity<TextInput>,
    pub(crate) container: Entity<TextInput>,
    pub(crate) user: Entity<TextInput>,
    pub(crate) path: Entity<TextInput>,
    /// The `noexec` question's "a folder you name".
    pub(crate) named: Entity<TextInput>,
    pub(crate) folder: FolderPick,
    pub(crate) keep: bool,
    /// The agent's options unfolded: folded, the form says what they're set to.
    pub(crate) agent_open: bool,
    /// The fallback folder the user agreed to for this machine (`cache` or a path), after a `noexec` temp folder.
    pub(crate) fallback: Option<String>,
    /// Connecting: the step's words.
    pub(crate) busy: Option<String>,
    /// What's connecting, to cancel it.
    pub(crate) task: Option<tokio::task::AbortHandle>,
    /// The connection it starts, while it does (`backend::Connection::key`): an idle one to the same machine isn't let
    /// go meanwhile.
    pub(crate) key: Option<String>,
    /// Each start's number: a step or an answer of an earlier one is ignored.
    pub(crate) attempt: u64,
    /// It started because another tab's Connect reached its machine: it starts no others itself (`connect_others`).
    pub(crate) follows: bool,
    /// The page of a tab waiting to be connected shows the form (`waiting`).
    pub(crate) editing: bool,
    /// The last start was Browse…'s: the `noexec` question's answer starts it again.
    pub(crate) want_browse: bool,
    pub(crate) error: Option<String>,
    /// The temp folder that can't run programs: the form asks which fallback to use.
    pub(crate) no_exec: Option<String>,
    pub(crate) browser: Option<Browser>,
    /// `~/.ssh/config`'s hosts.
    pub(crate) hosts: Vec<String>,
    /// The running containers, by engine: `Err` when its CLI couldn't list them.
    pub(crate) containers: HashMap<RemoteTransport, Result<Vec<String>, String>>,
    pub(crate) focus: HashMap<String, FocusHandle>,
    /// Esc hid the (?)'s card while the keyboard was on it: it stays hidden until the focus leaves.
    pub(crate) help_dismissed: bool,
    /// The (?)'s card is up from the keyboard.
    pub(crate) help_up: bool,
}

impl RemoteForm {
    pub(super) fn new(id: u32, cx: &mut Context<GitVolt>) -> Self {
        let field = |cx: &mut Context<GitVolt>, placeholder: &str| {
            let placeholder = placeholder.to_string();
            cx.new(|cx| TextInput::new(cx).placeholder(placeholder))
        };
        let host = field(cx, "devbox, or ada@build.example:2222");
        let container = field(cx, "dev-env");
        let user = field(cx, "the image's own");
        let path = field(cx, "~/repos/project, or /srv/project");
        let named = field(cx, "/home/ada/.local/gitvolt");
        for input in [&host, &container, &user, &path] {
            cx.subscribe(input, move |this, _, e: &InputEvent, cx| match e {
                InputEvent::Changed => this.remote_changed(id, cx),
                InputEvent::Submit { .. } => this.connect_remote(id, cx),
                _ => {}
            })
            .detach();
        }
        cx.subscribe(&named, move |this, _, e: &InputEvent, cx| match e {
            InputEvent::Changed => cx.notify(),
            InputEvent::Submit { .. } => this.use_named_folder(id, cx),
            _ => {}
        })
        .detach();
        Self {
            transport: RemoteTransport::Ssh,
            host,
            container,
            user,
            path,
            named,
            folder: FolderPick::Tmp,
            keep: true,
            agent_open: false,
            fallback: None,
            busy: None,
            task: None,
            key: None,
            attempt: 0,
            follows: false,
            editing: false,
            want_browse: false,
            error: None,
            no_exec: None,
            browser: None,
            hosts: Vec::new(),
            containers: HashMap::new(),
            focus: HashMap::new(),
            help_dismissed: false,
            help_up: false,
        }
    }

    pub(super) fn stop(&mut self, key: &str, cx: &mut App) -> FocusHandle {
        stop(&mut self.focus, format!("remote:{key}"), cx)
    }

    /// The fields as they are now.
    /// `windows`: whether the agent this app sends runs on Windows machines too (`Backends::windows_remotes`).
    pub(crate) fn fields(&self, windows: bool, cx: &App) -> Fields {
        Fields {
            windows,
            transport: self.transport,
            host: self.host.read(cx).text().trim().to_string(),
            container: self.container.read(cx).text().trim().to_string(),
            user: self.user.read(cx).text().trim().to_string(),
            path: self.path.read(cx).text().trim().to_string(),
            folder: self.folder,
            keep: self.keep,
            fallback: self.fallback.clone(),
        }
    }
}

/// What the form holds, read out of its fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Fields {
    pub(crate) transport: RemoteTransport,
    pub(crate) host: String,
    pub(crate) container: String,
    pub(crate) user: String,
    pub(crate) path: String,
    pub(crate) folder: FolderPick,
    pub(crate) keep: bool,
    pub(crate) fallback: Option<String>,
    /// Windows machines can be remotes.
    pub(crate) windows: bool,
}

impl Fields {
    /// How to reach the machine; `Err` with why not.
    pub(crate) fn transport(&self) -> Result<Transport, String> {
        let user = Some(self.user.as_str()).filter(|u| !u.is_empty());
        let t = match self.transport {
            RemoteTransport::Ssh => Transport::ssh(&self.host),
            RemoteTransport::Docker => Transport::docker(&self.container, user),
            RemoteTransport::Podman => Transport::podman(&self.container, user),
        };
        t.map_err(|e| e.to_string())
    }

    /// The agent's options there: the fallback the user agreed to before the folder they picked.
    pub(crate) fn options(&self) -> BootOptions {
        let folder = match self.fallback.as_deref() {
            Some("cache") => AgentFolder::Cache,
            Some(p) => AgentFolder::Named(p.to_string()),
            None if self.folder == FolderPick::Runtime => AgentFolder::Runtime,
            None => AgentFolder::Tmp,
        };
        BootOptions { folder, keep: self.keep }
    }

    /// The machine, filled in: what connecting (or browsing) needs.
    pub(crate) fn has_target(&self) -> bool {
        match self.transport {
            RemoteTransport::Ssh => !self.host.is_empty(),
            _ => !self.container.is_empty(),
        }
    }

    /// Why what's typed can't be used: shown once there's something in the field.
    pub(crate) fn problem(&self) -> Option<String> {
        if self.has_target()
            && let Err(e) = self.transport()
        {
            return Some(e);
        }
        // A container is Linux.
        path_problem(&self.path, self.windows && self.transport == RemoteTransport::Ssh).map(str::to_string)
    }

    /// Everything Connect needs, and nothing wrong with it.
    pub(crate) fn ready(&self) -> bool {
        self.has_target() && !self.path.is_empty() && self.problem().is_none()
    }

    /// The connection as the profile keeps it.
    pub(crate) fn saved(&self, path: &str, now: i64) -> Value {
        let (target, user) = match self.transport {
            RemoteTransport::Ssh => (self.host.clone(), None),
            _ => (self.container.clone(), Some(self.user.clone()).filter(|u| !u.is_empty())),
        };
        let folder = self.fallback.clone().unwrap_or_else(|| match self.folder {
            FolderPick::Tmp => "tmp".into(),
            FolderPick::Runtime => "runtime".into(),
        });
        json!({
            "transport": transport_name(self.transport),
            "target": target,
            "user": user,
            "path": path,
            "folder": folder,
            "keep": self.keep,
            "openedAt": now,
        })
    }
}

/// The repository's path there: absolute, or in the remote user's home folder (`~`, `~/…`: [`in_home`]). `windows`: the
/// machine may be a Windows one.
pub(crate) fn path_problem(path: &str, windows: bool) -> Option<&'static str> {
    let p = path.trim();
    if p.is_empty() || p.starts_with('/') || p == "~" || p.starts_with("~/") {
        return None;
    }
    // `C:\…`, `C:/…`, `\\server\share`.
    let drive = p.split_once(':').is_some_and(|(d, rest)| {
        d.len() == 1 && d.as_bytes()[0].is_ascii_alphabetic() && (rest.is_empty() || rest.starts_with(['\\', '/']))
    });
    let there = drive || p.starts_with("\\\\");
    match windows {
        // `D:` alone is the folder that drive is at, not its root.
        true if (there && !p.ends_with(':')) || p.starts_with("~\\") => None,
        true => Some("The path on the remote must be absolute (/…, ~/… or C:\\…)"),
        false if there => Some(WINDOWS_HOST),
        false => Some("The path on the remote must be absolute (/… or ~/…)"),
    }
}

/// The folder typed for the agent, as it's asked for there: an absolute path, `C:\…` too when `windows`, the machine may
/// be a Windows one.
pub(crate) fn agent_folder(typed: &str, windows: bool) -> Option<String> {
    let p = typed.trim();
    let linux = p.trim_end_matches('/');
    match linux.starts_with('/') {
        true => Some(linux.to_string()),
        false => windows_folder(p).filter(|_| windows).map(str::to_string),
    }
}

/// `path` (`~` or `~/…`) under `home`, the remote user's home folder as its agent says it, in that machine's own way of
/// writing paths.
pub(crate) fn in_home(path: &str, home: &str) -> String {
    let rest = path.trim_start_matches('~');
    let rest = match crate::os_path::is_win(home) {
        true => rest.trim_matches(['/', '\\']),
        false => rest.trim_matches('/'),
    };
    if rest.is_empty() { home.to_string() } else { crate::os_path::join_path(home, rest) }
}

pub(crate) fn transport_name(t: RemoteTransport) -> &'static str {
    match t {
        RemoteTransport::Ssh => "ssh",
        RemoteTransport::Docker => "docker",
        RemoteTransport::Podman => "podman",
    }
}

fn transport_of(name: &str) -> RemoteTransport {
    match name {
        "docker" => RemoteTransport::Docker,
        "podman" => RemoteTransport::Podman,
        _ => RemoteTransport::Ssh,
    }
}

/// The machine as tabs name it: the SSH host, or the container (`user@container` with a user). The connection its tabs
/// share is its key (`Transport::key`), which tells transports apart.
pub(crate) fn label_of(t: &Transport) -> String {
    match t {
        Transport::Docker { container, user: Some(u) } | Transport::Podman { container, user: Some(u) } => {
            format!("{u}@{container}")
        }
        other => other.label(),
    }
}

/// The hosts an `~/.ssh/config` names on its `Host` lines, in order, without the patterns (`*`, `?`, `!`): what the
/// SSH host field suggests. Read only; `Include`d files aren't followed.
pub(crate) fn ssh_config_hosts(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let (key, rest) = match line.split_once(|c: char| c.is_whitespace() || c == '=') {
            Some((k, r)) => (k, r.trim_start_matches(|c: char| c.is_whitespace() || c == '=')),
            None => continue,
        };
        if !key.eq_ignore_ascii_case("host") {
            continue;
        }
        for host in rest.split_whitespace().map(|h| h.trim_matches('"')) {
            if host.starts_with('#') {
                break;
            }
            if !host.is_empty() && !host.contains(['*', '?', '!']) && !out.iter().any(|h| h == host) {
                out.push(host.to_string());
            }
        }
    }
    out
}

/// `docker ps`'s (or `podman ps`'s) names, one a line.
pub(crate) fn container_names(out: &str) -> Vec<String> {
    out.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect()
}

/// A start's step, as the form says it.
pub(crate) fn step_text(step: &BootStep) -> String {
    match step {
        BootStep::Connecting => "Connecting…".into(),
        BootStep::Downloading { target } => {
            format!("Downloading GitVolt's agent for {} machines (once per version)…", target.name())
        }
        BootStep::Uploading { size, .. } => format!(
            "Sending GitVolt's agent to the remote ({}, the first time or after an update)…",
            crate::format::format_bytes(Some(*size))
        ),
        BootStep::Starting => "Starting GitVolt's agent…".into(),
    }
}

/// A failed start, as the form says it: what happened, and what to do about it.
pub(crate) fn boot_error_text(e: &BootError, transport: RemoteTransport) -> String {
    let what = e.to_string();
    let program = match transport {
        RemoteTransport::Ssh => "OpenSSH's client (ssh)",
        RemoteTransport::Docker => "Docker",
        RemoteTransport::Podman => "Podman",
    };
    match e {
        BootError::Spawn { .. } => format!("{what}. Install {program}, or check that it's on the PATH."),
        BootError::NoShell { .. } => format!("{what}. Use a container whose image has a shell."),
        BootError::MissingTool { .. } => format!("{what}. Install it there, and connect again."),
        BootError::Blocked { .. } => {
            format!("{}. A policy or the virus protection there decides that.", what.trim_end_matches('.'))
        }
        BootError::NoFolder { .. } => format!("{what}. Check that its parent folder exists, or pick the other folder."),
        BootError::NotPrivate { .. } => format!("{what}. Pick the other folder."),
        BootError::OpenParent { .. } => format!("{what}. Name one in a folder only you can change."),
        BootError::NoSpace { .. } => format!("{what}. Free some space there, or pick the other folder."),
        _ => what,
    }
}

/// The connection's place in the profile's list: the same machine, user and path.
fn same_connection(a: &Value, b: &Value) -> bool {
    ["transport", "target", "user", "path"].iter().all(|k| a[*k] == b[*k])
}

/// To the top of the profile's connections, the oldest past [`MAX_CONNECTIONS`] dropped.
pub(crate) fn remember_connection(profile: &mut Value, saved: Value) {
    let mut list = profile["remoteConnections"].as_array().cloned().unwrap_or_default();
    list.retain(|c| !same_connection(c, &saved));
    list.insert(0, saved);
    list.truncate(MAX_CONNECTIONS);
    profile["remoteConnections"] = Value::Array(list);
}

/// Forgets a connection: its saved settings go; the machine's agent and repository are untouched.
pub(crate) fn forget_connection(profile: &mut Value, saved: &Value) {
    if let Some(list) = profile["remoteConnections"].as_array_mut() {
        list.retain(|c| !same_connection(c, saved));
    }
}

/// A saved connection's machine, as tabs name it: the SSH host, or the container (`user@container` with a user).
pub(crate) fn machine_of(c: &Value) -> String {
    let target = c["target"].as_str().unwrap_or_default();
    match c["user"].as_str() {
        Some(u) => format!("{u}@{target}"),
        None => target.to_string(),
    }
}

/// Its repository's place, `host:path`.
pub(crate) fn place_of(c: &Value) -> String {
    format!("{}:{}", machine_of(c), c["path"].as_str().unwrap_or_default())
}

/// The connection it would share (`Transport::key`): the same transport, target and user. `None`: it can't be one.
pub(crate) fn connection_key(c: &Value) -> Option<String> {
    let text = |k: &str| c[k].as_str().unwrap_or_default().to_string();
    let transport = transport_of(&text("transport"));
    let fields = match transport {
        RemoteTransport::Ssh => Fields { transport, host: text("target"), ..Default::default() },
        _ => Fields { transport, container: text("target"), user: text("user"), ..Default::default() },
    };
    fields.transport().ok().map(|t| t.key())
}

/// The profile's connections, newest first: `target:path` and the saved entry.
pub(crate) fn connections_shown(profile: &Value) -> Vec<(String, Value)> {
    let mut list: Vec<Value> = profile["remoteConnections"].as_array().cloned().unwrap_or_default();
    list.sort_by_key(|c| -c["openedAt"].as_i64().unwrap_or(0));
    list.into_iter().map(|c| (place_of(&c), c)).collect()
}

/// The saved options the form takes on for the machine it names: the newest connection to it.
pub(crate) fn saved_for(profile: &Value, transport: RemoteTransport, target: &str) -> Option<Value> {
    let name = transport_name(transport);
    connections_shown(profile).into_iter().map(|(_, c)| c).find(|c| c["transport"] == name && c["target"] == target)
}

/// The listing's JSON (`FolderListing`).
pub(crate) fn listing_of(v: &Value) -> Listing {
    Listing {
        path: v["path"].as_str().unwrap_or_default().to_string(),
        parent: v["parent"].as_str().map(str::to_string),
        folders: v["folders"].as_array().map_or(Vec::new(), |a| {
            a.iter()
                .map(|f| Listed {
                    name: f["name"].as_str().unwrap_or_default().to_string(),
                    path: f["path"].as_str().unwrap_or_default().to_string(),
                    repo: f["repo"] == true,
                })
                .collect()
        }),
        more: v["more"] == true,
    }
}

impl GitVolt {
    pub(super) fn remote_form_mut(&mut self, id: u32) -> Option<&mut RemoteForm> {
        Some(&mut self.open_tab_mut(id)?.remote)
    }

    /// A field changed: the last failure and question no longer stand.
    fn remote_changed(&mut self, id: u32, cx: &mut Context<Self>) {
        if let Some(f) = self.remote_form_mut(id) {
            f.error = None;
            if f.no_exec.is_some() || f.fallback.is_some() {
                f.no_exec = None;
                f.fallback = None;
            }
        }
        cx.notify();
    }

    /// Takes on a saved connection: its machine, path and options.
    pub(super) fn fill_remote(&mut self, id: u32, saved: &Value, cx: &mut Context<Self>) {
        let Some(f) = self.remote_form_mut(id) else { return };
        f.transport = transport_of(saved["transport"].as_str().unwrap_or_default());
        let target = saved["target"].as_str().unwrap_or_default().to_string();
        let (host, container, user, path) = (f.host.clone(), f.container.clone(), f.user.clone(), f.path.clone());
        match f.transport {
            RemoteTransport::Ssh => host.update(cx, |i, cx| i.set_text(&target, cx)),
            _ => {
                container.update(cx, |i, cx| i.set_text(&target, cx));
                let u = saved["user"].as_str().unwrap_or_default().to_string();
                user.update(cx, |i, cx| i.set_text(&u, cx));
            }
        }
        let p = saved["path"].as_str().unwrap_or_default().to_string();
        path.update(cx, |i, cx| i.set_text(&p, cx));
        let Some(f) = self.remote_form_mut(id) else { return };
        f.keep = saved["keep"].as_bool().unwrap_or(true);
        match saved["folder"].as_str().unwrap_or("tmp") {
            "tmp" => (f.folder, f.fallback) = (FolderPick::Tmp, None),
            "runtime" => (f.folder, f.fallback) = (FolderPick::Runtime, None),
            other => f.fallback = Some(other.to_string()),
        }
        f.error = None;
        f.no_exec = None;
        cx.notify();
    }
}
