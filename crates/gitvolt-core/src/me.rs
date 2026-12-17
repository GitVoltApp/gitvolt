//! Who "me" is for a repository: its `user.email` and the emails of the active profile's forge
//! accounts. Branch presets' "has commits by me" matches against these.

use crate::api::{Api, FileStamp, RepoHandle, config_stamp, file_stamp};
use crate::error::{GbError, gix_err};
use crate::git::GitInvocation;
use crate::write::commit::CommitIdentity;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What `user.email` was read under: the repository's config file and the profile's extra
/// gitconfig. The cache is dropped when either changed (the watcher's config change shows up
/// as a new stamp), so a read costs a `stat`, and a git process only after a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfigStamp {
    config: Option<FileStamp>,
    include: Option<PathBuf>,
}

/// A worktree's commit identity (`git var GIT_AUTHOR_IDENT`) and what it was read under: every
/// config file git reads there (the system, global, repository and worktree ones, the includes,
/// the profile's extra gitconfig) and the worktree's `HEAD` (an `includeIf "onbranch:"`). Each
/// file's stamp is taken before git runs, so an edit meanwhile shows as a new stamp next time.
/// A read costs a `stat` per file, and a git process only after a change.
#[derive(Debug, Clone)]
pub(crate) struct KnownIdentity {
    files: Arc<Vec<PathBuf>>,
    stamps: Vec<Option<FileStamp>>,
    include: Option<PathBuf>,
    identity: Option<CommitIdentity>,
}

fn stamps(files: &[PathBuf]) -> Vec<Option<FileStamp>> {
    files.iter().map(|f| file_stamp(f)).collect()
}

/// The files `root`'s commit identity depends on (`KnownIdentity`).
fn identity_files(root: &Path, include: Option<&Path>) -> Result<Vec<PathBuf>, GbError> {
    let repo = gix::open(root).map_err(gix_err)?;
    let loaded = crate::signature::config_files(&repo);
    let mut files = crate::signature::config_paths(repo.git_dir(), repo.common_dir(), include, loaded);
    files.push(repo.git_dir().join("HEAD"));
    Ok(files)
}

impl Api {
    /// Who a commit in the worktree `root` of `h` is made as (`write::commit::identity`), read
    /// again only once a file it depends on changed (`KnownIdentity`).
    pub(crate) async fn commit_identity_of(
        &self,
        h: &RepoHandle,
        root: &Path,
    ) -> Result<Option<CommitIdentity>, GbError> {
        let include = self.cli.include_path();
        let known = h.identities.lock().expect("identities poisoned").get(root).cloned();
        if let Some(k) = known.filter(|k| k.include == include) {
            let files = k.files.clone();
            if crate::api::blocking(move || Ok(stamps(&files))).await? == k.stamps {
                return Ok(k.identity);
            }
        }
        // The list again too: a changed file may include another one now.
        let (r, inc) = (root.to_path_buf(), include.clone());
        let (files, before) = crate::api::blocking(move || {
            let files = identity_files(&r, inc.as_deref())?;
            let before = stamps(&files);
            Ok((Arc::new(files), before))
        })
        .await?;
        let identity = crate::write::commit::identity(&self.cli, root).await?;
        let entry = KnownIdentity { files, stamps: before, include, identity: identity.clone() };
        h.identities.lock().expect("identities poisoned").insert(root.to_path_buf(), entry);
        Ok(identity)
    }

    /// The repository's `user.email` (through `GitCli`, so the profile's extra gitconfig applies)
    /// and every email of the active profile's forge accounts, lower-cased and de-duplicated.
    pub(crate) async fn me_emails(&self, h: &RepoHandle) -> Vec<String> {
        let stamp = ConfigStamp { config: config_stamp(&h.common_dir), include: self.cli.include_path() };
        let cached = h.me_email.lock().expect("me_email poisoned").clone().filter(|(s, _)| *s == stamp);
        let repo_email = match cached {
            Some((_, email)) => email,
            None => {
                // An unset email exits 1: no email, not an error.
                let out =
                    self.cli.run(GitInvocation::new(&h.workdir, ["config", "--get", "user.email"]).ok_exit(1)).await;
                let email =
                    out.ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|e| !e.is_empty());
                *h.me_email.lock().expect("me_email poisoned") = Some((stamp, email.clone()));
                email
            }
        };
        let mut out: Vec<String> = Vec::new();
        let sent = self.account_emails.lock().expect("account emails poisoned").clone();
        let accounts: Vec<String> = sent.unwrap_or_else(|| {
            self.store.with_profile(|p| p.forge_accounts.iter().flat_map(|a| a.user.emails.clone()).collect())
        });
        for e in repo_email.into_iter().chain(accounts) {
            let e = e.trim().to_lowercase();
            if !e.is_empty() && !out.contains(&e) {
                out.push(e);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use crate::api::Api;
    use crate::forge::accounts::ForgeAccount;
    use crate::forge::types::{ForgeKind, ForgeUser, TokenStorage};
    use crate::git::GitCli;
    use crate::log::CommandLog;
    use crate::testing::{TestRepo, isolated_git_env};
    use std::sync::Arc;

    fn api() -> Api {
        Api::new(GitCli::new(Arc::new(CommandLog::new(100))).with_env(isolated_git_env()), None)
    }

    async fn handle(api: &Api, r: &TestRepo) -> Arc<crate::api::RepoHandle> {
        let id = api.open_repo(&r.path().display().to_string()).await.unwrap().id;
        api.handle(id).unwrap()
    }

    /// The commit identity is read once, and again only after a config file it depends on
    /// changed: the repository's, an include added since, and that include's own edit.
    #[tokio::test]
    async fn commit_identity_is_read_again_only_after_a_config_change() {
        let r = TestRepo::new();
        r.git(&["config", "user.name", "Robin Vale"]);
        r.git(&["config", "user.email", "robin@example.com"]);
        // Without the isolated env's `GIT_AUTHOR_*`, which beat any config.
        let cli = GitCli::new(Arc::new(CommandLog::new(100))).with_env(isolated_git_env()).with_command_hook(Arc::new(
            |cmd: &mut std::process::Command| {
                cmd.env_remove("GIT_AUTHOR_NAME").env_remove("GIT_AUTHOR_EMAIL");
            },
        ));
        let api = Api::new(cli, None);
        let h = handle(&api, &r).await;
        let root = crate::platform::fs::canonicalize(r.path()).unwrap();
        let email = async || api.commit_identity_of(&h, &root).await.unwrap().unwrap().email;
        let runs = || api.cli.log().entries().iter().filter(|e| e.args.iter().any(|a| a == "var")).count();
        assert_eq!(email().await, "robin@example.com");
        assert_eq!(email().await, "robin@example.com");
        assert_eq!(runs(), 1, "the second read is the first's");
        r.git(&["config", "user.email", "robin.vale@example.com"]);
        assert_eq!(email().await, "robin.vale@example.com");
        assert_eq!(runs(), 2);
        let extra = r.root().join("extra.gitconfig");
        std::fs::write(&extra, "[user]\n\temail = robin@work.example.com\n").unwrap();
        r.git(&["config", "include.path", extra.to_str().unwrap()]);
        assert_eq!(email().await, "robin@work.example.com", "an include added");
        std::fs::write(&extra, "[user]\n\temail = r.vale@work.example.com\n").unwrap();
        assert_eq!(email().await, "r.vale@work.example.com", "the include edited");
        assert_eq!(email().await, "r.vale@work.example.com");
        assert_eq!(runs(), 4);
    }

    #[tokio::test]
    async fn me_is_the_repo_email_and_the_accounts_emails() {
        let r = TestRepo::new();
        r.git(&["config", "user.email", "robin@example.com"]);
        let api = api();
        let p = api.store().with_profile(|p| p.id.clone());
        let user = ForgeUser {
            id: 1,
            username: "robin".into(),
            name: "Robin".into(),
            avatar_url: None,
            web_url: String::new(),
            email: None,
            emails: vec!["Robin@Example.com".into(), "r@example.com".into()],
        };
        api.store()
            .set_forge_accounts(
                &p,
                vec![ForgeAccount {
                    id: "gitlab.example.com".into(),
                    host: "gitlab.example.com".into(),
                    kind: ForgeKind::GitLab,
                    user,
                    storage: TokenStorage::File,
                    version: None,
                    version_checked_at: 0,
                    added_at: 0,
                }],
            )
            .unwrap();
        let h = handle(&api, &r).await;
        assert_eq!(api.me_emails(&h).await, ["robin@example.com", "r@example.com"]);
    }

    #[tokio::test]
    async fn me_follows_a_config_change() {
        let r = TestRepo::new();
        r.git(&["config", "user.email", "robin@example.com"]);
        let api = api();
        let h = handle(&api, &r).await;
        assert_eq!(api.me_emails(&h).await, ["robin@example.com"]);
        // A longer value, so the stamp differs even on a coarse-grained clock.
        r.git(&["config", "user.email", "robin.other@example.com"]);
        assert_eq!(api.me_emails(&h).await, ["robin.other@example.com"]);
    }

    /// The `me` a view gets in the options a graph read lays out with.
    async fn me_of(api: &Api, h: &crate::api::RepoHandle, author: gitvolt_graph::Author) -> Vec<String> {
        use gitvolt_graph::{Matcher, PresetAction, Rule, ViewSpec};
        let view = ViewSpec {
            rules: vec![Rule { action: PresetAction::Show, matcher: Matcher::CommitsBy { author } }],
            otherwise: PresetAction::Hide,
            ..Default::default()
        };
        api.build_options(h, None, None, None, Some(view)).await.unwrap().view.unwrap().me
    }

    #[tokio::test]
    async fn a_mine_view_uses_the_repo_identity() {
        use gitvolt_graph::Author;
        let r = TestRepo::new();
        r.git(&["config", "user.email", "robin@example.com"]);
        let api = api();
        let h = handle(&api, &r).await;
        assert_eq!(me_of(&api, &h, Author::Me).await, ["robin@example.com"]);
        r.git(&["config", "user.email", "someone.else@example.com"]);
        assert_eq!(me_of(&api, &h, Author::Me).await, ["someone.else@example.com"]);
        assert!(
            me_of(&api, &h, Author::Person { who: "x".into() }).await.is_empty(),
            "no git process without a `me` rule"
        );

        // End to end: a Mine view on the presets fixture (`user.email = you@example.com`).
        use crate::api::Request;
        use gitvolt_graph::{BranchState, Matcher, PresetAction, Rule, ViewPayload, ViewSpec};
        let r = TestRepo::new();
        crate::testing::fixtures::presets(&r);
        let repo = api.open_repo(&r.path().display().to_string()).await.unwrap().id;
        let show = |matcher| Rule { action: PresetAction::Show, matcher };
        let view = ViewSpec {
            rules: vec![
                show(Matcher::Trunk),
                show(Matcher::CheckedOut),
                show(Matcher::CommitsBy { author: Author::Me }),
            ],
            otherwise: PresetAction::Hide,
            ..Default::default()
        };
        let json = api
            .dispatch(Request::Graph {
                repo,
                limit: None,
                pin: None,
                rescan: None,
                active: None,
                view: Some(view),
                since: None,
            })
            .await
            .unwrap();
        let view: ViewPayload = serde_json::from_value(json["view"].clone()).unwrap();
        let state = |name: &str| {
            view.branches
                .iter()
                .find(|b| b.name == name)
                .unwrap_or_else(|| panic!("no {name} in {:?}", view.branches))
                .state
        };
        assert_eq!(state("mine/dock-panel"), BranchState::Shown);
        assert_eq!(state("mine/fuel-gauge"), BranchState::Shown);
        assert_eq!(state("feature/payments"), BranchState::Hidden);
    }
}
