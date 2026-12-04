//! The tab's local branches and remotes, as the toolbar's writes read them.

use crate::app::Tab;
use crate::write::WriteCtx;
use serde_json::Value;

/// A local branch of the sidebar's read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LocalBranch {
    pub(crate) name: String,
    pub(crate) full_name: String,
    pub(crate) target: String,
    pub(crate) upstream: Option<String>,
    pub(crate) ahead: u32,
    pub(crate) behind: u32,
    pub(crate) gone: bool,
    pub(super) is_head: bool,
    pub(crate) checked_out: Option<String>,
    pub(crate) worktree: Option<String>,
    pub(crate) push_target: Option<String>,
    pub(super) push_behind: Option<u32>,
    pub(super) rewritten: Option<(String, String)>,
    pub(crate) tip_time: i64,
}

impl LocalBranch {
    fn of(v: &Value) -> Self {
        let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        let opt = |k: &str| v[k].as_str().map(str::to_string);
        Self {
            name: text("name"),
            full_name: text("fullName"),
            target: text("target"),
            upstream: opt("upstream"),
            ahead: v["ahead"].as_u64().unwrap_or(0) as u32,
            behind: v["behind"].as_u64().unwrap_or(0) as u32,
            gone: v["gone"].as_bool() == Some(true),
            is_head: v["isHead"].as_bool() == Some(true),
            checked_out: opt("checkedOut"),
            worktree: opt("worktree"),
            push_target: opt("pushTarget"),
            push_behind: v["pushBehind"].as_u64().map(|n| n as u32),
            rewritten: v["rewritten"]["kind"]
                .as_str()
                .map(|k| (k.to_string(), v["rewritten"]["remote"].as_str().unwrap_or_default().to_string())),
            tip_time: v["tipTime"].as_i64().unwrap_or(0),
        }
    }

    pub(super) fn upstream_short(&self) -> Option<String> {
        self.upstream.as_ref().map(|u| u.trim_start_matches("refs/remotes/").to_string())
    }
}

/// A remote and its branches: `(name, full ref, target)`.
type RemoteGroup = (String, Vec<(String, String, String)>);

impl Tab {
    pub(crate) fn locals(&self) -> Vec<LocalBranch> {
        self.sidebar["locals"].as_array().map_or(Vec::new(), |l| l.iter().map(LocalBranch::of).collect())
    }

    pub(crate) fn local_branch(&self, name: &str) -> Option<LocalBranch> {
        self.sidebar["locals"].as_array()?.iter().find(|b| b["name"] == name).map(LocalBranch::of)
    }

    pub(crate) fn remote_groups(&self) -> Vec<RemoteGroup> {
        self.sidebar["remotes"].as_array().map_or(Vec::new(), |r| {
            r.iter()
                .map(|g| {
                    let branches = g["branches"].as_array().map_or(Vec::new(), |b| {
                        b.iter()
                            .map(|x| {
                                (
                                    x["name"].as_str().unwrap_or_default().to_string(),
                                    x["fullName"].as_str().unwrap_or_default().to_string(),
                                    x["target"].as_str().unwrap_or_default().to_string(),
                                )
                            })
                            .collect()
                    });
                    (g["name"].as_str().unwrap_or_default().to_string(), branches)
                })
                .collect()
        })
    }

    /// The remote a new upstream defaults to.
    pub(crate) fn default_remote(&self) -> String {
        let names: Vec<String> = self.remote_groups().into_iter().map(|g| g.0).collect();
        if names.iter().any(|n| n == "origin") {
            "origin".into()
        } else {
            names.into_iter().next().unwrap_or_else(|| "origin".into())
        }
    }

    /// The branch the tab's worktree has checked out, once the queued writes ran.
    pub(crate) fn head_branch(&self) -> Option<String> {
        let now = self.graph.as_ref().and_then(|g| g.worktree_branch(&self.worktree)).map(|b| b.to_string());
        self.head_moves.iter().filter(|m| m.1 == self.worktree).fold(now, |h, m| match &m.2 {
            Some(b) => b.clone(),
            None => h,
        })
    }

    /// HEAD's commit, once the queued writes ran.
    pub(crate) fn head_sha(&self) -> Option<String> {
        let now = self.graph.as_ref().and_then(|g| match g.worktrees.iter().find(|w| w.path == self.worktree) {
            Some(w) => w.head.clone(),
            None => g.head_sha.clone(),
        });
        self.head_moves.iter().filter(|m| m.1 == self.worktree).fold(now, |h, m| m.3.clone().or(h))
    }

    pub(crate) fn write_target(&self) -> WriteCtx {
        WriteCtx { repo: self.id, worktree: self.worktree.clone() }
    }
}
