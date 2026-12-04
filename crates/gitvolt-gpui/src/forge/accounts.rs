//! Settings › Accounts (`ui/src/forge/AccountsSection.tsx`, `HostCombobox.tsx`, `accountChoice.ts`): the profile's forge accounts, any number per host. A token goes
//! from its field to the core's request and nowhere else: not in the state here, a log, or anything a script's `dump` says.

use crate::ui::input::TextInput;
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::accounts::{AccountStatus, ForgeAccount};
use gitvolt_core::settings::RepoSettings;
use gpui::*;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};

mod actions;
pub(crate) mod forks;
mod view;

pub(crate) use view::body;

/// A token kept in a file, and what secures it on this system: the web UI gives Linux's advice everywhere.
const FILE_WARNING: &str = file_warning(Os::this());

#[derive(Clone, Copy)]
enum Os {
    Windows,
    Mac,
    Linux,
}

impl Os {
    const fn this() -> Self {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Mac
        } else {
            Os::Linux
        }
    }
}

const fn file_warning(os: Os) -> &'static str {
    match os {
        Os::Windows => {
            "Stored in a file, not the system keyring: Windows Credential Manager couldn't be reached. Restart GitVolt to secure it."
        }
        Os::Mac => {
            "Stored in a file, not the system keyring: the login keychain couldn't be reached. Unlock it in Keychain Access, then restart GitVolt to secure it."
        }
        Os::Linux => {
            "Stored in a file, not the system keyring: install or start a Secret Service (GNOME Keyring, KWallet), then restart GitVolt to secure it."
        }
    }
}
const KINDS: [(ForgeKind, &str); 3] =
    [(ForgeKind::GitLab, "GitLab"), (ForgeKind::GitHub, "GitHub"), (ForgeKind::Forgejo, "Forgejo")];
const CLASSIC_HELP: &str = "Opens GitHub's classic token page with the repo and read:org scopes selected. Classic tokens don't expire unless you set a date.";
/// GitHub's answer when an organization caps fine-grained token lifetimes.
const FINE_GRAINED_REFUSED: &str = "forbids access via a fine-grained";

fn token_help(k: ForgeKind) -> &'static str {
    match k {
        ForgeKind::GitLab => {
            "Opens your profile's token page with the api scope selected. Copy the token, then paste it here."
        }
        ForgeKind::GitHub => {
            "Opens GitHub's fine-grained token page with the permissions GitVolt needs selected. Some organizations cap these tokens' lifetime (e.g. 90 days); use a classic token for those."
        }
        ForgeKind::Forgejo => {
            "Opens the new-token form in your Applications settings. Generate a token with the read:user, write:repository and write:issue scopes, then paste it here."
        }
    }
}

/// Untyped, with no suggestion of its kind, the host a forge picked starts with (GitLab: none).
fn default_host(k: ForgeKind) -> Option<&'static str> {
    match k {
        ForgeKind::GitHub => Some("github.com"),
        ForgeKind::Forgejo => Some("codeberg.org"),
        ForgeKind::GitLab => None,
    }
}

/// A host worth asking which forge it runs: a name with a dot, and maybe a port.
fn askable(host: &str) -> bool {
    let (name, port) = host.split_once(':').map_or((host, None), |(a, b)| (a, Some(b)));
    if port.is_some_and(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
        return false;
    }
    let mut parts = name.split('.');
    let labelled =
        |l: &str| !l.is_empty() && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    parts.clone().count() >= 2 && parts.all(labelled)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AccountView {
    pub(crate) account: ForgeAccount,
    status: AccountStatus,
}

fn hhmm(unix: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(unix, 0).single().map_or(String::new(), |t| t.format("%H:%M").to_string())
}

/// What an account's last requests said, in plain words; `None` when all is well.
fn status_text(s: &AccountStatus) -> Option<String> {
    match s {
        AccountStatus::Ok => None,
        AccountStatus::RateLimited { until } => Some(format!("Rate limited until {}", hhmm(*until))),
        AccountStatus::AuthFailed { message } | AccountStatus::Unreachable { message } => Some(message.clone()),
        AccountStatus::TokenMissing => Some("Token missing: replace it to reconnect".to_string()),
    }
}

/// The status chip: `(colour's name, words)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Ok,
    Warn,
    Err,
}

fn status_chip(s: &AccountStatus) -> (Tone, String) {
    match s {
        AccountStatus::Ok => (Tone::Ok, "Connected".into()),
        AccountStatus::RateLimited { until } => (Tone::Warn, format!("Rate limited until {}", hhmm(*until))),
        AccountStatus::AuthFailed { .. } => (Tone::Err, "Token rejected".into()),
        AccountStatus::Unreachable { .. } => (Tone::Err, "Unreachable".into()),
        AccountStatus::TokenMissing => (Tone::Err, "Token missing".into()),
    }
}

/// Forgejo's version carries the Gitea it's compatible with (`11.0.1+gitea-1.22.0`).
fn shown_version(v: &str) -> &str {
    v.split_once("+gitea-").map_or(v, |x| x.0)
}

/// A host's default account, its first: what Automatic uses (web: `hostDefault`).
fn host_default<'a>(accounts: &'a [AccountView], host: &str) -> Option<&'a AccountView> {
    accounts.iter().find(|a| a.account.host == host)
}

/// Settings › Accounts' order: each host's accounts together, as added, hosts in the order their first account was added (web: `byHost`).
fn by_host(accounts: &[AccountView]) -> Vec<&AccountView> {
    let mut hosts: Vec<&str> = Vec::new();
    for a in accounts {
        if !hosts.contains(&a.account.host.as_str()) {
            hosts.push(&a.account.host);
        }
    }
    hosts.into_iter().flat_map(|h| accounts.iter().filter(move |a| a.account.host == h)).collect()
}

/// `RepoAccounts`: the accounts a repository can use: those on the hosts its remotes map to.
#[derive(Debug, Clone, Default)]
pub(crate) struct RepoAccounts {
    hosts: Vec<String>,
    pub(crate) accounts: Vec<AccountView>,
}

/// Each remote's `accountId` names an account on the host the core matched, port or not (web: `repoAccountsOf`).
pub(crate) fn repo_accounts_of(all: &[AccountView], projects: &super::store::RepoProjects) -> RepoAccounts {
    let mut hosts: Vec<String> = Vec::new();
    for r in &projects.remotes {
        if let Some(a) = all.iter().find(|a| Some(&a.account.id) == r.account_id.as_ref())
            && !hosts.contains(&a.account.host)
        {
            hosts.push(a.account.host.clone());
        }
    }
    RepoAccounts { accounts: all.iter().filter(|a| hosts.contains(&a.account.host)).cloned().collect(), hosts }
}

/// What removing `a` changes beyond itself, for its armed Remove: the host's default moving to the next account, and the
/// repositories that chose it going back to Automatic. Empty when nothing else changes (web: `removalEffects`).
fn removal_effects(all: &[AccountView], a: &ForgeAccount, repos: &BTreeMap<String, RepoSettings>) -> String {
    let others: Vec<&AccountView> = all.iter().filter(|v| v.account.host == a.host && v.account.id != a.id).collect();
    let Some(next) = others.first() else { return String::new() };
    let mut parts: Vec<String> = Vec::new();
    if host_default(all, &a.host).is_some_and(|d| d.account.id == a.id) {
        parts.push(format!("Automatic then uses @{}", next.account.user.username));
    }
    match repos.values().filter(|r| r.forge_account.as_deref() == Some(a.id.as_str())).count() {
        0 => {}
        1 => parts.push("the repository that chose it goes back to Automatic".to_string()),
        n => parts.push(format!("{n} repositories that chose it go back to Automatic")),
    }
    let text = parts.join("; ");
    let mut chars = text.chars();
    chars.next().map_or(String::new(), |c| format!("{}{}.", c.to_uppercase(), chars.as_str()))
}

/// What Settings › Repository › Forge account has to choose from.
#[derive(Debug, Clone, Default)]
pub(crate) struct RepoSeen {
    all: Vec<AccountView>,
    pub(crate) mine: RepoAccounts,
}

/// It's a choice where the repository's hosts have two accounts or more, or one was chosen, to go back to Automatic (web: `useForgeAccountShown`).
pub(crate) fn forge_account_shown(seen: Option<&RepoSeen>, chosen: Option<&str>) -> bool {
    seen.map_or(0, |s| s.mine.accounts.len()) > 1 || chosen.is_some()
}

/// `ForgeAccountControl`'s options: `("", Automatic, naming the default it uses)`, then each account, then a chosen one that's gone.
pub(crate) fn forge_account_options(seen: Option<&RepoSeen>, chosen: Option<&str>) -> Vec<(String, String)> {
    let empty = RepoSeen::default();
    let seen = seen.unwrap_or(&empty);
    let several = seen.mine.hosts.len() > 1;
    let name = |a: &AccountView| {
        if several {
            format!("@{} · {}", a.account.user.username, a.account.host)
        } else {
            format!("@{}", a.account.user.username)
        }
    };
    let defaults: Vec<String> =
        seen.mine.hosts.iter().filter_map(|h| host_default(&seen.mine.accounts, h)).map(name).collect();
    let mut out = vec![(
        String::new(),
        if defaults.is_empty() { "Automatic".to_string() } else { format!("Automatic ({})", defaults.join(", ")) },
    )];
    out.extend(seen.mine.accounts.iter().map(|a| (a.account.id.clone(), name(a))));
    if let Some(c) = chosen.filter(|c| !out.iter().any(|o| o.0 == *c)) {
        // Removed since, or on a host none of the repository's remotes is on now.
        let label = seen.all.iter().find(|a| a.account.id == c).map_or("Removed account".to_string(), |a| {
            format!("@{} · {} (no remote there)", a.account.user.username, a.account.host)
        });
        out.push((c.to_string(), label));
    }
    out
}

struct Form {
    /// Replacing this account's token, else adding.
    replacing: Option<ForgeAccount>,
    host: Entity<TextInput>,
    token: Entity<TextInput>,
    /// What's typed; untyped, the host follows the forge picked.
    typed: Option<String>,
    picked: Option<ForgeKind>,
    asked: Option<(String, String)>,
    asking: Option<String>,
    opening: bool,
    classic: bool,
    busy: bool,
    error: Option<String>,
    list_open: bool,
    cursor: usize,
    /// A click on Create token or Add, waiting for the asked host's answer.
    after_ask: Option<AfterAsk>,
    focused_once: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterAsk {
    OpenPage,
    Submit,
}

#[derive(Default)]
pub(crate) struct AccountsUi {
    pub(crate) list: Option<Vec<AccountView>>,
    error: Option<String>,
    form: Option<Form>,
    pub(crate) asked: bool,
    /// Tab stops of the buttons, by what they're for.
    stops: HashMap<String, FocusHandle>,
    /// `+ Add account` takes the keyboard back when the form closes.
    refocus_add: bool,
    /// What the last add did when it wasn't a new row ("Updated @ada's token"), until the next action.
    pub(crate) notice: Option<String>,
    /// By the core's repository: the last answer answers at once, so the row doesn't come and go each time the page opens.
    repo_seen: HashMap<u32, RepoSeen>,
    /// The repository read since the accounts last changed.
    pub(crate) repo_asked: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
struct Suggestion {
    host: String,
    source: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    /// An Add or Create token click waiting on the old host's answer ends once the host has changed.
    #[gpui::test]
    fn a_click_for_a_host_since_changed_ends_when_its_answer_lands(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, cx| {
                v.accounts_open_form(None, cx);
                for after in [AfterAsk::Submit, AfterAsk::OpenPage] {
                    let form = v.settings_ui.accounts.form.as_mut().unwrap();
                    (form.busy, form.opening, form.after_ask) = (true, true, Some(after));
                    form.asking = Some("old.example.com".into());
                    form.typed = Some("new.example.com".into());
                    v.accounts_asked("old.example.com".into(), Ok("gitlab".into()), cx);
                    let form = v.settings_ui.accounts.form.as_ref().unwrap();
                    assert_eq!((form.busy, form.opening), (after != AfterAsk::Submit, after != AfterAsk::OpenPage));
                }
            })
            .unwrap();
    }

    #[test]
    fn a_token_in_a_file_gets_this_systems_advice() {
        assert!(file_warning(Os::Windows).contains("Credential Manager"));
        assert!(file_warning(Os::Mac).contains("Keychain"));
        assert!(file_warning(Os::Linux).contains("Secret Service"));
        for os in [Os::Windows, Os::Mac] {
            assert!(!file_warning(os).contains("Secret Service"));
        }
    }

    #[test]
    fn a_host_is_asked_only_when_it_looks_settled() {
        assert!(askable("git.example.dev"));
        assert!(askable("git.example.dev:3000"));
        assert!(!askable("git"));
        assert!(!askable("git."));
        assert!(!askable(""));
        assert!(!askable("git.example.dev:"));
        assert!(!askable("Git.example.dev"));
    }

    fn view(id: &str, host: &str, username: &str) -> AccountView {
        serde_json::from_value(serde_json::json!({
            "account": { "id": id, "host": host, "kind": "gitlab", "user": { "id": 1, "username": username, "name": username }, "storage": "keyring" },
            "status": { "kind": "ok" },
        }))
        .unwrap()
    }

    const H: &str = "gitlab.example.com";

    fn all() -> Vec<AccountView> {
        vec![
            view(H, H, "ada"),
            view("github.com", "github.com", "octocat"),
            view("gitlab.example.com#8", H, "grace"),
            view("gitlab.example.com:8443", "gitlab.example.com:8443", "linus"),
        ]
    }

    fn ids(list: &[&AccountView]) -> Vec<String> {
        list.iter().map(|a| a.account.id.clone()).collect()
    }

    #[test]
    fn a_hosts_default_is_its_first_and_rows_group_by_host() {
        let all = all();
        assert_eq!(host_default(&all, H).unwrap().account.user.username, "ada");
        assert!(host_default(&all, "code.example.org").is_none());
        assert_eq!(ids(&by_host(&all)), [H, "gitlab.example.com#8", "github.com", "gitlab.example.com:8443"]);
    }

    fn projects(account_ids: &[Option<&str>]) -> crate::forge::store::RepoProjects {
        let remotes: Vec<serde_json::Value> = account_ids.iter().enumerate().map(|(i, id)| serde_json::json!({ "remote": format!("r{i}"), "host": H, "path": "g/p", "account": id.map(|_| "gitlab"), "accountId": id, "project": null, "error": null })).collect();
        serde_json::from_value(serde_json::json!({ "remotes": remotes, "target": null, "targetChosen": false }))
            .unwrap()
    }

    #[test]
    fn a_repositorys_accounts_are_those_on_the_hosts_its_remotes_map_to_port_or_not() {
        let all = all();
        let mine = repo_accounts_of(&all, &projects(&[Some("gitlab.example.com#8"), None]));
        assert_eq!(mine.hosts, [H]);
        assert_eq!(
            mine.accounts.iter().map(|a| a.account.id.as_str()).collect::<Vec<_>>(),
            [H, "gitlab.example.com#8"]
        );
        // An SSH remote (no port) the core mapped to the ported host's account.
        let mine = repo_accounts_of(&all, &projects(&[Some("gitlab.example.com:8443")]));
        assert_eq!(mine.hosts, ["gitlab.example.com:8443"]);
        assert!(repo_accounts_of(&all, &projects(&[None])).accounts.is_empty());
    }

    #[test]
    fn removing_an_account_says_when_automatic_moves_on_and_how_many_repositories_chose_it() {
        let all = all();
        let repos: BTreeMap<String, RepoSettings> = serde_json::from_value(serde_json::json!({
            "/a": { "forgeAccount": H }, "/b": { "forgeAccount": H }, "/c": { "forgeAccount": "gitlab.example.com#8" },
        }))
        .unwrap();
        assert_eq!(
            removal_effects(&all, &all[0].account, &repos),
            "Automatic then uses @grace; 2 repositories that chose it go back to Automatic."
        );
        assert_eq!(
            removal_effects(&all, &all[2].account, &repos),
            "The repository that chose it goes back to Automatic."
        );
        assert_eq!(removal_effects(&all, &all[2].account, &BTreeMap::new()), "");
        assert_eq!(
            removal_effects(&all, &all[1].account, &repos),
            "",
            "the host has no other account: nothing else to say"
        );
    }

    #[test]
    fn a_repositorys_choice_shows_where_theres_one_automatic_naming_the_default() {
        let everyone = all();
        let seen = RepoSeen { mine: repo_accounts_of(&everyone, &projects(&[Some(H)])), all: everyone.clone() };
        assert!(forge_account_shown(Some(&seen), None));
        let labels = |chosen| forge_account_options(Some(&seen), chosen).into_iter().map(|o| o.1).collect::<Vec<_>>();
        assert_eq!(labels(None), ["Automatic (@ada)", "@ada", "@grace"]);
        assert_eq!(labels(Some("gitlab.example.com#9")).last().unwrap(), "Removed account");
        assert_eq!(labels(Some("github.com")).last().unwrap(), "@octocat · github.com (no remote there)");
        // One account on the host: no choice, unless one was chosen, to go back to Automatic.
        let one = RepoSeen {
            mine: RepoAccounts { hosts: vec!["github.com".into()], accounts: vec![everyone[1].clone()] },
            all: everyone.clone(),
        };
        assert!(!forge_account_shown(Some(&one), None));
        assert!(forge_account_shown(Some(&one), Some("github.com")));
        assert!(!forge_account_shown(None, None));
        // Two hosts: each name says its host.
        let two = RepoSeen {
            mine: RepoAccounts {
                hosts: vec![H.into(), "github.com".into()],
                accounts: vec![everyone[0].clone(), everyone[1].clone()],
            },
            all: everyone,
        };
        assert_eq!(
            forge_account_options(Some(&two), None)[0].1,
            "Automatic (@ada · gitlab.example.com, @octocat · github.com)"
        );
    }

    #[test]
    fn a_chip_says_how_the_account_stands() {
        assert_eq!(status_chip(&AccountStatus::Ok), (Tone::Ok, "Connected".to_string()));
        assert_eq!(status_chip(&AccountStatus::TokenMissing).0, Tone::Err);
        assert_eq!(status_text(&AccountStatus::Ok), None);
        assert_eq!(status_text(&AccountStatus::Unreachable { message: "down".into() }).as_deref(), Some("down"));
        assert_eq!(shown_version("11.0.1+gitea-1.22.0"), "11.0.1");
    }
}
