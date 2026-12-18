//! What the forge's requests read of a repository: its remotes, some refs' tips, a merge base, a diff of two commits
//! (docs/decisions/remote-agent.md, "Where each request runs"). In process, from its handle; for a repository on a
//! remote agent's machine, the agent answers them (`forgeFacts`), and the app plugs that in (`Api::set_repo_facts`).
//! Either way the forge itself runs here, with the tokens.

use super::{Api, RepoHandle, blocking};
use crate::error::GbError;
use crate::forge::ForgeKind;
use crate::forge::create::FirstCommit;
use crate::forge::mrs::BadgeRefs;
use crate::forge::review::FileHere;
use crate::forge::stack::MrPrefill;
use crate::forge::types::{MrTemplate, ReviewFile};
use crate::git::GitCli;
use crate::payload::RemotePayload;
use futures_util::future::BoxFuture;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use ts_rs::TS;

/// One read of a repository the forge's requests make (`forgeFacts`), and what each answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "fact", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum FactsAsk {
    /// The remotes, as the forge sees them (`details::forge_remotes`): `RemotePayload[]`.
    Remotes,
    /// These refs' tips, for the MR/PR badges (`mrs::badge_refs`).
    BadgeRefs { refs: Vec<String> },
    /// The merge base of two commits or full ref names, or `null`.
    MergeBase { a: String, b: String },
    /// An MR's files and their commentable lines, from this repository's own diff (`review::files_here`), or `null`.
    FilesHere { base: String, head: String },
    /// The lines of the files the forge sent no diff for (`review::work_out_unsent`): the files, worked out.
    WorkOutUnsent { base: String, head: String, files: Vec<ReviewFile> },
    /// A stack's branches' titles and descriptions (`stack::prefills`).
    StackPrefills { branches: Vec<String>, base_ref: String },
    /// The MR/PR templates at the first of `revs` that exists (`create::local_templates`).
    LocalTemplates { kind: ForgeKind, revs: Vec<String> },
    /// A branch's first commit since the first of `bases` that exists (`create::first_commit`).
    FirstCommit { branch: String, bases: Vec<String> },
}

/// A repository's facts, for the forge's requests.
pub trait RepoFacts: Send + Sync {
    /// Where the profile keeps the repository's settings (`Profile::repos`): its worktree, as the app names it.
    fn key(&self) -> String;
    /// `ask`'s answer, as JSON (`FactsAsk` says what each is).
    fn ask(&self, ask: FactsAsk) -> BoxFuture<'_, Result<serde_json::Value, GbError>>;
    /// The remote machine the repository is on (its connection's key, `ssh://ada@build-01`), whose agent's word its
    /// remotes are: the forge is asked about one only once the user agreed to it there
    /// (`Profile::remote_forge_projects`). `None` for a repository here.
    fn machine(&self) -> Option<String> {
        None
    }
}

impl<'a> dyn RepoFacts + 'a {
    async fn typed<T: DeserializeOwned>(&self, ask: FactsAsk) -> Result<T, GbError> {
        serde_json::from_value(self.ask(ask).await?).map_err(|e| GbError::other(format!("a repository fact: {e}")))
    }

    pub(crate) async fn remotes(&self) -> Result<Vec<RemotePayload>, GbError> {
        self.typed(FactsAsk::Remotes).await
    }

    pub(crate) async fn badge_refs(&self, refs: Vec<String>) -> Result<BadgeRefs, GbError> {
        self.typed(FactsAsk::BadgeRefs { refs }).await
    }

    pub(crate) async fn merge_base(&self, a: &str, b: &str) -> Result<Option<String>, GbError> {
        self.typed(FactsAsk::MergeBase { a: a.into(), b: b.into() }).await
    }

    pub(crate) async fn files_here(&self, base: &str, head: &str) -> Option<Vec<FileHere>> {
        self.typed(FactsAsk::FilesHere { base: base.into(), head: head.into() }).await.ok().flatten()
    }

    pub(crate) async fn work_out_unsent(&self, base: &str, head: &str, files: &mut Vec<ReviewFile>) {
        let ask = FactsAsk::WorkOutUnsent { base: base.into(), head: head.into(), files: files.clone() };
        match self.typed(ask).await {
            Ok(worked) => *files = worked,
            Err(e) => tracing::warn!("the review's unsent files: {}", e.message),
        }
    }

    pub(crate) async fn stack_prefills(&self, branches: &[String], base_ref: &str) -> Vec<Option<MrPrefill>> {
        let ask = FactsAsk::StackPrefills { branches: branches.to_vec(), base_ref: base_ref.into() };
        self.typed(ask).await.unwrap_or_else(|_| vec![None; branches.len()])
    }

    pub(crate) async fn local_templates(&self, kind: ForgeKind, revs: Vec<String>) -> Result<Vec<MrTemplate>, GbError> {
        self.typed(FactsAsk::LocalTemplates { kind, revs }).await
    }

    pub(crate) async fn first_commit(&self, branch: &str, bases: &[String]) -> Result<Option<FirstCommit>, GbError> {
        self.typed(FactsAsk::FirstCommit { branch: branch.into(), bases: bases.to_vec() }).await
    }
}

/// A repository open here: its handle answers.
pub(crate) struct LocalFacts {
    h: Arc<RepoHandle>,
    cli: GitCli,
}

impl RepoFacts for LocalFacts {
    fn key(&self) -> String {
        self.h.workdir.to_string_lossy().into_owned()
    }

    fn ask(&self, ask: FactsAsk) -> BoxFuture<'_, Result<serde_json::Value, GbError>> {
        Box::pin(async move {
            let (h, root) = (&self.h, &self.h.workdir);
            match ask {
                FactsAsk::Remotes => json(&crate::details::forge_remotes(&h.repo.to_thread_local())),
                // Off the async workers: it reads every ref.
                FactsAsk::BadgeRefs { refs } => {
                    let repo = h.clone();
                    json(&blocking(move || crate::forge::mrs::badge_refs(&repo.repo.to_thread_local(), &refs)).await?)
                }
                FactsAsk::MergeBase { a, b } => json(&super::reads::merge_base(&h.repo.to_thread_local(), &a, &b)?),
                FactsAsk::FilesHere { base, head } => {
                    json(&crate::forge::review::files_here(&self.cli, root, &base, &head).await)
                }
                FactsAsk::WorkOutUnsent { base, head, mut files } => {
                    crate::forge::review::work_out_unsent(&self.cli, root, &base, &head, &mut files).await;
                    json(&files)
                }
                FactsAsk::StackPrefills { branches, base_ref } => {
                    json(&crate::forge::stack::prefills(&h.repo.to_thread_local(), &branches, &base_ref))
                }
                FactsAsk::LocalTemplates { kind, revs } => {
                    json(&crate::forge::create::local_templates(&self.cli, root, kind, &revs).await?)
                }
                FactsAsk::FirstCommit { branch, bases } => {
                    json(&crate::forge::create::first_commit(&self.cli, root, &branch, &bases).await?)
                }
            }
        })
    }
}

fn json<T: Serialize>(v: &T) -> Result<serde_json::Value, GbError> {
    serde_json::to_value(v).map_err(|e| GbError::other(format!("a repository fact: {e}")))
}

impl Api {
    /// The facts of a repository the app knows by `repo` that isn't open here (a remote agent's), for the forge's
    /// requests on it; `None` forgets them.
    pub fn set_repo_facts(&self, repo: u32, facts: Option<Arc<dyn RepoFacts>>) {
        let mut all = self.repo_facts.lock().expect("repo facts poisoned");
        match facts {
            Some(f) => all.insert(repo, f),
            None => all.remove(&repo),
        };
    }

    /// `repo`'s facts: the ones plugged in for it, else its handle's.
    pub(crate) fn facts(&self, repo: u32) -> Result<Arc<dyn RepoFacts>, GbError> {
        if let Some(f) = self.repo_facts.lock().expect("repo facts poisoned").get(&repo) {
            return Ok(f.clone());
        }
        Ok(Arc::new(LocalFacts { h: self.handle(repo)?, cli: self.cli.clone() }))
    }

    /// `forgeFacts`: what a remote agent answers for the app's forge.
    pub(super) async fn forge_facts(&self, repo: u32, ask: FactsAsk) -> Result<super::AnyJson, GbError> {
        Ok(super::AnyJson(self.facts(repo)?.ask(ask).await?))
    }
}
